//! Blender row extraction and reader selection. Comparison belongs to the edit.
use super::{COLUMN_BUFFER_WORDS, PackedWord, diagnostic};
use crate::edit::ExpectedRows;
use crate::{Edit, Error, Snapshot};
use pyo3::buffer::{Element, PyBuffer};
use pyo3::prelude::*;
use pyo3::types::PyTuple;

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
pub(super) fn _deform_columns(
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

// The three writable Exchange 1 columns share one exactly sized Python
// allocation. No Python calls or buffer growth while visiting live rows.
#[cfg(all(windows, target_arch = "x86_64"))]
#[pyfunction]
pub(super) fn _capture_deform<'py>(
    mesh: &Bound<'py, PyAny>,
    groups: usize,
) -> PyResult<Option<Bound<'py, pyo3::types::PyByteArray>>> {
    use super::WORD_BYTES;
    use baton_deform::{Visit, membership_count, visit};
    use pyo3::types::PyByteArray;

    let py = mesh.py();
    main_thread(py)?;
    // A modifier result may be a runtime mesh with its own session UID
    // and is_evaluated == false. Leave runtime data to the existing reader.
    if mesh.getattr("is_runtime_data")?.is_truthy()? {
        return Ok(None);
    }
    let vertices = mesh.getattr("vertices")?.len()?;
    check_count(vertices)?;
    let uid = mesh.getattr("session_uid")?.extract()?;
    if uid == 0 {
        return Ok(None);
    }
    let Some(count) = membership_count(mesh, uid, vertices, groups)? else {
        return Ok(None);
    };
    // Both counts fit i32 and this reader only builds on 64-bit Windows.
    let ends = (vertices + 1) * WORD_BYTES;
    let size = count * WORD_BYTES;
    let changed = || {
        diagnostic(Error(
            "capture",
            "deform layer changed during capture".into(),
        ))
    };
    PyByteArray::new_with(py, ends + 2 * size, |data| {
        let (offsets, values) = data.split_at_mut(ends);
        let (members, weights) = values.split_at_mut(size);
        let mut used = 0;
        // The size pass is only an allocation hint. Recheck identity and
        // bounds, and publish nothing if the layer vanishes or changes size.
        let result = visit(mesh, uid, vertices, groups, |i, row| {
            if row.len() > count - used {
                return Err(changed());
            }
            for &(group, weight) in row {
                let at = used * WORD_BYTES;
                members[at..at + WORD_BYTES].copy_from_slice(&group.to_ne_bytes());
                weights[at..at + WORD_BYTES].copy_from_slice(&weight.to_ne_bytes());
                used += 1;
            }
            let at = (i + 1) * WORD_BYTES;
            offsets[at..at + WORD_BYTES].copy_from_slice(&(used as i32).to_ne_bytes());
            Ok(())
        })?;
        if matches!(result, Visit::Unavailable) || used != count {
            return Err(changed());
        }
        Ok(())
    })
    .map(Some)
}

// A successful return always means that every expected row was checked.
// The reader name is for the qualification probe. Only an unavailable
// native reader can fall through, before consuming any of the cursor.
pub(super) fn check_live(
    mesh: &Bound<'_, PyAny>,
    snapshot: &Snapshot,
    mut expected: ExpectedRows<'_>,
    group_count: usize,
) -> PyResult<&'static str> {
    let py = mesh.py();
    main_thread(py)?;
    // The full approved palette bounds the live prefix even during recovery.
    if group_count > snapshot.groups.len() {
        return Err(diagnostic(Error(
            "membership",
            "unexpected group count".into(),
        )));
    }
    let uid = snapshot.ids[2];
    if mesh.getattr("session_uid")?.extract::<u64>()? != uid
        || mesh.getattr("is_evaluated")?.is_truthy()?
        || mesh.getattr("is_editmode")?.is_truthy()?
    {
        return Err(diagnostic(Error(
            "capture",
            "expected the original mesh in Object Mode".into(),
        )));
    }
    let vertices = mesh.getattr("vertices")?;
    let n = vertices.len()?;
    if n != expected.len() {
        return Err(diagnostic(Edit::stale_weights()));
    }
    #[cfg(all(windows, target_arch = "x86_64"))]
    match baton_deform::visit(mesh, uid, n, group_count, |i, row| {
        expected.check_row(i, group_count, row).map_err(diagnostic)
    })? {
        baton_deform::Visit::Complete => return Ok("native"),
        baton_deform::Visit::Unavailable => {}
    }
    let slice = if expected.expects_original() {
        short_row_slice(&vertices)?
    } else {
        None
    };
    compare_rows(
        &vertices,
        py.None().bind(py),
        &mut expected,
        group_count,
        slice,
    )?;
    Ok("rna")
}

