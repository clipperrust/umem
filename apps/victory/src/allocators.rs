//! The allocator census (`VICTORY_ALLOCATORS=1`): `victory_game::allocators`
//! reads the title's allocator table through our own process's memory, read
//! so that a page that is not readable fails the read instead of faulting.

use victory_game::allocators::{GAME_1_0_2_1, Memory, census, lines};

/// Starts the census if `VICTORY_ALLOCATORS=1`: a thread of ours that logs
/// it 30 and 150 seconds from now.
pub fn start(base: usize, size: usize) {
    if std::env::var_os("VICTORY_ALLOCATORS").is_none_or(|v| v != "1") {
        return;
    }
    let spawned = std::thread::Builder::new().name("allocator census".into()).spawn(move || {
        for wait in [30, 120] {
            std::thread::sleep(std::time::Duration::from_secs(wait));
            match census(&Process, base, size, &GAME_1_0_2_1) {
                Ok(seen) => {
                    for line in lines(&GAME_1_0_2_1, &seen) {
                        tracing::info!("{line}");
                    }
                }
                Err(why) => {
                    tracing::warn!("allocator census: {why}; nothing read");
                    return;
                }
            }
        }
    });
    if let Err(e) = spawned {
        tracing::warn!(error = %e, "allocator census not started");
    }
}

/// Our own process's memory, read so that a page that is not readable
/// fails the read.
struct Process;

impl Memory for Process {
    fn read(&self, at: usize, out: &mut [u8]) -> bool {
        use windows_sys::Win32::System::Diagnostics::Debug::ReadProcessMemory;
        use windows_sys::Win32::System::Threading::GetCurrentProcess;
        let mut got = 0usize;
        // SAFETY: `out` is ours to write `out.len()` bytes into; the system
        // checks the source and fails instead of faulting.
        let ok = unsafe { ReadProcessMemory(GetCurrentProcess(), at as *const _, out.as_mut_ptr().cast(), out.len(), &mut got) };
        ok != 0 && got == out.len()
    }
}

