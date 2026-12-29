//! Validate the write journal against immutable deltas before checking live rows.
use super::{Delta, WeightKey};
use crate::{Error, Result};

#[derive(Clone, Copy, PartialEq)]
enum Stage {
    Full = 1,
    Base,
    Middle,
}

// Zero means the destination is still at entry. Four states fit in two
// bits, so recovery needs no expanded copy of the changes or weights.
pub(super) struct Progress {
    undo: bool,
    stages: Vec<u8>,
}

impl Progress {
    fn new(undo: bool, len: usize) -> Result<Self> {
        let bytes = len.div_ceil(4);
        let mut stages = Vec::new();
        stages
            .try_reserve_exact(bytes)
            .map_err(|_| Error("memory", "cannot allocate recovery stages".into()))?;
        stages.resize(bytes, 0);
        Ok(Self { undo, stages })
    }

    pub(super) fn from_writes(
        changes: &[Delta],
        undo: bool,
        written: impl Iterator<Item = (usize, i32)>,
        base: impl IntoIterator<Item = (usize, i32)>,
        middle: impl IntoIterator<Item = (usize, i32)>,
    ) -> Result<Option<Self>> {
        let mut entries = written
            .map(|id| (id, Stage::Full))
            .chain(base.into_iter().map(|id| (id, Stage::Base)))
            .chain(middle.into_iter().map(|id| (id, Stage::Middle)))
            .peekable();
        if entries.peek().is_none() {
            return Ok(None);
        }
        let mut done = Self::new(undo, changes.len())?;
        let mut index = None;
        for (n, ((group, vertex), stage)) in entries.enumerate() {
            // A short prefix is cheaper to search directly. Build the index
            // only once enough random lookups justify a pass over the plan.
            const MIN_LOOKUPS: usize = 32;
            const CHANGES_PER_LOOKUP: usize = 64;
            if n == MIN_LOOKUPS.max(changes.len() / CHANGES_PER_LOOKUP) {
                index = ChangeIndex::new(changes);
            }
            let range = match &index {
                Some(index) => index.range(vertex),
                None => 0..changes.len(),
            };
            let i = changes[range.clone()]
                .binary_search_by_key(&(vertex, group), |c| (c.vertex, c.group as usize))
                .map_err(|_| Error("progress", "unplanned destination".into()))?
                + range.start;
            if stage != Stage::Full && changes[i].destination(undo).value().is_none() {
                return Err(Error("progress", "cannot split a removal".into()));
            }
            done.record(i, stage)?;
        }
        Ok(Some(done))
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

    pub(super) fn weight(&self, i: usize, change: &Delta) -> WeightKey {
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
        // This directory is optional. On allocation failure keep searching
        // the immutable plan directly and still validate every entry.
        let mut offsets = Vec::new();
        offsets.try_reserve_exact(span.div_ceil(width) + 1).ok()?;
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
            let mut progress = Progress::new(undo, 257).unwrap();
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
        assert_eq!(Progress::new(false, 33).unwrap().stages.len(), 9);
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
}