// Compatibility with adapters that supply a vertex collection and an
// optional BMesh layer. No BMesh is constructed during a transaction.
pub(super) fn check_rows(
    vertices: &Bound<'_, PyAny>,
    layer: &Bound<'_, PyAny>,
    empty: bool,
    mut expected: ExpectedRows<'_>,
    group_count: usize,
) -> PyResult<()> {
    if row_count(vertices.py(), vertices)? != expected.len() {
        return Err(diagnostic(Edit::stale_weights()));
    }
    if empty {
        for i in 0..expected.len() {
            expected
                .check_row(i, group_count, &[])
                .map_err(diagnostic)?;
        }
        return Ok(());
    }
    compare_rows(vertices, layer, &mut expected, group_count, None)
}

fn compare_rows(
    vertices: &Bound<'_, PyAny>,
    layer: &Bound<'_, PyAny>,
    expected: &mut ExpectedRows<'_>,
    group_count: usize,
    slice: Option<Bound<'_, PyAny>>,
) -> PyResult<()> {
    let hints = RowHints {
        offsets: expected.original_offsets(),
        short_slice: slice,
    };
    visit_rows(vertices, layer, expected.len(), Some(hints), |i, row| {
        expected.check_row(i, group_count, row).map_err(diagnostic)
    })
}

pub(super) fn main_thread(py: Python<'_>) -> PyResult<()> {
    let threading = py.import("threading")?;
    if !threading
        .call_method0("current_thread")?
        .is(&threading.call_method0("main_thread")?)
    {
        return Err(diagnostic(Error(
            "thread",
            "read mesh data on Blender's main thread".into(),
        )));
    }
    Ok(())
}

fn row_count(py: Python<'_>, vertices: &Bound<'_, PyAny>) -> PyResult<usize> {
    main_thread(py)?;
    check_count(vertices.len()?)
}

fn check_count(n: usize) -> PyResult<usize> {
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

struct RowHints<'a, 'py> {
    offsets: &'a [i32],
    short_slice: Option<Bound<'py, PyAny>>,
}

fn short_row_slice<'py>(vertices: &Bound<'py, PyAny>) -> PyResult<Option<Bound<'py, PyAny>>> {
    let py = vertices.py();
    let Some(types) = py.import("bpy")?.getattr_opt("types")? else {
        return Ok(None);
    };
    let Some(collection) = types.getattr_opt("bpy_prop_collection")? else {
        return Ok(None);
    };
    if !vertices.get_type().is(&collection) {
        return Ok(None);
    }
    // Blender accepts [:stop] but rejects an explicit step, even one.
    Ok(Some(
        py.get_type::<pyo3::types::PySlice>()
            .call1((BULK_ROW_MIN,))?,
    ))
}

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
    hints: Option<RowHints<'_, '_>>,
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
            let read = |pair: &Bound<'_, PyAny>| -> PyResult<(i32, f32)> {
                Ok((
                    pair.getattr(&group)?.extract::<i32>()?,
                    pair.getattr(&weight)?.extract::<f32>()?,
                ))
            };
            let wide = hints
                .as_ref()
                .is_some_and(|h| (h.offsets[i + 1] - h.offsets[i]) as usize >= BULK_ROW_MIN);
            // Only an original row of width < BULK_ROW_MIN can use this.
            // The slice includes at least one extra slot, so an insertion
            // always fails the exact row comparison even if the row grew huge.
            if !wide && let Some(slice) = hints.as_ref().and_then(|h| h.short_slice.as_ref()) {
                let values = row.get_item(slice)?;
                for pair in values.cast::<PyList>()?.iter() {
                    scratch.push(read(&pair)?);
                }
            } else if wide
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
                    scratch.push(read(&pair?)?);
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
