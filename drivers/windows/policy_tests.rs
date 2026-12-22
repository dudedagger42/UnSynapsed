use super::*;
use std::collections::BTreeSet;

fn ident(id: &str) -> Option<Source> {
    identify(&id.encode_utf16().collect::<Vec<_>>())
}

fn request(source: Source, mask: u32, action: u32, sequence: u32) -> Request {
    Request {
        version: VERSION,
        source,
        mask,
        action,
        sequence,
    }
}

fn arm(state: &mut State, source: Source, mask: u32) {
    let mut reply = Reply::EMPTY;
    assert!(state.exchange(source, request(source, mask, BEGIN, 0), 1, &mut reply));
}

fn poll(state: &mut State, source: Source, mask: u32, seq: u32, now: u64) -> Vec<(u32, u32)> {
    let mut reply = Reply::EMPTY;
    assert!(state.exchange(source, request(source, mask, POLL, seq), now, &mut reply));
    assert_eq!(reply.sequence, seq + 1);
    assert_eq!(reply.source, source);
    assert_eq!(reply.mask, mask);
    assert!(
        reply.events[reply.count as usize..]
            .iter()
            .all(|e| *e == Event::default())
    );
    reply.events[..reply.count as usize]
        .iter()
        .map(|e| (e.position, e.value))
        .collect()
}

#[test]
fn package_and_rust_policy_match_every_exact_hid_collection() {
    let inf = include_str!("UnSynapsedControls.inf");
    let ids = inf
        .lines()
        .filter_map(|line| line.strip_prefix("%Controls%=Controls,"))
        .collect::<Vec<_>>();
    assert_eq!(ids.len(), 46);
    let mut endpoints = BTreeSet::new();
    for id in ids {
        let target = ident(id).expect("INF entry rejected by the driver");
        assert!(endpoints.insert(target.0));
        assert_eq!(ident(&id.to_ascii_lowercase()), Some(target));
        assert!(ident(&id.replace("1532", "0523")).is_none());
        assert!(ident(&id.replace("HID\\", "USB\\")).is_none());
        assert!(ident(&format!("{id}&COL02")).is_none());
        assert!(ident(&format!("{id}\\serial")).is_none());
        assert!(ident(&format!("X{id}")).is_none());
        if WHEELS.contains(&target.pid()) {
            assert_eq!(target.port(), 2);
            assert_eq!(target.allowed(), ROTATION);
        }
    }
    for pid in 0..=u16::MAX {
        for port in 0..3 {
            let source = Source::new(pid, port);
            assert_eq!(source.allowed() != 0, endpoints.contains(&source.0));
            assert!(!source.accepts(0));
            assert!(!source.accepts(u32::MAX));
        }
    }
    for pid in [0x50, 0x53] {
        assert_eq!(Source::new(pid, 0).allowed(), 0);
        assert_eq!(Source::new(pid, 2).allowed() & KEYPAD_WHEEL, 0);
    }
    assert!(!inf.to_lowercase().contains("addreg"));
    assert!(inf.contains("FilterPosition=Upper"));
    assert_eq!(IOCTL, 0x83b5e000);
}

#[test]
fn exact_controls_only_and_no_ordinary_keyboard_input() {
    for &pid in WHEELS {
        for port in [0, 1, 2] {
            let src = Source::new(pid, port);
            let mut s = State::IDLE;
            if port == 2 {
                arm(&mut s, src, ROTATION);
            }
            for make in 0..=255 {
                for flag in 0..=3 {
                    assert!(!s.button(src, make, flag, 2));
                }
            }
            assert!(!s.wheel(src, 0x10, 0, 2));
            assert!(!s.wheel(src, 0x20, 0, 2));
            assert!(!s.wheel(src, 0x800, 120, 2));
            assert_eq!(s.wheel(src, 0x400, 120, 2), port == 2);
            assert_eq!(s.wheel(src, 0x400, -120, 2), port == 2);
        }
    }
    for pid in [0x22b, 0x244] {
        for port in [0, 1] {
            let src = Source::new(pid, port);
            for (position, &make) in PAD.iter().enumerate() {
                let mut s = State::IDLE;
                let mask = 1 << position;
                arm(&mut s, src, mask);
                for code in 0..=255 {
                    assert!(!s.button(src, code, 2, 2));
                    assert!(!s.button(src, code, 3, 2));
                    for edge in [0, 0, 1] {
                        assert_eq!(s.button(src, code, edge, 2), make == code);
                    }
                }
                assert_eq!(
                    poll(&mut s, src, mask, 1, 3),
                    [(position as u32, 1), (position as u32, 0)]
                );
            }
        }
    }
}

