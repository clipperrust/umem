//! The console has one memory that its CPU and GPU both use. A PC with a
//! discrete GPU has two, and the layer keeps copies of the title's memory
//! in the second: mirrors, staging buffers, windows, each brought up to
//! date by watching what the title writes. Those copies are most of the
//! memory a run takes beside the title's own, and watching and copying is
//! most of the thread that submits the title's work (`docs/findings.md`).
//!
//! This crate is the core of the other way (`docs/unified-memory.md`): the
//! title's memory treated as the one memory it is, the GPU given it where
//! it lies when that costs less than a copy, and a copy kept only where the
//! PC's two memories make one necessary. It holds no platform code and
//! nothing unsafe, so it is built and tested on any host:
//!
//! - [`pages::PageSet`]: which pages of a region were written, set and
//!   taken by many threads at once without locks.
//! - [`budget::Budget`]: bytes that may be held, given out as
//!   [`budget::Reservation`]s that give them back when dropped.
//! - [`shared::Shared`]: a value many threads read and one replaces, as
//!   an atomic pointer would be used, by reference counts and a lock held
//!   only to clone or swap a pointer.
//! - [`regions::RegionTable`]: the title's memory regions by address.
//! - [`place`]: where each region lives on a given adapter, and what that
//!   costs, as a model to be checked against runs.
//! - [`plan`]: the placements learned from runs, kept on disk, that the
//!   next run applies when it makes the regions.
//!
//! `victory-gpu` asks it what kind of adapter it runs on and says so in the
//! log; with `VICTORY_UMEM=shadow` counts its copies of title memory as
//! [`regions::RegionSet`] regions, logs what the plan would do with them and
//! learns the plan ([`plan::Learner`]); with `VICTORY_UMEM=place` also puts
//! the regions a learned plan names where it says when they are made.

#![forbid(unsafe_code)]

pub mod budget;
pub mod ownership;
pub mod pages;
pub mod place;
pub mod plan;
pub mod reclaim;
pub mod regions;
pub mod shared;
