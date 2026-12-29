use crate::{Error, Group, Result, Snapshot, Weights, check_weight};

const MAX_GROUP_NAME_BYTES: usize = 63;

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

// A zero key means absent. Shifting the bits of a validated finite weight
// leaves both signed zeros distinct and keeps removals first in batch order.
// Only NaNs could overflow, and neither input accepts them.
#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
struct WeightKey(u32);

impl WeightKey {
    fn new(value: Option<f32>) -> Self {
        Self(value.map_or(0, |w| w.to_bits() + 1))
    }

    fn value(self) -> Option<f32> {
        self.0.checked_sub(1).map(f32::from_bits)
    }
}

#[derive(Clone, Copy)]
enum Stage {
    Full,
    Base,
    Middle,
}

impl Stage {
    fn weight(self, destination: WeightKey) -> WeightKey {
        // Match the two nine-bit steps in Python's _write_block.
        const BASE_SCALE: f32 = (1 << 9) as f32;
        const MIDDLE_SCALE: f32 = BASE_SCALE * BASE_SCALE;
        let scale = match self {
            Self::Full => return destination,
            Self::Base => BASE_SCALE,
            Self::Middle => MIDDLE_SCALE,
        };
        WeightKey::new(destination.value().map(|w| (w * scale).floor() / scale))
    }
}

#[derive(Debug)]
struct Delta {
    vertex: i32,
    group: i32,
    before: WeightKey,
    after: WeightKey,
}

impl Delta {
    fn destination(&self, undo: bool) -> WeightKey {
        if undo { self.before } else { self.after }
    }
}

/// A checked plan retaining the original state and reversible sparse changes.
#[derive(Debug)]
pub struct Edit {
    // Store one palette. Only its prefix existed before the edit.
    original_groups: usize,
    before: Snapshot,
    changes: Vec<Delta>,
}

impl Edit {
    #[cfg(feature = "python")]
    pub(crate) fn original(&self) -> (&Snapshot, usize) {
        (&self.before, self.original_groups)
    }

    #[cfg(feature = "python")]
    pub(crate) fn check_result_weights(&self, current: &Weights) -> Result<()> {
        self.check_weights(current, |_, c| c.after)
    }

    /// Validate the original and bind changes to its exact state.
    /// Rejects evaluated data, duplicate destinations, invalid indices or weights,
    /// and changes to locked or unmapped groups.
    pub fn new(before: Snapshot, changes: Vec<Change>) -> Result<Self> {
        Self::with_groups(before, vec![], changes)
    }

    /// Append approved (bone row, exact name) pairs in order before applying changes.
    /// The first new group index equals the original group count. Empty changes
    /// create a structural plan only. The caller chooses eligible bones.
    pub fn with_groups(
        mut before: Snapshot,
        additions: Vec<(usize, String)>,
        mut changes: Vec<Change>,
    ) -> Result<Self> {
        before.validate()?;
        if before.evaluated {
            return Err(Error(
                "evaluated",
                "recapture original data before editing".into(),
            ));
        }
        let original_groups = before.groups.len();
        for (bone, name) in additions {
            if name.len() > MAX_GROUP_NAME_BYTES
                || before.bones.get(bone).map(|b| &b.name) != Some(&name)
            {
                return Err(Error(
                    "mapping",
                    format!(
                        "expected exact bone name within {MAX_GROUP_NAME_BYTES} UTF-8 bytes at row {bone}"
                    ),
                ));
            }
            if before.groups.iter().any(|g| g.name == name) {
                return Err(Error(
                    "ambiguous",
                    format!("group {name:?} already exists or repeats"),
                ));
            }
            before.groups.push(Group {
                name,
                bone: Some(bone),
                locked: false,
            });
        }
        changes.sort_unstable_by_key(|c| (c.vertex, c.group));
        let old = &before.weights;
        let mut count = old.groups.len();
        let mut deltas = Vec::with_capacity(changes.len());
        let mut last = None;
        let mut k = 0;
        for c in &changes {
            let key = (c.vertex, c.group);
            if Some(key) == last {
                return Err(Error(
                    "duplicate_edit",
                    format!("duplicate vertex/group {key:?}"),
                ));
            }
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

            let group = i32::try_from(c.group)
                .map_err(|_| Error("edit_index", "group exceeds i32".into()))?;
            if last.is_none_or(|(vertex, _)| vertex != c.vertex) {
                k = old.offsets[c.vertex] as usize;
            }
            last = Some(key);
            let end = old.offsets[c.vertex + 1] as usize;
            while k < end && old.groups[k] < group {
                k += 1;
            }
            let previous = (k < end && old.groups[k] == group).then(|| old.values[k]);
            count = count - usize::from(previous.is_some()) + usize::from(c.value.is_some());
            deltas.push(Delta {
                vertex: c.vertex as i32,
                group,
                before: WeightKey::new(previous),
                after: WeightKey::new(c.value),
            });
        }
        if count > i32::MAX as usize {
            return Err(Error("shape", "too many memberships".into()));
        }
        Ok(Self {
            original_groups,
            before,
            changes: deltas,
        })
    }

