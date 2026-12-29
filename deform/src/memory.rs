//! The only foreign call boundary. Addresses stay private to this crate.
use crate::ReadError;
use std::mem::align_of;

#[link(name = "kernel32")]
unsafe extern "system" {
    fn GetCurrentProcess() -> isize;
    fn ReadProcessMemory(
        process: isize,
        address: usize,
        out: *mut u8,
        size: usize,
        copied: *mut usize,
    ) -> i32;
}

// These are integer addresses, never Rust references into Blender storage.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(super) struct Address(usize);

impl Address {
    pub(super) fn new<T>(value: usize) -> Result<Self, ReadError> {
        if value == 0 || !value.is_multiple_of(align_of::<T>()) {
            return Err(ReadError::Address);
        }
        Ok(Self(value))
    }

    pub(super) fn field<T>(data: &[u8], offset: usize) -> Result<Self, ReadError> {
        let bytes = data[offset..offset + size_of::<usize>()]
            .try_into()
            .unwrap();
        Self::new::<T>(usize::from_ne_bytes(bytes))
    }

    pub(super) fn distance_from(self, base: Self) -> usize {
        self.0 - base.0
    }

    pub(super) fn read(self, offset: usize, dst: &mut [u8]) -> Result<(), ReadError> {
        let start = self.0.checked_add(offset).ok_or(ReadError::Address)?;
        start.checked_add(dst.len()).ok_or(ReadError::Address)?;
        let mut copied = 0;
        // SAFETY: the two output pointers are writable for their complete
        // lengths and live through the synchronous call. Windows checks
        // accessibility of the source range in this Blender process.
        let ok = unsafe {
            ReadProcessMemory(
                GetCurrentProcess(),
                start,
                dst.as_mut_ptr(),
                dst.len(),
                &mut copied,
            )
        };
        if ok == 0 || copied != dst.len() {
            return Err(ReadError::Copy);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_bad_addresses_and_extents() {
        assert!(Address::new::<usize>(0).is_err());
        assert!(Address::new::<usize>(4).is_err());
        assert!(Address::new::<i32>(4).is_ok());
        let mut dst = [0; 16];
        let last = Address::new::<usize>(usize::MAX - 7).unwrap();
        assert_eq!(last.read(8, &mut dst), Err(ReadError::Address));
        assert_eq!(last.read(0, &mut dst), Err(ReadError::Address));
        assert_eq!(
            Address::new::<usize>(8).unwrap().read(0, &mut dst),
            Err(ReadError::Copy)
        );
    }
}
