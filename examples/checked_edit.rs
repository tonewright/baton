//! Change a bone weight while preserving an unrelated mask.
use baton::{Bone, Change, Edit, Group, Matrix, Result, Snapshot, Weights};

const IDENTITY: Matrix = [
    [1., 0., 0., 0.],
    [0., 1., 0., 0.],
    [0., 0., 1., 0.],
    [0., 0., 0., 1.],
];

fn main() -> Result<()> {
    let mut mesh = Snapshot {
        ids: [1, 2, 3, 4, 5],
        binding: "fixture".into(),
        evaluated: false,
        metres_per_unit: 1.,
        mesh_world: IDENTITY,
        rig_world: IDENTITY,
        bones: vec![Bone {
            name: "Arm".into(),
            parent: None,
            deform: true,
            rest: IDENTITY,
            length: 1.,
        }],
        groups: vec![
            Group {
                name: "Mask".into(),
                bone: None,
                locked: false,
            },
            Group {
                name: "Arm".into(),
                bone: Some(0),
                locked: false,
            },
        ],
        positions: vec![[0., 0., 0.]],
        edges: vec![],
        face_offsets: vec![0],
        corners: vec![],
        triangles: vec![],
        weights: Weights {
            offsets: vec![0, 2],
            groups: vec![0, 1],
            values: vec![0.5, 0.25],
        },
    };

    mesh.validate()?;
    let group = mesh.groups.iter().position(|g| g.bone == Some(0)).unwrap();
    let change = Change {
        vertex: 0,
        group,
        value: Some(0.75),
    };
    let edit = Edit::new(mesh.clone(), vec![change])?;
    edit.check(&mesh, false)?;
    assert_eq!(edit.batches(false).next(), Some((1, Some(0.75), vec![0])));
    assert_eq!(edit.batches(true).next(), Some((1, Some(0.25), vec![0])));

    // Simulate readback after writing. A second application would be stale.
    mesh.weights.values[1] = 0.75;
    edit.check(&mesh, true)?;
    assert_eq!(edit.check(&mesh, false).unwrap_err().0, "stale");
    println!("Arm 0.25 -> 0.75, Mask 0.50 unchanged, stale replay rejected");
    Ok(())
}
