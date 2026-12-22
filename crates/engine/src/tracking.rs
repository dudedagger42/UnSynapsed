//! Naga V3 Pro Smart Tracking. Synapse product 231 selects the Orca 5 Plus
//! engine. Both modes enable the sensor. Lift mode distinguishes them.
//! <https://apps.razer.com/synapse/products/231/mw/2545.fe74b9fd54a641cd5aa1.js>
//! The extra byte in a configuration reply was also observed on the
//! DeathAdder V4 Pro: <https://github.com/JohnsonRan/OpenSynapse/blob/a7986f14475cb7338a0047955fa605b3a1634f9c/internal/razer/info.go#L62-L95>
use crate::{
    link::Link,
    model::{DOCK, DONGLE, Tracking, WIRED},
};
use anyhow::{Context, Result, bail, ensure};

const PROXIMITY: u8 = 0x0b;
const SENSOR: [u8; 2] = [0, 4];

// The profile uses percentages. Both asymmetric rails have 25 positions,
// but their displayed ranges start at 2 (lift) and 1 (landing).
fn step(percent: u8) -> u8 {
    ((u16::from(percent) * 24 + 50) / 100) as u8
}

fn percent(step: u8) -> u8 {
    ((u16::from(step) * 100 + 12) / 24) as u8
}

impl crate::model::Profile {
    pub fn switch_tracking(&mut self, asymmetric: bool) {
        if self.tracking.asymmetric == asymmetric {
            return;
        }
        let (lift, land) = if asymmetric {
            self.tracking_standard = Some(self.tracking.canonical().lift);
            let [lift, land] = self.tracking_asym.unwrap_or([percent(11), percent(11)]);
            (lift, land)
        } else {
            self.tracking_asym = Some([self.tracking.lift, self.tracking.land]);
            (self.tracking_standard.unwrap_or(50), 0)
        };
        self.tracking = Tracking {
            asymmetric,
            lift,
            land,
        }
        .canonical();
        self.has_tracking = true;
    }
}
impl Tracking {
    pub fn rails(&self) -> [u8; 2] {
        let v = self.canonical();
        [step(v.lift) + 2, step(v.land) + 1]
    }

    pub fn set_rails(&mut self, lift: u8, land: u8) {
        let lift = lift.clamp(2, 26);
        let land = land.clamp(1, 25);
        // Dragging a rail past the other moves both, preserving a one-step gap.
        let (lift, land) = if self.rails()[0] != lift {
            (lift, land.min(lift - 1))
        } else {
            (lift.max(land + 1), land)
        };
        self.lift = percent(lift - 2);
        self.land = percent(land - 1);
    }

    pub fn canonical(&self) -> Self {
        let lift = self.lift.min(100);
        if self.asymmetric {
            Self {
                asymmetric: true,
                lift: percent(step(lift)),
                land: percent(step(self.land.min(lift))),
            }
        } else {
            Self {
                asymmetric: false,
                lift: ((lift + 25) / 50) * 50,
                land: 0,
            }
        }
    }

    pub fn label(&self) -> String {
        let value = self.canonical();
        if value.asymmetric {
            format!(
                "Lift-off {} · Landing {}",
                step(value.lift) + 2,
                step(value.land) + 1
            )
        } else {
            ["Low", "Medium", "High"][usize::from(value.lift / 50)].into()
        }
    }

    fn validate_distances(&self) -> Result<()> {
        if self.asymmetric {
            ensure!(
                self.lift <= 100 && self.land <= self.lift,
                "Landing must be below lift-off"
            );
        } else {
            ensure!(
                matches!(self.lift, 0 | 50 | 100) && self.land == 0,
                "Select low, medium or high tracking"
            );
        }
        Ok(())
    }
}

impl Link {
    fn verify_tracking_sensor(&mut self) -> Result<()> {
        ensure!(
            matches!(self.pid, DOCK | WIRED | DONGLE),
            "Unsupported tracking route"
        );
        self.verify()?;
        ensure!(
            self.get(PROXIMITY, 0, 2, &[])? == [1, SENSOR[1]],
            "Expected one Naga V3 Pro proximity sensor"
        );
        Ok(())
    }

