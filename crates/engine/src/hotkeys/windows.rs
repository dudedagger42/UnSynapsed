use super::*;
use anyhow::{Context as _, Result};
use std::{ptr::null_mut, thread};
use windows_sys::Win32::{
    System::Threading::GetCurrentThreadId,
    UI::{Input::KeyboardAndMouse::*, WindowsAndMessaging::*},
};

fn vk(k: u8) -> u32 {
    match k {
        4..=29 => u32::from(k - 4 + b'A'),
        30..=38 => u32::from(k - 30 + b'1'),
        39 => u32::from(b'0'),
        58..=68 => u32::from(VK_F1) + u32::from(k - 58),
        104..=115 => u32::from(VK_F13) + u32::from(k - 104),
        _ => 0,
    }
}
pub(crate) struct Owner {
    thread_id: u32,
    join: Option<thread::JoinHandle<()>>,
}
impl Owner {
    pub(super) fn new(keys: Vec<Chord>, events: Events) -> Result<(Self, Errors)> {
        let (tx, ready) = mpsc::sync_channel(1);
        let join = thread::Builder::new()
            .name("desktop shortcuts".into())
            .spawn(move || {
                let mut errors = Errors::new();
                // SAFETY: this thread creates its own queue and owns all IDs.
                // No UI address is retained or passed between threads.
                unsafe {
                    let mut msg = MSG::default();
                    PeekMessageW(&mut msg, null_mut(), 0, 0, PM_NOREMOVE);
                    for (i, k) in keys.iter().enumerate() {
                        let m = k.mods;
                        let modifiers = ((m & 1) as u32 * MOD_CONTROL)
                            | (((m >> 1) & 1) as u32 * MOD_SHIFT)
                            | (((m >> 2) & 1) as u32 * MOD_ALT)
                            | (((m >> 3) & 1) as u32 * MOD_WIN);
                        if RegisterHotKey(
                            null_mut(),
                            i as i32 + 1,
                            modifiers | MOD_NOREPEAT,
                            vk(k.usage),
                        ) == 0
                        {
                            errors.insert(
                                *k,
                                "This shortcut is reserved or in use by another program.".into(),
                            );
                        }
                    }
                    if tx.send((GetCurrentThreadId(), errors)).is_ok() {
                        while GetMessageW(&mut msg, null_mut(), 0, 0) > 0 {
                            if msg.message == WM_HOTKEY
                                && let Some(&key) = keys.get(msg.wParam.wrapping_sub(1))
                            {
                                events.notify(key);
                            }
                        }
                    }
                    for i in 1..=keys.len() {
                        UnregisterHotKey(null_mut(), i as i32);
                    }
                }
            })?;
        let (thread_id, errors) = ready.recv().context("Could not register shortcuts")?;
        Ok((
            Self {
                thread_id,
                join: Some(join),
            },
            errors,
        ))
    }
}
impl Drop for Owner {
    fn drop(&mut self) {
        // SAFETY: the ID is from the dedicated message thread above.
        let ok = unsafe { PostThreadMessageW(self.thread_id, WM_QUIT, 0, 0) };
        if ok != 0
            && let Some(handle) = self.join.take()
        {
            let _ = handle.join();
        }
    }
}
#[cfg(test)]
mod tests {
    #[test]
    fn coverage() {
        for usage in 0..=u8::MAX {
            assert_eq!(
                super::vk(usage) != 0,
                super::Chord { usage, mods: 1 }.valid()
            );
        }
    }
}
