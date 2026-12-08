//! The window the picture is shown in: Alt+Enter and the settings menu's
//! display mode switch it between how it was and a borderless window over
//! its monitor (ported from Larp, via larp-amd). The swap chain is not
//! touched: its buffers keep the title's size and stretch to the window, as
//! they do to a window of any size.
//!
//! `VICTORY_BORDERLESS=1` makes it borderless once it is shown.

use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};

use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
use windows::Win32::Graphics::Dxgi::{DXGI_MWA_NO_ALT_ENTER, IDXGIFactory1, IDXGISwapChain3};
use windows::Win32::Graphics::Gdi::{GetMonitorInfoW, MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromWindow};
use windows::Win32::UI::WindowsAndMessaging::{
    HWND_NOTOPMOST, HWND_TOPMOST, SWP_NOACTIVATE, WA_INACTIVE, WM_ACTIVATE, WS_EX_TOPMOST,
    GWL_EXSTYLE, GWL_STYLE, GetWindowLongPtrW, GetWindowPlacement, HWND_TOP, PostMessageW, SWP_FRAMECHANGED, SWP_NOMOVE,
    SWP_NOOWNERZORDER, SWP_NOSIZE, SWP_NOZORDER, SetWindowLongPtrW, SetWindowPlacement, SetWindowPos, WINDOWPLACEMENT,
    SC_MAXIMIZE, SC_MINIMIZE, SC_RESTORE, WM_ENTERSIZEMOVE, WM_EXITSIZEMOVE, WM_SYSCOMMAND,
    WM_SYSCHAR, WM_SYSKEYDOWN, WS_EX_CLIENTEDGE, WS_EX_DLGMODALFRAME, WS_EX_STATICEDGE, WS_EX_WINDOWEDGE,
    WS_OVERLAPPEDWINDOW,
};

/// The window the swap chain presents to; 0 before one is made.
static SHOWN_IN: AtomicUsize = AtomicUsize::new(0);

/// Posted to the window to make it borderless on its own thread.
const WM_APP_BORDERLESS: u32 = 0x8000 + 0x4C;
/// The window back as it was, if it is borderless.
const WM_APP_WINDOWED: u32 = 0x8000 + 0x4D;

/// The swap chain for `hwnd` is made: DXGI is told to leave Alt+Enter alone
/// (its full-screen state would show nothing here; the layer takes the key),
/// and `VICTORY_BORDERLESS=1` is applied on the window's thread.
pub(crate) fn shown(hwnd: HWND, swap_chain: &IDXGISwapChain3) {
    // SAFETY: a live swap chain; its parent factory is the one whose
    // association counts.
    let associated = unsafe {
        swap_chain.GetParent::<IDXGIFactory1>().and_then(|f| f.MakeWindowAssociation(hwnd, DXGI_MWA_NO_ALT_ENTER))
    };
    if let Err(e) = associated {
        tracing::warn!(error = %e, "window: DXGI still handles Alt+Enter");
    }
    SHOWN_IN.store(hwnd.0 as usize, Ordering::Release);
    let borderless = std::env::var("VICTORY_BORDERLESS").map_or_else(
        |_| std::env::var("VICTORY_DISPLAY_MODE").is_ok_and(|v| v.trim().eq_ignore_ascii_case("borderless")),
        |v| v.trim() == "1",
    );
    if borderless {
        tracing::info!("window: borderless over its monitor");
        set_borderless(true);
    }
}

/// Makes the shown window borderless over its monitor (`on`) or puts it back
/// as it was, on the window's own thread. False if no window is shown yet.
pub fn set_borderless(on: bool) -> bool {
    let hwnd = SHOWN_IN.load(Ordering::Acquire);
    if hwnd == 0 {
        return false;
    }
    let message = if on { WM_APP_BORDERLESS } else { WM_APP_WINDOWED };
    // SAFETY: a plain post to the window the swap chain was made for.
    unsafe { PostMessageW(Some(HWND(hwnd as *mut std::ffi::c_void)), message, WPARAM(0), LPARAM(0)).is_ok() }
}

