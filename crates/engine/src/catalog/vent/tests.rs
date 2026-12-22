use super::*;

#[test]
fn curves_retain_their_own_selectors_and_use_the_correct_units() {
    for pid in [CORE, PAD, PWM] {
        let mut p = Program::default_for(pid);
        p.mode = Mode::Curve;
        for &source in sources(pid) {
            p.source = source;
            for i in 0..3 {
                p.index = i;
                let defaults = p.points(pid).to_vec();
                assert!(defaults.len() >= 3);
                p.validate(pid).unwrap();
                let (min, max) = limits(pid);
                let mut last = min;
                for t in 10..=1100 {
                    let y = p.at(pid, t);
                    assert!((last..=max).contains(&y));
                    last = y;
                }
            }
        }
    }
    let mut p = Program::default_for(PAD);
    p.mode = Mode::Curve;
    assert_eq!(p.at(PAD, 650), 1600);
    p.replace(PAD, vec![(40, 1000), (85, 2250)]);
    p.source = Source::Gpu;
    assert_eq!(p.points(PAD), factory(PAD, Source::Gpu, 1));
    p.source = Source::Cpu;
    assert_eq!(p.points(PAD), [(40, 1000), (85, 2250)]);
    assert_eq!(Program::default_for(PWM).at(PWM, 300), 50);
}

use crate::link::Transport;
use std::sync::{Arc, Mutex};

#[derive(Default)]
struct State {
    mode: [u8; 8],
    level: [u8; 8],
    out: Vec<(u8, Vec<u8>)>,
    missing: Option<u8>,
    fail: Option<u8>,
    lose_mode_ack: bool,
    wrong: bool,
    pad: [u8; 3],
    power: [u8; 2],
    stale: Option<(u8, Vec<u8>)>,
    delay: bool,
    ignored: bool,
    chassis: u8,
    rpm: u16,
    manual: u8,
}
struct Sim {
    state: Arc<Mutex<State>>,
    last: [u8; 90],
}
impl Transport for Sim {
    fn send(&mut self, p: &[u8; 90]) -> Result<()> {
        self.last = *p;
        let b = &p[8..8 + usize::from(p[5])];
        let mut s = self.state.lock().unwrap();
        if p[7] < 128 {
            s.out.push((p[7], b.to_vec()));
        }
        let data = match (p[6], p[7], b) {
            (0, 0xb7, [0]) => vec![s.power[0]],
            (0, 0xd7, [0]) => vec![s.power[1]],
            (0, 0xb5, _) => {
                let mut v = vec![0, 8, 1, 1, 1, 1, 1, 1, 1, 1];
                if let Some(i) = s.missing {
                    v[1 + usize::from(i)] = 0
                }
                v
            }
            (13, 0x90, [0, 0, 0]) => s.pad.to_vec(),
            (13, 0x10, [f, m, n]) => {
                if s.delay {
                    s.stale = Some((0x90, s.pad.to_vec()));
                }
                if !s.ignored {
                    s.pad = [*f, *m, *n];
                }
                vec![]
            }
            (13, 0x83, [6, ..]) => vec![6, 0, 0, 0, 0, 0, 11, 0, 0, 0, 24, 0],
            (13, 0x85, _) => vec![1, s.chassis],
            (13, 0x82, [0, 6, 0, 0]) => vec![0, 6, s.manual, 0],
            (13, 0x81, [0, 6, 0, 0, 0, 0]) => {
                let [a, b] = s.rpm.to_be_bytes();
                vec![0, 6, a, b, 0, 0]
            }
            (13, 2, [0, 6, m, 0, 0, 0]) => {
                if s.delay {
                    s.stale = Some((0x82, vec![0, 6, s.manual, 0]));
                }
                s.manual = *m;
                if std::mem::take(&mut s.lose_mode_ack) {
                    bail!("Lost mode reply")
                }
                vec![]
            }
            (13, 1, [0, 6, a, b, 0, 0]) => {
                s.rpm = u16::from_be_bytes([*a, *b]);
                vec![]
            }
            (13, op, [1, n @ 5..=12, ..]) => {
                assert_eq!(p[1], n - 4);
                let i = (n - 5) as usize;
                let id = if s.wrong { *n + 1 } else { *n };
                match op {
                    0x82 => vec![1, id, s.mode[i], 0],
                    0x8d => vec![1, id, s.level[i]],
                    2 => {
                        if s.delay {
                            s.stale = Some((0x82, vec![1, id, s.mode[i], 0]));
                        }
                        s.mode[i] = b[2];
                        if std::mem::take(&mut s.lose_mode_ack) {
                            bail!("Lost mode reply")
                        }
                        vec![]
                    }
                    13 => {
                        s.level[i] = b[2];
                        if s.fail == Some(n - 4) {
                            s.fail = None;
                            bail!("Missing reply after a fan update")
                        }
                        vec![]
                    }
                    _ => panic!("unexpected operation"),
                }
            }
            _ => panic!("Unexpected command {b:?}"),
        };
        let data = if s.stale.as_ref().is_some_and(|(op, _)| *op == p[7]) {
            s.stale.take().unwrap().1
        } else {
            data
        };
        self.last[0] = 2;
        self.last[5] = data.len() as u8;
        self.last[8..8 + data.len()].copy_from_slice(&data);
        self.last[88] = self.last[2..88].iter().fold(0, |a, b| a ^ b);
        Ok(())
    }
    fn recv(&mut self) -> Result<[u8; 90]> {
        Ok(self.last)
    }
}
fn board(pid: u16, ports: &[u8], p: Program) -> (Session, session::Request, Arc<Mutex<State>>) {
    board_with_pad(pid, ports, p, [0, 0, 32])
}
fn board_with_pad(
    pid: u16,
    ports: &[u8],
    p: Program,
    pad: [u8; 3],
) -> (Session, session::Request, Arc<Mutex<State>>) {
    let shared = Arc::new(Mutex::new(State {
        mode: [6; 8],
        level: [45; 8],
        chassis: 42,
        manual: 0,
        rpm: 1290,
        power: [1, 1],
        pad,
        ..Default::default()
    }));
    let mut l = Link {
        pid,
        io: Box::new(Sim {
            last: [0; 90],
            state: shared.clone(),
        }),
    };
    let mut allowed = vec![];
    let mut seen = BTreeMap::new();
    let mut plans = Plans::default();
    for &n in ports {
        let v = read(&mut l, n).unwrap();
        allowed.push((Control::Vent(n), Value::Vent(v)));
        seen.insert(n, v);
        plans.channels.insert(n, p.clone());
    }
    (
        Session(Some((l, allowed)), None, None),
        session::Request {
            pid,
            profile: "Morning".into(),
            start: Some((plans, seen)),
        },
        shared,
    )
}

