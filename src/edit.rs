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

#[derive(Clone, Copy, PartialEq)]
enum Stage {
    Full = 1,
    Base,
    Middle,
}

// Zero means the destination is still at entry. Four states fit in two
// bits, so recovery needs no expanded copy of the changes or weights.
struct Progress {
    undo: bool,
    stages: Vec<u8>,
}

impl Progress {
    fn new(undo: bool, len: usize) -> Self {
        Self {
            undo,
            stages: vec![0; len.div_ceil(4)],
        }
    }

    fn record(&mut self, i: usize, stage: Stage) -> Result<()> {
        let shift = 2 * (i % 4);
        let byte = &mut self.stages[i / 4];
        if *byte & (3 << shift) != 0 {
            return Err(Error("progress", "repeated destination".into()));
        }
        *byte |= (stage as u8) << shift;
        Ok(())
    }

    fn weight(&self, i: usize, change: &Delta) -> WeightKey {
        let bits = (self.stages[i / 4] >> (2 * (i % 4))) & 3;
        match bits {
            0 => change.destination(!self.undo),
            n if n == Stage::Full as u8 => change.destination(self.undo),
            n if n == Stage::Base as u8 => Stage::Base.weight(change.destination(self.undo)),
            _ => Stage::Middle.weight(change.destination(self.undo)),
        }
    }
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

// Journal entries arrive in write order, often scattered across the plan.
// Bound each search by a vertex interval. Size the directory by changes,
// even when a few vertices span a very large mesh.
struct ChangeIndex {
    first: i32,
    shift: u32,
    offsets: Vec<u32>,
}

impl ChangeIndex {
    fn new(changes: &[Delta]) -> Option<Self> {
        // At most a quarter byte per change plus one end offset.
        const CHANGES_PER_INTERVAL: usize = 16;
        let end = u32::try_from(changes.len()).ok()?;
        let first = changes.first()?.vertex;
        let span = (changes.last()?.vertex - first) as usize + 1;
        let intervals = (changes.len() / CHANGES_PER_INTERVAL).max(1);
        // A power of two keeps division out of the per-entry lookup.
        let width = span.div_ceil(intervals).next_power_of_two();
        let shift = width.trailing_zeros();
        let mut offsets = Vec::with_capacity(span.div_ceil(width) + 1);
        for (i, c) in changes.iter().enumerate() {
            let interval = (c.vertex - first) as usize >> shift;
            while offsets.len() <= interval {
                offsets.push(i as u32);
            }
        }
        offsets.push(end);
        Some(Self {
            first,
            shift,
            offsets,
        })
    }

    fn range(&self, vertex: i32) -> std::ops::Range<usize> {
        if vertex < self.first {
            return 0..0;
        }
        let interval = (vertex - self.first) as usize >> self.shift;
        match self.offsets.get(interval..) {
            Some(&[start, end, ..]) => start as usize..end as usize,
            _ => 0..0,
        }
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

// A forward cursor over the immutable plan. Both live Blender rows and
// owned snapshots use this merge, including partially written blocks.
pub(crate) struct ExpectedRows<'a> {
    old: &'a Weights,
    changes: &'a [Delta],
    next: usize,
    progress: Option<Progress>,
}

impl<'a> ExpectedRows<'a> {
    pub(crate) fn original(old: &'a Weights) -> Self {
        Self {
            old,
            changes: &[],
            next: 0,
            progress: None,
        }
    }

    pub(crate) fn len(&self) -> usize {
        self.old.offsets.len() - 1
    }

    #[cfg(feature = "python")]
    pub(crate) fn original_offsets(&self) -> &'a [i32] {
        &self.old.offsets
    }

    // Called once per vertex in order. Only validated original offsets
    // index the plan. Exhaust each observed row, including empty rows.
    fn matches(&mut self, vertex: usize, mut observed: impl Iterator<Item = (i32, f32)>) -> bool {
        let old = self.old;
        let mut k = old.offsets[vertex] as usize;
        let end = old.offsets[vertex + 1] as usize;
        while let Some(c) = self.changes.get(self.next)
            && c.vertex as usize == vertex
        {
            while k < end && old.groups[k] < c.group {
                if observed.next() != Some((old.groups[k], old.values[k])) {
                    return false;
                }
                k += 1;
            }
            k += usize::from(c.before.value().is_some());
            let weight = match &self.progress {
                None => c.after,
                Some(progress) => progress.weight(self.next, c),
            };
            self.next += 1;
            if let Some(weight) = weight.value()
                && observed.next() != Some((c.group, weight))
            {
                return false;
            }
        }
        for j in k..end {
            if observed.next() != Some((old.groups[j], old.values[j])) {
                return false;
            }
        }
        observed.next().is_none()
    }

    #[cfg(feature = "python")]
    pub(crate) fn check_row(
        &mut self,
        vertex: usize,
        groups: usize,
        row: &[(i32, f32)],
    ) -> Result<()> {
        if self.matches(vertex, row.iter().copied()) {
            return Ok(());
        }
        // A match inherits validation from the plan. Diagnose a mismatch
        // using exactly the observed row, never a later read.
        crate::validate_row(vertex, groups, row.iter().copied())?;
        Err(Edit::stale_weights())
    }

