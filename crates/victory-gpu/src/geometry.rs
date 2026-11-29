//! Checked input-assembler ranges shared by live draws and offline replay.

use std::ops::Range;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum IndexError {
    Format,
    Alignment,
    OutsideView,
}

/// Byte range read by a direct indexed draw, relative to its bound view.
/// The addresses of vertex data depend on the index values and base vertex.
pub(crate) fn index_read(
    address: u64,
    size: u32,
    format: u32,
    first: u32,
    count: u32,
) -> Result<Range<u64>, IndexError> {
    let width = match format {
        57 => 2, // DXGI_FORMAT_R16_UINT
        42 => 4, // DXGI_FORMAT_R32_UINT
        _ => return Err(IndexError::Format),
    };
    if !address.is_multiple_of(width) {
        return Err(IndexError::Alignment);
    }
    let start = u64::from(first) * width;
    let end = start + u64::from(count) * width;
    if end > u64::from(size) || address.checked_add(end).is_none() {
        return Err(IndexError::OutsideView);
    }
    Ok(start..end)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn computes_native_index_byte_ranges_without_wrapping() {
        assert_eq!(index_read(0x1000, 128, 57, 4, 8), Ok(8..24));
        assert_eq!(index_read(0x1000, 128, 42, 8, 24), Ok(32..128));
        assert_eq!(index_read(0x1000, 128, 42, 32, 0), Ok(128..128));
        assert_eq!(
            index_read(0x1000, 128, 42, u32::MAX, 5),
            Err(IndexError::OutsideView)
        );
        assert_eq!(
            index_read(u64::MAX - 3, 128, 42, 0, 1),
            Err(IndexError::OutsideView)
        );
        assert_eq!(
            index_read(0x1002, 128, 42, 0, 1),
            Err(IndexError::Alignment)
        );
        assert_eq!(index_read(0x1000, 128, 28, 0, 1), Err(IndexError::Format));
    }

    #[test]
    fn partial_refresh_preserves_vertex_lookup_for_submeshes() {
        for (format, width) in [(57, 2), (42, 4)] {
            let current: Vec<u8> = [100u32, 101, 9, 7, 8, 102]
                .into_iter()
                .flat_map(|index| index.to_le_bytes().into_iter().take(width))
                .collect();
            let range = index_read(0x1000, current.len() as u32, format, 2, 3).unwrap();
            let range = range.start as usize..range.end as usize;
            let mut host = vec![0xCC; current.len()];
            host[range.clone()].copy_from_slice(&current[range.clone()]);
            let vertices: Vec<_> = host[range]
                .chunks_exact(width)
                .map(|bytes| {
                    let mut index = [0; 4];
                    index[..width].copy_from_slice(bytes);
                    u32::from_le_bytes(index).wrapping_add_signed(-7)
                })
                .collect();
            assert_eq!(vertices, [2, 0, 1]);
            assert_eq!(host[0], 0xCC);
            assert_eq!(*host.last().unwrap(), 0xCC);
        }
    }
}
