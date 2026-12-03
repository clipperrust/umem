//! Optional shadow bookkeeping for the physical sections the runtime maps.

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, MutexGuard, OnceLock};

use victory_umem::ownership::Ownership;

const MAX_SECTIONS: usize = 8_192;
const MAX_VIEWS: usize = 262_144;
pub(crate) const RANGES_PER_KIND: usize = 32;
static STOPPED: AtomicBool = AtomicBool::new(false);

#[derive(Default)]
struct Session {
    ledger: Option<Ownership>,
    observations: Observations,
}

#[derive(Clone, Copy, Default)]
struct Observations {
    submissions_sampled: u64,
    mappings_busy: u64,
    reads: u64,
    writes: u64,
    aliases: u64,
    unresolved: u64,
    rejected_views: u64,
}

pub(crate) fn on() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| crate::switch::on("VICTORY_UMEM_OWNERSHIP"))
        && !STOPPED.load(Ordering::Relaxed)
}

fn session() -> Option<MutexGuard<'static, Session>> {
    static SESSION: OnceLock<Mutex<Session>> = OnceLock::new();
    on().then(|| {
        SESSION
            .get_or_init(|| {
                tracing::info!("UMEM ownership sampling enabled for XMem physical sections");
                Mutex::new(Session {
                    ledger: Some(Ownership::default()),
                    ..Session::default()
                })
            })
            .lock()
            .unwrap_or_else(|e| e.into_inner())
    })
}

fn disable(session: &mut Session, reason: &'static str) {
    STOPPED.store(true, Ordering::Relaxed);
    session.ledger = None;
    tracing::warn!(reason, "UMEM ownership sampling stopped at metadata limit");
}

pub(crate) fn opened(section: usize, bytes: u64) {
    if let Some(mut session) = session()
        && let Some(ledger) = &mut session.ledger
    {
        let stats = ledger.stats();
        if stats.live_sections + stats.pending_sections >= MAX_SECTIONS {
            disable(&mut session, "sections");
        } else {
            ledger.open(section as u64, bytes);
        }
    }
}

pub(crate) fn closed(section: usize) {
    if let Some(mut session) = session()
        && let Some(ledger) = &mut session.ledger
    {
        ledger.close(section as u64);
    }
}

pub(crate) fn mapped(at: usize, len: usize, section: usize, offset: u64) {
    if let Some(mut session) = session()
        && let Some(ledger) = &mut session.ledger
    {
        if ledger.stats().live_views >= MAX_VIEWS {
            disable(&mut session, "views");
        } else if ledger
            .map(at as u64, len as u64, section as u64, offset)
            .is_none()
        {
            // The mapper succeeded, but the monitor couldn't publish the new
            // view. An old overlap cannot stand in for these bytes.
            ledger.invalidate(at as u64, len as u64);
            session.observations.rejected_views += 1;
        }
    }
}

pub(crate) fn invalidated(at: usize, len: usize) {
    if let Some(mut session) = session()
        && let Some(ledger) = &mut session.ledger
    {
        ledger.invalidate(at as u64, len as u64);
    }
}

pub(crate) fn submitted(
    submission: u64,
    reads: &[(usize, usize)],
    writes: impl Iterator<Item = (usize, usize)>,
) {
    // Match the live mapping at this observation point. If a remap holds the
    // lock, skip this sample. Do not wait or hold the guard through GPU work.
    let reading = crate::watch::title_memory_reading_now();
    let Some(mut session) = session() else { return };
    if reading.is_none() {
        session.observations.mappings_busy += 1;
        return;
    }
    let Some(ledger) = &mut session.ledger else {
        return;
    };
    let mut resolved = [0; 2];
    let mut unresolved = 0;
    let mut aliases = 0;
    let mut first_addresses = BTreeMap::new();
    let reads = reads.iter().copied().take(RANGES_PER_KIND).map(|r| (0, r));
    let writes = writes.take(RANGES_PER_KIND).map(|r| (1, r));
    for (kind, (at, len)) in reads.chain(writes) {
        if let Some(span) = ledger.observe(at as u64, len as u64, submission) {
            resolved[kind] += 1;
            let first = first_addresses
                .entry((span.backing, span.offset, len))
                .or_insert(at);
            aliases += u64::from(*first != at);
        } else {
            unresolved += 1;
        }
    }
    session.observations.submissions_sampled += 1;
    session.observations.reads += resolved[0];
    session.observations.writes += resolved[1];
    session.observations.aliases += aliases;
    session.observations.unresolved += unresolved;
}

pub(crate) fn completed_through(submission: u64) {
    if let Some(mut session) = session()
        && let Some(ledger) = &mut session.ledger
    {
        ledger.complete_through(submission);
    }
}

pub(crate) fn report() {
    let Some(session) = session() else { return };
    let Some(ledger) = &session.ledger else {
        return;
    };
    let stats = ledger.stats();
    let observations = session.observations;
    drop(session);
    tracing::info!(
        live_sections = stats.live_sections,
        live_views = stats.live_views,
        pending_sections = stats.pending_sections,
        pending_section_capacity = stats.pending_bytes,
        peak_pending_section_capacity = stats.peak_pending_bytes,
        opened_sections = stats.opened_sections,
        closed_sections = stats.closed_sections,
        invalidated_views = stats.invalidated_views,
        replaced_handles = stats.replaced_handles,
        completed_through = stats.completed_through,
        submissions_sampled = observations.submissions_sampled,
        mappings_busy = observations.mappings_busy,
        reads_resolved = observations.reads,
        writes_resolved = observations.writes,
        aliased_ranges = observations.aliases,
        unresolved = observations.unresolved,
        rejected_views = observations.rejected_views,
        "UMEM ownership census"
    );
}