    /// Compare a fresh snapshot with the expected result (`after = true`)
    /// or the original state (before writing and after recovery).
    pub fn check(&self, current: &Snapshot, after: bool) -> Result<()> {
        self.check_structure(current, if after { self.additions().len() } else { 0 })?;
        if after && !self.changes.is_empty() {
            return self.check_weights(&current.weights, |_, c| c.after);
        }
        if current.weights != self.before.weights {
            return Err(Self::stale_weights());
        }
        Ok(())
    }

    fn stale_weights() -> Error {
        Error(
            "stale",
            "memberships or weights changed, capture again".into(),
        )
    }

    // Merge the original rows and selected deltas directly against the
    // observed stream. Only the validated original supplies slice indices.
    fn check_weights(
        &self,
        current: &Weights,
        expected: impl Fn(usize, &Delta) -> WeightKey,
    ) -> Result<()> {
        let old = &self.before.weights;
        if current.offsets.len() != old.offsets.len()
            || current.offsets[0] != 0
            || current.groups.len() != current.values.len()
        {
            return Err(Self::stale_weights());
        }
        let mut observed = current
            .groups
            .iter()
            .copied()
            .zip(current.values.iter().copied());
        let mut pending = self.changes.iter().enumerate().peekable();
        for (vertex, span) in old.offsets.windows(2).enumerate() {
            let mut k = span[0] as usize;
            let end = span[1] as usize;
            while let Some((i, c)) = pending.next_if(|(_, c)| c.vertex as usize == vertex) {
                while k < end && old.groups[k] < c.group {
                    if observed.next() != Some((old.groups[k], old.values[k])) {
                        return Err(Self::stale_weights());
                    }
                    k += 1;
                }
                k += usize::from(c.before.value().is_some());
                if let Some(weight) = expected(i, c).value()
                    && observed.next() != Some((c.group, weight))
                {
                    return Err(Self::stale_weights());
                }
            }
            for j in k..end {
                if observed.next() != Some((old.groups[j], old.values[j])) {
                    return Err(Self::stale_weights());
                }
            }
            if current.offsets[vertex + 1] as usize != current.groups.len() - observed.len() {
                return Err(Self::stale_weights());
            }
        }
        if observed.len() != 0 {
            return Err(Self::stale_weights());
        }
        Ok(())
    }

    /// Planned groups in append order.
    pub fn additions(&self) -> &[Group] {
        &self.before.groups[self.original_groups..]
    }

    /// Compare the original structure except memberships and weights during recovery.
    /// Always use [`Self::check`] for the preflight and final verification.
    pub fn check_target(&self, current: &Snapshot) -> Result<()> {
        self.check_structure(current, 0)
    }

    /// Check an intermediate append or removal with original weights.
    pub fn check_prefix(&self, current: &Snapshot, appended: usize) -> Result<()> {
        self.check_structure(current, appended)?;
        if current.weights != self.before.weights {
            return Err(Error(
                "stale",
                "weights changed during group mutation".into(),
            ));
        }
        Ok(())
    }

