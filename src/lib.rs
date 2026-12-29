//! Owned Blender mesh and rest-armature data with reversible vertex weight edits.
//!
//! Call [`Snapshot::validate`] before using row indices. Resolve bone rows through
//! [`Group::bone`] and corner rows through [`Snapshot::vertex_triangles`].
//! Bind [`Change`]s to the captured state with [`Edit::new`]. The optional
//! `python` feature adds a bridge for a consumer's own PyO3 module.
#![forbid(unsafe_code)]
#![warn(missing_docs)]

mod edit;
pub use edit::{Change, Edit};
#[cfg(feature = "python")]
pub mod python;

use std::collections::HashMap;

/// Exchange format version, independent of the crate and Python ABI versions.
pub const CONTRACT: u32 = 1;
/// Affine transform in row order, applied to column vectors.
pub type Matrix = [[f64; 4]; 4];

/// Diagnostic with a machine-readable code and an explanation for the caller.
#[derive(Debug, PartialEq)]
pub struct Error(
    /// Code such as `stale` or `mapping`.
    pub &'static str,
    /// Context for the failed check.
    pub String,
);
impl Error {
    /// Stable identifier for callers that handle specific failures.
    pub fn code(&self) -> &'static str {
        self.0
    }

    /// Human-readable context for this failure.
    pub fn detail(&self) -> &str {
        &self.1
    }
}
impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "[{}] {}", self.code(), self.detail())
    }
}
impl std::error::Error for Error {}

/// Result of a checked exchange operation.
pub type Result<T> = std::result::Result<T, Error>;

/// One rest bone in parent-first armature order.
#[derive(Debug, PartialEq, Clone)]
pub struct Bone {
    /// Unique, nonempty bone name.
    pub name: String,
    /// Earlier bone row, or `None` at a root.
    pub parent: Option<usize>,
    /// Whether Blender enables deformation for this bone.
    pub deform: bool,
    /// Bone-local to armature-local rest transform.
    pub rest: Matrix,
    /// Positive length in armature units.
    pub length: f64,
}

/// One vertex group in Blender index order.
#[derive(Debug, PartialEq, Clone)]
pub struct Group {
    /// Unique, nonempty group name.
    pub name: String,
    /// Exact name match in [`Snapshot::bones`], including non-deforming bones.
    pub bone: Option<usize>,
    /// Locked groups are read-only.
    pub locked: bool,
}

/// Sorted group rows per vertex, including explicit zeros.
#[derive(Debug, PartialEq, Clone)]
pub struct Weights {
    /// Vertex v occupies entries `offsets[v]..offsets[v + 1]`.
    pub offsets: Vec<i32>,
    /// Group index for each entry, strictly increasing within a vertex.
    pub groups: Vec<i32>,
    /// Finite weight in the inclusive range 0 to 1 for each entry.
    pub values: Vec<f32>,
}

/// Owned state for one mesh and its armature. Row IDs are local to this revision.
#[derive(Debug, PartialEq, Clone)]
pub struct Snapshot {
    /// Opaque session keys for scene, object, mesh, rig object and armature.
    pub ids: [u64; 5],
    /// Opaque adapter revision of the binding to the armature.
    pub binding: String,
    /// Evaluated geometry is for inspection only.
    pub evaluated: bool,
    /// Positive conversion factor from world units to metres.
    pub metres_per_unit: f64,
    /// Mesh-local to world transform.
    pub mesh_world: Matrix,
    /// Armature-local to world transform.
    pub rig_world: Matrix,
    /// Rest bones in parent-first order.
    pub bones: Vec<Bone>,
    /// All groups in vertex-group order, including unmatched groups.
    pub groups: Vec<Group>,
    /// Mesh-local vertex coordinates.
    pub positions: Vec<[f32; 3]>,
    /// Pairs of vertex indices, including loose edges.
    pub edges: Vec<[i32; 2]>,
    /// Face boundaries in the corner array, including its end offset.
    pub face_offsets: Vec<i32>,
    /// Vertex index at each face corner.
    pub corners: Vec<i32>,
    /// Triples of corner indices in face order.
    pub triangles: Vec<[i32; 3]>,
    /// Sparse memberships for every vertex.
    pub weights: Weights,
}

