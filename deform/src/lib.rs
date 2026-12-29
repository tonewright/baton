//! Read original Blender deform rows synchronously on supported Windows builds.
#![cfg(all(windows, target_arch = "x86_64"))]
#![deny(unsafe_op_in_unsafe_fn)]

use pyo3::exceptions::PyValueError;
use pyo3::prelude::*;
use pyo3::types::PyBytes;

// Offsets from the SDNA of factory files written by these two releases.
// Both use CustomData.typemap[CD_MDEFORMVERT] to select the vertex layer.
struct Layout {
    session_uid: usize,
    verts_num: usize,
    vert_data: usize,
    layer_size: usize,
    layer_data: usize,
}

fn layout(version: (u32, u32, u32), hash: &[u8], date: &[u8], time: &[u8]) -> Option<Layout> {
    match (version, hash, date, time) {
        ((4, 5, 9), b"8bf95cbd38d1", b"2026-04-21", b"01:33:45") => Some(Layout {
            session_uid: 132,
            verts_num: 256,
            vert_data: 304,
            layer_size: 120,
            layer_data: 104,
        }),
        ((5, 1, 2), b"ec6e62d40fa9", b"2026-05-19", b"01:37:34") => Some(Layout {
            session_uid: 324,
            verts_num: 432,
            vert_data: 480,
            layer_size: 112,
            layer_data: 96,
        }),
        _ => None,
    }
}

// All addresses come from this Blender instance. Keep them as integers and
// ask Windows to copy into owned bytes. Never dereference a Blender pointer
// or construct a Rust slice over live, potentially shared CustomData.
fn copy(address: usize, dst: &mut [u8]) -> PyResult<()> {
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetCurrentProcess() -> isize;
        fn ReadProcessMemory(
            process: isize,
            address: usize,
            out: *mut u8,
            size: usize,
            copied: *mut usize,
        ) -> i32;
    }
    let mut copied = 0;
    // SAFETY: the two output pointers are writable for their complete
    // lengths and live through the synchronous call. The OS checks the
    // source range. A partial copy is never handed to the validator.
    let ok = unsafe {
        ReadProcessMemory(
            GetCurrentProcess(),
            address,
            dst.as_mut_ptr(),
            dst.len(),
            &mut copied,
        )
    };
    if ok == 0 || copied != dst.len() {
        return Err(invalid());
    }
    Ok(())
}

fn invalid() -> PyErr {
    PyValueError::new_err(("capture", "cannot verify the live Blender deform layer"))
}

fn int(data: &[u8], offset: usize) -> i32 {
    i32::from_ne_bytes(data[offset..offset + 4].try_into().unwrap())
}

fn address(data: &[u8], offset: usize) -> PyResult<usize> {
    let value = usize::from_ne_bytes(data[offset..offset + 8].try_into().unwrap());
    if value == 0 || !value.is_multiple_of(align_of::<i32>()) {
        return Err(invalid());
    }
    Ok(value)
}

fn deform_layer(mesh: usize, layout: Layout, uid: u64, vertices: usize) -> PyResult<Option<usize>> {
    const ID_NAME: usize = 40;
    const TYPE_MAP: usize = 8;
    const CD_MDEFORMVERT: i32 = 2;
    const TOTAL_LAYERS: usize = 220;
    const MAX_LAYERS: usize = 224;
    // End just after CustomData.maxlayer in the larger Mesh header.
    let mut header = [0; 480 + MAX_LAYERS + 4];
    copy(mesh, &mut header[..layout.vert_data + MAX_LAYERS + 4])?;
    if &header[ID_NAME..ID_NAME + 2] != b"ME"
        || int(&header, layout.session_uid) as u64 != uid
        || int(&header, layout.verts_num) as usize != vertices
    {
        return Err(invalid());
    }
    let custom = &header[layout.vert_data..];
    let index = int(custom, TYPE_MAP + CD_MDEFORMVERT as usize * 4);
    if index == -1 {
        // Confirm absence through RNA rather than trusting a missing layer.
        return Ok(None);
    }
    let total = int(custom, TOTAL_LAYERS);
    if index < 0 || index >= total || total > int(custom, MAX_LAYERS) {
        return Err(invalid());
    }
    let layer = address(custom, 0)?
        .checked_add(index as usize * layout.layer_size)
        .ok_or_else(invalid)?;
    let mut data = [0; 120];
    copy(layer, &mut data[..layout.layer_size])?;
    if int(&data, 0) != CD_MDEFORMVERT {
        return Err(invalid());
    }
    address(&data, layout.layer_data).map(Some)
}

