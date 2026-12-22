use super::*;
use crate::{
    catalog::{
        PRODUCTS,
        saved::{compatible, starting_value},
    },
    link::Transport,
};
use std::{cell::RefCell, rc::Rc};

#[derive(Default)]
struct Changes {
    commands: Vec<(u8, u8, Vec<u8>)>,
    fail_band: Option<u8>,
    conflict: bool,
    wrong_address: bool,
}
struct Mic {
    pid: u16,
    log: Rc<RefCell<Changes>>,
    preset: Preset,
    banks: [Curve; 5],
    gate: [u8; 9],
    enabled: bool,
    cutoff: u8,
    reply: Option<[u8; 90]>,
}
fn test_link(pid: u16) -> (Link, Rc<RefCell<Changes>>) {
    let log = Rc::new(RefCell::new(Changes::default()));
    let mic = Mic {
        pid,
        log: log.clone(),
        preset: Preset::Podcast,
        banks: Preset::ALL.map(Curve::new),
        gate: [1, 1, 196, 10, 0, 150, 50, 255, 196],
        enabled: false,
        cutoff: 3,
        reply: None,
    };
    (
        Link {
            pid,
            io: Box::new(mic),
        },
        log,
    )
}
pub(in crate::catalog) fn microphone(pid: u16) -> Link {
    test_link(pid).0
}
impl Transport for Mic {
    fn send(&mut self, p: &[u8; 90]) -> Result<()> {
        ensure!(allowed(self.pid, p), "Unexpected request {p:?}");
        let mut log = self.log.borrow_mut();
        let (op, x) = (p[7], &p[8..8 + p[5] as usize]);
        if op < 128 {
            log.commands.push((p[6], op, x.to_vec()));
        }
        let mut a = *p;
        a[0] = 2;
        let data = &mut a[8..8 + p[5] as usize];
        let c = &mut self.banks[self.preset.index()];
        match op {
            146 => data[2] = 1,
            147 => data.copy_from_slice(&[1, 1, 0, 1]),
            148 | 152 => data[1] = 1,
            156 | 158 => data[1] = 50,
            157 => data.copy_from_slice(&[1, 1, 238, 0, 40, 0, 10, 0, 150]),
            159 => data.copy_from_slice(&[1, 0, 10]),
            150 => data[2] = self.enabled.into(),
            22 => self.enabled = x[2] == 1,
            155 => {
                data.copy_from_slice(&self.gate);
                if log.wrong_address {
                    data[0] = 0;
                }
            }
            27 => self.gate.copy_from_slice(x),
            130 => data[1] = self.preset.id(),
            2 => self.preset = Preset::from_id(x[1]).unwrap(),
            149 => data[1] = self.cutoff,
            21 => self.cutoff = x[1],
            154 => {
                assert_eq!(x[0], self.preset.profile());
                let b = c.all_bands()[x[2] as usize];
                data[3] = b.on.into();
                data[4..6].copy_from_slice(&b.frequency.to_be_bytes());
                data[6] = b.gain as u8;
                data[7] = b.q;
                data[8] = b.filter as u8;
                if log.wrong_address {
                    data[2] = x[2] + 1;
                }
            }
            26 => {
                assert_eq!(x[0], self.preset.profile());
                let b = Band {
                    on: x[3] == 1,
                    frequency: u16::from_be_bytes([x[4], x[5]]),
                    gain: x[6] as i8,
                    q: x[7],
                    filter: Filter::from_id(x[8]).unwrap(),
                };
                c.bands[x[2] as usize] = b;
                if log.fail_band == Some(x[2]) {
                    log.fail_band = None;
                    if log.conflict {
                        c.bands[x[2] as usize].frequency = 551;
                    }
                    bail!("Simulated missing acknowledgement")
                }
            }
            _ => bail!("Unknown DSP test operation"),
        }
        a[88] = a[2..88].iter().fold(0, |x, b| x ^ b);
        self.reply = Some(a);
        Ok(())
    }
    fn recv(&mut self) -> Result<[u8; 90]> {
        Ok(self.reply.take().unwrap())
    }
}