fn matrix(m: &Matrix, field: &str) -> Result<()> {
    if !m.iter().flatten().all(|x| x.is_finite()) || m[3] != [0., 0., 0., 1.] {
        return Err(Error(
            "transform",
            format!("{field} needs a finite affine matrix"),
        ));
    }
    Ok(())
}

fn unique<'a>(
    names: impl Iterator<Item = &'a str>,
    field: &str,
) -> Result<HashMap<&'a str, usize>> {
    let mut index = HashMap::new();
    for (i, name) in names.enumerate() {
        if name.is_empty() || name.contains('\0') {
            return Err(Error("identity", format!("{field} {i} needs a name")));
        }
        if let Some(other) = index.insert(name, i) {
            return Err(Error(
                "ambiguous",
                format!("{field} rows {other} and {i} share {name:?}"),
            ));
        }
    }
    Ok(index)
}

fn offsets(values: &[i32], end: usize, min_width: i32, field: &str) -> Result<()> {
    if values.first() != Some(&0)
        || values.last().copied().map(|n| n as usize) != Some(end)
        || values
            .windows(2)
            .any(|p| p[1] < p[0] || p[1].saturating_sub(p[0]) < min_width)
    {
        return Err(Error(
            "offsets",
            format!("{field} needs ordered boundaries from 0 to {end}, minimum width {min_width}"),
        ));
    }
    Ok(())
}

impl Snapshot {
    // Both owned and streamed comparisons must cover the same metadata.
    // A group edit can expose any approved prefix of its final palette.
    fn metadata_difference(&self, current: &Self, groups: &[Group]) -> Option<&'static str> {
        let field = if current.evaluated != self.evaluated {
            "evaluated mesh"
        } else if current.ids != self.ids {
            "scene, object, mesh or armature identity"
        } else if current.binding != self.binding {
            "armature binding"
        } else if current.groups != groups {
            "group order, mapping or locks"
        } else if current.bones != self.bones {
            "rest bones"
        } else if current.mesh_world != self.mesh_world
            || current.rig_world != self.rig_world
            || current.metres_per_unit != self.metres_per_unit
        {
            "transform or units"
        } else {
            return None;
        };
        Some(field)
    }

    /// Check identities, transforms, numeric ranges and cross-column references.
    /// Geometric quality and weight normalization belong to the consumer.
    pub fn validate(&self) -> Result<()> {
        if self.binding.is_empty() {
            return Err(Error("identity", "missing armature binding key".into()));
        }
        for (i, id) in self.ids.iter().enumerate() {
            if *id == 0 || self.ids[..i].contains(id) {
                return Err(Error(
                    "identity",
                    format!("missing or repeated ID at slot {i}"),
                ));
            }
        }
        if !(self.metres_per_unit.is_finite() && self.metres_per_unit > 0.) {
            return Err(Error(
                "units",
                "expected positive finite metres per unit".into(),
            ));
        }
        matrix(&self.mesh_world, "mesh")?;
        matrix(&self.rig_world, "rig")?;
        let bones = unique(self.bones.iter().map(|b| b.name.as_str()), "bone")?;
        if bones.is_empty() {
            return Err(Error("identity", "armature needs a bone".into()));
        }
        for (i, b) in self.bones.iter().enumerate() {
            if b.parent.is_some_and(|p| p >= i) {
                return Err(Error("parent", format!("parent must precede bone {i}")));
            }
            matrix(&b.rest, &b.name)?;
            if !b.length.is_finite() || b.length <= 0. {
                return Err(Error(
                    "length",
                    format!("bone {i} needs a positive finite length"),
                ));
            }
        }
        unique(self.groups.iter().map(|g| g.name.as_str()), "group")?;
        for (i, g) in self.groups.iter().enumerate() {
            if g.bone != bones.get(g.name.as_str()).copied() {
                return Err(Error(
                    "mapping",
                    format!("group {i} must map to its exact bone name or be unmatched"),
                ));
            }
        }
        self.validate_geometry()?;
        let w = &self.weights;
        if w.offsets.len() != self.positions.len() + 1 || w.groups.len() != w.values.len() {
            return Err(Error(
                "shape",
                "expected one weight span per vertex and one value per membership".into(),
            ));
        }
        offsets(&w.offsets, w.groups.len(), 0, "weights")?;
        for (v, span) in w.offsets.windows(2).enumerate() {
            let range = span[0] as usize..span[1] as usize;
            validate_row(
                v,
                self.groups.len(),
                range.map(|k| (w.groups[k], w.values[k])),
            )?;
        }
        Ok(())
    }

    fn validate_geometry(&self) -> Result<()> {
        let n = self.positions.len();
        if n == 0 || n > i32::MAX as usize {
            return Err(Error(
                "shape",
                "expected vertices addressable by signed 32-bit indices".into(),
            ));
        }
        for (v, p) in self.positions.iter().enumerate() {
            if !p.iter().all(|x| x.is_finite()) {
                return Err(Error(
                    "position",
                    format!("nonfinite position at vertex {v}"),
                ));
            }
        }
        for (e, pair) in self.edges.iter().enumerate() {
            if pair[0] == pair[1] || pair.iter().any(|&v| v as usize >= n) {
                return Err(Error("edge", format!("invalid endpoints of edge {e}")));
            }
        }
        offsets(&self.face_offsets, self.corners.len(), 3, "faces")?;
        for (c, &v) in self.corners.iter().enumerate() {
            if v as usize >= n {
                return Err(Error("corner", format!("corner {c} references vertex {v}")));
            }
        }
        let mut triangles = self.triangles.iter();
        for (face, p) in self.face_offsets.windows(2).enumerate() {
            for _ in 2..p[1] - p[0] {
                let Some([a, b, c]) = triangles.next() else {
                    return Err(Error(
                        "triangle",
                        format!("missing triangle for face {face}"),
                    ));
                };
                if a == b || b == c || c == a || [a, b, c].iter().any(|&&x| x < p[0] || x >= p[1]) {
                    return Err(Error(
                        "triangle",
                        format!("expected three distinct corners of face {face}"),
                    ));
                }
            }
        }
        if triangles.next().is_some() {
            return Err(Error("triangle", "extra triangles after last face".into()));
        }
        Ok(())
    }

    /// Convert a validated snapshot to absolute Z-up metres.
    pub fn world_positions(&self) -> Result<Vec<[f64; 3]>> {
        self.positions
            .iter()
            .enumerate()
            .map(|(i, p)| {
                let [x, y, z] = p.map(f64::from);
                let point = std::array::from_fn(|r| {
                    let [a, b, c, d] = self.mesh_world[r];
                    (a * x + b * y + c * z + d) * self.metres_per_unit
                });
                if point.iter().all(|x| x.is_finite()) {
                    Ok(point)
                } else {
                    Err(Error("position", format!("world overflow at vertex {i}")))
                }
            })
            .collect()
    }

    /// Resolve loop triangles into vertex triples, checking the index domains first.
    pub fn vertex_triangles(&self) -> Result<Vec<[u32; 3]>> {
        self.validate_geometry()?;
        Ok(self
            .triangles
            .iter()
            .map(|t| t.map(|c| self.corners[c as usize] as u32))
            .collect())
    }
}

