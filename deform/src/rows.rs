//! Batch nearby deform allocations, then replay rows in original vertex order.
use crate::{Address, ReadError, descriptors, int};
use pyo3::exceptions::PyMemoryError;
use pyo3::prelude::*;
use std::ops::Range;

// Each MDeformWeight holds an i32 group and an f32 value.
const WEIGHT: usize = 8;
// Bound descriptor and indexing scratch to 12 KiB, plus 16 KiB of payload.
const BLOCK: usize = 256;
const PAYLOAD: usize = 16 * 1024;
// Observed spacing between neighboring small allocations on qualified hosts.
// Only row slices are decoded. Bytes between them are never exposed.
const MAX_GAP: usize = 16;

struct Batch {
    // Sort only the copy requests. Ranges stay in vertex order, including
    // empty rows. Each starts at zero until fill assigns its position.
    requests: Vec<(Address, usize)>,
    ranges: Vec<Range<usize>>,
    budget: usize,
    bytes: Vec<u8>,
    row: Vec<(i32, f32)>,
}

impl Batch {
    fn new(vertices: usize) -> Self {
        let capacity = vertices.min(BLOCK);
        Self {
            requests: Vec::with_capacity(capacity),
            ranges: Vec::with_capacity(capacity),
            budget: 0,
            bytes: Vec::new(),
            row: Vec::new(),
        }
    }

    fn push(&mut self, storage: Option<Address>, size: usize) {
        if let Some(address) = storage {
            // Reserve the largest possible gap before each additional copy.
            if !self.requests.is_empty() {
                self.budget += MAX_GAP;
            }
            self.budget += size;
            self.requests.push((address, self.ranges.len()));
        }
        self.ranges.push(0..size);
    }

    fn fill(
        &mut self,
        mut read: impl FnMut(Address, &mut [u8]) -> Result<(), ReadError>,
    ) -> Result<(), ReadError> {
        self.requests.sort_unstable_by_key(|r| r.0);
        let mut pending = self.requests.as_slice();
        let mut used = 0;
        while let Some(&(base, _)) = pending.first() {
            let mut size = 0;
            let mut count = 0;
            for &(address, index) in pending {
                let offset = address.distance_from(base);
                // Never bridge a large hole or combine overlapping spans.
                if offset < size || offset - size > MAX_GAP {
                    break;
                }
                let range = &mut self.ranges[index];
                size = offset + range.len();
                *range = used + offset..used + size;
                count += 1;
            }
            read(base, &mut self.bytes[used..used + size])?;
            used += size;
            pending = &pending[count..];
        }
        Ok(())
    }

    fn flush(
        &mut self,
        start: usize,
        check: &mut impl FnMut(usize, &[(i32, f32)]) -> PyResult<()>,
    ) -> PyResult<()> {
        if self.budget > self.bytes.len() {
            // Grow geometrically for sparse rows. Only an isolated wide row
            // may exceed the normal copy budget, and it needs no padding.
            let size = if self.budget > PAYLOAD {
                self.budget
            } else {
                self.budget.next_power_of_two()
            };
            self.bytes
                .try_reserve_exact(size - self.bytes.len())
                .map_err(|_| PyMemoryError::new_err("deform row bytes"))?;
            self.bytes.resize(size, 0);
        }
        self.fill(|base, dst| base.read(0, dst))?;
        for (i, range) in self.ranges.drain(..).enumerate() {
            let pairs = self.bytes[range].as_chunks::<WEIGHT>().0;
            let decode = |w: &[u8; WEIGHT]| (int(w, 0), f32::from_bits(int(w, 4) as u32));
            match pairs {
                [] => check(start + i, &[])?,
                [one] => check(start + i, &[decode(one)])?,
                _ => {
                    self.row.clear();
                    self.row
                        .try_reserve(pairs.len())
                        .map_err(|_| PyMemoryError::new_err("deform row values"))?;
                    self.row.extend(pairs.iter().map(decode));
                    self.row.sort_unstable_by_key(|x| x.0);
                    check(start + i, &self.row)?;
                }
            }
        }
        self.requests.clear();
        self.budget = 0;
        Ok(())
    }
}