#[test]
fn an_unavailable_changed_or_misdirected_channel_blocks_the_entire_request() {
    for i in 0..3 {
        let (mut s, r, v) = board(PWM, &[2, 7], Program::default_for(PWM));
        match i {
            0 => v.lock().unwrap().wrong = true,
            1 => v.lock().unwrap().missing = Some(7),
            _ => v.lock().unwrap().mode[6] = 7,
        }
        assert!(session::Rule::begin(&mut s, r).is_err());
        assert!(v.lock().unwrap().out.is_empty());
    }
}
#[test]
fn failed_pwm_updates_restore_touched_channels_and_leave_other_ports_alone() {
    let mut p = Program::default_for(PWM);
    p.mode = Mode::Fixed;
    let (mut s, r, v) = board(PWM, &[2, 7], p);
    v.lock().unwrap().fail = Some(7);
    assert!(session::Rule::begin(&mut s, r).is_err());
    let state = v.lock().unwrap();
    assert_eq!(state.mode, [6; 8]);
    assert_eq!(
        state.out,
        vec![
            (2, vec![1, 6, 4, 0]),
            (13, vec![1, 6, 66]),
            (2, vec![1, 11, 4, 0]),
            (13, vec![1, 11, 66]),
            (2, vec![1, 11, 6, 0]),
            (2, vec![1, 6, 6, 0])
        ]
    );
}
#[test]
fn an_external_change_protects_only_its_channel_on_exit() {
    let mut p = Program::default_for(PWM);
    p.mode = Mode::Fixed;
    let (mut s, r, v) = board(PWM, &[1, 8], p);
    let rule = session::Rule::begin(&mut s, r).unwrap().unwrap();
    v.lock().unwrap().level[7] = 88;
    assert!(rule.stop().is_err());
    let state = v.lock().unwrap();
    assert_eq!(state.mode, [6, 6, 6, 6, 6, 6, 6, 4]);
    assert_eq!(state.level[7], 88);
}
#[test]
fn enclosure_session_checks_sensor_before_claiming_manual_and_limits_actual_rpm() {
    let mut p = Program::default_for(CORE);
    p.mode = Mode::Curve;
    p.source = Source::Chassis;
    p.index = 2;
    for temp in [0, 59] {
        let (mut s, r, v) = board(CORE, &[1], p.clone());
        v.lock().unwrap().chassis = temp;
        let started = session::Rule::begin(&mut s, r);
        if temp == 0 {
            assert!(started.is_err());
            assert!(v.lock().unwrap().out.is_empty());
        } else {
            let rule = started.unwrap().unwrap();
            assert_eq!(rule.status().temperature, Some(590));
            assert_eq!(v.lock().unwrap().rpm, 2400);
            rule.stop().unwrap();
            assert_eq!(v.lock().unwrap().manual, 0);
        }
    }
}
#[test]
fn pad_uses_steps_and_native_mode_without_installing_a_background_job() {
    let (mut s, r, v) = board(PAD, &[1], Program::default_for(PAD));
    assert!(session::Rule::begin(&mut s, r).unwrap().is_none());
    assert_eq!(v.lock().unwrap().out, [(16, vec![1, 1, 44])]);
}

