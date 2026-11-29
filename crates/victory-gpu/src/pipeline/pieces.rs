//! Opt-in compute pipeline creation from separate console code and metadata.

use std::collections::HashSet;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock};

use victory_shader::native::pieces::{COMPUTE_PACKET, MAX_CODE, MAX_METADATA, compute_container};

use crate::object::{HRESULT, Iid, This};

pub(crate) fn enabled() -> bool {
    static ENABLED: OnceLock<bool> = OnceLock::new();
    *ENABLED.get_or_init(|| {
        std::env::var_os("VICTORY_PIPELINE_PIECES").is_some_and(|mode| mode == "compute")
    })
}

pub(crate) fn compute(
    desc: *const u8,
    iid: *const Iid,
    out: *mut This,
) -> Result<HRESULT, &'static str> {
    let mut description = [0u8; 0x48];
    if desc.is_null() || !crate::host::read_into(desc, &mut description) {
        return Err("unreadable compute description");
    }
    let word = |at| u64::from_le_bytes(description[at..at + 8].try_into().unwrap());
    if !crate::root::is_ours(word(0) as This) {
        return Err("invalid compute root signature");
    }
    if word(0x10) != COMPUTE_PACKET as u64 || word(0x20) != 0x14 {
        return Err("unsupported compute packet layout");
    }
    let piece = |at, limit| -> Result<Vec<u8>, &'static str> {
        let (address, len) = (word(at), word(at + 8));
        if address < 0x1_0000
            || len == 0
            || len > limit as u64
            || address.checked_add(len).is_none()
        {
            return Err("invalid compute piece address or size");
        }
        let mut bytes = vec![0; len as usize];
        if !crate::host::read_into(address as *const u8, &mut bytes) {
            return Err("unreadable compute pipeline piece");
        }
        Ok(bytes)
    };
    let packet = piece(0x08, COMPUTE_PACKET)?;
    let code = piece(0x28, MAX_CODE)?;
    let metadata = piece(0x38, MAX_METADATA)?;
    let container = compute_container(&packet, &code, &metadata).map_err(|error| match error {
        victory_shader::ShaderError::Malformed(reason) => reason,
        _ => "unsupported loose compute shader metadata",
    })?;
    let shader = super::shader("compute", &container);
    // Report an unsupported shader while the title can still take its normal
    // fallback. Translation is cached, and native PSO creation uses the usual workers.
    if shader.translated().is_none() {
        return Err("the loose compute shader did not translate for this adapter");
    }
    let result = super::hand_out(vec![shader], None, iid, out);
    if result >= 0 {
        static ACCEPTED: AtomicU64 = AtomicU64::new(0);
        let accepted = ACCEPTED.fetch_add(1, Ordering::Relaxed) + 1;
        if accepted.is_power_of_two() {
            tracing::info!(
                accepted,
                "loose compute pipelines accepted (VICTORY_PIPELINE_PIECES=compute)"
            );
        }
    }
    Ok(result)
}

pub(crate) fn note_refusal(reason: &'static str) {
    static REASONS: Mutex<Option<HashSet<&'static str>>> = Mutex::new(None);
    let mut reasons = REASONS.lock().unwrap_or_else(|e| e.into_inner());
    if reasons.get_or_insert_with(HashSet::new).insert(reason) {
        tracing::warn!(
            reason,
            "loose compute pipeline refused; the title can use its normal fallback"
        );
    }
}