fn validate_row(v: usize, groups: usize, row: impl Iterator<Item = (i32, f32)>) -> Result<()> {
    let mut last = -1;
    for (g, value) in row {
        if g <= last || g as usize >= groups {
            return Err(Error(
                "membership",
                format!("vertex {v} needs strictly increasing valid groups, got {g}"),
            ));
        }
        check_weight(v, g as usize, value)?;
        last = g;
    }
    Ok(())
}

fn check_weight(v: usize, g: usize, w: f32) -> Result<()> {
    if !(0.0..=1.0).contains(&w) {
        return Err(Error(
            "weight",
            format!("expected finite [0,1] at vertex {v}, group {g}"),
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_weight_spans_are_valid_but_empty_faces_are_not() {
        let boundaries = [0, 3, 3, 6];
        offsets(&boundaries, 6, 0, "weights").unwrap();
        assert_eq!(
            offsets(&boundaries, 6, 3, "faces").unwrap_err().0,
            "offsets"
        );
        offsets(&[0], 0, 3, "faces").unwrap();
        assert!(offsets(&[], 0, 3, "faces").is_err());
        assert!(offsets(&[0, i32::MIN, 3], 3, 0, "weights").is_err());
    }

    #[test]
    fn forward_transforms_allow_flat_axes_but_never_perspective() {
        let mut m = [[0.; 4]; 4];
        m[3][3] = 1.;
        matrix(&m, "mesh").unwrap();
        m[3][0] = 0.1;
        assert_eq!(matrix(&m, "mesh").unwrap_err().0, "transform");
    }
}