#[test]
fn release_stays_with_the_original_owner_on_stop_or_expiration() {
    let src = Source::new(0x244, 0);
    let mut s = State::IDLE;
    let mut reply = Reply::EMPTY;
    assert!(!s.button(src, 2, 0, 1));
    assert!(!s.exchange(src, request(src, 1, BEGIN, 0), 2, &mut reply));
    assert!(!s.button(src, 2, 1, 2));
    arm(&mut s, src, 1);
    assert!(s.button(src, 2, 0, 3));
    s.stop();
    assert!(s.button(src, 2, 1, 4));
    assert!(!s.button(src, 2, 0, 4));
    assert!(!s.button(src, 2, 1, 4));
    arm(&mut s, src, 1);
    assert!(s.button(src, 2, 0, 5));
    assert!(s.button(src, 2, 1, LEASE + 1));
    assert!(!s.button(src, 2, 0, LEASE + 1));
    assert!(!s.exchange(src, request(src, 1, POLL, 1), LEASE + 2, &mut reply));
    assert!(s.events.iter().all(|e| *e == Event::default()));
}

#[test]
fn loss_of_client_cannot_keep_swallowing_new_wheel_steps() {
    let src = Source::new(0x226, 2);
    let mut state = State::IDLE;
    let mask = 1 << UP;
    assert!(!state.wheel(src, 0x400, 120, 0));
    arm(&mut state, src, mask);
    assert!(!state.wheel(src, 0x400, -120, 2));
    assert!(state.wheel(src, 0x400, 240, 3));
    assert_eq!(poll(&mut state, src, mask, 1, 4), [(UP, 2)]);
    assert!(state.wheel(src, 0x400, 120, LEASE + 3));
    assert!(!state.wheel(src, 0x400, 120, LEASE + 4));
    assert_eq!(state.mask, 0);
    arm(&mut state, src, mask);
    for _ in 0..CAPACITY {
        assert!(state.wheel(src, 0x400, 120, 2));
    }
    assert!(!state.wheel(src, 0x400, 120, 2));
    assert_eq!(state.mask, 0);
    assert_eq!(state.count, 0);
    assert!(state.events.iter().all(|e| *e == Event::default()));
    for delta in [1, 60, 121, 1320, i16::MAX] {
        arm(&mut state, src, mask);
        assert!(!state.wheel(src, 0x400, delta, 2));
        assert_eq!(state.mask, 0);
    }
}

#[test]
fn invalid_requests_cannot_create_expand_or_rearm_a_mapping() {
    let src = Source::new(0x22b, 1);
    let mut s = State::IDLE;
    let mut reply = Reply::EMPTY;
    for mask in [0, 1 << DIRECTIONS, 1 << UP, 1 << 31, STICK | ROTATION] {
        assert!(!s.exchange(src, request(src, mask, BEGIN, 0), 0, &mut reply));
    }
    let mut old = request(src, STICK, BEGIN, 0);
    old.version = 0;
    assert!(!s.exchange(src, old, 1, &mut reply));
    assert!(!s.exchange(
        src,
        request(Source::new(0x244, 1), STICK, BEGIN, 0),
        1,
        &mut reply
    ));
    arm(&mut s, src, STICK);
    for (mask, action, seq) in [
        (1, BEGIN, 0),
        (STICK, PROBE, 0),
        (1, POLL, 1),
        (STICK, POLL, 0),
        (STICK, 99, 1),
    ] {
        assert!(!s.exchange(src, request(src, mask, action, seq), 2, &mut reply));
    }
    assert_eq!(s.mask, STICK);
    assert!(s.exchange(src, request(src, STICK, END, 1), 3, &mut reply));
    assert!(!s.exchange(src, request(src, STICK, POLL, 1), 4, &mut reply));
}

#[test]
fn shared_click_turn_packets_preserve_every_unassigned_part() {
    let src = Source::new(0x22b, 2);
    for (mask, take, expected) in [
        (1 << UP, 0x400, vec![(UP, 2)]),
        (1 << CLICK, 0x10, vec![(CLICK, 1)]),
        (KEYPAD_WHEEL, 0x410, vec![(CLICK, 1), (UP, 2)]),
    ] {
        let mut s = State::IDLE;
        arm(&mut s, src, mask);
        // Left click is never a keypad assignment.
        assert_eq!(s.mouse_flags(src, 0x411, 240, 2), take);
        assert_eq!(poll(&mut s, src, mask, 1, 3), expected);
        assert_eq!(
            s.mouse_flags(src, 0x820, 120, 4),
            if mask & (1 << CLICK) != 0 { 0x20 } else { 0 }
        );
        assert_eq!(s.mouse_flags(src, 0x800, -120, 5), 0);
    }
}
