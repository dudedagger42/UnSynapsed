//! Session-only metadata. A stalled media player must never block HID commands.
//! Do not log titles, persist them in profiles, or start a player.
use super::super::Picture;
use anyhow::{Context, Result};
use std::{
    sync::{Arc, Mutex, mpsc},
    time::{Duration, Instant},
};

#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "macos")]
mod mac;
#[cfg(windows)]
mod windows;

fn track(title: &str, artist: &str) -> String {
    let clean = |s: &str| {
        s.chars()
            .take(256)
            .map(|c| if c.is_control() { ' ' } else { c })
            .collect::<String>()
            .trim()
            .to_owned()
    };
    [clean(title), clean(artist)]
        .into_iter()
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join(" - ")
}

#[derive(Clone)]
pub(super) struct Media {
    state: Arc<Mutex<Current>>,
    _keep: mpsc::Sender<()>,
}
#[derive(Clone)]
pub(in crate::catalog::oled) struct Track {
    pub text: String,
    pub since: Instant,
    pub art: Picture,
}
#[derive(Default)]
struct Current {
    latest: Option<Track>,
    error: Option<String>,
}
impl Media {
    pub(super) fn start(pid: u16, height: usize, paint: super::Paint) -> Result<Self> {
        let state = Arc::new(Mutex::new(Current::default()));
        let shared = state.clone();
        let (keep, drop_signal) = mpsc::channel();
        std::thread::Builder::new()
            .name("display-media".into())
            .spawn(move || {
                let run = || -> Result<()> {
                    #[cfg(windows)]
                    let mut player = windows::Player::open()?;
                    #[cfg(target_os = "linux")]
                    let mut player = linux::Player::open()?;
                    #[cfg(target_os = "macos")]
                    let mut player = mac::Player;
                    loop {
                        if drop_signal.try_recv() == Err(mpsc::TryRecvError::Disconnected) {
                            break;
                        }
                        let text = player.playing()?;
                        if shared
                            .lock()
                            .is_ok_and(|v| v.latest.as_ref().is_none_or(|t| t.text != text))
                        {
                            let art = paint(pid, &text, height)?;
                            if let Ok(mut v) = shared.lock() {
                                v.latest = Some(Track {
                                    text,
                                    since: Instant::now(),
                                    art,
                                });
                            }
                        }
                        if !matches!(
                            drop_signal.recv_timeout(Duration::from_secs(2)),
                            Err(mpsc::RecvTimeoutError::Timeout)
                        ) {
                            break;
                        }
                    }
                    Ok(())
                };
                if let Err(e) = run()
                    && let Ok(mut v) = shared.lock()
                {
                    v.latest = None;
                    v.error = Some(format!("{e:#}"));
                }
            })?;
        Ok(Self { state, _keep: keep })
    }
    pub(super) fn current(&self) -> Result<Option<Track>> {
        let v = self.state.lock().ok().context("Media reader stopped")?;
        if let Some(e) = &v.error {
            anyhow::bail!("{e}")
        }
        Ok(v.latest.clone())
    }
}

#[test]
fn title_and_artist_are_plain_single_line_text() {
    assert_eq!(track("Song\nTitle", " Alice "), "Song Title - Alice");
    assert_eq!(track("Étude", ""), "Étude");
    assert_eq!(track("", " Artist"), "Artist");
    assert!(track("", " \r ").is_empty());
    assert_eq!(track(&"𐀀".repeat(8192), "").chars().count(), 256);
}
