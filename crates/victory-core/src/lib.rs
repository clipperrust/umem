//! Shared plumbing for every VIctory crate and tool.
//!
//! * [`config`]: where the user's files live (never inside the repository).
//! * [`policy`]: the runtime half of rule #1, refusing to write
//!   game-derived data into the source tree.
//! * [`logging`]: one tracing setup for all binaries.
//! * [`census`]: bounded counts for sampled diagnostics.
//! * [`reserve`]: memory held back to give up when Windows refuses some.

pub mod census;
pub mod checkpoint;
pub mod chunk_store;
pub mod config;
pub mod i18n;
pub mod live;
pub mod logging;
pub mod pad;
pub mod policy;
pub mod reserve;
pub mod run_logs;
pub mod workers;

pub use config::Config;
pub use policy::{PolicyError, ensure_outside_repo};
