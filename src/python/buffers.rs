//! Owned exchange columns and bounded comparison of Python buffers.
use super::{COLUMN_BUFFER_WORDS, diagnostic};
use crate::{Bone, CONTRACT, Edit, Error, Group, Matrix, Snapshot, Weights};
use pyo3::buffer::{Element, PyBuffer};
use pyo3::exceptions::PyKeyError;
use pyo3::prelude::*;
use pyo3::types::{PyMemoryView, PySlice};

// Keep Python context in the exception chain, outside the display detail.
fn caused_by(py: Python<'_>, error: Error, cause: PyErr) -> PyErr {
    let failure = diagnostic(error);
    failure.set_cause(py, Some(cause));
    failure
}

fn copy_error(py: Python<'_>, name: &str, cause: PyErr) -> PyErr {
    caused_by(py, Error("copy", format!("cannot copy {name}")), cause)
}

fn field<'py>(data: &Bound<'py, PyAny>, key: &str) -> PyResult<Bound<'py, PyAny>> {
    // Lazy columns can fail during the RNA read. Preserve the actual error.
    data.get_item(key).map_err(|err| {
        if err.is_instance_of::<PyKeyError>(data.py()) {
            caused_by(data.py(), Error("field", format!("missing {key}")), err)
        } else {
            err
        }
    })
}

fn buffer<T: Element>(
    data: &Bound<'_, PyAny>,
    key: &str,
    format: u8,
    width: usize,
) -> PyResult<PyBuffer<T>> {
    checked_buffer(&field(data, key)?, key, format, width)
}

fn checked_buffer<T: Element>(
    value: &Bound<'_, PyAny>,
    key: &str,
    format: u8,
    width: usize,
) -> PyResult<PyBuffer<T>> {
    let b = PyBuffer::<T>::get(value).map_err(|e| {
        caused_by(
            value.py(),
            Error(
                "dtype",
                format!("{key} needs aligned native {} elements", format as char),
            ),
            e,
        )
    })?;
    if b.format().to_bytes() != [format] {
        return Err(diagnostic(Error(
            "dtype",
            format!("{key} needs native format {}", format as char),
        )));
    }
    if !b.is_c_contiguous() || b.suboffsets().is_some() {
        return Err(diagnostic(Error(
            "layout",
            format!("{key} needs direct C-contiguous storage"),
        )));
    }
    let valid = match b.shape() {
        [n] if width == 1 => *n == b.item_count(),
        [n, w] if width > 1 => *w == width && n.checked_mul(width) == Some(b.item_count()),
        _ => false,
    };
    if !valid || b.shape()[0] > i32::MAX as usize {
        return Err(diagnostic(Error(
            "shape",
            format!(
                "{key} has shape {:?}, expected i32 row count with width {width}",
                b.shape()
            ),
        )));
    }
    Ok(b)
}

fn table<T: Element + Default, const N: usize>(
    data: &Bound<'_, PyAny>,
    key: &str,
    format: u8,
) -> PyResult<Vec<[T; N]>> {
    let b = buffer::<T>(data, key, format, N)?;
    let mut out = vec![[T::default(); N]; b.shape()[0]];
    b.copy_to_slice(data.py(), out.as_flattened_mut())
        .map_err(|e| copy_error(data.py(), key, e))?;
    Ok(out)
}

fn column<T: Element>(data: &Bound<'_, PyAny>, key: &str, format: u8) -> PyResult<Vec<T>> {
    buffer::<T>(data, key, format, 1)?
        .to_vec(data.py())
        .map_err(|e| copy_error(data.py(), key, e))
}

type BoneRow = (String, Option<usize>, bool, Matrix, f64);
type GroupRow = (String, Option<usize>, bool);

