//! Read original Blender geometry and deform rows on qualified Windows builds.
#![cfg(all(windows, target_arch = "x86_64"))]
#![deny(unsafe_code)]

mod geometry;
pub use geometry::{Geometry, matches_geometry};
mod layout;
mod rows;
// Only the checked Windows copy needs FFI.
#[allow(unsafe_code)]
mod memory;

use memory::Address;
use pyo3::exceptions::PyValueError;
use pyo3::prelude::*;
use pyo3::types::PyBytes;
use rows::read_rows;

#[derive(Debug, PartialEq)]
enum ReadError {
    Address,
    Copy,
    Identity,
    Geometry,
    Layer,
}

impl From<ReadError> for PyErr {
    fn from(error: ReadError) -> Self {
        let detail = match error {
            ReadError::Address => "invalid or misaligned Blender storage",
            ReadError::Copy => "incomplete read of Blender storage",
            ReadError::Identity => "mesh identity or vertex count changed",
            ReadError::Geometry => "inconsistent Blender geometry storage",
            ReadError::Layer => "inconsistent Blender deform layer",
        };
        PyValueError::new_err(("capture", detail))
    }
}

fn int(data: &[u8], offset: usize) -> i32 {
    i32::from_ne_bytes(data[offset..offset + 4].try_into().unwrap())
}

fn release(app: &Bound<'_, PyAny>) -> PyResult<Option<layout::Layout>> {
    // Missing or differently typed build metadata cannot identify a layout.
    // Propagate exceptions raised by Blender while accessing a property.
    let Some(version) = app.getattr_opt("version")? else {
        return Ok(None);
    };
    let Ok(version) = version.extract::<(u32, u32, u32)>() else {
        return Ok(None);
    };
    let bytes = |name: &str| -> PyResult<_> {
        Ok(app
            .getattr_opt(name)?
            .and_then(|v| v.cast_into::<PyBytes>().ok()))
    };
    let (Some(kind), Some(hash), Some(date), Some(time)) = (
        bytes("build_type")?,
        bytes("build_hash")?,
        bytes("build_date")?,
        bytes("build_time")?,
    ) else {
        return Ok(None);
    };
    if kind.as_bytes() != b"Release" {
        return Ok(None);
    }
    Ok(layout::select(
        version,
        hash.as_bytes(),
        date.as_bytes(),
        time.as_bytes(),
    ))
}

// Gate every native read, including the second pass of a capture. A
// modifier result can report is_evaluated == false yet still be runtime data.
fn original_layout(mesh: &Bound<'_, PyAny>, uid: u64) -> PyResult<Option<layout::Layout>> {
    let bpy = mesh.py().import("bpy")?;
    let Some(layout) = release(&bpy.getattr("app")?)? else {
        return Ok(None);
    };
    if !mesh.get_type().is(&bpy.getattr("types")?.getattr("Mesh")?)
        || mesh.getattr("is_evaluated")?.is_truthy()?
        || mesh.getattr("is_editmode")?.is_truthy()?
        || mesh.getattr("session_uid")?.extract::<u64>()? != uid
    {
        return Err(ReadError::Identity.into());
    }
    if uid == 0 || mesh.getattr("is_runtime_data")?.is_truthy()? {
        return Ok(None);
    }
    Ok(Some(layout))
}

/// A failed read is always an exception. Only an unavailable reader permits RNA.
#[must_use]
pub enum Visit {
    /// No row was consumed.
    Unavailable,
    /// The callback accepted every vertex, including empty rows.
    Complete,
}

/// Visit fresh sorted rows with the GIL held. The caller must be on Blender's
/// main thread and must not run Python or mutate the mesh in the visitor.
pub fn visit(
    mesh: &Bound<'_, PyAny>,
    uid: u64,
    vertices: usize,
    groups: usize,
    check: impl FnMut(usize, &[(i32, f32)]) -> PyResult<()>,
) -> PyResult<Visit> {
    let Some(base) = layer(mesh, uid, vertices, groups)? else {
        return Ok(Visit::Unavailable);
    };
    read_rows(base, vertices, groups, check)?;
    Ok(Visit::Complete)
}

/// Count memberships for an owned capture, without reading the weight payload.
/// Only the size crosses the allocation boundary. Visit reopens the layer.
pub fn membership_count(
    mesh: &Bound<'_, PyAny>,
    uid: u64,
    vertices: usize,
    groups: usize,
) -> PyResult<Option<usize>> {
    let Some(base) = layer(mesh, uid, vertices, groups)? else {
        return Ok(None);
    };
    let mut total = 0usize;
    // The count pass has no payload or index scratch.
    const COUNT_BLOCK: usize = 64 * 1024 / VERT;
    descriptors::<COUNT_BLOCK>(base, vertices, groups, |_, _, len| {
        total += len;
        if total > i32::MAX as usize {
            return Err(PyValueError::new_err(("shape", "too many memberships")));
        }
        Ok(())
    })?;
    Ok(Some(total))
}

fn layer(
    mesh: &Bound<'_, PyAny>,
    uid: u64,
    vertices: usize,
    groups: usize,
) -> PyResult<Option<Address>> {
    let Some(layout) = original_layout(mesh, uid)? else {
        return Ok(None);
    };
    if vertices > i32::MAX as usize || groups > i32::MAX as usize {
        return Err(ReadError::Identity.into());
    }
    // Keep the mesh alive. No more Python calls until the last row or error.
    let ptr = Address::new::<usize>(mesh.call_method0("as_pointer")?.extract()?)?;
    Ok(layout.deform_layer(ptr, uid, vertices)?)
}

// MDeformVert is { MDeformWeight *dw, int totweight, int flag }.
const VERT: usize = 16;

fn descriptors<const BLOCK: usize>(
    base: Address,
    vertices: usize,
    groups: usize,
    mut accept: impl FnMut(usize, Option<Address>, usize) -> PyResult<()>,
) -> PyResult<()> {
    let mut block = vec![0; vertices.min(BLOCK) * VERT];
    for start in (0..vertices).step_by(BLOCK) {
        let chunk = &mut block[..(vertices - start).min(BLOCK) * VERT];
        base.read(start * VERT, chunk)?;
        for (j, vertex) in chunk.as_chunks::<VERT>().0.iter().enumerate() {
            let len = int(vertex, 8);
            if len < 0 || len as usize > groups {
                return Err(PyValueError::new_err((
                    "membership",
                    "invalid deform row length",
                )));
            }
            let storage = (len > 0)
                .then(|| Address::field::<i32>(vertex, 0))
                .transpose()?;
            accept(start + j, storage, len as usize)?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn incomplete_layer_never_reuses_a_row() {
        let weight = [1u32, 0.25f32.to_bits()];
        // The second vertex is missing storage or has an invalid length.
        for len in [1, 3, u32::MAX as usize] {
            let table = [weight.as_ptr() as usize, 1, 0, len];
            let base = Address::new::<usize>(table.as_ptr() as usize).unwrap();
            // Validate descriptors before publishing any row of this block.
            let result = read_rows(base, 2, 2, |_, _| panic!("published a malformed block"));
            assert!(result.is_err());
        }
    }
}
