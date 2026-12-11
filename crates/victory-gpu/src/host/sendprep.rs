//! Send a large submission in groups as they are prepared, so the card runs
//! the first group while the CPU prepares the next (ported from VODKA's
//! `sendprep`, by way of GIMZZY v3.0.0; VODKA counts up to 1.3 ms a frame
//! of overlap on a 6-core CPU).
//!
//! Without it a submission's host lists are all prepared (refreshes, copies,
//! fills, textures) before any of them goes to the card. With it
//! (`VICTORY_SEND_AS_PREPARED=1`, off by default until a run measures it),
//! a submission sent ahead ([`super::late`]) that weighs at least
//! [`min_weight`] is cut into two or three groups
//! (`VICTORY_SEND_AS_PREPARED_PARTS`, 3 by default: a quarter, a quarter and
//! a half of its weight), each prepared and sent as a flight of its own
//! ([`super::Host::execute_parts`]), in order, on the same queue.
//!
//! A cut is taken only where what follows it is closed against what comes
//! before, so that preparing a later group never waits for an earlier one
//! (which would cost what the cut saves) and never changes what an earlier
//! one reads:
//! - no later step runs work of ours that may write title memory anywhere
//!   (`Step::Run`);
//! - no later buffer copy writes title memory an earlier group reads;
//! - an earlier group's declared writes (shader writes, copy destinations,
//!   bottom-of-pipe writes, read-backs) are not what a later step reads,
//!   by the line's own test ([`super::blocked_by`]) or by a refresh;
//! - an earlier group that copies textures back (ranges not known before
//!   it is sent) ends the cuts.
//!
//! `VICTORY_SEND_AS_PREPARED=report` plans the cuts and sends as before:
//! the frame-rate line counts what would have been cut.

use std::sync::OnceLock;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};

use super::{HostList, Step};

const OFF: u8 = 0;
const LIVE: u8 = 1;
const REPORT: u8 = 2;

/// Looks at a cut that fails before the rest goes as one group.
const MAX_TRIES: usize = 8;

pub(super) fn mode() -> u8 {
    static MODE: OnceLock<u8> = OnceLock::new();
    *MODE.get_or_init(|| {
        let m = match std::env::var("VICTORY_SEND_AS_PREPARED").as_deref().map(str::trim) {
            Ok("report") => REPORT,
            Ok("0") | Ok("off") | Err(_) => OFF,
            Ok(_) => LIVE,
        };
        if m != OFF {
            tracing::info!(
                mode = if m == LIVE { "live" } else { "report" },
                parts = parts(),
                min_weight = min_weight(),
                "large submissions sent in groups as they are prepared (VICTORY_SEND_AS_PREPARED)"
            );
        }
        m
    })
}

fn parts() -> usize {
    static PARTS: OnceLock<usize> = OnceLock::new();
    *PARTS.get_or_init(|| {
        std::env::var("VICTORY_SEND_AS_PREPARED_PARTS")
            .ok()
            .and_then(|v| v.trim().parse().ok())
            .filter(|n| (2..=3).contains(n))
            .unwrap_or(3)
    })
}

/// A submission lighter than this (a step each, a list each, and a step per
/// 64 KiB a copy or fill moves) is not cut: 512 on 12 logical processors or
/// fewer, where more submissions a frame cost more than they overlap, 256
/// above (`VICTORY_SEND_AS_PREPARED_MIN_WEIGHT`).
fn min_weight() -> u64 {
    static MIN: OnceLock<u64> = OnceLock::new();
    *MIN.get_or_init(|| {
        std::env::var("VICTORY_SEND_AS_PREPARED_MIN_WEIGHT")
            .ok()
            .and_then(|v| v.trim().parse().ok())
            .unwrap_or_else(|| {
                if std::thread::available_parallelism().map_or(8, |n| n.get()) <= 12 { 512 } else { 256 }
            })
    })
}

/// Since the last frame-rate line: submissions looked at, too light, cut,
/// groups sent, cuts refused by reason (run, title write, read of an
/// earlier write, refresh of one, texture read-back), microseconds planning.
static STATS: [AtomicU64; 10] = [const { AtomicU64::new(0) }; 10];
const CALLS: usize = 0;
const SMALL: usize = 1;
const SPLIT: usize = 2;
const GROUPS: usize = 3;
const CUT_RUN: usize = 4;
const CUT_TITLE_WRITE: usize = 5;
const CUT_READ: usize = 6;
const CUT_REFRESH: usize = 7;
const CUT_BACKS: usize = 8;
const PLAN_US: usize = 9;

/// What a host list does on the CPU when it is prepared, and what the card
/// may write when it runs, as ranges of title memory (from, to).
#[derive(Default)]
struct Summary {
    weight: u64,
    /// Work of ours that may write title memory anywhere.
    run: bool,
    /// Texture read-backs whose ranges are known only when sent.
    backs: bool,
    reads: Vec<(usize, usize)>,
    refreshes: Vec<(usize, usize)>,
    title_writes: Vec<(usize, usize)>,
    writes: Vec<(usize, usize)>,
}