    pub fn read_tracking(&mut self) -> Result<Tracking> {
        self.verify_tracking_sensor()?;
        let state = self.get(PROXIMITY, 3, 3, &SENSOR)?;
        ensure!(
            matches!(state.as_slice(), [0, 4, 0 | 1]),
            "Unknown sensor state"
        );
        let mode = self.get(PROXIMITY, 0x0b, 4, &SENSOR)?;
        match mode[..] {
            [0, 4, 1, distance @ 0..=2] => Ok(Tracking {
                asymmetric: false,
                lift: distance * 50,
                land: 0,
            }),
            [0, 4, 4, 0] => {
                let data = self.get(PROXIMITY, 5, 10, &SENSOR)?;
                // Replies include a configuration byte ahead of the
                // zero-based distances. SET takes the two distances directly.
                let [0, 4, 1, lift @ 1..=25, land @ 0..=24, 0, 0, 0, 0, 0] = data[..] else {
                    bail!("Unrecognized asymmetric tracking configuration");
                };
                ensure!(land < lift, "Invalid landing distance");
                Ok(Tracking {
                    asymmetric: true,
                    lift: percent(lift - 1),
                    land: percent(land),
                })
            }
            _ => bail!("Unsupported proximity sensor lift mode"),
        }
    }

    pub fn apply_tracking(&mut self, old: &Tracking, next: &Tracking) -> Result<()> {
        old.validate_distances()?;
        next.validate_distances()?;
        ensure!(
            self.read_tracking()? == *old,
            "Tracking changed. Read the mouse again before applying"
        );
        let next = next.canonical();
        if *old == next {
            return Ok(());
        }
        // Never retry a write or guess how to undo a partially accepted
        // sequence. Recheck the route and sensor before each subsequent SET.
        let mut change = || -> Result<()> {
            self.set(PROXIMITY, 3, 3, &[0, 4, 1])?;
            self.verify_tracking_sensor()?;
            if next.asymmetric {
                self.set(PROXIMITY, 0x0b, 4, &[0, 4, 4, 0])?;
                self.verify_tracking_sensor()?;
                self.set(
                    PROXIMITY,
                    5,
                    10,
                    &[0, 4, step(next.lift) + 1, step(next.land)],
                )?;
            } else {
                self.set(PROXIMITY, 0x0b, 4, &[0, 4, 1, next.lift / 50])?;
            }
            ensure!(
                self.read_tracking()? == next,
                "Tracking read-back did not match"
            );
            Ok(())
        };
        change().context("Tracking may have changed. Read the mouse again before retrying")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        link::Transport,
        model::{BASE, MOUSE},
    };
    use std::{cell::RefCell, rc::Rc};

    #[test]
    fn all_asymmetric_pairs_round_trip() {
        for lift in 0..=24 {
            for land in 0..=lift {
                let t = Tracking {
                    asymmetric: true,
                    lift: percent(lift),
                    land: percent(land),
                };
                assert_eq!(t.canonical(), t);
                assert_eq!(step(t.lift), lift);
                assert_eq!(step(t.land), land);
                assert_eq!(
                    t.label(),
                    format!("Lift-off {} · Landing {}", lift + 2, land + 1)
                );
            }
        }
        assert_eq!(Tracking::default().label(), "Medium");
    }

