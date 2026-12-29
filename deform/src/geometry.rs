//! Compare original RNA arrays in bounded blocks. Never retain their addresses.
use crate::{Address, ReadError, release};
use pyo3::prelude::*;

/// Validated Exchange 1 columns from the reviewed original.
pub struct Geometry<'a> {
    /// Local vertex coordinates.
    pub positions: &'a [[f32; 3]],
    /// Ordered endpoint pairs.
    pub edges: &'a [[i32; 2]],
    /// Loop starts including the final corner count.
    pub face_offsets: &'a [i32],
    /// Vertex per corner.
    pub corners: &'a [i32],
    /// Loop triples in Blender tessellation order.
    pub triangles: &'a [[i32; 3]],
}

const WORD: usize = size_of::<i32>();
// Cap each Windows copy at 64 KiB, sharing scratch across all five arrays.
const BLOCK_WORDS: usize = 64 * 1024 / WORD;

fn compare<T: PartialEq + Copy>(
    rows: &Bound<'_, PyAny>,
    width: usize,
    expected: &[T],
    decode: fn([u8; WORD]) -> T,
    scratch: &mut [u8],
) -> PyResult<bool> {
    let count = rows.len()?;
    if count.checked_mul(width) != Some(expected.len()) {
        return Ok(false);
    }
    if count == 0 {
        return Ok(true);
    }
    // On the qualified builds these RNA collections expose contiguous
    // elements. Check both ends, taking the base last. No Python calls
    // between acquiring that address and finishing the copy.
    let address = |i| {
        rows.get_item(i)?
            .call_method0("as_pointer")?
            .extract::<usize>()
    };
    let last = address(count - 1)?;
    let base = address(0)?;
    if base.checked_add((expected.len() - width) * WORD) != Some(last) {
        return Err(ReadError::Geometry.into());
    }
    let source = Address::new::<i32>(base)?;
    let block = scratch.len();
    for (i, chunk) in expected.chunks(block / WORD).enumerate() {
        let dst = &mut scratch[..chunk.len() * WORD];
        source.read(i * block, dst)?;
        if !dst
            .as_chunks::<WORD>()
            .0
            .iter()
            .map(|&v| decode(v))
            .eq(chunk.iter().copied())
        {
            return Ok(false);
        }
    }
    Ok(true)
}

/// Check every geometry field while attached on Blender's main thread.
/// Only an unavailable layout or attribute permits the standard RNA path.
pub fn matches_geometry(
    mesh: &Bound<'_, PyAny>,
    uid: u64,
    g: Geometry<'_>,
) -> PyResult<Option<bool>> {
    let bpy = mesh.py().import("bpy")?;
    if release(&bpy.getattr("app")?)?.is_none() {
        return Ok(None);
    }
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
    let faces = mesh.getattr("polygons")?;
    let Some((&end, starts)) = g.face_offsets.split_last() else {
        return Ok(Some(false));
    };
    if mesh.getattr("vertices")?.len()? != g.positions.len()
        || mesh.getattr("edges")?.len()? != g.edges.len()
        || faces.len()? != starts.len()
        || mesh.getattr("loops")?.len()? != g.corners.len()
        || end as usize != g.corners.len()
    {
        return Ok(Some(false));
    }
    let attributes = mesh.getattr("attributes")?;
    let attribute = |name: &str, domain: &str, kind: &str, count: usize| -> PyResult<_> {
        if count == 0 {
            return Ok(None);
        }
        let attr = attributes.call_method1("get", (name,))?;
        if attr.is_none()
            || !attr.getattr("domain")?.eq(domain)?
            || !attr.getattr("data_type")?.eq(kind)?
        {
            return Ok(None);
        }
        let data = attr.getattr("data")?;
        Ok((data.len()? == count).then_some(data))
    };
    let Some(positions) = attribute("position", "POINT", "FLOAT_VECTOR", g.positions.len())? else {
        return Ok(None);
    };
    let edges = attribute(".edge_verts", "EDGE", "INT32_2D", g.edges.len())?;
    let corners = attribute(".corner_vert", "CORNER", "INT", g.corners.len())?;
    if (edges.is_none() && !g.edges.is_empty()) || (corners.is_none() && !g.corners.is_empty()) {
        return Ok(None);
    }
    let words = g
        .positions
        .as_flattened()
        .len()
        .max(g.edges.as_flattened().len())
        .max(g.corners.len())
        .max(g.triangles.as_flattened().len())
        .min(BLOCK_WORDS);
    let mut scratch = vec![0; words * WORD];
    if !compare(
        &positions,
        3,
        g.positions.as_flattened(),
        f32::from_ne_bytes,
        &mut scratch,
    )? || !compare(&faces, 1, starts, i32::from_ne_bytes, &mut scratch)?
    {
        return Ok(Some(false));
    }
    if let Some(rows) = edges
        && !compare(
            &rows,
            2,
            g.edges.as_flattened(),
            i32::from_ne_bytes,
            &mut scratch,
        )?
    {
        return Ok(Some(false));
    }
    if let Some(rows) = corners
        && !compare(&rows, 1, g.corners, i32::from_ne_bytes, &mut scratch)?
    {
        return Ok(Some(false));
    }
    // Every offset just matched. Only canonical triangular faces can
    // use the same implicit loop triples as the snapshot producer.
    if g.corners.len() == 3 * starts.len() && starts.iter().copied().eq((0..end).step_by(3)) {
        return Ok(Some(g.triangles.as_flattened().iter().copied().eq(0..end)));
    }
    mesh.call_method0("calc_loop_triangles")?;
    compare(
        &mesh.getattr("loop_triangles")?,
        3,
        g.triangles.as_flattened(),
        i32::from_ne_bytes,
        &mut scratch,
    )
    .map(Some)
}
