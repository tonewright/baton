//! Layouts verified against the SDNA of factory files from these releases.
use crate::{ReadError, int, memory::Address};

#[derive(Clone, Copy)]
pub(super) struct Layout {
    session_uid: usize,
    verts_num: usize,
    vert_data: usize,
    layer_size: usize,
    layer_data: usize,
}

const LTS: Layout = Layout {
    session_uid: 132,
    verts_num: 256,
    vert_data: 304,
    layer_size: 120,
    layer_data: 104,
};
const V51: Layout = Layout {
    session_uid: 324,
    verts_num: 432,
    vert_data: 480,
    layer_size: 112,
    layer_data: 96,
};

pub(super) fn select(
    version: (u32, u32, u32),
    hash: &[u8],
    date: &[u8],
    time: &[u8],
) -> Option<Layout> {
    match (version, hash, date, time) {
        ((4, 5, 9), b"8bf95cbd38d1", b"2026-04-21", b"01:33:45") => Some(LTS),
        ((5, 1, 2), b"ec6e62d40fa9", b"2026-05-19", b"01:37:34") => Some(V51),
        _ => None,
    }
}

// Shared offsets within ID, CustomData and CustomDataLayer on both builds.
const ID_NAME: usize = 40;
const CD_MDEFORMVERT: i32 = 2;
const TYPE_MAP: usize = 8;
const DEFORM_INDEX: usize = TYPE_MAP + CD_MDEFORMVERT as usize * size_of::<i32>();
const TOTAL_LAYERS: usize = 220;
const MAX_LAYERS: usize = 224;
const CUSTOM_HEADER: usize = MAX_LAYERS + size_of::<i32>();
const ACTIVE: usize = 12;

impl Layout {
    pub(super) fn deform_layer(
        self,
        mesh: Address,
        uid: u64,
        vertices: usize,
    ) -> Result<Option<Address>, ReadError> {
        let mut header = [0; V51.vert_data + CUSTOM_HEADER];
        mesh.read(0, &mut header[..self.vert_data + CUSTOM_HEADER])?;
        if &header[ID_NAME..ID_NAME + 2] != b"ME"
            || int(&header, self.session_uid) as u64 != uid
            || int(&header, self.verts_num) as usize != vertices
        {
            return Err(ReadError::Identity);
        }

        let custom = &header[self.vert_data..];
        let index = int(custom, DEFORM_INDEX);
        let total = int(custom, TOTAL_LAYERS);
        if total < 0 || total > int(custom, MAX_LAYERS) || index < -1 || index >= total {
            return Err(ReadError::Layer);
        }
        if total == 0 {
            return Ok(None);
        }
        let layers = Address::field::<usize>(custom, 0)?;
        if index == -1 {
            // Confirm absence through RNA rather than trusting a missing layer.
            return Ok(None);
        }
        let mut data = [0; LTS.layer_size];
        layers.read(
            index as usize * self.layer_size,
            &mut data[..self.layer_size],
        )?;
        // Blender adds the active offset to the type map index. The deform
        // layer is a singleton, so any other offset is inconsistent.
        if int(&data, 0) != CD_MDEFORMVERT || int(&data, ACTIVE) != 0 {
            return Err(ReadError::Layer);
        }
        Address::field::<usize>(&data, self.layer_data).map(Some)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn another_build_at_the_same_commit_is_not_eligible() {
        assert!(select((5, 1, 2), b"ec6e62d40fa9", b"2026-05-19", b"01:37:35").is_none());
        assert!(select((4, 5, 9), b"unknown", b"2026-04-21", b"01:33:45").is_none());
    }

    #[repr(align(8))]
    struct Aligned<const N: usize>([u8; N]);

    fn set(data: &mut [u8], offset: usize, value: i32) {
        data[offset..][..4].copy_from_slice(&value.to_ne_bytes());
    }

    #[test]
    fn only_a_consistent_missing_layer_can_decline() {
        for layout in [LTS, V51] {
            let mut mesh = Aligned([0; V51.vert_data + CUSTOM_HEADER]);
            let ptr = Address::new::<usize>(mesh.0.as_ptr() as usize).unwrap();
            let read = || layout.deform_layer(ptr, 7, 10);
            mesh.0[ID_NAME..][..2].copy_from_slice(b"ME");
            set(&mut mesh.0, layout.session_uid, 7);
            set(&mut mesh.0, layout.verts_num, 10);
            let custom = &mut mesh.0[layout.vert_data..];
            set(custom, DEFORM_INDEX, -1);
            assert!(matches!(read(), Ok(None)));
            assert!(layout.deform_layer(ptr, 8, 10).is_err());
            assert!(layout.deform_layer(ptr, 7, 11).is_err());
            set(custom, TOTAL_LAYERS, 1);
            assert!(matches!(read(), Err(ReadError::Layer)));
            set(custom, MAX_LAYERS, 1);
            assert!(matches!(read(), Err(ReadError::Address)));
            let vertex = [0usize; 2];
            let mut layer = Aligned([0; LTS.layer_size]);
            custom[..8].copy_from_slice(&(layer.0.as_ptr() as usize).to_ne_bytes());
            set(custom, DEFORM_INDEX, 1);
            assert!(matches!(read(), Err(ReadError::Layer)));
            set(custom, DEFORM_INDEX, 0);
            assert!(matches!(read(), Err(ReadError::Layer)));
            set(&mut layer.0, 0, CD_MDEFORMVERT);
            assert!(matches!(read(), Err(ReadError::Address)));
            layer.0[layout.layer_data..][..8]
                .copy_from_slice(&(vertex.as_ptr() as usize).to_ne_bytes());
            assert!(matches!(read(), Ok(Some(_))));
            set(&mut layer.0, ACTIVE, 1);
            assert!(matches!(read(), Err(ReadError::Layer)));
        }
    }
}