/// Visit fresh sorted rows with the GIL held. The caller must be on Blender's
/// main thread and must not run Python or mutate the mesh in the visitor.
/// False means no rows were consumed and the caller must check through RNA.
pub fn visit(
    mesh: &Bound<'_, PyAny>,
    uid: u64,
    vertices: usize,
    groups: usize,
    check: impl FnMut(usize, &[(i32, f32)]) -> PyResult<()>,
) -> PyResult<bool> {
    let bpy = mesh.py().import("bpy")?;
    let app = bpy.getattr("app")?;
    let Some(layout) = layout(
        app.getattr("version")?.extract()?,
        app.getattr("build_hash")?.cast::<PyBytes>()?.as_bytes(),
        app.getattr("build_date")?.cast::<PyBytes>()?.as_bytes(),
        app.getattr("build_time")?.cast::<PyBytes>()?.as_bytes(),
    ) else {
        return Ok(false);
    };
    if app.getattr("build_type")?.cast::<PyBytes>()?.as_bytes() != b"Release"
        || !mesh.get_type().is(&bpy.getattr("types")?.getattr("Mesh")?)
        || mesh.getattr("is_evaluated")?.is_truthy()?
        || mesh.getattr("is_editmode")?.is_truthy()?
    {
        return Ok(false);
    }
    // Keep the mesh alive. No more Python calls until the last row or error.
    let ptr = mesh.call_method0("as_pointer")?.extract()?;
    let Some(base) = deform_layer(ptr, layout, uid, vertices)? else {
        return Ok(false);
    };
    read_rows(base, vertices, groups, check)?;
    Ok(true)
}

fn read_rows(
    base: usize,
    vertices: usize,
    groups: usize,
    mut check: impl FnMut(usize, &[(i32, f32)]) -> PyResult<()>,
) -> PyResult<()> {
    // MDeformVert is { MDeformWeight *dw, int totweight, int flag }.
    const VERT: usize = 16;
    const WEIGHT: usize = 8;
    const BLOCK: usize = 64 * 1024 / VERT;
    let mut block = vec![0; vertices.min(BLOCK) * VERT];
    let mut bytes = Vec::new();
    let mut row = Vec::new();
    for start in (0..vertices).step_by(BLOCK) {
        let chunk = &mut block[..(vertices - start).min(BLOCK) * VERT];
        copy(base.checked_add(start * VERT).ok_or_else(invalid)?, chunk)?;
        for (j, vertex) in chunk.as_chunks::<VERT>().0.iter().enumerate() {
            let len = int(vertex, 8) as usize;
            if len > groups {
                return Err(PyValueError::new_err((
                    "membership",
                    "invalid deform row length",
                )));
            }
            row.clear();
            if len > 0 {
                bytes.resize(len * WEIGHT, 0);
                copy(address(vertex, 0)?, &mut bytes)?;
                row.extend(
                    bytes
                        .as_chunks::<WEIGHT>()
                        .0
                        .iter()
                        .map(|w| (int(w, 0), f32::from_bits(int(w, 4) as u32))),
                );
                row.sort_unstable_by_key(|x| x.0);
            }
            check(start + j, &row)?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn another_build_at_the_same_commit_is_not_eligible() {
        assert!(layout((5, 1, 2), b"ec6e62d40fa9", b"2026-05-19", b"01:37:35").is_none());
        assert!(layout((4, 5, 9), b"unknown", b"2026-04-21", b"01:33:45").is_none());
    }

    #[test]
    fn incomplete_layer_cannot_authorize_a_second_read() {
        let weight = [1u32, 0.25f32.to_bits()];
        // A nonempty second vertex has no storage. Never reuse the first row.
        let table = [weight.as_ptr() as usize, 1, 0, 1];
        let mut seen = 0;
        let result = read_rows(table.as_ptr() as usize, 2, 2, |i, row| {
            assert_eq!(i, 0);
            assert_eq!(row, &[(1, 0.25)]);
            seen += 1;
            Ok(())
        });
        assert_eq!(seen, 1);
        assert!(result.is_err());
    }

    #[test]
    fn reject_invalid_headers_and_unreadable_storage() {
        let release = || layout((5, 1, 2), b"ec6e62d40fa9", b"2026-05-19", b"01:37:34").unwrap();
        let mut header = [0u8; 720];
        header[40..42].copy_from_slice(b"ME");
        header[324..328].copy_from_slice(&7i32.to_ne_bytes());
        header[432..436].copy_from_slice(&10i32.to_ne_bytes());
        let ptr = header.as_ptr() as usize;
        // A missing layer permits RNA fallback, an invalid index does not.
        header[496..500].copy_from_slice(&(-1i32).to_ne_bytes());
        assert!(matches!(deform_layer(ptr, release(), 7, 10), Ok(None)));
        assert!(deform_layer(ptr, release(), 8, 10).is_err());
        assert!(deform_layer(ptr, release(), 7, 11).is_err());
        header[496..500].copy_from_slice(&0i32.to_ne_bytes());
        assert!(deform_layer(ptr, release(), 7, 10).is_err());
        assert!(copy(0, &mut header).is_err());
    }
}