fn summary(list: &HostList) -> Summary {
    let d = list.deferred();
    let mut s = Summary { weight: 1, ..Summary::default() };
    for step in &d.copies {
        s.weight += 1;
        match step {
            &Step::Copy(dst, src, len) => {
                s.weight += (len >> 16) as u64;
                s.reads.push((src, src + len));
                s.reads.push((dst, dst + len));
                s.title_writes.push((dst, dst + len));
                // A copy may go to the card when it meets a flight.
                s.writes.push((dst, dst + len));
            }
            &Step::Fill(_, src, len, _) => {
                s.weight += (len >> 16) as u64;
                s.reads.push((src, src + len));
            }
            Step::Refresh(_, at, len) => {
                s.reads.push((*at, at + len));
                s.refreshes.push((*at, at + len));
            }
            Step::Run(_) => s.run = true,
            &Step::Host(_, (from, to)) => s.reads.push((from, to)),
            Step::GpuWrite(_, at, len, _) => s.writes.push((*at, at + len)),
            Step::Texture(upload) => {
                let (at, len) = upload.staging.memory();
                s.reads.push((at, at + len));
            }
            Step::Placed(p) => {
                s.weight += (p.len >> 16) as u64;
                s.reads.push((p.src, p.src + p.len));
                s.reads.push((p.dst, p.dst + p.len));
                s.title_writes.push((p.dst, p.dst + p.len));
                s.writes.push((p.dst, p.dst + p.len));
            }
        }
    }
    s.writes.extend(d.writes.iter().map(|&(at, _, len)| (at, at.saturating_add(len))));
    for &(_, at, [row, rows, pitch]) in &d.backs {
        if row > 0 && rows > 0 {
            s.writes.push((at, at.saturating_add((rows - 1).saturating_mul(pitch).saturating_add(row))));
        }
    }
    s.writes.extend(d.in_place_writes.iter().copied());
    s.backs = !d.back_wanted.is_empty() || !d.texture_backs.is_empty();
    s
}

/// The joined reads and writes of the groups before a cut.
#[derive(Default)]
struct Prefix {
    read: Vec<(usize, usize)>,
    written: Vec<(usize, usize)>,
    backs: bool,
}

impl Prefix {
    fn take(&mut self, sums: &[Summary]) {
        super::join_ranges(&mut self.read, sums.iter().flat_map(|s| s.reads.iter().copied()));
        super::join_ranges(&mut self.written, sums.iter().flat_map(|s| s.writes.iter().copied()));
        self.backs |= sums.iter().any(|s| s.backs);
    }
}

/// Why the lists `rest` (summed in `sums`) are not closed against `p`.
fn rest_reason(p: &Prefix, sums: &[Summary], rest: &[&HostList]) -> Option<usize> {
    if p.backs {
        return Some(CUT_BACKS);
    }
    if sums.iter().any(|s| s.run) {
        return Some(CUT_RUN);
    }
    if sums.iter().flat_map(|s| s.title_writes.iter()).any(|&(a, b)| super::touches(&p.read, a, b)) {
        return Some(CUT_TITLE_WRITE);
    }
    if p.written.is_empty() {
        return None;
    }
    if sums.iter().flat_map(|s| s.refreshes.iter()).any(|&(a, b)| super::touches(&p.written, a, b)) {
        return Some(CUT_REFRESH);
    }
    super::blocked_by(&p.written, rest, false).map(|_| CUT_READ)
}

/// The places in `runs` (ascending, none at 0 or the end) where a
/// submission is cut ([`mode`]); none for one that is too light or cannot
/// be cut.
pub(super) fn cuts(runs: &[&HostList]) -> Vec<usize> {
    let m = mode();
    if m == OFF || runs.len() < 2 {
        return Vec::new();
    }
    STATS[CALLS].fetch_add(1, Relaxed);
    let threshold = min_weight();
    // Most submissions are light: a count without the summaries first.
    let quick: u64 = runs.iter().map(|l| 1 + l.deferred().copies.len() as u64).sum();
    if quick < threshold / 2 {
        STATS[SMALL].fetch_add(1, Relaxed);
        return Vec::new();
    }
    let started = std::time::Instant::now();
    let sums: Vec<Summary> = runs.iter().map(|l| summary(l)).collect();
    let cuts = cut_bounds(&sums, parts(), threshold, |p, from| rest_reason(p, &sums[from..], &runs[from..]));
    STATS[PLAN_US].fetch_add(started.elapsed().as_micros() as u64, Relaxed);
    if !cuts.is_empty() {
        STATS[SPLIT].fetch_add(1, Relaxed);
        STATS[GROUPS].fetch_add(cuts.len() as u64 + 1, Relaxed);
    }
    if m == LIVE { cuts } else { Vec::new() }
}