/// Copy under the GIL, releasing every buffer export before returning.
/// Call [`Snapshot::validate`] before consuming any indices.
pub fn copy(data: &Bound<'_, PyAny>) -> PyResult<Snapshot> {
    let mut s = metadata(data, false)?;
    s.positions = table(data, "positions", b'f')?;
    s.edges = table(data, "edges", b'i')?;
    s.face_offsets = column(data, "face_offsets", b'i')?;
    s.corners = column(data, "corners", b'i')?;
    s.triangles = table(data, "triangles", b'i')?;
    s.weights = copy_weights(data)?;
    Ok(s)
}

fn copy_weights(data: &Bound<'_, PyAny>) -> PyResult<Weights> {
    Ok(Weights {
        offsets: column(data, "offsets", b'i')?,
        groups: column(data, "members", b'i')?,
        values: column(data, "weights", b'f')?,
    })
}

// Numeric columns are filled by copy or compared one at a time during verification.
fn metadata(data: &Bound<'_, PyAny>, bulk_rest: bool) -> PyResult<Snapshot> {
    macro_rules! read {
        ($name:literal,$t:ty) => {
            field(data, $name)?.extract::<$t>().map_err(|e| {
                caused_by(
                    data.py(),
                    Error("field", concat!("invalid ", $name).into()),
                    e,
                )
            })?
        };
    }
    if read!("contract", u32) != CONTRACT {
        return Err(diagnostic(Error(
            "contract",
            format!("expected exchange version {CONTRACT}"),
        )));
    }
    Ok(Snapshot {
        ids: read!("ids", [u64; 5]),
        binding: read!("binding", String),
        evaluated: read!("evaluated", bool),
        metres_per_unit: read!("metres_per_unit", f64),
        mesh_world: read!("mesh_world", Matrix),
        rig_world: read!("rig_world", Matrix),
        bones: if bulk_rest {
            let headers = read!("bone_headers", Vec<(String, Option<usize>, bool, f64)>);
            let matrices = table::<f32, 16>(data, "bone_rest", b'f')?;
            if headers.len() != matrices.len() {
                return Err(diagnostic(Error(
                    "capture",
                    "rest bone count changed".into(),
                )));
            }
            headers
                .into_iter()
                .zip(matrices)
                .map(|((name, parent, deform, length), m)| Bone {
                    name,
                    parent,
                    deform,
                    length,
                    // Blender's bulk RNA property is column-major. Widen each
                    // component exactly before comparing the Exchange 1 rows.
                    rest: std::array::from_fn(|r| std::array::from_fn(|c| f64::from(m[c * 4 + r]))),
                })
                .collect()
        } else {
            read!("bones", Vec<BoneRow>)
                .into_iter()
                .map(|(name, parent, deform, rest, length)| Bone {
                    name,
                    parent,
                    deform,
                    rest,
                    length,
                })
                .collect()
        },
        groups: read!("groups", Vec<GroupRow>)
            .into_iter()
            .map(|(name, bone, locked)| Group { name, bone, locked })
            .collect(),
        positions: vec![],
        edges: vec![],
        face_offsets: vec![],
        corners: vec![],
        triangles: vec![],
        weights: Weights {
            offsets: vec![],
            groups: vec![],
            values: vec![],
        },
    })
}

fn same<T: Element + PartialEq + Default>(
    data: &Bound<'_, PyAny>,
    name: &str,
    format: u8,
    width: usize,
    expected: &[T],
) -> PyResult<bool> {
    let py = data.py();
    let view = PyMemoryView::from(&field(data, name)?)
        .map_err(|e| caused_by(py, Error("dtype", format!("{name} needs a buffer")), e))?;
    let b = checked_buffer::<T>(&view, name, format, width)?;
    if b.item_count() != expected.len() {
        return Ok(false);
    }
    // Slice only on row boundaries. The view pins the validated export,
    // and safe PyO3 copies keep mutable Python storage out of Rust slices.
    let rows = COLUMN_BUFFER_WORDS / width;
    if b.shape()[0] <= rows {
        return Ok(b.to_vec(py).map_err(|e| copy_error(py, name, e))? == expected);
    }
    let mut scratch = vec![T::default(); rows * width];
    for (i, chunk) in expected.chunks(rows * width).enumerate() {
        let start = (i * rows) as isize;
        let part = view.get_item(PySlice::new(py, start, start + rows as isize, 1))?;
        let values = &mut scratch[..chunk.len()];
        PyBuffer::<T>::get(&part)?
            .copy_to_slice(py, values)
            .map_err(|e| copy_error(py, name, e))?;
        if values != chunk {
            return Ok(false);
        }
    }
    Ok(true)
}

