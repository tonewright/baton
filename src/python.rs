//! PyO3 utilities for inclusion in the consumer's cdylib. No global module.
mod buffers;
mod rows;

use crate::edit::ExpectedRows;
use crate::{CONTRACT, Edit, Error, Snapshot};
pub use buffers::copy;
use buffers::{matches_snapshot, matches_structure, validated_copy};
use pyo3::IntoPyObjectExt;
use pyo3::exceptions::PyValueError;
use pyo3::prelude::*;
use pyo3::types::PyBytes;
use rows::{check_live, check_rows};
use std::sync::Arc;

/// Convert an exchange error to Python's `ValueError(code, detail)`.
pub fn diagnostic(Error(code, detail): Error) -> PyErr {
    PyValueError::new_err((code, detail))
}

type Batch = (usize, Option<f32>, Py<PyBytes>);
type PackedBatch = (usize, Py<PyAny>, Py<PyBytes>);

// Packed indices and weights each occupy one native-endian word.
const WORD_BYTES: usize = size_of::<i32>();
type PackedWord = [u8; WORD_BYTES];
// Bound scratch for snapshot comparisons and owned column packing.
const COLUMN_BUFFER_WORDS: usize = (64 * 1024) / WORD_BYTES;

fn bytes(
    py: Python<'_>,
    words: impl ExactSizeIterator<Item = PackedWord>,
) -> PyResult<Py<PyBytes>> {
    let data = PyBytes::new_with(py, words.len() * WORD_BYTES, |b| {
        for (chunk, word) in b.chunks_exact_mut(WORD_BYTES).zip(words) {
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
    module.add_function(wrap_pyfunction!(rows::_deform_columns, module)?)?;
    #[cfg(all(windows, target_arch = "x86_64"))]
    module.add_function(wrap_pyfunction!(rows::_capture_deform, module)?)?;
    module.add_class::<ReadGuard>()?;
    module.add_function(wrap_pyfunction!(read_guard, module)?)?;
    module.add_class::<CheckedEdit>()
}

/// A validated, owned source revision shared by checks and consumer plans.
/// A guard describes the reviewed input, never a promise about the live scene.
#[pyclass(frozen)]
pub struct ReadGuard(Arc<Snapshot>);

impl ReadGuard {
    /// Share the immutable original without copying its geometry or weights.
    /// Recheck the guard in Blender at each staging and transaction boundary.
    pub fn snapshot(&self) -> Arc<Snapshot> {
        Arc::clone(&self.0)
    }
}

#[pyfunction]
fn read_guard(data: &Bound<'_, PyAny>) -> PyResult<ReadGuard> {
    let s = validated_copy(data)?;
    if s.evaluated {
        return Err(diagnostic(Error(
            "evaluated",
            "guard the original source".into(),
        )));
    }
    Ok(ReadGuard(Arc::new(s)))
}

#[pymethods]
impl ReadGuard {
    fn _check_live(&self, mesh: &Bound<'_, PyAny>) -> PyResult<&'static str> {
        check_live(
            mesh,
            &self.0,
            ExpectedRows::original(&self.0.weights),
            self.0.groups.len(),
        )
    }

    fn _matches_structure(&self, data: &Bound<'_, PyAny>) -> PyResult<bool> {
        matches_structure(data, &self.0, &self.0.groups)
    }

    #[cfg(all(windows, target_arch = "x86_64"))]
    fn _matches_live_structure(&self, data: &Bound<'_, PyAny>) -> PyResult<bool> {
        buffers::matches_live_structure(data, &self.0, &self.0.groups)
    }

    fn _check_rows(
        &self,
        vertices: &Bound<'_, PyAny>,
        layer: &Bound<'_, PyAny>,
        empty: bool,
    ) -> PyResult<()> {
        check_rows(
            vertices,
            layer,
            empty,
            ExpectedRows::original(&self.0.weights),
            self.0.groups.len(),
        )
    }

    fn check(&self, data: &Bound<'_, PyAny>) -> PyResult<()> {
        if !matches_snapshot(data, &self.0, &self.0.groups, None)? {
            validated_copy(data)?;
            return Err(diagnostic(Error(
                "stale",
                "source changed, repeat review".into(),
            )));
        }
        Ok(())
    }
}

type Progress<'py> = (
    Vec<(usize, Bound<'py, PyBytes>)>,
    usize,
    Bound<'py, PyBytes>,
    Bound<'py, PyBytes>,
);

impl CheckedEdit {
    fn expected(&self, after: bool, progress: Option<Progress<'_>>) -> PyResult<ExpectedRows<'_>> {
        if let Some((runs, group, base, middle)) = progress {
            // During recovery "after" identifies the state at entry (undo).
            self.progress(after, runs, group, base.as_bytes(), middle.as_bytes())
        } else {
            Ok(self.0.rows(after))
        }
    }

    fn progress(
        &self,
        undo: bool,
        runs: Vec<(usize, Bound<'_, PyBytes>)>,
        group: usize,
        base: &[u8],
        middle: &[u8],
    ) -> PyResult<ExpectedRows<'_>> {
        if runs
            .iter()
            .map(|(_, ids)| ids.as_bytes())
            .chain([base, middle])
            .any(|ids| ids.len() % WORD_BYTES != 0)
        {
            return Err(diagnostic(Error(
                "shape",
                "expected packed i32 vertices".into(),
            )));
        }
        // Consume immutable bytes while attached. No expanded per-vertex journal.
        fn vertices(group: usize, ids: &[u8]) -> impl Iterator<Item = (usize, i32)> + '_ {
            ids.as_chunks::<WORD_BYTES>()
                .0
                .iter()
                .map(move |&word| (group, i32::from_ne_bytes(word)))
        }
        let written = runs
            .iter()
            .flat_map(|(group, ids)| vertices(*group, ids.as_bytes()));
        self.0
            .progress_rows(
                undo,
                written,
                vertices(group, base),
                vertices(group, middle),
            )
            .map_err(diagnostic)
    }
}

#[pymethods]
impl CheckedEdit {
    fn _matches_structure(
        &self,
        data: &Bound<'_, PyAny>,
        appended: Option<usize>,
    ) -> PyResult<bool> {
        let appended = appended.unwrap_or(self.0.additions().len());
        let Ok(groups) = self.0.groups_at(appended) else {
            return Ok(false);
        };
        matches_structure(data, self.0.snapshot(), groups)
    }

    #[cfg(all(windows, target_arch = "x86_64"))]
    fn _matches_live_structure(
        &self,
        data: &Bound<'_, PyAny>,
        appended: Option<usize>,
    ) -> PyResult<bool> {
        let appended = appended.unwrap_or(self.0.additions().len());
        let Ok(groups) = self.0.groups_at(appended) else {
            return Ok(false);
        };
        buffers::matches_live_structure(data, self.0.snapshot(), groups)
    }

    fn _check_live(
        &self,
        mesh: &Bound<'_, PyAny>,
        group_count: usize,
        after: bool,
        progress: Option<Progress<'_>>,
    ) -> PyResult<&'static str> {
        check_live(
            mesh,
            self.0.snapshot(),
            self.expected(after, progress)?,
            group_count,
        )
    }

    fn _check_rows(
        &self,
        vertices: &Bound<'_, PyAny>,
        layer: &Bound<'_, PyAny>,
        empty: bool,
        group_count: usize,
        after: bool,
        progress: Option<Progress<'_>>,
    ) -> PyResult<()> {
        check_rows(
            vertices,
            layer,
            empty,
            self.expected(after, progress)?,
            group_count,
        )
    }

    fn check_progress(
        &self,
        data: &Bound<'_, PyAny>,
        undo: bool,
        runs: Vec<(usize, Bound<'_, PyBytes>)>,
    ) -> PyResult<()> {
        self._check_partial(data, undo, runs, 0, &[], &[])
    }

    fn _check_partial(
        &self,
        data: &Bound<'_, PyAny>,
        undo: bool,
        runs: Vec<(usize, Bound<'_, PyBytes>)>,
        group: usize,
        base: &[u8],
        middle: &[u8],
    ) -> PyResult<()> {
        let current = validated_copy(data)?;
        self.0
            .check_structure(&current, self.0.additions().len())
            .map_err(diagnostic)?;
        self.progress(undo, runs, group, base, middle)?
            .check(&current.weights)
            .map_err(diagnostic)
    }

    fn additions(&self) -> Vec<String> {
        self.0.additions().iter().map(|g| g.name.clone()).collect()
    }

    fn check_prefix(&self, data: &Bound<'_, PyAny>, appended: usize) -> PyResult<()> {
        self.0
            .check_prefix(&validated_copy(data)?, appended)
            .map_err(diagnostic)
    }

    fn check_target(&self, data: &Bound<'_, PyAny>) -> PyResult<()> {
        self.0
            .check_target(&validated_copy(data)?)
            .map_err(diagnostic)
    }

    fn check(&self, data: &Bound<'_, PyAny>, after: bool) -> PyResult<()> {
        let s = self.0.snapshot();
        let groups = if after {
            &s.groups
        } else {
            self.0.groups_at(0).map_err(diagnostic)?
        };
        if matches_snapshot(data, s, groups, after.then_some(&self.0))? {
            return Ok(());
        }
        let current = copy(data)?;
        data.py()
            .detach(move || {
                current.validate()?;
                self.0.check(&current, after)?;
                Err(Error(
                    "stale",
                    "snapshot changed during verification".into(),
                ))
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