#[test]
fn pad_presets_ignore_speed_and_off_can_be_reenabled() -> Result<()> {
    for mode in 3..=6 {
        let (mut s, r, v) = board_with_pad(PAD, &[1], Program::default_for(PAD), [0, mode, 255]);
        let prior = r.start.as_ref().unwrap().1[&1];
        assert_eq!(
            prior,
            Reading::Pad {
                software: false,
                mode,
                step: 0
            }
        );
        v.lock().unwrap().pad[2] = 64;
        assert!(session::Rule::begin(&mut s, r)?.is_none());
        assert_eq!(v.lock().unwrap().out, [(16, vec![1, 1, 44])]);
    }
    Ok(())
}

#[test]
fn unknown_pad_setting_requires_stable_power_and_a_direct_reviewed_target() -> Result<()> {
    for raw in [[0, 0, 0], [1, 1, 255], [0xff, 0xff, 0xff]] {
        for (mode, expected) in [
            (Mode::Off, [0, 6, 0]),
            (Mode::Auto, [0, 4, 0]),
            (Mode::Fixed, [1, 1, 44]),
            (Mode::Curve, [0; 3]),
        ] {
            let mut p = Program::default_for(PAD);
            p.mode = mode;
            p.index = 1;
            let (mut s, r, state) = board_with_pad(PAD, &[1], p, raw);
            assert!(r.confirmation().contains("cannot be restored"));
            let result = session::Rule::begin(&mut s, r);
            if mode == Mode::Curve {
                assert!(result.is_err());
                assert!(state.lock().unwrap().out.is_empty());
            } else {
                assert!(result?.is_none());
                assert_eq!(state.lock().unwrap().out, [(16, expected.to_vec())]);
            }
        }
    }
    Ok(())
}

#[test]
fn pad_never_writes_through_power_loss_or_an_external_change() {
    for power in [[0, 1], [1, 0], [1, 2], [1, 1]] {
        let (mut s, r, state) = board_with_pad(PAD, &[1], Program::default_for(PAD), [0, 0, 0]);
        state.lock().unwrap().power = power;
        if power == [1, 1] {
            state.lock().unwrap().pad = [1, 1, 33];
        }
        assert!(session::Rule::begin(&mut s, r).is_err());
        assert!(state.lock().unwrap().out.is_empty());
    }
    let (mut s, r, state) = board_with_pad(PAD, &[1], Program::default_for(PAD), [0, 0, 0]);
    state.lock().unwrap().ignored = true;
    assert!(session::Rule::begin(&mut s, r).is_err());
    assert_eq!(state.lock().unwrap().out, [(16, vec![1, 1, 44])]);
}

#[test]
fn delayed_fan_readback_never_replays_a_write() -> Result<()> {
    for pid in [PAD, PWM, CORE] {
        let mut p = Program::default_for(pid);
        if pid == CORE {
            p.mode = Mode::Curve;
            p.source = Source::Chassis;
        } else {
            p.mode = Mode::Fixed;
        }
        let (mut s, r, state) = board(pid, &[1], p);
        state.lock().unwrap().delay = true;
        let active = session::Rule::begin(&mut s, r)?;
        assert_eq!(
            state.lock().unwrap().out.len(),
            if pid == PAD { 1 } else { 2 }
        );
        if let Some(rule) = active {
            rule.stop()?;
        }
    }
    Ok(())
}

#[test]
fn mode_only_timeout_restores_without_sending_any_requested_speed() {
    for pid in [PWM, CORE] {
        let mut p = Program::default_for(pid);
        if pid == CORE {
            p.mode = Mode::Curve;
            p.source = Source::Chassis;
        } else {
            p.mode = Mode::Fixed;
        }
        let (mut s, r, v) = board(pid, &[1], p);
        v.lock().unwrap().lose_mode_ack = true;
        assert!(session::Rule::begin(&mut s, r).is_err());
        let state = v.lock().unwrap();
        assert_eq!(state.mode, [6; 8]);
        assert_eq!(state.manual, 0);
        assert_eq!(state.rpm, 1290);
        assert_eq!(state.level, [45; 8]);
        assert_eq!(state.out.iter().map(|v| v.0).collect::<Vec<_>>(), [2, 2]);
    }
}
