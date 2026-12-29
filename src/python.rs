//! PyO3 utilities for inclusion in the consumer's cdylib. No global module.
use crate::edit::ExpectedRows;
use crate::{Bone, CONTRACT, Edit, Error, Group, Matrix, Snapshot, Weights};
use pyo3::IntoPyObjectExt;
use pyo3::buffer::{Element, PyBuffer};
use pyo3::exceptions::PyValueError;
use pyo3::prelude::*;
use pyo3::types::{PyBytes, PyMemoryView, PySlice, PyTuple};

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
    checked_buffer(&field(data, key)?, key, format, width)
}

fn checked_buffer<T: Element>(
    value: &Bound<'_, PyAny>,
    key: &str,
    format: u8,
    width: usize,
) -> PyResult<PyBuffer<T>> {
    let b = PyBuffer::<T>::get(value).map_err(|e| {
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
    let mut s = metadata(data)?;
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
fn metadata(data: &Bound<'_, PyAny>) -> PyResult<Snapshot> {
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
        .map_err(|e| diagnostic(Error("dtype", format!("{name}: {e}"))))?;
    let b = checked_buffer::<T>(&view, name, format, width)?;
    if b.item_count() != expected.len() {
        return Ok(false);
    }
    // Slice only on row boundaries. The view pins the validated export,
    // and safe PyO3 copies keep mutable Python storage out of Rust slices.
    let rows = COLUMN_BUFFER_WORDS / width;
    if b.shape()[0] <= rows {
        return Ok(b
            .to_vec(py)
            .map_err(|e| diagnostic(Error("copy", format!("{name}: {e}"))))?
            == expected);
    }
    let mut scratch = vec![T::default(); rows * width];
    for (i, chunk) in expected.chunks(rows * width).enumerate() {
        let start = (i * rows) as isize;
        let part = view.get_item(PySlice::new(py, start, start + rows as isize, 1))?;
        let values = &mut scratch[..chunk.len()];
        PyBuffer::<T>::get(&part)?
            .copy_to_slice(py, values)
            .map_err(|e| diagnostic(Error("copy", format!("{name}: {e}"))))?;
        if values != chunk {
            return Ok(false);
        }
    }
    Ok(true)
}

// A complete match inherits the validation of the owned snapshot and plan.
// On differences use the full validator for the original field diagnostics.
// No live buffer escapes this call or crosses a GIL release.
fn matches_snapshot(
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

fn matches_structure(data: &Bound<'_, PyAny>, s: &Snapshot, groups: &[Group]) -> PyResult<bool> {
    let m = metadata(data)?;
    if m.ids != s.ids
        || m.binding != s.binding
        || m.evaluated != s.evaluated
        || m.metres_per_unit != s.metres_per_unit
        || m.mesh_world != s.mesh_world
        || m.rig_world != s.rig_world
        || m.bones != s.bones
        || m.groups != groups
        || !same(data, "positions", b'f', 3, s.positions.as_flattened())?
        || !same(data, "edges", b'i', 2, s.edges.as_flattened())?
        || !same(data, "face_offsets", b'i', 1, &s.face_offsets)?
        || !same(data, "corners", b'i', 1, &s.corners)?
        || !same(data, "triangles", b'i', 3, s.triangles.as_flattened())?
    {
        return Ok(false);
    }
    Ok(true)
}

type Batch = (usize, Option<f32>, Py<PyBytes>);
type PackedBatch = (usize, Py<PyAny>, Py<PyBytes>);

// Packed indices and weights each occupy one native-endian word.
const WORD_BYTES: usize = size_of::<i32>();
type PackedWord = [u8; WORD_BYTES];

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
    module.add_function(wrap_pyfunction!(_deform_columns, module)?)?;
    module.add_class::<ReadGuard>()?;
    module.add_function(wrap_pyfunction!(read_guard, module)?)?;
    module.add_class::<CheckedEdit>()
}

#[pyclass(frozen)]
struct ReadGuard(Snapshot);

fn validated_copy(data: &Bound<'_, PyAny>) -> PyResult<Snapshot> {
    let snapshot = copy(data)?;
    snapshot.validate().map_err(diagnostic)?;
    Ok(snapshot)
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
    Ok(ReadGuard(s))
}

#[pymethods]
impl ReadGuard {
    #[cfg(all(windows, target_arch = "x86_64"))]
    fn _check_mesh(&self, mesh: &Bound<'_, PyAny>) -> PyResult<bool> {
        check_mesh(
            mesh,
            self.0.ids[2],
            ExpectedRows::original(&self.0.weights),
            self.0.groups.len(),
        )
    }

    fn _matches_structure(&self, data: &Bound<'_, PyAny>) -> PyResult<bool> {
        matches_structure(data, &self.0, &self.0.groups)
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
        let (s, original) = self.0.original();
        let appended = appended.unwrap_or(self.0.additions().len());
        if appended > self.0.additions().len() {
            return Ok(false);
        }
        matches_structure(data, s, &s.groups[..original + appended])
    }

    #[cfg(all(windows, target_arch = "x86_64"))]
    fn _check_mesh(
        &self,
        mesh: &Bound<'_, PyAny>,
        group_count: usize,
        after: bool,
        progress: Option<Progress<'_>>,
    ) -> PyResult<bool> {
        check_mesh(
            mesh,
            self.0.original().0.ids[2],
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
        let (s, original) = self.0.original();
        let groups = if after {
            &s.groups[..]
        } else {
            &s.groups[..original]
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

// Both readers stage up to 64 KiB per column before copying to array.array.
const COLUMN_BUFFER_WORDS: usize = (64 * 1024) / WORD_BYTES;

#[derive(Default)]
struct Column(Vec<PackedWord>);

impl Column {
    fn push(&mut self, out: &Bound<'_, PyAny>, word: PackedWord) -> PyResult<()> {
        self.0.push(word);
        if self.0.len() == COLUMN_BUFFER_WORDS {
            self.flush(out)?;
        }
        Ok(())
    }

    fn flush(&mut self, out: &Bound<'_, PyAny>) -> PyResult<()> {
        if !self.0.is_empty() {
            out.call_method1("frombytes", (self.0.as_flattened(),))?;
            self.0.clear();
        }
        Ok(())
    }
}

// Traverse Blender's live rows while attached. Snapshot validation still
// checks all indices, duplicates and weights after the owned copy.
#[pyfunction]
fn _deform_columns(
    py: Python<'_>,
    vertices: &Bound<'_, PyAny>,
    layer: &Bound<'_, PyAny>,
    offsets: &Bound<'_, PyAny>,
    groups: &Bound<'_, PyAny>,
    weights: &Bound<'_, PyAny>,
) -> PyResult<()> {
    let mut ends = Column::default();
    let mut ids = Column::default();
    let mut values = Column::default();
    let mut count = 0i32;
    visit_rows(vertices, layer, row_count(py, vertices)?, None, |_, row| {
        for &(g, w) in row {
            count = count
                .checked_add(1)
                .ok_or_else(|| diagnostic(Error("shape", "too many memberships".into())))?;
            ids.push(groups, g.to_ne_bytes())?;
            values.push(weights, w.to_ne_bytes())?;
        }
        ends.push(offsets, count.to_ne_bytes())
    })?;
    ends.flush(offsets)?;
    ids.flush(groups)?;
    values.flush(weights)
}

fn stale_rows() -> PyErr {
    diagnostic(Error(
        "stale",
        "memberships or weights changed, capture again".into(),
    ))
}

fn check_row(
    expected: &mut ExpectedRows<'_>,
    group_count: usize,
    i: usize,
    row: &[(i32, f32)],
) -> PyResult<()> {
    if expected.matches(i, row.iter().copied()) {
        return Ok(());
    }
    // Matching rows inherit validation from the plan. Diagnose a bad
    // observed row without ever accepting a second read in its place.
    let mut last = -1;
    for &(g, w) in row {
        if g <= last || g as usize >= group_count {
            return Err(diagnostic(Error(
                "membership",
                format!("vertex {i} needs strictly increasing valid groups, got {g}"),
            )));
        }
        crate::check_weight(i, g as usize, w).map_err(diagnostic)?;
        last = g;
    }
    Err(stale_rows())
}

#[cfg(all(windows, target_arch = "x86_64"))]
fn check_mesh(
    mesh: &Bound<'_, PyAny>,
    uid: u64,
    mut expected: ExpectedRows<'_>,
    group_count: usize,
) -> PyResult<bool> {
    main_thread(mesh.py())?;
    let n = mesh.getattr("vertices")?.len()?;
    if n != expected.len() {
        return Err(stale_rows());
    }
    baton_deform::visit(mesh, uid, n, group_count, |i, row| {
        check_row(&mut expected, group_count, i, row)
    })
}

fn check_rows(
    vertices: &Bound<'_, PyAny>,
    layer: &Bound<'_, PyAny>,
    empty: bool,
    mut expected: ExpectedRows<'_>,
    group_count: usize,
) -> PyResult<()> {
    let n = row_count(vertices.py(), vertices)?;
    if n != expected.len() {
        return Err(stale_rows());
    }
    if empty {
        // A missing BMesh deform layer represents one empty span per vertex.
        for i in 0..expected.len() {
            if !expected.matches(i, std::iter::empty()) {
                return Err(stale_rows());
            }
        }
        return Ok(());
    }
    let offsets = expected.original_offsets();
    visit_rows(vertices, layer, n, Some(offsets), |i, row| {
        check_row(&mut expected, group_count, i, row)
    })
}

fn main_thread(py: Python<'_>) -> PyResult<()> {
    let threading = py.import("threading")?;
    if !threading
        .call_method0("current_thread")?
        .is(&threading.call_method0("main_thread")?)
    {
        return Err(diagnostic(Error(
            "thread",
            "read memberships on Blender's main thread".into(),
        )));
    }
    Ok(())
}

fn row_count(py: Python<'_>, vertices: &Bound<'_, PyAny>) -> PyResult<usize> {
    main_thread(py)?;
    let n = vertices.len()?;
    if n >= i32::MAX as usize {
        return Err(diagnostic(Error(
            "shape",
            "too many vertex offsets for exchange 1".into(),
        )));
    }
    Ok(n)
}

// In repeated tests on 4.5 and 5.1, two foreach_get calls consistently
// beat per-membership RNA iteration from eight entries per vertex.
const BULK_ROW_MIN: usize = 8;
// Bound reuse across varying widths. A collision replaces scratch only.
const ROW_BUFFER_SLOTS: usize = 8;

struct RowBuffer<'py, T: Element> {
    args: Bound<'py, PyTuple>,
    buffer: PyBuffer<T>,
    values: Vec<T>,
    invalid: T,
}

impl<'py, T: Element + Copy> RowBuffer<'py, T> {
    fn new(
        array: &Bound<'py, PyAny>,
        name: &str,
        format: &str,
        len: usize,
        invalid: T,
    ) -> PyResult<Self> {
        let py = array.py();
        let data = array
            .call1((format, [0]))?
            .call_method1("__mul__", (len,))?;
        let buffer = PyBuffer::get(&data)?;
        let args = (name, data).into_pyobject(py)?;
        Ok(Self {
            args,
            buffer,
            values: vec![invalid; len],
            invalid,
        })
    }

    fn read(&mut self, get: &Bound<'_, PyAny>) -> PyResult<()> {
        let py = get.py();
        // A short or silent read must never reuse the previous vertex.
        self.values.fill(self.invalid);
        self.buffer.copy_from_slice(py, &self.values)?;
        get.call1(&self.args)?;
        self.buffer.copy_to_slice(py, &mut self.values)
    }
}

struct RowBuffers<'py> {
    groups: RowBuffer<'py, i32>,
    weights: RowBuffer<'py, f32>,
}

impl<'py> RowBuffers<'py> {
    fn new(py: Python<'py>, len: usize) -> PyResult<Self> {
        let array = py.import("array")?.getattr("array")?;
        Ok(Self {
            groups: RowBuffer::new(&array, "group", "i", len, -1)?,
            weights: RowBuffer::new(&array, "weight", "f", len, f32::NAN)?,
        })
    }

    fn read(&mut self, get: &Bound<'_, PyAny>, scratch: &mut Vec<(i32, f32)>) -> PyResult<()> {
        self.groups.read(get)?;
        self.weights.read(get)?;
        scratch.extend(
            self.groups
                .values
                .iter()
                .copied()
                .zip(self.weights.values.iter().copied()),
        );
        Ok(())
    }
}

fn visit_rows(
    vertices: &Bound<'_, PyAny>,
    layer: &Bound<'_, PyAny>,
    n: usize,
    original_offsets: Option<&[i32]>,
    mut visit: impl FnMut(usize, &[(i32, f32)]) -> PyResult<()>,
) -> PyResult<()> {
    use pyo3::types::{PyList, PyString};
    let py = vertices.py();
    let mut scratch = Vec::new();
    let mut seen = 0;
    let row_attr = PyString::intern(py, "groups");
    let group = PyString::intern(py, "group");
    let weight = PyString::intern(py, "weight");
    let index = PyString::intern(py, "index");
    let items = PyString::intern(py, "items");
    let foreach = PyString::intern(py, "foreach_get");
    let mut bulk: [Option<RowBuffers<'_>>; ROW_BUFFER_SLOTS] = [const { None }; ROW_BUFFER_SLOTS];
    for (i, v) in vertices.try_iter()?.enumerate() {
        let v = v?;
        if i >= n || v.getattr(&index)?.extract::<i64>()? != i as i64 {
            return Err(diagnostic(Error(
                "identity",
                format!("unexpected deform vertex at {i}"),
            )));
        }
        scratch.clear();
        if layer.is_none() {
            let row = v.getattr(&row_attr)?;
            // Original widths are a performance hint only. Insertions,
            // removals and external edits can all change the live length.
            if original_offsets.is_some_and(|o| (o[i + 1] - o[i]) as usize >= BULK_ROW_MIN)
                && let len @ BULK_ROW_MIN.. = row.len()?
                && let Some(get) = row.getattr_opt(&foreach)?
            {
                let slot = &mut bulk[len % ROW_BUFFER_SLOTS];
                let buffers = match slot {
                    Some(b) if b.groups.values.len() == len => b,
                    _ => slot.insert(RowBuffers::new(py, len)?),
                };
                buffers.read(&get, &mut scratch)?;
            } else {
                for pair in row.try_iter()? {
                    let pair = pair?;
                    scratch.push((
                        pair.getattr(&group)?.extract::<i32>()?,
                        pair.getattr(&weight)?.extract::<f32>()?,
                    ));
                }
            }
        } else {
            let row = v.get_item(layer)?.call_method0(&items)?;
            for pair in row.cast::<PyList>()?.iter() {
                scratch.push(pair.extract::<(i32, f32)>()?);
            }
        }
        scratch.sort_unstable_by_key(|x| x.0);
        visit(i, &scratch)?;
        seen += 1;
    }
    if seen != n {
        return Err(diagnostic(Error(
            "identity",
            "deform vertex count changed while reading mesh".into(),
        )));
    }
    Ok(())
}
