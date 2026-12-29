//! Compare the sparse edit and rollback streams to an independent dense model.
use baton::{Bone, Change, Edit, Group, Snapshot, Weights};

type Row = [Option<f32>; 4];

fn snapshot(rows: &[Row]) -> Snapshot {
    let mut weights = Weights {
        offsets: vec![0],
        groups: vec![],
        values: vec![],
    };
    for row in rows {
        for (group, value) in row.iter().enumerate() {
            if let Some(value) = value {
                weights.groups.push(group as i32);
                weights.values.push(*value);
            }
        }
        weights.offsets.push(weights.groups.len() as i32);
    }
    let identity = std::array::from_fn(|i| std::array::from_fn(|j| f64::from(i == j)));
    let names = ["a", "b", "c"];
    Snapshot {
        ids: [1, 2, 3, 4, 5],
        binding: "test".into(),
        evaluated: false,
        metres_per_unit: 1.,
        mesh_world: identity,
        rig_world: identity,
        bones: names
            .iter()
            .map(|name| Bone {
                name: name.to_string(),
                parent: None,
                deform: true,
                rest: identity,
                length: 1.,
            })
            .collect(),
        groups: ["c", "mask", "a", "b"]
            .iter()
            .map(|name| Group {
                name: name.to_string(),
                bone: names.iter().position(|n| n == name),
                locked: false,
            })
            .collect(),
        positions: vec![[0.; 3]; rows.len()],
        edges: vec![],
        face_offsets: vec![0],
        corners: vec![],
        triangles: vec![],
        weights,
    }
}

fn row(mut code: usize) -> Row {
    let mut result = [None, Some(0.125), None, None];
    for g in [0, 2, 3] {
        result[g] = [None, Some(0.), Some(0.625)][code % 3];
        code /= 3;
    }
    result
}

#[test]
fn any_interrupted_batch_prefix_can_be_reversed() {
    let mut before = vec![];
    let mut after = vec![];
    let mut changes = vec![];
    // Three editable groups with three states each (absent, zero, positive).
    for old in (0..27).map(row) {
        for new in (0..27).map(row) {
            for group in [3, 0, 2] {
                if new[group] != old[group] {
                    changes.push(Change {
                        vertex: before.len(),
                        group,
                        value: new[group],
                    });
                }
            }
            before.push(old);
            after.push(new);
        }
    }
    changes.reverse();
    let edit = Edit::new(snapshot(&before), changes).unwrap();
    edit.check(&snapshot(&after), true).unwrap();
    let mut current = before.clone();
    let mut written = vec![];
    for (group, value, vertices) in edit.batches(false) {
        for vertex in vertices {
            current[vertex as usize][group] = value;
            written.push((group, vertex));
        }
        edit.check_progress(&snapshot(&current), false, &written)
            .unwrap();
        let mut recovered = current.clone();
        for (g, previous, vertices) in edit.batches(true) {
            for vertex in vertices {
                recovered[vertex as usize][g] = previous;
            }
        }
        assert_eq!(recovered, before);
    }
    assert_eq!(current, after);

    written.clear();
    for (group, value, vertices) in edit.batches(true) {
        for vertex in vertices {
            current[vertex as usize][group] = value;
            written.push((group, vertex));
        }
        edit.check_progress(&snapshot(&current), true, &written)
            .unwrap();
        let mut tampered = current.clone();
        tampered[0][1] = None;
        assert!(
            edit.check_progress(&snapshot(&tampered), true, &written)
                .is_err()
        );
    }
    assert_eq!(current, before);
}

