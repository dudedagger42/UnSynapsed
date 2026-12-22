use super::*;
use crate::catalog::winrt::{Runtime, wait};
use ::windows::Media::Control::{
    GlobalSystemMediaTransportControlsSessionManager as Sessions,
    GlobalSystemMediaTransportControlsSessionPlaybackStatus as Status,
};
pub(super) struct Player {
    manager: Sessions,
    _runtime: Runtime,
}
impl Player {
    pub(super) fn open() -> Result<Self> {
        let runtime = Runtime::enter()?;
        let manager =
            wait(Sessions::RequestAsync()?).context("Allow access to Windows media sessions")?;
        Ok(Self {
            manager,
            _runtime: runtime,
        })
    }
    pub(super) fn playing(&mut self) -> Result<String> {
        // WinRT represents an absent CurrentSession by a null object.
        let Ok(session) = self.manager.GetCurrentSession() else {
            return Ok(String::new());
        };
        if session.GetPlaybackInfo()?.PlaybackStatus()? != Status::Playing {
            return Ok(String::new());
        }
        let props = wait(session.TryGetMediaPropertiesAsync()?)?;
        Ok(track(
            &props.Title()?.to_string_lossy(),
            &props.Artist()?.to_string_lossy(),
        ))
    }
}
