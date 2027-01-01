//! Lighting that a device didn't take back, usually because it fell asleep
//! during a scene. Keep it for this exact connection and try again, but only
//! while the scene's own mode is still on the device.
use super::*;
use crate::live_effects::displaced;

/// The first pause between two tries. It doubles up to the second one, because
/// a mouse can sleep for hours and every try waits for its reply.
pub(super) const PAUSE: Duration = Duration::from_secs(4);
pub(super) const LONGEST: Duration = Duration::from_secs(60);
/// After this only a new scene or another lighting change from the user brings
/// the lighting back. The custom mode doesn't say which app sends its frames,
/// so a later try could take it from an app that started in the meantime.
pub(super) const TIMEOUT: Duration = Duration::from_secs(30 * 60);
/// How often a device that answers may fail to take its lighting back.
const WRITES: u8 = 5;

pub(super) struct Owed {
    pub(super) player: Player,
    next: Instant,
    pause: Duration,
    until: Instant,
    writes: u8,
}
impl Owed {
    fn new(mut player: Player) -> Self {
        // Only the restore point is needed now. Let go of the inputs.
        player.ambient.interrupt();
        player.meter = None;
        // Only the frames of a game can tell whose brightness this is.
        if player.token != 0 {
            player.game = None;
        }
        if let Some(stream) = &mut player.stream {
            stream.stop_fast();
            stream.reactive = None;
        }
        let now = Instant::now();
        Self {
            player,
            next: now + PAUSE,
            pause: PAUSE,
            until: now + TIMEOUT,
            writes: 0,
        }
    }
    /// When to try again.
    pub(super) fn next(&self) -> Instant {
        self.next
    }
    /// Returns whether it still has to be restored.
    pub(super) fn retry(&mut self, now: Instant) -> bool {
        if !device_pid_allowed(self.player.link.pid) {
            return false;
        }
        if now < self.next || now >= self.until || self.writes >= WRITES {
            return true;
        }
        self.pause = (self.pause * 2).min(LONGEST);
        self.next = now + self.pause;
        let result = self.player.recall().and_then(|()| {
            self.writes += 1;
            self.player.restore()
        });
        result.is_err_and(|e| !displaced(&e))
    }
}

impl Player {
    /// Is what this scene showed, or what it was restoring, still there? A
    /// write that lost its reply may have arrived.
    pub(super) fn recall(&mut self) -> Result<()> {
        with_device_target(self.link.pid, || {
            self.key.check(&mut self.link, true)?;
            let follow = self.unowned_frame_levels();
            let mut seen = Vec::with_capacity(self.zones.len());
            for (&id, z) in &self.zones {
                let now = z.region.read(&mut self.link)?;
                let level_sent = z.pending.is_some_and(|p| p.level != z.last.level);
                let unowned = follow && !level_sent && z.unowned_level_matches(now);
                let ours = [z.last, z.saved, z.pending.unwrap_or(z.last)];
                ensure!(
                    ours.iter().any(|f| f.color == now.color)
                        && (unowned || ours.iter().any(|f| f.level == now.level)),
                    "Zone {id} changed in another controller"
                );
                seen.push((now, unowned));
            }
            for (z, (now, unowned)) in self.zones.values_mut().zip(seen) {
                if unowned {
                    z.follow_level(now);
                }
                z.last = now;
                z.pending = None;
            }
            Ok(())
        })
    }
}

impl Bank {
    /// Restore the lighting from before a scene that ended. A device that
    /// doesn't answer gets it later.
    pub(super) fn give_back(&mut self, target: Output, mut player: Player) -> Result<()> {
        let result = player.restore();
        self.gave_back(target, player, result)
    }
    /// The same for a device whose own thread already tried.
    pub(super) fn gave_back(
        &mut self,
        target: Output,
        player: Player,
        result: Result<()>,
    ) -> Result<()> {
        if let Err(e) = &result {
            if displaced(e) {
                self.3.remove(&target);
            } else if player
                .zones
                .values()
                .any(|z| z.saved != z.last || z.pending.is_some())
            {
                self.4.insert(target, Owed::new(player));
            }
        }
        result
    }
    pub(super) fn retry_owed(&mut self, now: Instant) {
        self.4.retain(|_, owed| owed.retry(now));
    }
    /// Try once more before other lighting is written. The new lighting wins
    /// over a device that still doesn't answer.
    pub(super) fn settle(&mut self, target: Option<Output>, pid: Option<u16>) {
        let quit = target.is_none() && pid.is_none();
        self.4.retain(|t, owed| {
            if target.is_some_and(|only| only != *t)
                || pid.is_some_and(|only| only != owed.player.link.pid)
            {
                return true;
            }
            let player = &mut owed.player;
            let result = player.recall().and_then(|()| player.restore());
            !quit && result.is_err_and(|e| !displaced(&e))
        });
    }
    /// Before a scene inherits what is owed, make sure that it's still valid.
    pub(super) fn recall(&mut self, pid: u16, routes: &radio::Routes) -> Result<()> {
        let mut all = self.4.iter_mut();
        let Some((&target, owed)) = all.find(|(_, o)| o.player.link.pid == pid) else {
            return Ok(());
        };
        let mut seen = owed.player.recall();
        if seen.as_ref().is_err_and(|e| !displaced(e)) {
            // The device may be awake again with only the old handle dead.
            owed.player.link = open(pid, routes)?;
            seen = owed.player.recall();
        }
        match seen {
            Ok(()) => {
                let now = Instant::now();
                if now < owed.until {
                    owed.next = now;
                }
                Ok(())
            }
            Err(e) if displaced(&e) => {
                self.4.remove(&target);
                Ok(())
            }
            Err(e) => Err(e),
        }
    }
}