    /// Validate the exact intermediate state after the listed weight writes
    /// completed, with the entire planned palette present. Only for recovery.
    pub fn check_progress(
        &self,
        current: &Snapshot,
        undo: bool,
        written: &[(usize, i32)],
    ) -> Result<()> {
        self.check_progress_iter(current, undo, written.iter().copied(), [], [])
    }

    pub(crate) fn check_progress_iter(
        &self,
        current: &Snapshot,
        undo: bool,
        written: impl Iterator<Item = (usize, i32)>,
        base: impl IntoIterator<Item = (usize, i32)>,
        middle: impl IntoIterator<Item = (usize, i32)>,
    ) -> Result<()> {
        self.check_structure(current, self.additions().len())?;
        let mut done = vec![None; self.changes.len()];
        let entries = written
            .map(|id| (id, Stage::Full))
            .chain(base.into_iter().map(|id| (id, Stage::Base)))
            .chain(middle.into_iter().map(|id| (id, Stage::Middle)));
        for ((group, vertex), stage) in entries {
            let i = self
                .changes
                .binary_search_by_key(&(vertex, group), |c| (c.vertex, c.group as usize))
                .map_err(|_| Error("progress", "unplanned destination".into()))?;
            if !matches!(stage, Stage::Full) && self.changes[i].destination(undo).value().is_none()
            {
                return Err(Error("progress", "cannot split a removal".into()));
            }
            if done[i].replace(stage).is_some() {
                return Err(Error("progress", "repeated destination".into()));
            }
        }
        // Derive intermediate values from the immutable plan. The journal
        // identifies completed calls, never supplies replacement weights.
        self.check_weights(&current.weights, |i, c| match done[i] {
            None => c.destination(!undo),
            Some(stage) => stage.weight(c.destination(undo)),
        })
    }

    fn check_structure(&self, current: &Snapshot, appended: usize) -> Result<()> {
        let s = &self.before;
        let field = if current.evaluated {
            "evaluated mesh"
        } else if current.ids != s.ids {
            "scene, object, mesh or armature identity"
        } else if current.binding != s.binding {
            "armature binding"
        } else if appended > self.additions().len()
            || current.groups != s.groups[..self.original_groups + appended]
        {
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
            .map(|c| (c.group, c.destination(undo), c.vertex))
            .collect();
        keys.sort_unstable();
        let mut vertices = Vec::new();
        for rows in keys.chunk_by(|a, b| a.0 == b.0 && a.1 == b.1) {
            let (group, bits, _) = rows[0];
            vertices.clear();
            vertices.extend(rows.iter().map(|r| r.2));
            emit(group as usize, bits.value(), &vertices);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{Delta, Stage, WeightKey};

    #[test]
    fn exact_write_prefixes_fit_the_existing_progress_budget() {
        assert_eq!(size_of::<Option<Stage>>(), size_of::<bool>());
        for exp in 1..127 {
            for mantissa in [0, 1, 0x123456, 0x7ffffe, 0x7fffff] {
                let w = f32::from_bits(exp << 23 | mantissa);
                let key = WeightKey::new(Some(w));
                let base = Stage::Base.weight(key).value().unwrap();
                let middle = Stage::Middle.weight(key).value().unwrap();
                assert!(base <= middle && middle <= w);
                assert_eq!((base + (middle - base)).to_bits(), middle.to_bits());
                assert_eq!((middle + (w - middle)).to_bits(), w.to_bits());
                assert_eq!(Stage::Full.weight(key), key);
            }
        }
    }

    #[test]
    fn compact_deltas_preserve_absence_and_exact_weight_bits() {
        assert_eq!(size_of::<Delta>(), 16);
        let absent = WeightKey::new(None);
        assert!(absent.value().is_none());
        for w in [-0., 0., f32::from_bits(1), f32::MIN_POSITIVE, 0.125, 1.] {
            let key = WeightKey::new(Some(w));
            assert!(key > absent);
            assert_eq!(key.value().unwrap().to_bits(), w.to_bits());
        }
    }
}
