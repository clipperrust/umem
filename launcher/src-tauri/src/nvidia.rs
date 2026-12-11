//! **Fix NVIDIA crashes**: runs `victory.exe nv-profile --mb 2048` as
//! administrator (one prompt of Windows'), which gives the game and the
//! engine a 2048 MiB driver shader heap. Without it NVIDIA's driver runs out
//! of room for the game's compiled shaders and the card is lost
//! (`0x887A0005`, device removed). The engine's `nvprofile.rs` says more.
//!
//! Before the first play of a launcher run ([`before_play`]) the launcher
//! asks the engine whether the heap still needs raising (no administrator
//! rights needed) and, if so, runs the fix with its one Windows prompt, as
//! VODKA's launcher does. A refusal is not asked again until the launcher
//! is opened again, and never stops the game from starting.

/// What the command's exit code means to the person who clicked.
#[cfg_attr(not(windows), allow(dead_code))]
fn said(code: u32) -> Result<String, String> {
    match code {
        0 => Ok("NVIDIA shader heap set to 2048 MB. It applies the next time the game starts.".into()),
        2 => Err("Windows did not give administrator rights, so nothing was changed. Click again and choose Yes.".into()),
        3 => Ok("No NVIDIA driver found on this PC, so there is nothing to change.".into()),
        other => Err(format!("The NVIDIA setting could not be changed (code {other}). Save a report and send it.")),
    }
}

#[cfg(windows)]
pub(crate) fn fix(engine: &std::path::Path) -> Result<String, String> {
    use windows_sys::Win32::Foundation::{CloseHandle, WAIT_OBJECT_0};
    use windows_sys::Win32::System::Threading::{GetExitCodeProcess, WaitForSingleObject};
    use windows_sys::Win32::UI::Shell::{SEE_MASK_NOASYNC, SEE_MASK_NOCLOSEPROCESS, SHELLEXECUTEINFOW, ShellExecuteExW};
    use windows_sys::Win32::UI::WindowsAndMessaging::SW_HIDE;

    let wide = |text: &str| text.encode_utf16().chain([0]).collect::<Vec<u16>>();
    let verb = wide("runas");
    let file = wide(&engine.to_string_lossy());
    let params = wide(&format!("nv-profile --mb 2048 --exe \"{}\"", crate::session::GAME_EXE));
    // SAFETY: a zeroed structure of plain fields, filled in below.
    let mut info: SHELLEXECUTEINFOW = unsafe { std::mem::zeroed() };
    info.cbSize = size_of::<SHELLEXECUTEINFOW>() as u32;
    info.fMask = SEE_MASK_NOCLOSEPROCESS | SEE_MASK_NOASYNC;
    info.lpVerb = verb.as_ptr();
    info.lpFile = file.as_ptr();
    info.lpParameters = params.as_ptr();
    info.nShow = SW_HIDE;
    // SAFETY: the strings live through the call.
    if unsafe { ShellExecuteExW(&mut info) } == 0 || info.hProcess.is_null() {
        return said(2);
    }
    // SAFETY: the process handle the call gave, closed once.
    let code = unsafe {
        let mut code = 1;
        if WaitForSingleObject(info.hProcess, 60_000) != WAIT_OBJECT_0 || GetExitCodeProcess(info.hProcess, &mut code) == 0 {
            code = 1;
        }
        CloseHandle(info.hProcess);
        code
    };
    said(code)
}

/// Before a session that starts the game: the fix, once per launcher run,
/// where the engine says the heap needs it. What happened, for the log.
#[cfg(windows)]
pub(crate) fn before_play(engine: &std::path::Path) -> Option<String> {
    use std::os::windows::process::CommandExt;
    use std::sync::atomic::{AtomicBool, Ordering};
    use windows_sys::Win32::System::Threading::CREATE_NO_WINDOW;
    static ASKED: AtomicBool = AtomicBool::new(false);
    if ASKED.load(Ordering::Relaxed) {
        return None;
    }
    let status = std::process::Command::new(engine)
        .args(["nv-profile", "--check"])
        .creation_flags(CREATE_NO_WINDOW)
        .status()
        .ok()?;
    if status.code() != Some(2) || ASKED.swap(true, Ordering::Relaxed) {
        return None;
    }
    Some(match fix(engine) {
        Ok(done) => done,
        Err(why) => format!("{why} The game starts anyway; Help → Fix NVIDIA crashes tries again."),
    })
}

#[cfg(not(windows))]
pub(crate) fn before_play(_: &std::path::Path) -> Option<String> {
    None
}

#[cfg(not(windows))]
pub(crate) fn fix(_: &std::path::Path) -> Result<String, String> {
    Err("This works on Windows only.".into())
}

#[cfg(test)]
mod tests {
    use super::said;

    #[test]
    fn every_exit_code_says_something_plain() {
        assert!(said(0).is_ok() && said(3).is_ok());
        assert!(said(2).unwrap_err().contains("administrator"));
        assert!(said(1).unwrap_err().contains("code 1"));
    }
}