pub(super) fn read_rows(
    base: Address,
    vertices: usize,
    groups: usize,
    mut check: impl FnMut(usize, &[(i32, f32)]) -> PyResult<()>,
) -> PyResult<()> {
    let mut batch = Batch::new(vertices);
    descriptors::<BLOCK>(base, vertices, groups, |i, storage, len| {
        let size = len * WEIGHT;
        if !batch.ranges.is_empty() && batch.budget + size + MAX_GAP > PAYLOAD {
            batch.flush(i - batch.ranges.len(), &mut check)?;
        }
        batch.push(storage, size);
        let end = i + 1;
        if end.is_multiple_of(BLOCK) || end == vertices {
            batch.flush(end - batch.ranges.len(), &mut check)?;
        }
        Ok(())
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn address(ptr: usize) -> Address {
        Address::new::<i32>(ptr).unwrap()
    }

    #[test]
    fn coalesce_only_nearby_disjoint_spans() {
        // Reverse and interleaved rows, one gap exactly at the limit, an
        // empty vertex, a larger gap and an overlapping pair of requests.
        let mut batch = Batch::new(6);
        for (start, size) in [(96, 8), (32, 8), (0, 0), (40, 16), (8, 8), (100, 8)] {
            batch.push((size != 0).then(|| address(start)), size);
        }
        batch.bytes.resize(batch.budget, 0);
        let mut copies = vec![];
        batch
            .fill(|base, dst| {
                copies.push((base.distance_from(address(8)), dst.len()));
                Ok(())
            })
            .unwrap();
        assert_eq!(copies, [(0, 48), (88, 8), (92, 8)]);
        assert_eq!(batch.ranges, [48..56, 24..32, 0..0, 32..48, 0..8, 56..64]);
    }

    #[test]
    fn preserve_vertex_order_and_ignore_gap_bytes() {
        // Poison unused words. Include a reversed two-weight row and a
        // negative zero, which must survive capture with its original bits.
        let mut weights = [u32::MAX; 12];
        weights[..4].copy_from_slice(&[4, 0.5f32.to_bits(), 0, 0.25f32.to_bits()]);
        weights[8..10].copy_from_slice(&[3, (-0.0f32).to_bits()]);
        let ptr = weights.as_ptr() as usize;
        let descriptors = [[ptr + 32, 1], [0, 0], [ptr, 2]];
        let mut seen = 0;
        read_rows(address(descriptors.as_ptr() as usize), 3, 5, |i, row| {
            assert_eq!(i, seen);
            match i {
                0 => {
                    assert_eq!(row, &[(3, 0.0)]);
                    assert_eq!(row[0].1.to_bits(), (-0.0f32).to_bits());
                }
                1 => assert!(row.is_empty()),
                2 => assert_eq!(row, &[(0, 0.25), (4, 0.5)]),
                _ => panic!("extra vertex"),
            }
            seen += 1;
            Ok(())
        })
        .unwrap();
        assert_eq!(seen, 3);
    }

    #[test]
    fn split_on_payload_capacity_and_allow_one_oversized_row() {
        let width = PAYLOAD / WEIGHT + 1;
        let weights: Vec<_> = (0..width as u32).map(|g| [g, 0.25f32.to_bits()]).collect();
        let ptr = weights.as_ptr() as usize;
        let lengths = [2, width, 0, width - 1, 1, width / 2, width / 2, 0];
        let table = lengths.map(|n| [ptr, n]);
        let mut seen = 0;
        read_rows(
            address(table.as_ptr() as usize),
            table.len(),
            width,
            |i, row| {
                assert_eq!(i, seen);
                assert_eq!(row.len(), lengths[i]);
                assert!(row.iter().enumerate().all(|(g, &v)| v == (g as i32, 0.25)));
                seen += 1;
                Ok(())
            },
        )
        .unwrap();
        assert_eq!(seen, table.len());
    }

    #[test]
    fn failed_payload_copy_never_publishes_partial_or_previous_bytes() {
        let weight = [0u32, 0.5f32.to_bits()];
        let mut table = vec![[weight.as_ptr() as usize, 1]; BLOCK + 2];
        // Last span overflows. Do not retry or publish the successful
        // first copy of the second batch after this failure.
        table[BLOCK + 1][0] = usize::MAX - 3;
        let mut seen = 0;
        let result = read_rows(
            address(table.as_ptr() as usize),
            table.len(),
            1,
            |i, row| {
                assert_eq!(i, seen);
                assert_eq!(row, &[(0, 0.5)]);
                seen += 1;
                Ok(())
            },
        );
        assert!(result.is_err());
        assert_eq!(seen, BLOCK);
    }
}