    type Writes = Rc<RefCell<Vec<(u8, Vec<u8>)>>>;
    struct Sensor {
        paired: u16,
        ids: [u8; 2],
        active: u8,
        mode: [u8; 2],
        config: [u8; 3],
        ignore: bool,
        writes: Writes,
        reply: [u8; 90],
    }
    impl Default for Sensor {
        fn default() -> Self {
            Self {
                paired: DONGLE,
                ids: [1, 4],
                active: 0,
                mode: [1, 1],
                config: [1, 0, 0],
                ignore: false,
                writes: Writes::default(),
                reply: [0; 90],
            }
        }
    }
    impl Sensor {
        fn open(self) -> (Link, Writes) {
            let writes = self.writes.clone();
            (
                Link {
                    pid: DOCK,
                    io: Box::new(self),
                },
                writes,
            )
        }
    }
    impl Transport for Sensor {
        fn send(&mut self, packet: &[u8; 90]) -> Result<()> {
            let [tx, class, op] = [packet[1], packet[6], packet[7]];
            let data = &packet[8..8 + usize::from(packet[5])];
            let out = match (tx, class, op) {
                (BASE, 0, 0xbf) => {
                    let [hi, lo] = self.paired.to_be_bytes();
                    vec![1, 1, hi, lo]
                }
                (MOUSE, 4, 0x85) => vec![0, 3, 32, 3, 32, 0, 0],
                (MOUSE, PROXIMITY, 0x80) => self.ids.to_vec(),
                (MOUSE, PROXIMITY, 0x83) => vec![0, 4, self.active],
                (MOUSE, PROXIMITY, 0x8b) => vec![0, 4, self.mode[0], self.mode[1]],
                (MOUSE, PROXIMITY, 0x85) => {
                    let mut v = vec![0; 10];
                    v[1] = 4;
                    v[2..5].copy_from_slice(&self.config);
                    v
                }
                (MOUSE, PROXIMITY, 3 | 0x0b | 5) => {
                    self.writes.borrow_mut().push((op, data.to_vec()));
                    if !self.ignore {
                        match op {
                            3 => self.active = data[2],
                            5 => self.config = [1, data[2], data[3]],
                            _ => self.mode.copy_from_slice(&data[2..4]),
                        }
                    }
                    data.to_vec()
                }
                _ => panic!("Unexpected command"),
            };
            self.reply = *packet;
            self.reply[0] = 2;
            self.reply[5] = out.len() as u8;
            self.reply[8..8 + out.len()].copy_from_slice(&out);
            self.reply[88] = self.reply[2..88].iter().fold(0, |a, b| a ^ b);
            Ok(())
        }
        fn recv(&mut self) -> Result<[u8; 90]> {
            Ok(self.reply)
        }
    }

    #[test]
    fn dock_tracking_switches_modes_and_verifies_both_distances() {
        let (mut link, writes) = Sensor::default().open();
        let initial = link.read_tracking().unwrap();
        assert_eq!(initial, Tracking::default());
        link.apply_tracking(&initial, &initial).unwrap();
        assert!(writes.borrow().is_empty());
        let asym = Tracking {
            asymmetric: true,
            lift: 46,
            land: 46,
        };
        link.apply_tracking(&initial, &asym).unwrap();
        link.apply_tracking(&asym, &initial).unwrap();
        assert_eq!(
            *writes.borrow(),
            [
                (3, vec![0, 4, 1]),
                (0x0b, vec![0, 4, 4, 0]),
                (5, vec![0, 4, 12, 11, 0, 0, 0, 0, 0, 0]),
                (3, vec![0, 4, 1]),
                (0x0b, vec![0, 4, 1, 1]),
            ]
        );
    }

    #[test]
    fn crossing_either_sensor_rail_pushes_the_other_one_step() {
        let mut v = Tracking {
            asymmetric: true,
            lift: 0,
            land: 0,
        };
        for n in 1..=25 {
            v.set_rails(v.rails()[0], n);
            assert_eq!(v.rails(), [n + 1, n]);
        }
        for n in (2..=26).rev() {
            v.set_rails(n, v.rails()[1]);
            assert_eq!(v.rails(), [n, n - 1]);
            assert_eq!(v, v.canonical());
        }
    }
    #[test]
    fn refuses_unverified_tracking_changes() {
        let old = Tracking::default();
        let high = Tracking { lift: 100, ..old };
        for sensor in [
            Sensor {
                paired: 0xa8,
                ..Sensor::default()
            },
            Sensor {
                ids: [2, 4],
                ..Sensor::default()
            },
            Sensor {
                ids: [1, 5],
                ..Sensor::default()
            },
            Sensor {
                mode: [1, 0],
                ..Sensor::default()
            },
            Sensor {
                mode: [4, 0],
                config: [1, 5, 5],
                ..Sensor::default()
            },
        ] {
            let (mut link, writes) = sensor.open();
            assert!(link.apply_tracking(&old, &high).is_err());
            assert!(writes.borrow().is_empty());
        }
        let (mut link, writes) = Sensor::default().open();
        for invalid in [
            Tracking {
                lift: 49,
                ..old.clone()
            },
            Tracking {
                asymmetric: true,
                lift: 101,
                land: 0,
            },
            Tracking {
                asymmetric: true,
                lift: 20,
                land: 21,
            },
        ] {
            assert!(link.apply_tracking(&old, &invalid).is_err());
        }
        assert!(writes.borrow().is_empty());
        let (mut link, writes) = Sensor {
            ignore: true,
            ..Sensor::default()
        }
        .open();
        assert!(link.apply_tracking(&old, &high).is_err());
        assert_eq!(writes.borrow().len(), 2);
    }
}
