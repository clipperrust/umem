//! Compute pipeline pieces from VIctory-TUFF's observed console layout.
//! Writes an internal container using the existing FSPX compute parser and DXIL emitter.

use super::{
    FSPX_CODE, FSPX_HEADER, FSPX_METADATA, FSPX_PACKET, FSPX_RECORD, FSPX_RECORDS, FSPX_VERSION,
    PACKET_THREADS, fspx_program, u16_at, u32_at,
};
use crate::{FourCC, ShaderError, dxbc};

pub(super) const MAGIC: &[u8; 4] = b"VPC1";
pub const COMPUTE_PACKET: usize = 0x1c;
pub const MAX_CODE: usize = 4 << 20;
pub const MAX_METADATA: usize = 64 << 10;

pub fn compute_container(
    packet: &[u8],
    code: &[u8],
    metadata: &[u8],
) -> Result<Vec<u8>, ShaderError> {
    use ShaderError::Malformed;
    if packet.len() != COMPUTE_PACKET {
        return Err(Malformed("a loose compute packet must be 0x1c bytes"));
    }
    let threads = [
        u16_at(packet, PACKET_THREADS)?,
        u16_at(packet, PACKET_THREADS + 2)?,
        u16_at(packet, PACKET_THREADS + 4)?,
    ];
    if threads
        .iter()
        .zip([1024, 1024, 64])
        .any(|(&n, max)| n == 0 || n > max)
        || threads.into_iter().map(u64::from).product::<u64>() > 1024
    {
        return Err(Malformed(
            "a loose compute packet has an invalid thread group",
        ));
    }
    if code.is_empty()
        || code.len() > MAX_CODE
        || !code.len().is_multiple_of(4)
        || metadata.len() > MAX_METADATA
    {
        return Err(Malformed("a loose compute shader has invalid piece sizes"));
    }
    if u32_at(metadata, 0)? != 0x403 || u32_at(metadata, 8)? as usize != code.len() / 4 {
        return Err(Malformed(
            "loose compute metadata does not describe the code piece",
        ));
    }
    let records = metadata
        .get(FSPX_RECORDS..)
        .ok_or(Malformed("loose compute metadata is short"))?;
    let (records, trailing) = records.as_chunks::<FSPX_RECORD>();
    let Some((last, declarations)) = records.split_last() else {
        return Err(Malformed("loose compute metadata has no hash record"));
    };
    if !trailing.is_empty()
        || last[0] != 0x43
        || declarations.iter().any(|record| record[0] == 0x43)
    {
        return Err(Malformed(
            "loose compute metadata must end in a single hash record",
        ));
    }

    let entries = [
        (FSPX_PACKET, packet),
        (FSPX_CODE, code),
        (FSPX_METADATA, metadata),
    ];
    let mut offset = FSPX_HEADER + entries.len() * 16;
    let size = offset + packet.len() + code.len() + metadata.len();
    let mut part = Vec::with_capacity(size);
    part.extend_from_slice(MAGIC);
    for word in [FSPX_VERSION, entries.len() as u32, size as u32] {
        part.extend(word.to_le_bytes());
    }
    for (kind, data) in entries {
        for word in [kind, offset as u32, data.len() as u32, 0] {
            part.extend(word.to_le_bytes());
        }
        offset += data.len();
    }
    for (_, data) in entries {
        part.extend_from_slice(data);
    }
    fspx_program(&part)?;
    Ok(dxbc::build(&[(FourCC::ACCC, &part)]))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture() -> ([u8; COMPUTE_PACKET], [u8; 4], Vec<u8>) {
        let mut packet = [0; COMPUTE_PACKET];
        packet[0x0c..0x12].copy_from_slice(&[8, 0, 8, 0, 1, 0]);
        let code = 0xbf81_0000u32.to_le_bytes(); // s_endpgm
        let mut metadata = vec![0; FSPX_RECORDS + FSPX_RECORD];
        metadata[..4].copy_from_slice(&0x403u32.to_le_bytes());
        metadata[8] = 1;
        metadata[FSPX_RECORDS] = 0x43;
        (packet, code, metadata)
    }

    #[test]
    fn compute_pieces_translate_for_32_and_64_lane_hosts() {
        let (packet, code, metadata) = fixture();
        let container = compute_container(&packet, &code, &metadata).unwrap();
        let parsed = crate::Container::parse(&container).unwrap();
        let part = parsed.part(FourCC::ACCC).unwrap();
        let program = fspx_program(part.data).unwrap();
        assert!(program.wave64);
        assert!(matches!(program.io, super::super::StageIo::Cs(cs) if cs.threads == [8, 8, 1]));
        for lanes in [32, 64] {
            crate::emit::set_thread_max_wave(Some(lanes));
            let emitted = crate::emit::translate(&container);
            crate::emit::set_thread_max_wave(None);
            assert!(emitted.unwrap().dxil.starts_with(b"DXBC"));
        }
    }

    #[test]
    fn compute_pieces_refuse_malformed_input() {
        let (mut packet, code, mut metadata) = fixture();
        assert!(compute_container(&packet, &code[..3], &metadata).is_err());
        metadata[FSPX_RECORDS] = 0x41;
        assert!(compute_container(&packet, &code, &metadata).is_err());
        metadata[FSPX_RECORDS] = 0x43;
        packet[0x0d] = 0x80;
        assert!(compute_container(&packet, &code, &metadata).is_err());
    }
}
