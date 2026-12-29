use baton::{Bone, Change, Edit, Group, Snapshot, Weights};

#[test]
fn diagnostic_fields_match_the_tuple_contract() {
    let error = baton::Error("stale", "weights changed".into());
    assert_eq!(error.code(), error.0);
    assert_eq!(error.detail(), error.1);
    assert_eq!(error.to_string(), "[stale] weights changed");
}

fn sample() -> Snapshot {
    let identity = std::array::from_fn(|i| std::array::from_fn(|j| if i == j { 1. } else { 0. }));
    Snapshot {
        ids: [1, 2, 3, 4, 5],
        binding: "skin".into(),
        evaluated: false,
        metres_per_unit: 0.5,
        mesh_world: identity,
        rig_world: identity,
        bones: vec![Bone {
            name: "joint".into(),
            parent: None,
            deform: true,
            rest: identity,
            length: 2.,
        }],
        groups: vec![
            Group {
                name: "mask".into(),
                bone: None,
                locked: false,
            },
            Group {
                name: "joint".into(),
                bone: Some(0),
                locked: false,
            },
        ],
        positions: vec![[1., 2., 3.], [1., 0., 0.], [0., 0., 1.], [0., 1., 0.]],
        edges: vec![[0, 1], [1, 2], [2, 3], [3, 0]],
        face_offsets: vec![0, 4],
        corners: vec![3, 0, 1, 2],
        triangles: vec![[0, 1, 2], [0, 2, 3]],
        weights: Weights {
            offsets: vec![0, 2, 2, 2, 3],
            groups: vec![0, 1, 1],
            values: vec![0.4, 0., 0.2],
        },
    }
}
#[test]
fn world_space_and_corner_domain() {
    let mut s = sample();
    s.mesh_world[0] = [0., -2., 0., 1.];
    s.validate().unwrap();
    assert_eq!(s.world_positions().unwrap()[0], [-1.5, 1., 1.5]);
    assert_eq!(s.vertex_triangles().unwrap(), [[3, 0, 1], [3, 1, 2]]);
}
#[test]
fn triangle_cannot_use_an_in_bounds_corner_from_another_face() {
    let mut s = sample();
    s.corners = vec![3, 0, 1, 3, 1, 2];
    s.face_offsets = vec![0, 3, 6];
    s.triangles = vec![[0, 1, 2], [0, 4, 5]];
    assert_eq!(s.vertex_triangles().unwrap_err().0, "triangle");
    s.triangles[1][0] = 3;
    assert_eq!(s.vertex_triangles().unwrap(), [[3, 0, 1], [3, 1, 2]]);
}
#[test]
fn malformed_inputs() {
    fn rejects(code: &str, change: fn(&mut Snapshot)) {
        let mut s = sample();
        change(&mut s);
        assert_eq!(s.validate().unwrap_err().0, code);
    }
    rejects("identity", |s| s.ids[0] = 0);
    rejects("identity", |s| s.bones[0].name.clear());
    rejects("ambiguous", |s| s.groups.push(s.groups[0].clone()));
    rejects("ambiguous", |s| s.bones.push(s.bones[0].clone()));
    rejects("mapping", |s| s.groups[1].bone = None);
    rejects("parent", |s| s.bones[0].parent = Some(0));
    rejects("units", |s| s.metres_per_unit = f64::NAN);
    rejects("transform", |s| s.bones[0].rest[1][2] = f64::INFINITY);
    rejects("position", |s| s.positions[2][1] = f32::NAN);
    rejects("edge", |s| s.edges[0][0] = 4);
    rejects("corner", |s| s.corners[1] = -1);
    rejects("triangle", |s| s.triangles[1][2] = 4);
    rejects("triangle", |s| s.triangles.clear());
    rejects("offsets", |s| s.face_offsets[1] = 5);
    rejects("offsets", |s| s.weights.offsets[2] = 1);
    rejects("shape", |s| s.weights.values.clear());
    rejects("membership", |s| s.weights.groups[1] = 0);
    rejects("membership", |s| s.weights.groups[2] = 2);
    rejects("weight", |s| s.weights.values[0] = f32::NAN);
}
fn change(vertex: usize, value: Option<f32>) -> Change {
    Change {
        vertex,
        group: 1,
        value,
    }
}
#[test]
fn edit_refusals() {
    let c = change(0, None);
    for (code, edits) in [
        ("duplicate_edit", vec![c, c]),
        ("protected", vec![Change { group: 0, ..c }]),
        ("edit_index", vec![change(4, None)]),
        ("edit_index", vec![Change { group: 2, ..c }]),
        ("weight", vec![change(0, Some(1.1))]),
        ("weight", vec![change(0, Some(f32::NAN))]),
    ] {
        assert_eq!(Edit::new(sample(), edits).unwrap_err().0, code);
    }
    let mut s = sample();
    s.groups[1].locked = true;
    assert_eq!(Edit::new(s, vec![c]).unwrap_err().0, "protected");
    let mut s = sample();
    s.evaluated = true;
    assert_eq!(Edit::new(s, vec![c]).unwrap_err().0, "evaluated");
}
#[test]
fn sparse_merge_and_inverse_preserve_absence_zero_and_mask() {
    let edit = Edit::new(
        sample(),
        vec![change(3, Some(1.)), change(0, None), change(1, Some(1.))],
    )
    .unwrap();
    let mut s = sample();
    edit.check(&s, false).unwrap();
    assert_eq!(
        edit.batches(false).collect::<Vec<_>>(),
        [(1, None, vec![0]), (1, Some(1.), vec![1, 3])]
    );
    assert_eq!(
        edit.batches(true).collect::<Vec<_>>(),
        [
            (1, None, vec![1]),
            (1, Some(0.), vec![0]),
            (1, Some(0.2), vec![3])
        ]
    );
    s.weights = Weights {
        offsets: vec![0, 1, 2, 2, 3],
        groups: vec![0, 1, 1],
        values: vec![0.4, 1., 1.],
    };
    edit.check(&s, true).unwrap();
    assert_eq!(edit.check(&s, false).unwrap_err().0, "stale");
    s.edges.swap(1, 2);
    assert_eq!(edit.check(&s, true).unwrap_err().0, "stale");
}
