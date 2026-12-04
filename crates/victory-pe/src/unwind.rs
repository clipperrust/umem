use object::LittleEndian as LE;
use object::pe::{IMAGE_DIRECTORY_ENTRY_EXCEPTION, ImageRuntimeFunctionEntry};
use object::read::pe::{ImageNtHeaders, ImageOptionalHeader, PeFile64};

use crate::{MACHINE_AMD64, PeError};

/// One x64 exception-directory range. A function can have more than one range.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct FunctionRange {
    pub start: u32,
    pub end: u32,
}

pub struct FunctionTable(Vec<FunctionRange>);

impl FunctionTable {
    pub fn parse(data: &[u8]) -> Result<Self, PeError> {
        let file = PeFile64::parse(data)?;
        let headers = file.nt_headers();
        if headers.file_header().machine.get(LE).0 != MACHINE_AMD64 {
            return Err(PeError::Unsupported(
                "function table requires an AMD64 image".into(),
            ));
        }
        let directory = file
            .data_directory(IMAGE_DIRECTORY_ENTRY_EXCEPTION)
            .ok_or_else(|| PeError::Malformed("image has no x64 exception directory".into()))?;
        let bytes = directory.data(data, &file.section_table())?;
        Self::from_directory(bytes, headers.optional_header().size_of_image())
    }

    fn from_directory(bytes: &[u8], image_size: u32) -> Result<Self, PeError> {
        let entry_size = size_of::<ImageRuntimeFunctionEntry>();
        if bytes.is_empty() || !bytes.len().is_multiple_of(entry_size) {
            return Err(PeError::Malformed("incomplete x64 function table".into()));
        }
        let entries = object::pod::slice_from_all_bytes::<ImageRuntimeFunctionEntry>(bytes)
            .map_err(|()| PeError::Malformed("invalid x64 function table".into()))?;
        let mut ranges = Vec::with_capacity(entries.len());
        let mut last_end = 0;
        for entry in entries {
            let start = entry.begin_address.get(LE);
            let end = entry.end_address.get(LE);
            if start < last_end || start >= end || end > image_size {
                return Err(PeError::Malformed(format!(
                    "invalid x64 function range {start:#x}..{end:#x}"
                )));
            }
            ranges.push(FunctionRange { start, end });
            last_end = end;
        }
        Ok(Self(ranges))
    }

    /// A return address points after the call. Use the preceding byte when
    /// testing membership so a call ending at a range boundary stays in it.
    pub fn caller_at(&self, return_rva: u32) -> Option<FunctionRange> {
        let site = return_rva.checked_sub(1)?;
        let at = self
            .0
            .partition_point(|range| range.start <= site)
            .checked_sub(1)?;
        let range = self.0[at];
        (site < range.end).then_some(range)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn directory(ranges: &[(u32, u32)]) -> Vec<u8> {
        ranges
            .iter()
            .flat_map(|&(start, end)| {
                [
                    start.to_le_bytes(),
                    end.to_le_bytes(),
                    0x3000u32.to_le_bytes(),
                ]
                .concat()
            })
            .collect()
    }

    #[test]
    fn resolves_return_addresses_with_contiguous_ranges_and_gaps() {
        let table = FunctionTable::from_directory(
            &directory(&[(0x1000, 0x1100), (0x1100, 0x1200), (0x1400, 0x1500)]),
            0x4000,
        )
        .unwrap();
        assert_eq!(
            table.caller_at(0x1100),
            Some(FunctionRange {
                start: 0x1000,
                end: 0x1100
            })
        );
        assert_eq!(
            table.caller_at(0x1101),
            Some(FunctionRange {
                start: 0x1100,
                end: 0x1200
            })
        );
        assert_eq!(table.caller_at(0x1400), None);
        assert_eq!(table.caller_at(0), None);
    }

    #[test]
    fn rejects_invalid_or_truncated_directories() {
        for ranges in [
            vec![(0x1100, 0x1000)],
            vec![(0x1000, 0x4001)],
            vec![(0x1000, 0x1200), (0x1100, 0x1300)],
        ] {
            assert!(FunctionTable::from_directory(&directory(&ranges), 0x4000).is_err());
        }
        assert!(FunctionTable::from_directory(&[0; 11], 0x4000).is_err());
    }
}