// A complete match inherits the validation of the owned snapshot and plan.
// On differences use the full validator for the original field diagnostics.
// No live buffer escapes this call or crosses a GIL release.
pub(super) fn matches_snapshot(
    data: &Bound<'_, PyAny>,
    s: &Snapshot,
    groups: &[Group],
    result: Option<&Edit>,
) -> PyResult<bool> {
    if !matches_structure(data, s, groups)? {
        return Ok(false);
    }
    if let Some(edit) = result {
        return Ok(edit.rows(true).check(&copy_weights(data)?).is_ok());
    }
    Ok(same(data, "offsets", b'i', 1, &s.weights.offsets)?
        && same(data, "members", b'i', 1, &s.weights.groups)?
        && same(data, "weights", b'f', 1, &s.weights.values)?)
}

pub(super) fn matches_structure(
    data: &Bound<'_, PyAny>,
    s: &Snapshot,
    groups: &[Group],
) -> PyResult<bool> {
    matches_columns(data, s, groups, false)
}

fn matches_columns(
    data: &Bound<'_, PyAny>,
    s: &Snapshot,
    groups: &[Group],
    live: bool,
) -> PyResult<bool> {
    let m = metadata(data, false)?;
    if s.metadata_difference(&m, groups).is_some()
        || !same(data, "positions", b'f', 3, s.positions.as_flattened())?
        || !same(data, "edges", b'i', 2, s.edges.as_flattened())?
        || !same(data, "corners", b'i', 1, &s.corners)?
        || !same(data, "face_offsets", b'i', 1, &s.face_offsets)?
    {
        return Ok(false);
    }
    // The adapter derives these triples from the live face spans. All
    // offsets and corners just matched. Owned inputs still supply triples.
    if live
        && !data.contains("triangles")?
        && s.face_offsets.windows(2).all(|span| span[1] - span[0] == 3)
    {
        return Ok(s
            .triangles
            .as_flattened()
            .iter()
            .copied()
            .eq(0..s.corners.len() as i32));
    }
    same(data, "triangles", b'i', 3, s.triangles.as_flattened())
}

pub(super) fn matches_live_structure(
    data: &Bound<'_, PyAny>,
    s: &Snapshot,
    groups: &[Group],
) -> PyResult<bool> {
    super::rows::main_thread(data.py())?;
    if field(data, "ids")?.extract::<[u64; 5]>()? != s.ids {
        return Ok(false);
    }
    #[cfg(all(windows, target_arch = "x86_64"))]
    if let Some(matches) = native_geometry(data, s)? {
        return Ok(matches
            && s.metadata_difference(&metadata(data, true)?, groups)
                .is_none());
    }
    matches_columns(data, s, groups, true)
}

#[cfg(all(windows, target_arch = "x86_64"))]
fn native_geometry(data: &Bound<'_, PyAny>, s: &Snapshot) -> PyResult<Option<bool>> {
    use baton_deform::{Geometry, matches_geometry};
    let geometry = Geometry {
        positions: &s.positions,
        edges: &s.edges,
        face_offsets: &s.face_offsets,
        corners: &s.corners,
        triangles: &s.triangles,
    };
    matches_geometry(&data.getattr("mesh")?, s.ids[2], geometry)
}

pub(super) fn validated_copy(data: &Bound<'_, PyAny>) -> PyResult<Snapshot> {
    let snapshot = copy(data)?;
    snapshot.validate().map_err(diagnostic)?;
    Ok(snapshot)
}