#[test]
fn usb_routes_and_profile_values_are_limited_to_the_two_dsp_models() {
    let mut count = 0;
    for p in PRODUCTS.values() {
        let fields = p
            .controls
            .iter()
            .filter_map(|c| {
                if let Control::Processor(f) = c {
                    Some(f)
                } else {
                    None
                }
            })
            .collect::<Vec<_>>();
        if !supported(p.pid) {
            assert!(fields.is_empty());
            continue;
        }
        assert_eq!(fields.len(), if p.pid == PRO { 10 } else { 14 });
        count += 1;
        for &f in fields {
            let c = Control::Processor(f);
            let v = starting_value(p.pid, c).unwrap();
            assert!(compatible(p.pid, v, v, c));
            assert!(!compatible(0x56f, v, v, c));
            assert_eq!(
                serde_json::from_slice::<Value>(&serde_json::to_vec(&v).unwrap()).unwrap(),
                v
            );
        }
    }
    assert_eq!(count, 2);
    assert!(!Gate.accepts(CHROMA, Setting::Switch(false)));
    assert!(!DeEsser.accepts(PRO, Setting::DeEsser(101)));
    assert!(!Multi.accepts(PRO, Setting::Switch(true)));
    let mut c = Curve::new(Preset::Studio);
    c.bands[3].gain = i8::MIN;
    assert!(!Eq.accepts(PRO, Setting::Eq(c)));
}
#[test]
fn gate_adjustment_preserves_module_state_and_addresses() -> Result<()> {
    let (mut l, log) = test_link(CHROMA);
    let old = Gate.read(&mut l)?;
    assert_eq!(old, Value::Processor(Gate.initial(CHROMA)));
    let v = Value::Processor(Setting::Gate(GateSettings {
        enabled: true,
        attack: 170,
        release: 5000,
        decay: -1200,
        threshold: -120,
        hold: 40,
    }));
    Gate.change(&mut l, old, v)?;
    assert_eq!(
        log.borrow().commands,
        [
            (8, 27, vec![1, 1, 136, 170, 19, 136, 40, 251, 80]),
            (8, 22, vec![1, 2, 1])
        ]
    );
    assert!(Gate.change(&mut l, old, v).is_err());
    log.borrow_mut().wrong_address = true;
    assert!(Gate.change(&mut l, v, old).is_err());
    assert_eq!(log.borrow().commands.len(), 2);
    Ok(())
}
#[test]
fn selecting_a_bank_then_dragging_one_point_does_not_rewrite_its_neighbors() -> Result<()> {
    let (mut l, log) = test_link(PRO);
    let old = Eq.read(&mut l)?;
    let mut c = Curve::new(Preset::Arena);
    let next = Value::Processor(Setting::Eq(c));
    Eq.change(&mut l, old, next)?;
    assert_eq!(
        log.borrow().commands,
        [(8, 2, vec![1, 7]), (8, 21, vec![1, 5])]
    );
    c.bands[3].frequency = 1249;
    c.bands[3].gain = -52;
    let edit = Value::Processor(Setting::Eq(c));
    Eq.change(&mut l, next, edit)?;
    assert_eq!(
        log.borrow().commands[2],
        (8, 26, vec![2, 0, 3, 1, 4, 225, 204, 15, 5])
    );
    assert_eq!(log.borrow().commands.len(), 3);
    log.borrow_mut().wrong_address = true;
    assert!(Eq.change(&mut l, edit, old).is_err());
    assert_eq!(log.borrow().commands.len(), 3);
    Ok(())
}
#[test]
fn missed_ack_rolls_back_only_if_the_band_still_matches_our_write() -> Result<()> {
    for conflict in [false, true] {
        let (mut l, log) = test_link(CHROMA);
        let old = Eq.read(&mut l)?;
        let mut c = Curve::new(Preset::Custom);
        c.bands[0].gain = -36;
        c.bands[2].frequency = 553;
        log.borrow_mut().fail_band = Some(2);
        log.borrow_mut().conflict = conflict;
        let error = Eq
            .change(&mut l, old, Value::Processor(Setting::Eq(c)))
            .unwrap_err();
        let state = Eq.read(&mut l)?;
        if conflict {
            assert!(error.to_string().contains("Recovery incomplete"));
            let Value::Processor(Setting::Eq(actual)) = state else {
                panic!()
            };
            assert_eq!(actual.bands[2].frequency, 551);
            assert_eq!(log.borrow().commands.len(), 3);
        } else {
            assert_eq!(state, old);
            assert_eq!(log.borrow().commands.len(), 6);
            let clean = Value::Processor(Setting::Eq(Curve::new(Preset::Custom)));
            Eq.change(&mut l, old, clean)?;
            assert_eq!(log.borrow().commands.len(), 8);
        }
    }
    Ok(())
}