/// For the title's window procedure (`victory-hle` lifecycle), before
/// anything else sees `message`: true if it is Alt+Enter in the shown window
/// or one of the posts of [`set_borderless`], which then go no further.
pub fn alt_enter(hwnd: *mut std::ffi::c_void, message: u32, wparam: usize, lparam: isize) -> bool {
    if hwnd as usize == SHOWN_IN.load(Ordering::Acquire) {
        match message {
            WM_ENTERSIZEMOVE => crate::streamline::fg::begin_window_change(),
            WM_EXITSIZEMOVE => crate::streamline::fg::end_window_change(),
            WM_SYSCOMMAND if matches!((wparam & 0xfff0) as u32, SC_MAXIMIZE | SC_MINIMIZE | SC_RESTORE) => {
                crate::streamline::fg::pause_for_window_change();
            }
            _ => {}
        }
    }
    let borderless = || WINDOWED.lock().unwrap_or_else(|e| e.into_inner()).is_some();
    if message == WM_ACTIVATE {
        let composed = WINDOWED.lock().unwrap_or_else(|e| e.into_inner())
            .as_ref().is_some_and(|w| w.hwnd == hwnd as usize && w.composed);
        if composed {
            let z = if wparam as u16 == WA_INACTIVE as u16 { HWND_NOTOPMOST } else { HWND_TOPMOST };
            // SAFETY: the window's own message, without its state lock held.
            unsafe {
                let _ = SetWindowPos(HWND(hwnd), Some(z), 0, 0, 0, 0,
                    SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_NOOWNERZORDER);
            }
        }
        return false;
    }
    if message == WM_APP_BORDERLESS {
        if !borderless() {
            switch(HWND(hwnd));
        }
        return true;
    }
    if message == WM_APP_WINDOWED {
        if borderless() {
            switch(HWND(hwnd));
        }
        return true;
    }
    // Alt held: bit 29 of the key's flags; a repeat: bit 30.
    const ALT: isize = 1 << 29;
    const REPEAT: isize = 1 << 30;
    const VK_RETURN: usize = 0x0D;
    let enter = match message {
        WM_SYSKEYDOWN => wparam == VK_RETURN,
        // The character the key makes, which the default procedure would
        // turn into the window menu's key.
        WM_SYSCHAR => wparam == usize::from(b'\r'),
        _ => false,
    };
    if !enter || lparam & ALT == 0 || hwnd as usize != SHOWN_IN.load(Ordering::Acquire) {
        return false;
    }
    if message == WM_SYSKEYDOWN && lparam & REPEAT == 0 {
        switch(HWND(hwnd));
    }
    true
}

/// How a window was before [`switch`] made it cover its monitor.
struct Windowed {
    hwnd: usize,
    style: isize,
    ex_style: isize,
    placement: WINDOWPLACEMENT,
    composed: bool,
}

// SAFETY: a window's handle as a number and plain values.
unsafe impl Send for Windowed {}

static WINDOWED: Mutex<Option<Windowed>> = Mutex::new(None);

/// Makes `hwnd` a borderless window over the monitor it is on, or, if it is
/// one, puts back its frame, place and size. On the window's thread.
fn switch(hwnd: HWND) {
    crate::streamline::fg::begin_window_change();
    switch_style(hwnd);
    crate::streamline::fg::end_window_change();
}

fn switch_style(hwnd: HWND) {
    // Not held while the window is moved: that sends it messages.
    let was = WINDOWED.lock().unwrap_or_else(|e| e.into_inner()).take();
    // SAFETY: the window, on its own thread; plain calls on it.
    unsafe {
        if let Some(was) = was.filter(|w| w.hwnd == hwnd.0 as usize) {
            SetWindowLongPtrW(hwnd, GWL_STYLE, was.style);
            SetWindowLongPtrW(hwnd, GWL_EXSTYLE, was.ex_style);
            let _ = SetWindowPlacement(hwnd, &was.placement);
            let z = was.composed.then_some(if was.ex_style & WS_EX_TOPMOST.0 as isize != 0 {
                HWND_TOPMOST
            } else {
                HWND_NOTOPMOST
            });
            let z_flags = if z.is_none() { SWP_NOZORDER } else { SWP_NOOWNERZORDER };
            let _ = SetWindowPos(
                hwnd,
                z,
                0,
                0,
                0,
                0,
                SWP_NOMOVE | SWP_NOSIZE | z_flags | SWP_NOOWNERZORDER | SWP_FRAMECHANGED,
            );
            tracing::info!("window: back as it was");
            return;
        }
        let mut placement = WINDOWPLACEMENT { length: size_of::<WINDOWPLACEMENT>() as u32, ..Default::default() };
        let mut monitor = MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..Default::default() };
        if GetWindowPlacement(hwnd, &mut placement).is_err()
            || !GetMonitorInfoW(MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST), &mut monitor).as_bool()
        {
            tracing::warn!("window: its place or its monitor is not known; it stays as it is");
            return;
        }
        let style = GetWindowLongPtrW(hwnd, GWL_STYLE);
        let ex_style = GetWindowLongPtrW(hwnd, GWL_EXSTYLE);
        let frame = WS_OVERLAPPEDWINDOW.0 as isize;
        let edges = (WS_EX_DLGMODALFRAME | WS_EX_WINDOWEDGE | WS_EX_CLIENTEDGE | WS_EX_STATICEDGE).0 as isize;
        SetWindowLongPtrW(hwnd, GWL_STYLE, style & !frame);
        SetWindowLongPtrW(hwnd, GWL_EXSTYLE, ex_style & !edges);
        let m = monitor.rcMonitor;
        // Keep exact coverage for the default and for high-refresh DSC.
        let composed = crate::switch::on("VICTORY_BORDERLESS_COMPOSED")
            && !crate::switch::on("VICTORY_BORDERLESS_EXACT");
        let height = (m.bottom - m.top).saturating_sub(i32::from(composed));
        let _ = SetWindowPos(
            hwnd,
            Some(if composed { HWND_TOPMOST } else { HWND_TOP }),
            m.left,
            m.top,
            m.right - m.left,
            height,
            SWP_NOOWNERZORDER | SWP_FRAMECHANGED,
        );
        *WINDOWED.lock().unwrap_or_else(|e| e.into_inner()) =
            Some(Windowed { hwnd: hwnd.0 as usize, style, ex_style, placement, composed });
        tracing::info!(width = m.right - m.left, height, composed, "window: borderless over its monitor");
    }
}