/// The cuts of `sums` into `groups` groups by weight: the k-th group ends
/// once the weight before it reaches `total >> (groups - k)`, at the first
/// place `closed` finds no reason against.
fn cut_bounds(
    sums: &[Summary],
    groups: usize,
    threshold: u64,
    closed: impl Fn(&Prefix, usize) -> Option<usize>,
) -> Vec<usize> {
    let total: u64 = sums.iter().map(|s| s.weight).sum();
    if total < threshold {
        STATS[SMALL].fetch_add(1, Relaxed);
        return Vec::new();
    }
    let targets: Vec<u64> = (1..groups).map(|k| total >> (groups - k)).collect();
    let (mut cuts, mut t, mut weight, mut covered, mut tries) = (Vec::new(), 0, 0u64, 0, 0);
    let mut prefix = Prefix::default();
    for j in 1..sums.len() {
        weight += sums[j - 1].weight;
        if t >= targets.len() {
            break;
        }
        if weight < targets[t] {
            continue;
        }
        prefix.take(&sums[covered..j]);
        covered = j;
        match closed(&prefix, j) {
            None => {
                cuts.push(j);
                while t < targets.len() && weight >= targets[t] {
                    t += 1;
                }
            }
            Some(why) => {
                STATS[why].fetch_add(1, Relaxed);
                tries += 1;
                if tries >= MAX_TRIES {
                    break;
                }
            }
        }
    }
    cuts
}

/// The frame-rate line's part.
pub(super) fn line(frames: f64) {
    if mode() == OFF {
        return;
    }
    let s: [u64; 10] = std::array::from_fn(|i| STATS[i].swap(0, Relaxed));
    let f = |n: u64| n as f64 / frames;
    tracing::info!(
        "submissions sent as prepared ({}), per frame: {:.1} looked at, {:.1} too light, {:.2} cut into {:.2} groups; cuts \
         refused for a run {:.2}, a title write {:.2}, a read of an earlier write {:.2}, a refresh of one {:.2}, texture \
         read-backs {:.2}; {:.0} us planning",
        if mode() == LIVE { "live" } else { "report: nothing cut" },
        f(s[CALLS]),
        f(s[SMALL]),
        f(s[SPLIT]),
        f(s[GROUPS]),
        f(s[CUT_RUN]),
        f(s[CUT_TITLE_WRITE]),
        f(s[CUT_READ]),
        f(s[CUT_REFRESH]),
        f(s[CUT_BACKS]),
        f(s[PLAN_US]),
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    fn weighs(w: u64) -> Summary {
        Summary { weight: w, ..Summary::default() }
    }

    #[test]
    fn a_light_submission_is_not_cut() {
        let sums = [weighs(10), weighs(10), weighs(10)];
        assert!(cut_bounds(&sums, 3, 256, |_, _| None).is_empty());
    }

    #[test]
    fn three_groups_take_a_quarter_a_quarter_and_a_half() {
        let sums: Vec<Summary> = (0..8).map(|_| weighs(100)).collect();
        assert_eq!(cut_bounds(&sums, 3, 256, |_, _| None), vec![2, 4]);
        assert_eq!(cut_bounds(&sums, 2, 256, |_, _| None), vec![4]);
    }

    #[test]
    fn a_refused_cut_moves_to_the_next_closed_place() {
        let sums: Vec<Summary> = (0..8).map(|_| weighs(100)).collect();
        assert_eq!(cut_bounds(&sums, 2, 256, |_, at| (at < 6).then_some(CUT_READ)), vec![6]);
        assert!(cut_bounds(&sums, 2, 256, |_, _| Some(CUT_RUN)).is_empty());
    }

    #[test]
    fn what_follows_must_be_closed_against_what_comes_before() {
        let mut before = Prefix::default();
        let earlier = Summary { reads: vec![(0x1000, 0x2000)], writes: vec![(0x8000, 0x9000)], ..weighs(1) };
        before.take(std::slice::from_ref(&earlier));
        let closed = |s: Summary| rest_reason(&before, std::slice::from_ref(&s), &[]);
        assert_eq!(closed(Summary { run: true, ..weighs(1) }), Some(CUT_RUN));
        assert_eq!(closed(Summary { title_writes: vec![(0x1800, 0x1900)], ..weighs(1) }), Some(CUT_TITLE_WRITE));
        assert_eq!(closed(Summary { refreshes: vec![(0x8800, 0x8900)], ..weighs(1) }), Some(CUT_REFRESH));
        assert_eq!(closed(Summary { refreshes: vec![(0x9000, 0x9100)], ..weighs(1) }), None);
        before.backs = true;
        assert_eq!(rest_reason(&before, &[weighs(1)], &[]), Some(CUT_BACKS));
    }
}
