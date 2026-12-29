//! A consumer-owned test operation. Swap the first two deform bones' memberships.
use baton::python::{CheckedEdit, ReadGuard, copy, diagnostic};
use baton::{Change, Edit, Error, Result, Snapshot};
use pyo3::prelude::*;
use std::time::Instant;

fn swap(s: Snapshot) -> Result<Edit> {
    let mut palette = s
        .bones
        .iter()
        .enumerate()
        .filter(|(_, b)| b.deform)
        .map(|(i, b)| {
            s.groups
                .iter()
                .position(|g| g.bone == Some(i))
                .ok_or_else(|| Error("missing_group", format!("create group {:?}", b.name)))
        });
    let mut next = || {
        palette.next().unwrap_or_else(|| {
            Err(Error(
                "missing_bone",
                "choose a rig with two deform bones".into(),
            ))
        })
    };
    let groups = [next()?, next()?];
    let mut edits = Vec::new();
    let w = &s.weights;
    for (vertex, p) in w.offsets.windows(2).enumerate() {
        let mut values = [None; 2];
        for i in p[0] as usize..p[1] as usize {
            if let Some(slot) = groups.iter().position(|&g| g == w.groups[i] as usize) {
                values[slot] = Some(w.values[i]);
            }
        }
        if values[0] != values[1] {
            for (slot, group) in groups.into_iter().enumerate() {
                edits.push(Change {
                    vertex,
                    group,
                    value: values[1 - slot],
                });
            }
        }
    }
    Edit::new(s, edits)
}

#[pyfunction]
fn prepare(data: &Bound<'_, PyAny>) -> PyResult<(CheckedEdit, f64, f64)> {
    let start = Instant::now();
    let snapshot = copy(data)?;
    data.py()
        .detach(move || {
            snapshot.validate()?;
            let conversion = start.elapsed().as_secs_f64();
            let start = Instant::now();
            let edit = swap(snapshot)?;
            Ok((CheckedEdit(edit), conversion, start.elapsed().as_secs_f64()))
        })
        .map_err(diagnostic)
}

#[pyfunction]
fn inspect_guard(py: Python<'_>, guard: &ReadGuard) -> PyResult<[f64; 3]> {
    let donor = guard.snapshot();
    py.detach(move || Ok(donor.world_positions()?[0]))
        .map_err(diagnostic)
}

#[pyfunction]
fn inspect(data: &Bound<'_, PyAny>) -> PyResult<([f64; 3], Vec<[u32; 3]>)> {
    let s = copy(data)?;
    data.py()
        .detach(move || {
            s.validate()?;
            Ok((s.world_positions()?[0], s.vertex_triangles()?))
        })
        .map_err(diagnostic)
}

#[pyfunction]
fn append(
    data: &Bound<'_, PyAny>,
    groups: Vec<(usize, String)>,
    paint: bool,
) -> PyResult<CheckedEdit> {
    let s = copy(data)?;
    let changes = if paint {
        (0..groups.len())
            .map(|i| Change {
                vertex: i,
                group: s.groups.len() + i,
                value: Some(i as f32 * 0.5),
            })
            .collect()
    } else {
        vec![]
    };
    Edit::with_groups(s, groups, changes)
        .map(CheckedEdit)
        .map_err(diagnostic)
}

#[pymodule]
fn tonewright_probe_v1(m: &Bound<'_, PyModule>) -> PyResult<()> {
    m.add("API", 1)?;
    baton::python::register(m)?;
    m.add_function(wrap_pyfunction!(append, m)?)?;
    m.add_function(wrap_pyfunction!(prepare, m)?)?;
    m.add_function(wrap_pyfunction!(inspect_guard, m)?)?;
    m.add_function(wrap_pyfunction!(inspect, m)?)
}
