use super::*;
use crate::catalog::PRODUCTS;
use crate::catalog::onboard::local::replacement::policy::{ARROWS, LEASE, PAD, State};
use crate::catalog::onboard::{inputs, local};
use std::cell::{Cell, RefCell};
use std::collections::BTreeSet;
use std::rc::Rc;

#[derive(Clone)]
struct Mock {
    source: Source,
    state: Rc<RefCell<State>>,
    clock: Rc<Cell<u64>>,
    fault: Rc<Cell<Option<u32>>>,
    history: Rc<RefCell<Vec<u32>>>,
}
impl Mock {
    fn at(pid: u16, port: u16) -> Self {
        Self {
            source: Source::new(pid, port),
            state: Rc::new(RefCell::new(State::IDLE)),
            clock: Rc::new(Cell::new(10)),
            fault: Rc::default(),
            history: Rc::default(),
        }
    }
    fn open(&self) -> (Source, Self) {
        (self.source, self.clone())
    }
    fn button(&self, make: u16, flags: u16, stamp: u64) -> bool {
        self.state
            .borrow_mut()
            .button(self.source, make, flags, stamp)
    }
    fn wheel(&self, flags: u16, delta: i16) -> bool {
        self.state.borrow_mut().wheel(self.source, flags, delta, 11)
    }
}
impl Transport for Mock {
    fn exchange(&mut self, request: &Request, reply: &mut Reply) -> Result<()> {
        self.history.borrow_mut().push(request.action);
        ensure!(self.fault.get() != Some(request.action), "Disconnected");
        ensure!(
            self.state
                .borrow_mut()
                .exchange(self.source, *request, self.clock.get(), reply),
            "Expired lease"
        );
        Ok(())
    }
}

fn read(s: &mut Session<Mock>) -> Result<Vec<Input>> {
    let mut result = vec![];
    s.drain(|e| {
        result.push(e);
        Ok(())
    })?;
    Ok(result)
}

#[test]
fn every_windows_filter_endpoint_has_a_real_catalog_route() {
    let expected: BTreeSet<_> = PRODUCTS
        .values()
        .filter(|p| {
            local::supported(p.pid)
                && p.layout()
                    .buttons
                    .iter()
                    .any(|b| matches!(inputs::route(p, b), Some(inputs::Route::Volume(_))))
        })
        .map(|p| p.pid)
        .collect();
    assert_eq!(expected, WHEELS.iter().copied().collect());
    assert_eq!(expected.len(), 33);
    assert_eq!(u32::from(keypad::CLICK), CLICK);
    assert_eq!(u32::from(keypad::UP), UP);
    assert_eq!(u32::from(keypad::DOWN), DOWN);
    assert_eq!(PAD, keypad::KEYS.map(|(_, _, scan)| scan));
}

#[test]
fn all_rotary_routes_have_independent_directions_and_exact_detent_counts() -> Result<()> {
    for &pid in WHEELS {
        for directions in [1, 2, 3] {
            for media in [true, false] {
                let plan = Plan {
                    directions,
                    reversed: false,
                    media,
                };
                let port = Mock::at(pid, 2);
                let mut s = Session::start(pid, wheel_selection(plan), vec![port.open()])?;
                for (delta, step) in [(360, 1), (-240, -1)] {
                    let intercepted = plan.takes(step) || media;
                    assert_eq!(port.wheel(0x400, delta), intercepted);
                    let count = if intercepted {
                        delta.unsigned_abs() as usize / 120
                    } else {
                        0
                    };
                    assert_eq!(read(&mut s)?, vec![Input::Rotation(step); count]);
                }
                s.finish()?;
                assert!(!port.wheel(0x400, 120));
            }
        }
    }
    Ok(())
}

#[test]
fn number_pads_and_gamepad_switches_round_trip_without_vendor_software() -> Result<()> {
    for pid in [0x50, 0x53, 0x22b, 0x244] {
        let primary = if keypad::side(pid) { 2 } else { 0 };
        let a = Mock::at(pid, primary);
        let b = Mock::at(pid, 1);
        let switches = keypad::switches(pid);
        let plan = keypad::Plan {
            pid,
            buttons: (1 << switches.len()) - 1,
            stick: None,
        };
        let mut s = Session::start(pid, keypad_selection(plan), vec![a.open(), b.open()])?;
        for (pos, &(_, _, scan)) in switches.iter().enumerate() {
            let stamp = 11 + pos as u64 * 4;
            assert!(b.button(scan, 0, stamp));
            assert!(a.button(scan, 0, stamp + 1));
            assert!(b.button(scan, 1, stamp + 2));
            assert_eq!(read(&mut s)?, [Input::Button(pos as u8, true)]);
            assert!(a.button(scan, 1, stamp + 3));
            assert_eq!(read(&mut s)?, [Input::Button(pos as u8, false)]);
        }
        assert!(!a.button(0x4b, 2, 500));
        assert!(!a.button(0x4b, 3, 501));
        assert!(!a.button(0x5b, 0, 502));
        s.finish()?;
    }
    Ok(())
}