#[test]
fn scattered_journal_checks_empty_intervals_and_unwritten_vertices() {
    let mut before = vec![row(0); 4097];
    let mut written = Vec::new();
    let mut changes = Vec::new();
    for vertex in (8..200).chain(4000..4096) {
        for group in [0, 3] {
            changes.push(Change {
                vertex,
                group,
                value: Some(0.0),
            });
            written.push((group, vertex as i32));
        }
    }
    let edit = Edit::new(snapshot(&before), changes).unwrap();
    written.reverse();
    written.truncate(450);
    for &(group, vertex) in &written {
        before[vertex as usize][group] = Some(0.);
    }
    let current = snapshot(&before);
    edit.check_progress(&current, false, &written).unwrap();
    for bad in [
        written[0],
        (0, i32::MIN),
        (0, 7),
        (0, 201),
        (0, 4096),
        (0, i32::MAX),
        (2, 4095),
        (usize::MAX, 4095),
    ] {
        written.push(bad);
        assert_eq!(
            edit.check_progress(&current, false, &written)
                .unwrap_err()
                .0,
            "progress"
        );
        written.pop();
    }
    // Neither an unwritten plan entry nor an unplanned row can drift.
    for vertex in [8, 4096] {
        before[vertex][0] = Some(0.);
        assert_eq!(
            edit.check_progress(&snapshot(&before), false, &written)
                .unwrap_err()
                .0,
            "stale"
        );
        before[vertex][0] = None;
    }
}

#[test]
fn append_only_plans_check_both_palettes_and_preserve_zero() {
    let mut before = snapshot(&[row(0)]);
    before.groups.pop();
    let add = (1, String::from("b"));
    let zero = Change {
        vertex: 0,
        group: 3,
        value: Some(0.),
    };
    assert_eq!(
        Edit::new(before.clone(), vec![zero]).unwrap_err().0,
        "edit_index"
    );
    for bad in [
        vec![add.clone(), add.clone()],
        vec![(1, "B".into())],
        vec![(0, "b".into())],
    ] {
        assert!(Edit::with_groups(before.clone(), bad, vec![]).is_err());
    }
    let mut long = before.clone();
    // Each é takes two UTF-8 bytes, so this name exceeds the limit by one byte.
    long.bones[1].name = "é".repeat(32);
    assert!(Edit::with_groups(long, vec![(1, "é".repeat(32))], vec![]).is_err());
    let edit = Edit::with_groups(before.clone(), vec![add], vec![zero]).unwrap();
    edit.check(&before, false).unwrap();
    let mut current = before.clone();
    current.groups.extend_from_slice(edit.additions());
    edit.check_prefix(&current, 1).unwrap();
    assert!(edit.check(&current, false).is_err());
    assert!(edit.check(&current, true).is_err());
    current.weights = Weights {
        offsets: vec![0, 2],
        groups: vec![1, 3],
        values: vec![0.125, 0.],
    };
    edit.check(&current, true).unwrap();
    assert!(edit.check_prefix(&current, 1).is_err());
    assert_eq!(edit.batches(true).next(), Some((3, None, vec![0])));
}

#[test]
fn streamed_checks_reject_malformed_rows_and_bad_journals() {
    let before = snapshot(&[row(1), row(2)]);
    let edit = Edit::new(
        before.clone(),
        vec![Change {
            vertex: 0,
            group: 0,
            value: Some(-0.0),
        }],
    )
    .unwrap();
    let mut after = before;
    after.weights.values[0] = -0.0;
    edit.check(&after, true).unwrap();
    let value = edit.batches(false).next().unwrap().1.unwrap();
    assert_eq!(value.to_bits(), (-0.0f32).to_bits());
    for bad in [
        vec![(0, 0), (0, 0)],
        vec![(0, -1)],
        vec![(usize::MAX, 0)],
        vec![(0, 1)],
    ] {
        assert_eq!(
            edit.check_progress(&after, false, &bad).unwrap_err().0,
            "progress"
        );
    }
    let reject = |state: &Snapshot| {
        assert!(edit.check(state, true).is_err());
        assert!(edit.check_progress(state, false, &[(0, 0)]).is_err());
    };
    for offsets in [
        vec![],
        vec![1, 2, 4],
        vec![0, -1, 4],
        vec![0, 3, 4],
        vec![0, 2, i32::MAX],
    ] {
        let mut bad = after.clone();
        bad.weights.offsets = offsets;
        reject(&bad);
    }
    let mut bad = after.clone();
    bad.weights.groups.push(3);
    reject(&bad);
    bad.weights.values.push(0.);
    reject(&bad);
    after.weights.values.pop();
    reject(&after);
    after.weights.groups.pop();
    reject(&after);
}
