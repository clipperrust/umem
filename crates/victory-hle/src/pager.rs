//! Streaming pager ABI adapted from VODKA's larp-gpu and larp app (GPL-3.0-or-later).

mod arena;
mod budget;
#[cfg(windows)]
mod windows;

#[cfg(windows)]
pub use windows::install;
#[cfg(windows)]
pub mod frame_heap;
