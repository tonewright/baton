//! PyO3 utilities for inclusion in the consumer's cdylib. No global module.
use crate::{Bone, CONTRACT, Edit, Error, Group, Matrix, Snapshot, Weights};
use pyo3::IntoPyObjectExt;
use pyo3::buffer::{Element, PyBuffer};
use pyo3::exceptions::PyValueError;
use pyo3::prelude::*;
use pyo3::types::PyBytes;

/// Convert an exchange error to Python's `ValueError(code, detail)`.
pub fn diagnostic(Error(code, detail): Error) -> PyErr {
    PyValueError::new_err((code, detail))
}

fn field<'py>(data: &Bound<'py, PyAny>, key: &str) -> PyResult<Bound<'py, PyAny>> {
    data.get_item(key)
        .map_err(|_| diagnostic(Error("field", format!("missing {key}"))))
}

fn buffer<T: Element>(
    data: &Bound<'_, PyAny>,
    key: &str,
    format: u8,
    width: usize,
) -> PyResult<PyBuffer<T>> {
    let b = PyBuffer::<T>::get(&field(data, key)?).map_err(|e| {
        diagnostic(Error(
            "dtype",
            format!(
                "{key} needs aligned native {} elements ({e})",
                format as char
            ),
        ))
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
        .map_err(|e| diagnostic(Error("copy", format!("{key}: {e}"))))?;
    Ok(out)
}

fn column<T: Element>(data: &Bound<'_, PyAny>, key: &str, format: u8) -> PyResult<Vec<T>> {
    buffer::<T>(data, key, format, 1)?
        .to_vec(data.py())
        .map_err(|e| diagnostic(Error("copy", format!("{key}: {e}"))))
}

type BoneRow = (String, Option<usize>, bool, Matrix, f64);
type GroupRow = (String, Option<usize>, bool);

/// Copy under the GIL, releasing every buffer export before returning.
/// Call [`Snapshot::validate`] before consuming any indices.
pub fn copy(data: &Bound<'_, PyAny>) -> PyResult<Snapshot> {
    macro_rules! read {
        ($name:literal,$t:ty) => {
            field(data, $name)?
                .extract::<$t>()
                .map_err(|e| diagnostic(Error("field", format!("invalid {}: {e}", $name))))?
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
        bones: read!("bones", Vec<BoneRow>)
            .into_iter()
            .map(|(name, parent, deform, rest, length)| Bone {
                name,
                parent,
                deform,
                rest,
                length,
            })
            .collect(),
        groups: read!("groups", Vec<GroupRow>)
            .into_iter()
            .map(|(name, bone, locked)| Group { name, bone, locked })
            .collect(),
        positions: table(data, "positions", b'f')?,
        edges: table(data, "edges", b'i')?,
        face_offsets: column(data, "face_offsets", b'i')?,
        corners: column(data, "corners", b'i')?,
        triangles: table(data, "triangles", b'i')?,
        weights: Weights {
            offsets: column(data, "offsets", b'i')?,
            groups: column(data, "members", b'i')?,
            values: column(data, "weights", b'f')?,
        },
    })
}

type Batch = (usize, Option<f32>, Py<PyBytes>);
type PackedBatch = (usize, Py<PyAny>, Py<PyBytes>);

fn bytes(py: Python<'_>, words: impl ExactSizeIterator<Item = [u8; 4]>) -> PyResult<Py<PyBytes>> {
    let data = PyBytes::new_with(py, words.len() * 4, |b| {
        for (chunk, word) in b.chunks_exact_mut(4).zip(words) {
            chunk.copy_from_slice(&word);
        }
        Ok(())
    })?;
    Ok(data.unbind())
}

enum Values {
    Equal(Option<f32>),
    Singles(Vec<f32>),
}

// Keep repeated values batched. All single-vertex replacements within one
// group can share a pair of contiguous columns without rounding weights.
fn pack(edit: &Edit, undo: bool) -> Vec<(usize, Values, Vec<i32>)> {
    let mut runs: Vec<(usize, Values, Vec<i32>)> = Vec::new();
    let mut singles = None;
    edit.visit_batches(undo, |g, value, vertices| {
        if let (Some(w), [v]) = (value, vertices) {
            if let Some((group, Values::Singles(values), ids)) =
                singles.and_then(|i: usize| runs.get_mut(i))
                && *group == g
            {
                values.push(w);
                ids.push(*v);
            } else {
                singles = Some(runs.len());
                runs.push((g, Values::Singles(vec![w]), vec![*v]));
            }
        } else {
            runs.push((g, Values::Equal(value), vertices.to_vec()));
        }
    });
    runs
}

/// Register on the product module so the adapter can check the local type.
#[pyclass(frozen, weakref)]
pub struct CheckedEdit(
    /// Owned plan returned to the adapter by the consumer's operation.
    pub Edit,
);

/// Expose the private edit type and exchange version on this consumer's module.
pub fn register(module: &Bound<'_, PyModule>) -> PyResult<()> {
    module.add("EXCHANGE", CONTRACT)?;
    module.add("GROUP_PLANS", 1)?;
    module.add("COORDINATED_EDITS", 1)?;
    module.add_class::<ReadGuard>()?;
    module.add_function(wrap_pyfunction!(read_guard, module)?)?;
    module.add_class::<CheckedEdit>()
}

#[pyclass(frozen)]
struct ReadGuard(Snapshot);

#[pyfunction]
fn read_guard(data: &Bound<'_, PyAny>) -> PyResult<ReadGuard> {
    let s = copy(data)?;
    s.validate().map_err(diagnostic)?;
    if s.evaluated {
        return Err(diagnostic(Error(
            "evaluated",
            "guard the original source".into(),
        )));
    }
    Ok(ReadGuard(s))
}

#[pymethods]
impl ReadGuard {
    fn check(&self, data: &Bound<'_, PyAny>) -> PyResult<()> {
        let current = copy(data)?;
        current.validate().map_err(diagnostic)?;
        if self.0 != current {
            return Err(diagnostic(Error(
                "stale",
                "source changed, repeat review".into(),
            )));
        }
        Ok(())
    }
}

#[pymethods]
impl CheckedEdit {
    fn check_progress(
        &self,
        data: &Bound<'_, PyAny>,
        undo: bool,
        runs: Vec<(usize, Bound<'_, PyBytes>)>,
    ) -> PyResult<()> {
        let current = copy(data)?;
        if runs.iter().any(|(_, ids)| ids.as_bytes().len() % 4 != 0) {
            return Err(diagnostic(Error(
                "shape",
                "expected packed i32 vertices".into(),
            )));
        }
        // Consume immutable bytes while attached. No expanded per-vertex journal.
        let written = runs.iter().flat_map(|(group, ids)| {
            ids.as_bytes()
                .as_chunks::<4>()
                .0
                .iter()
                .map(move |&word| (*group, i32::from_ne_bytes(word)))
        });
        current
            .validate()
            .and_then(|_| self.0.check_progress_iter(&current, undo, written))
            .map_err(diagnostic)
    }

    fn additions(&self) -> Vec<String> {
        self.0.additions().iter().map(|g| g.name.clone()).collect()
    }

    fn check_prefix(&self, data: &Bound<'_, PyAny>, appended: usize) -> PyResult<()> {
        let current = copy(data)?;
        current
            .validate()
            .and_then(|_| self.0.check_prefix(&current, appended))
            .map_err(diagnostic)
    }

    fn check_target(&self, data: &Bound<'_, PyAny>) -> PyResult<()> {
        let current = copy(data)?;
        current
            .validate()
            .and_then(|_| self.0.check_target(&current))
            .map_err(diagnostic)
    }

    fn check(&self, data: &Bound<'_, PyAny>, after: bool) -> PyResult<()> {
        let current = copy(data)?;
        data.py()
            .detach(move || {
                current.validate()?;
                self.0.check(&current, after)
            })
            .map_err(diagnostic)
    }

    fn batches(&self, py: Python<'_>, undo: bool) -> PyResult<Vec<Batch>> {
        let runs: Vec<_> = py.detach(|| self.0.batches(undo).collect());
        runs.into_iter()
            .map(|(g, w, vertices)| {
                Ok((g, w, bytes(py, vertices.into_iter().map(i32::to_ne_bytes))?))
            })
            .collect()
    }

    fn packed(&self, py: Python<'_>, undo: bool) -> PyResult<Vec<PackedBatch>> {
        let runs = py.detach(|| pack(&self.0, undo));
        runs.into_iter()
            .map(|(g, values, vertices)| {
                let weights = match values {
                    Values::Equal(value) => value.into_py_any(py)?,
                    Values::Singles(weights) => {
                        bytes(py, weights.into_iter().map(f32::to_ne_bytes))?.into_any()
                    }
                };
                Ok((
                    g,
                    weights,
                    bytes(py, vertices.into_iter().map(i32::to_ne_bytes))?,
                ))
            })
            .collect()
    }
}
