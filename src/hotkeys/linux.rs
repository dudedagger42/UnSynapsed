use super::*;
use anyhow::{Result, ensure};
use std::thread;
use x11rb::{
    connection::Connection,
    protocol::{Event, xproto::*},
};

pub(crate) struct Owner {
    shutdown: mpsc::Sender<()>,
    join: Option<thread::JoinHandle<()>>,
}
impl Owner {
    pub(super) fn new(keys: Vec<Chord>, events: Events) -> Result<(Self, Errors)> {
        let display = std::env::var("DISPLAY").unwrap_or_default();
        ensure!(
            crate::foreground::x11::local_display(
                &display,
                std::env::var("XDG_SESSION_TYPE").ok().as_deref(),
                std::env::var_os("WAYLAND_DISPLAY").is_some()
            ),
            "Global shortcuts require a local X11 session."
        );
        let (conn, screen) = x11rb::connect(Some(&format!("unix/{display}")))?;
        let root = conn.setup().roots[screen].root;
        let (shutdown, rx) = mpsc::channel();
        let mut errors = Errors::new();
        let mut registered = BTreeMap::new();
        for k in keys {
            let Some(code) = crate::keycodes::code(k.usage).and_then(|c| u8::try_from(c + 8).ok())
            else {
                errors.insert(k, "No matching keyboard code on this desktop.".into());
                continue;
            };
            let m = u16::from(k.mods);
            let flags = ((m & 1) << 2) | ((m & 2) >> 1) | ((m & 4) << 1) | ((m & 8) << 3);
            let mut success = vec![];
            // Caps Lock and Num Lock must not alter the chosen shortcut.
            for lock in [0, 2, 16, 18] {
                let mods = ModMask::from(flags | lock);
                if conn
                    .grab_key(false, root, mods, code, GrabMode::ASYNC, GrabMode::ASYNC)?
                    .check()
                    .is_err()
                {
                    errors.insert(k, "Shortcut in use by another program.".into());
                    for old in success.drain(..) {
                        conn.ungrab_key(code, root, old)?;
                    }
                    break;
                }
                success.push(mods);
            }
            if !success.is_empty() {
                registered.insert((code, flags), k);
            }
        }
        conn.flush()?;
        let join = thread::Builder::new()
            .name("desktop shortcuts".into())
            .spawn(move || {
                let mut held = BTreeSet::new();
                while matches!(
                    rx.recv_timeout(Duration::from_millis(8)),
                    Err(mpsc::RecvTimeoutError::Timeout)
                ) {
                    if !held.is_empty() {
                        let Ok(cookie) = conn.query_keymap() else {
                            return;
                        };
                        let Ok(map) = cookie.reply() else { return };
                        held.retain(|&code: &u8| {
                            map.keys[usize::from(code / 8)] & (1 << (code % 8)) != 0
                        });
                    }
                    loop {
                        match conn.poll_for_event() {
                            Ok(Some(Event::KeyRelease(e))) => {
                                held.remove(&e.detail);
                            }
                            Ok(Some(Event::KeyPress(e))) => {
                                if let Some(&key) =
                                    registered.get(&(e.detail, u16::from(e.state) & 0x4d))
                                {
                                    // An active passive grab would intercept everything until
                                    // release, including the shortcut's own pasted text. Free
                                    // only our grab before telling the UI to start playback.
                                    let Ok(cookie) = conn.ungrab_keyboard(e.time) else {
                                        return;
                                    };
                                    if cookie.check().is_err() {
                                        return;
                                    }
                                    if held.insert(e.detail) {
                                        events.notify(key);
                                    }
                                }
                            }
                            Ok(Some(_)) => {}
                            Ok(None) => break,
                            Err(_) => return,
                        }
                    }
                }
            })?;
        Ok((
            Self {
                shutdown,
                join: Some(join),
            },
            errors,
        ))
    }
}
impl Drop for Owner {
    fn drop(&mut self) {
        let _ = self.shutdown.send(());
        if let Some(join) = self.join.take() {
            let _ = join.join();
        }
    }
}