    pub(crate) fn check(mut self, current: &Weights) -> Result<()> {
        if current.offsets.len() != self.len() + 1
            || current.offsets[0] != 0
            || current.groups.len() != current.values.len()
            || current.offsets[self.len()] as usize != current.groups.len()
        {
            return Err(Edit::stale_weights());
        }
        for (vertex, span) in current.offsets.windows(2).enumerate() {
            let range = span[0] as usize..span[1] as usize;
            let groups = current
                .groups
                .get(range.clone())
                .ok_or_else(Edit::stale_weights)?;
            let row = groups
                .iter()
                .copied()
                .zip(current.values[range].iter().copied());
            if !self.matches(vertex, row) {
                return Err(Edit::stale_weights());
            }
        }
        Ok(())
    }
}

impl Edit {
    #[cfg(feature = "python")]
    pub(crate) fn snapshot(&self) -> &Snapshot {
        &self.before
    }

    pub(crate) fn groups_at(&self, appended: usize) -> Result<&[Group]> {
        if appended > self.additions().len() {
            return Err(Error(
                "stale",
                "group order, mapping or locks changed, capture again".into(),
            ));
        }
        Ok(&self.before.groups[..self.original_groups + appended])
    }

    pub(crate) fn rows(&self, after: bool) -> ExpectedRows<'_> {
        let mut rows = ExpectedRows::original(&self.before.weights);
        if after {
            rows.changes = &self.changes;
        }
        rows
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
            return self.rows(true).check(&current.weights);
        }
        if current.weights != self.before.weights {
            return Err(Self::stale_weights());
        }
        Ok(())
    }

    pub(crate) fn stale_weights() -> Error {
        Error(
            "stale",
            "memberships or weights changed, capture again".into(),
        )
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
        self.check_structure(current, self.additions().len())?;
        self.progress_rows(undo, written.iter().copied(), [], [])?
            .check(&current.weights)
    }

    pub(crate) fn progress_rows(
        &self,
        undo: bool,
        written: impl Iterator<Item = (usize, i32)>,
        base: impl IntoIterator<Item = (usize, i32)>,
        middle: impl IntoIterator<Item = (usize, i32)>,
    ) -> Result<ExpectedRows<'_>> {
        let mut entries = written
            .map(|id| (id, Stage::Full))
            .chain(base.into_iter().map(|id| (id, Stage::Base)))
            .chain(middle.into_iter().map(|id| (id, Stage::Middle)))
            .peekable();
        if entries.peek().is_none() {
            return Ok(self.rows(undo));
        }
        let mut done = Progress::new(undo, self.changes.len());
        let mut index = None;
        for (n, ((group, vertex), stage)) in entries.enumerate() {
            // A short prefix is cheaper to search directly. Build the index
            // only once enough random lookups justify a pass over the plan.
            const MIN_LOOKUPS: usize = 32;
            const CHANGES_PER_LOOKUP: usize = 64;
            if n == MIN_LOOKUPS.max(self.changes.len() / CHANGES_PER_LOOKUP) {
                index = ChangeIndex::new(&self.changes);
            }
            let range = match &index {
                Some(index) => index.range(vertex),
                None => 0..self.changes.len(),
            };
            let i = self.changes[range.clone()]
                .binary_search_by_key(&(vertex, group), |c| (c.vertex, c.group as usize))
                .map_err(|_| Error("progress", "unplanned destination".into()))?
                + range.start;
            if stage != Stage::Full && self.changes[i].destination(undo).value().is_none() {
                return Err(Error("progress", "cannot split a removal".into()));
            }
            done.record(i, stage)?;
        }
        // Derive intermediate values from the immutable plan. The journal
        // identifies completed calls, never supplies replacement weights.
        let mut rows = self.rows(true);
        rows.progress = Some(done);
        Ok(rows)
    }

    pub(crate) fn check_structure(&self, current: &Snapshot, appended: usize) -> Result<()> {
        let s = &self.before;
        let field = if let Some(field) = s.metadata_difference(current, self.groups_at(appended)?) {
            field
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
    use super::{Delta, Progress, Stage, WeightKey};

    #[test]
    fn adjacent_journal_stages_do_not_alias() {
        let change = Delta {
            vertex: 0,
            group: 0,
            before: WeightKey::new(Some(0.1234567)),
            after: WeightKey::new(Some(0.7654321)),
        };
        for undo in [true, false] {
            let mut progress = Progress::new(undo, 257);
            let mut expected = vec![change.destination(!undo); 257];
            for i in (0..257).rev() {
                let stage = match i % 5 {
                    0 => continue,
                    1 => Stage::Base,
                    2 => Stage::Middle,
                    _ => Stage::Full,
                };
                progress.record(i, stage).unwrap();
                expected[i] = stage.weight(change.destination(undo));
                assert!(progress.record(i, Stage::Base).is_err());
            }
            for (i, weight) in expected.into_iter().enumerate() {
                assert_eq!(progress.weight(i, &change), weight);
            }
        }
    }

    #[test]
    fn exact_write_prefixes_fit_the_existing_progress_budget() {
        assert_eq!(Progress::new(false, 33).stages.len(), 9);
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
