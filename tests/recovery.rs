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
    for (group, value, vertices) in edit.batches(false) {
        for vertex in vertices {
            current[vertex as usize][group] = value;
        }
        let mut recovered = current.clone();
        for (g, previous, vertices) in edit.batches(true) {
            for vertex in vertices {
                recovered[vertex as usize][g] = previous;
            }
        }
        assert_eq!(recovered, before);
    }
    assert_eq!(current, after);
}
