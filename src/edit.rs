use crate::{Error, Result, Snapshot, Weights, check_weight};

/// A replacement or removal for a single membership.
#[derive(Clone, Copy, Debug)]
pub struct Change {
    /// Vertex row in the original snapshot.
    pub vertex: usize,
    /// Vertex-group row, resolved independently of bone order.
    pub group: usize,
    /// `None` removes the membership. `Some(0.0)` keeps an explicit zero.
    pub value: Option<f32>,
}

/// A checked plan retaining the original state, expected weights and inverse.
#[derive(Debug)]
pub struct Edit {
    before: Snapshot,
    after: Weights,
    changes: Vec<Change>,
    // Same order and destinations as changes. None restores absence.
    previous: Vec<Option<f32>>,
}

impl Edit {
    /// Validate the original and bind changes to its exact state.
    /// Rejects evaluated data, duplicate destinations, invalid indices or weights,
    /// and changes to locked or unmapped groups.
    pub fn new(before: Snapshot, mut changes: Vec<Change>) -> Result<Self> {
        before.validate()?;
        if before.evaluated {
            return Err(Error(
                "evaluated",
                "recapture original data before editing".into(),
            ));
        }
        changes.sort_unstable_by_key(|c| (c.vertex, c.group));
        let mut last = None;
        for c in &changes {
            let key = (c.vertex, c.group);
            if Some(key) == last {
                return Err(Error(
                    "duplicate_edit",
                    format!("duplicate vertex/group {key:?}"),
                ));
            }
            last = Some(key);
            if c.vertex >= before.positions.len() || c.group >= before.groups.len() {
                return Err(Error("edit_index", format!("invalid vertex/group {key:?}")));
            }
            let g = &before.groups[c.group];
            if g.bone.is_none() || g.locked {
                return Err(Error(
                    "protected",
                    format!("group {:?} is locked or unmapped", g.name),
                ));
            }
            if let Some(w) = c.value {
                check_weight(c.vertex, c.group, w)?;
            }
        }

        let old = &before.weights;
        let mut after = Weights {
            offsets: Vec::with_capacity(old.offsets.len()),
            groups: Vec::with_capacity(old.groups.len()),
            values: Vec::with_capacity(old.values.len()),
        };
        after.offsets.push(0);
        let mut previous = Vec::with_capacity(changes.len());
        let mut pending = changes.iter().peekable();
        // Merge two ordered streams. Untouched rows pass through exactly.
        for (v, pair) in old.offsets.windows(2).enumerate() {
            let mut k = pair[0] as usize;
            let end = pair[1] as usize;
            while let Some(&&c) = pending.peek().filter(|c| c.vertex == v) {
                pending.next();
                let g = i32::try_from(c.group)
                    .map_err(|_| Error("edit_index", "group exceeds i32".into()))?;
                while k < end && old.groups[k] < g {
                    after.groups.push(old.groups[k]);
                    after.values.push(old.values[k]);
                    k += 1;
                }
                let original = if k < end && old.groups[k] == g {
                    k += 1;
                    Some(old.values[k - 1])
                } else {
                    None
                };
                previous.push(original);
                if let Some(w) = c.value {
                    after.groups.push(g);
                    after.values.push(w);
                }
            }
            after.groups.extend_from_slice(&old.groups[k..end]);
            after.values.extend_from_slice(&old.values[k..end]);
            after.offsets.push(
                i32::try_from(after.groups.len())
                    .map_err(|_| Error("shape", "too many memberships".into()))?,
            );
        }
        Ok(Self {
            before,
            after,
            changes,
            previous,
        })
    }

    /// Compare a fresh snapshot with the expected result (`after = true`)
    /// or the original state (before writing and after recovery).
    pub fn check(&self, current: &Snapshot, after: bool) -> Result<()> {
        self.check_target(current)?;
        let w = if after {
            &self.after
        } else {
            &self.before.weights
        };
        if current.weights != *w {
            return Err(Error(
                "stale",
                "memberships or weights changed, capture again".into(),
            ));
        }
        Ok(())
    }

    /// Compare everything except memberships and weights during recovery.
    /// Always use [`Self::check`] for the preflight and final verification.
    pub fn check_target(&self, current: &Snapshot) -> Result<()> {
        let s = &self.before;
        let field = if current.evaluated {
            "evaluated mesh"
        } else if current.ids != s.ids {
            "scene, object, mesh or armature identity"
        } else if current.binding != s.binding {
            "armature binding"
        } else if current.groups != s.groups {
            "group order, mapping or locks"
        } else if current.bones != s.bones {
            "rest bones"
        } else if current.mesh_world != s.mesh_world
            || current.rig_world != s.rig_world
            || current.metres_per_unit != s.metres_per_unit
        {
            "transform or units"
        } else if current.positions != s.positions {
            "positions"
        } else if current.edges != s.edges
            || current.corners != s.corners
            || current.triangles != s.triangles
            || current.face_offsets != s.face_offsets
        {
            "topology"
        } else {
            return Ok(());
        };
        Err(Error("stale", format!("{field} changed, capture again")))
    }

    /// Yield (group, optional replacement, vertex rows) for forward writes
    /// or for restoring original memberships (`undo = true`).
    pub fn batches(&self, undo: bool) -> impl Iterator<Item = (usize, Option<f32>, Vec<i32>)> {
        let mut batches = Vec::new();
        self.visit_batches(undo, |g, w, vertices| {
            batches.push((g, w, vertices.to_vec()))
        });
        batches.into_iter()
    }

    pub(crate) fn visit_batches(
        &self,
        undo: bool,
        mut emit: impl FnMut(usize, Option<f32>, &[i32]),
    ) {
        // A flat sort keeps the number of allocations independent of weight diversity.
        let mut keys: Vec<_> = self
            .changes
            .iter()
            .enumerate()
            .map(|(i, c)| {
                let value = if undo { self.previous[i] } else { c.value };
                (c.group as i32, value.map(f32::to_bits), c.vertex as i32)
            })
            .collect();
        keys.sort_unstable();
        let mut vertices = Vec::new();
        for rows in keys.chunk_by(|a, b| a.0 == b.0 && a.1 == b.1) {
            let (group, bits, _) = rows[0];
            vertices.clear();
            vertices.extend(rows.iter().map(|r| r.2));
            emit(group as usize, bits.map(f32::from_bits), &vertices);
        }
    }
}