#[test]
fn digital_stick_transitions_and_clicks_preserve_their_order() -> Result<()> {
    for pid in [0x22b, 0x244] {
        let a = Mock::at(pid, 0);
        let b = Mock::at(pid, 1);
        let w = Mock::at(pid, 2);
        let plan = keypad::Plan {
            pid,
            buttons: KEYPAD_WHEEL,
            stick: Some(true),
        };
        let mut s = Session::start(
            pid,
            keypad_selection(plan),
            vec![a.open(), b.open(), w.open()],
        )?;
        assert!(w.wheel(0x10, 0));
        assert!(w.wheel(0x20, 0));
        assert!(w.wheel(0x400, -120));
        assert_eq!(
            read(&mut s)?,
            [
                Input::Button(21, true),
                Input::Button(21, false),
                Input::Rotation(-1)
            ]
        );
        for (i, (x, y)) in [(0, 2), (0, 3), (1, 2), (1, 3)].into_iter().enumerate() {
            let t = 20 + i as u64 * 10;
            assert!(b.button(ARROWS[x], 2, t));
            assert!(a.button(ARROWS[y], 2, t + 1));
            assert!(b.button(ARROWS[x], 3, t + 2));
            assert!(a.button(ARROWS[y], 3, t + 3));
            assert_eq!(
                read(&mut s)?,
                [
                    Input::Directions(1 << x),
                    Input::Directions((1 << x) | (1 << y)),
                    Input::Directions(1 << y),
                    Input::Directions(0)
                ]
            );
        }
        s.finish()?;
    }
    Ok(())
}

#[test]
fn failed_probe_or_start_and_disconnect_never_enable_partial_playback() -> Result<()> {
    let pid = 0x244;
    for action in [PROBE, BEGIN] {
        let a = Mock::at(pid, 0);
        let b = Mock::at(pid, 1);
        b.fault.set(Some(action));
        assert!(Session::start(pid, 1, vec![a.open(), b.open()]).is_err());
        assert!(!a.button(2, 0, 100));
        let expected = if action == PROBE {
            vec![PROBE]
        } else {
            vec![PROBE, BEGIN, END]
        };
        assert_eq!(*a.history.borrow(), expected);
    }
    let a = Mock::at(pid, 0);
    let b = Mock::at(pid, 1);
    let mut s = Session::start(pid, 1, vec![a.open(), b.open()])?;
    assert!(a.button(2, 0, 11));
    b.fault.set(Some(POLL));
    let mut sent = 0;
    assert!(
        s.drain(|_| {
            sent += 1;
            Ok(())
        })
        .is_err()
    );
    assert_eq!(sent, 0);
    a.clock.set(12 + LEASE);
    assert!(read(&mut s).is_err());
    assert!(s.finish().is_err());
    assert_eq!(b.history.borrow().last(), Some(&END));
    Ok(())
}

#[test]
fn missing_primary_or_mixed_devices_are_rejected_before_handshake() {
    let a = Mock::at(0x244, 0);
    let b = Mock::at(0x244, 1);
    let foreign = Mock::at(0x22b, 1);
    assert!(Session::start(0x244, 1, vec![a.open(), a.open()]).is_err());
    assert!(Session::start(0x244, 1, vec![a.open(), foreign.open()]).is_err());
    assert!(Session::start(0x244, 1, vec![b.open()]).is_err());
    assert!(Session::start(0x244, 1 | ROTATION, vec![a.open(), b.open()]).is_err());
    assert!(a.history.borrow().is_empty());
    assert!(b.history.borrow().is_empty());
}

#[test]
fn invalid_poll_never_delivers_the_good_prefix_of_a_batch() -> Result<()> {
    struct Faulty(Mock, fn(&mut Reply));
    impl Transport for Faulty {
        fn exchange(&mut self, request: &Request, reply: &mut Reply) -> Result<()> {
            self.0.exchange(request, reply)?;
            if request.action == POLL {
                (self.1)(reply);
            }
            Ok(())
        }
    }
    let faults: &[fn(&mut Reply)] = &[
        |r| r.source = Source::new(0x244, 1),
        |r| r.version += 1,
        |r| r.mask |= STICK,
        |r| r.reserved = 1,
        |r| r.sequence -= 1,
        |r| r.count = u32::MAX,
        |r| r.events[1].position = 5,
        |r| r.events[1].position = 32,
        |r| r.events[1].value = 2,
        |r| r.events[1].tick = 0,
    ];
    for &fault in faults {
        let port = Mock::at(0x244, 0);
        let mut session =
            Session::start(0x244, 1, vec![(port.source, Faulty(port.clone(), fault))])?;
        assert!(port.button(2, 0, 11));
        assert!(port.button(2, 1, 12));
        assert!(session.drain(|_| panic!("partial delivery")).is_err());
    }
    Ok(())
}
