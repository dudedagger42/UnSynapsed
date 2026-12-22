//! Count the actual feature reports emitted to the simulated mouse. Timings
//! are projections at fixed per-request latencies, independent of CI speed.
use super::*;
use crate::link::Transport;
use std::{cell::Cell, rc::Rc};

struct Counted {
    inner: Box<dyn Transport>,
    sent: Rc<Cell<u32>>,
}

impl Transport for Counted {
    fn send(&mut self, request: &[u8; 90]) -> Result<()> {
        self.sent.set(self.sent.get() + 1);
        self.inner.send(request)
    }
    fn recv(&mut self) -> Result<[u8; 90]> {
        self.inner.recv()
    }
}

#[test]
fn animation_improves_cadence_without_increasing_hid_traffic() {
    for pid in [WIRED, DOCK] {
        for zones in 1..=3 {
            check_budget(pid, zones, false);
        }
    }
    check_budget(DOCK, 0, true);
    check_budget(DOCK, 3, true);
}

fn check_budget(pid: u16, mouse_zones: usize, dock: bool) {
    let mut link = crate::simulation::mock(false);
    link.pid = pid;
    let sent = Rc::new(Cell::new(0));
    link.io = Box::new(Counted {
        inner: link.io,
        sent: sent.clone(),
    });
    let mut live = LiveEffects::default();
    // Identical blend endpoints give deterministic RGB changes across every
    // zone without recording sound or accessing the OS audio meter.
    let effect = Light {
        effect: 9,
        level: 39,
        rgb: [0; 3],
        alt: [0; 3],
        ..Light::default()
    };
    let mut mouse = Profile::default();
    for &(id, _) in &route(pid).model.zones[..mouse_zones] {
        mouse.lights.insert(id, effect);
    }
    live.start(&mut link, &mouse, None).unwrap();
    if dock {
        let mut base = Profile {
            target: Target::Dock,
            ..Default::default()
        };
        base.lights.insert(DOCK_ZONE, effect);
        live.start(&mut link, &base, None).unwrap();
    }
    assert!(live.animated());
    let mut sample = |rgb, refresh| {
        for scene in live.scenes.values_mut() {
            for zone in scene.zones.values_mut() {
                zone.effect.rgb = rgb;
                zone.effect.alt = rgb;
            }
        }
        live.checked = if refresh {
            None
        } else {
            Some((pid, Instant::now()))
        };
        sent.set(0);
        let quiet = live.tick(&mut link, None, &Default::default()).unwrap();
        (sent.get(), quiet)
    };
    let cold = sample([255; 3], true);
    let warm = sample([128; 3], false);
    assert_eq!(sample([128; 3], false), (1, Duration::from_millis(100)));
    let zones = mouse_zones as u32 + u32::from(dock);
    let identity = 1 + u32::from(pid == DOCK);
    assert_eq!(warm.0, 1 + 4 * zones);
    assert_eq!(cold.0, warm.0 + identity);

    // Previously each scene re-read identity and the slot. Each changed
    // color needed two GETs, a SET, and two confirmation GETs.
    let targets = u32::from(mouse_zones > 0) + u32::from(dock);
    let previous = targets * (identity + 1) + 5 * zones;
    for micros in [6000, 14490, 21600] {
        let delay = Duration::from_micros(micros);
        let old_frame = Duration::from_millis(100) + delay * previous;
        let start = Instant::now();
        // Check both cases independently. Changes elsewhere can invalidate
        // the cache before every frame.
        for (count, quiet) in [cold, warm] {
            let interval = next_frame(start, start + delay * count, quiet) - start;
            assert!(interval * previous >= old_frame * count);
            assert!(interval < old_frame);
        }
    }
}
