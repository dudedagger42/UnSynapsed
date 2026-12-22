//! What the desktop needs from its native window, whichever renderer drew it.

use eframe::egui::Context;
use raw_window_handle::{HandleError, HasWindowHandle, RawWindowHandle, WindowHandle};

pub struct Host {
    pub egui_ctx: Context,
    window: Option<RawWindowHandle>,
}

impl Host {
    pub fn new(egui_ctx: Context, window: Option<RawWindowHandle>) -> Self {
        Self { egui_ctx, window }
    }

    pub fn from_eframe(cc: &eframe::CreationContext<'_>) -> Self {
        Self::new(
            cc.egui_ctx.clone(),
            cc.window_handle().ok().map(|handle| handle.as_raw()),
        )
    }
}

impl HasWindowHandle for Host {
    fn window_handle(&self) -> Result<WindowHandle<'_>, HandleError> {
        let raw = self.window.ok_or(HandleError::Unavailable)?;
        // SAFETY: a Host only lives while the app is created, inside the
        // lifetime of the window it was made from.
        Ok(unsafe { WindowHandle::borrow_raw(raw) })
    }
}
