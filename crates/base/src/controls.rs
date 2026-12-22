//! State of explicitly selected game controls. No keyboard hooks, character
//! conversion, event logs or background collection.
use crate::keycodes;
use anyhow::{Context, Result, ensure};

pub fn pressed(usage: u8) -> Result<bool> {
    ensure!(matches!(usage,58..=68|104..=115), "Select a function key.");
    read(&[usage], false).map(|state| state.keys & 1 != 0)
}

#[derive(Default, Debug, Clone, Copy)]
pub struct State {
    pub keys: u16,
    pub buttons: u8,
    pub cancel: bool,
}

#[cfg(windows)]
pub fn virtual_key(usage: u8) -> Option<u32> {
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::{MAPVK_VSC_TO_VK_EX, MapVirtualKeyW};
    let scan = keycodes::code(usage)?;
    // SAFETY: translate a hardware scan code to a key ID, never to text.
    let vk = unsafe { MapVirtualKeyW(scan.into(), MAPVK_VSC_TO_VK_EX) };
    (vk != 0).then_some(vk)
}

#[cfg(windows)]
pub fn read(keys: &[u8], pointer: bool) -> Result<State> {
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::*;
    ensure!(
        keys.len() <= 16 && crate::foreground::interactive(),
        "The active desktop changed."
    );
    // SAFETY: test only the high (currently down) bit of a selected control.
    // The low bit describes unrelated, earlier changes and is ignored.
    let down = |vk: u32| unsafe { GetAsyncKeyState(vk as i32) < 0 };
    let mut state = State::default();
    for (i, &usage) in keys.iter().enumerate() {
        let vk =
            virtual_key(usage).context("This game control is unavailable on this keyboard.")?;
        if down(vk) {
            state.keys |= 1 << i;
        }
    }
    if pointer {
        state.cancel = down(VK_ESCAPE.into());
        for (i, vk) in [VK_LBUTTON, VK_RBUTTON, VK_MBUTTON, VK_XBUTTON1, VK_XBUTTON2]
            .into_iter()
            .enumerate()
        {
            if down(vk.into()) {
                state.buttons |= 1 << i;
            }
        }
    }
    Ok(state)
}

#[cfg(target_os = "linux")]
pub fn read(keys: &[u8], pointer: bool) -> Result<State> {
    use x11rb::protocol::xproto::*;
    ensure!(
        keys.len() <= 16
            && keys
                .iter()
                .all(|k| keycodes::code(*k).is_some_and(|n| n < 248)),
        "Invalid X11 game controls."
    );
    crate::foreground::x11::query(|d| {
        let map = d.conn.query_keymap()?.reply()?.keys;
        let down = |n: usize| map[n / 8] & (1 << (n % 8)) != 0;
        let mut state = State::default();
        for (i, &usage) in keys.iter().enumerate() {
            if down(usize::from(keycodes::code(usage).unwrap()) + 8) {
                state.keys |= 1 << i;
            }
        }
        if pointer {
            state.cancel = down(9);
            let p = d.conn.query_pointer(d.root)?.reply()?;
            for (i, m) in [
                KeyButMask::BUTTON1,
                KeyButMask::BUTTON3,
                KeyButMask::BUTTON2,
            ]
            .into_iter()
            .enumerate()
            {
                if p.mask.contains(m) {
                    state.buttons |= 1 << i;
                }
            }
        }
        Ok(Some(state))
    })
    .context("This feature needs a local X11 desktop.")
}

#[cfg(target_os = "macos")]
pub fn read(keys: &[u8], pointer: bool) -> Result<State> {
    #[link(name = "CoreGraphics", kind = "framework")]
    unsafe extern "C" {
        fn CGEventSourceKeyState(state: i32, key: u16) -> bool;
        fn CGEventSourceButtonState(state: i32, button: u32) -> bool;
        fn CGPreflightListenEventAccess() -> bool;
    }
    ensure!(keys.len() <= 16, "Choose up to sixteen controls.");
    let mut state = State::default();
    // SAFETY: only constant public button IDs and mapped virtual keys are
    // passed. Never change permissions or prompt the user in the background.
    unsafe {
        ensure!(
            CGPreflightListenEventAccess(),
            "Allow Input Monitoring to use game controls."
        );
        for (i, &usage) in keys.iter().enumerate() {
            let code = keycodes::code(usage).context("This key has no macOS equivalent.")?;
            if CGEventSourceKeyState(0, code) {
                state.keys |= 1 << i;
            }
        }
        if pointer {
            state.cancel = CGEventSourceKeyState(0, 53);
            for i in 0..5 {
                if CGEventSourceButtonState(0, i) {
                    state.buttons |= 1 << i;
                }
            }
        }
    }
    Ok(state)
}
