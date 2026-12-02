//! DXGI budget notifications, adapted from ReVIctory's VRAM policy.

use windows::Win32::Foundation::{CloseHandle, HANDLE, WAIT_OBJECT_0};
use windows::Win32::Graphics::Dxgi::IDXGIAdapter3;
use windows::Win32::System::Threading::{CreateEventW, WaitForSingleObject};

pub(super) struct BudgetEvent {
    adapter: IDXGIAdapter3,
    handle: HANDLE,
    cookie: u32,
}

impl BudgetEvent {
    pub(super) fn new(adapter: &IDXGIAdapter3) -> Option<Self> {
        if !crate::switch::on("VICTORY_VRAM_BUDGET_EVENTS") {
            return None;
        }
        // SAFETY: an unnamed auto-reset event owned by this process.
        let handle = unsafe { CreateEventW(None, false, false, None) }.ok()?;
        // SAFETY: the event and adapter stay alive through registration.
        match unsafe { adapter.RegisterVideoMemoryBudgetChangeNotificationEvent(handle) } {
            Ok(cookie) => Some(Self {
                adapter: adapter.clone(),
                handle,
                cookie,
            }),
            Err(error) => {
                // SAFETY: registration failed, so only we own this handle.
                let _ = unsafe { CloseHandle(handle) };
                tracing::debug!(%error, "DXGI budget notifications unavailable");
                None
            }
        }
    }

    pub(super) fn changed(&self) -> bool {
        // SAFETY: the event lives as long as `self`. A zero timeout polls it.
        unsafe { WaitForSingleObject(self.handle, 0) == WAIT_OBJECT_0 }
    }
}

impl Drop for BudgetEvent {
    fn drop(&mut self) {
        // SAFETY: unregister this event before closing its only handle.
        unsafe {
            self.adapter
                .UnregisterVideoMemoryBudgetChangeNotification(self.cookie);
            let _ = CloseHandle(self.handle);
        }
    }
}
