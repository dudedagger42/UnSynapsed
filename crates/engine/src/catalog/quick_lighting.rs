//! Unified brightness and presets write only the live decorative zones on
//! this connection. A separate confirmed keyboard frame never edits a zone.
use super::{
    Change, Control, Link, PRODUCTS, Session, Value, effect_control, onboard, presets, regions,
    scenes, system::static_frame,
};
use anyhow::{Context, Result, bail, ensure};

#[derive(Debug, Clone, Copy)]
pub struct Zone {
    pub tx: u8,
    pub id: u8,
    pub level: u8,
    pub effect: Option<(Control, Value)>,
}
impl Zone {
    pub fn control(self) -> Control {
        Control::Zone {
            tx: self.tx,
            zone: self.id,
        }
    }
    pub fn read(pid: u16, actual: &[(Control, Value)]) -> Result<Vec<Self>> {
        ensure!(
            scenes::candidate(pid),
            "No live lighting endpoint on this connection"
        );
        let mut zones = Vec::new();
        for &(c, v) in actual {
            let Control::Zone { tx, zone } = c else {
                continue;
            };
            let Value::Brightness(level) = v else {
                bail!("Invalid lighting region")
            };
            ensure!(
                PRODUCTS[&pid].controls.contains(&Control::Chroma(tx)),
                "Unknown lighting interface"
            );
            ensure!(
                !zones.iter().any(|z: &Self| z.id == zone),
                "Ambiguous lighting zone"
            );
            let mut effects = actual.iter().copied().filter(|(c, _)| {
                matches!(
                    c,
                    Control::Effect { tx: t, zone: z, .. } if *t == tx && *z == zone
                )
            });
            let effect = effects.next();
            ensure!(effects.next().is_none(), "Duplicate effect response");
            zones.push(Self {
                tx,
                id: zone,
                level,
                effect,
            });
        }
        ensure!(!zones.is_empty(), "Read the live brightness levels first");
        if PRODUCTS[&pid].model == 0xa7 {
            ensure!(
                [4, 5]
                    .into_iter()
                    .all(|id| zones.iter().any(|z| z.id == id)),
                "Read both logo and backlight levels first."
            );
        }
        Ok(zones)
    }
}
pub struct Plan {
    edits: Vec<Change>,
    frame: Option<static_frame::Frame>,
    pub pid: u16,
    zones: Vec<Control>,
}
impl Plan {
    pub fn build(
        pid: u16,
        actual: &[(Control, Value)],
        level: Option<u8>,
        effect: Option<Value>,
    ) -> Result<Self> {
        if static_frame::supported(pid)
            && let Some(Value::Effect(1, color)) = effect
        {
            ensure!(
                level.is_none(),
                "Apply keyboard color and brightness separately."
            );
            return Ok(Self {
                pid,
                edits: Vec::new(),
                zones: Vec::new(),
                frame: Some(static_frame::Frame::prepare(pid, actual, color)?),
            });
        }
        let zones = Zone::read(pid, actual)?;
        let mut edits = Vec::new();
        if let Some(next) = effect {
            for zone in &zones {
                let (control, previous) = zone.effect.with_context(|| {
                    format!("Read the current effect for zone {} first", zone.id)
                })?;
                let Control::Effect { mask, .. } = control else {
                    bail!("Unknown lighting zone")
                };
                ensure!(
                    presets::supported_on(pid, mask, next, Some(previous)),
                    "{} does not support this preset. Choose an individual zone or another effect.",
                    control.label()
                );
                ensure!(
                    matches!(previous, Value::Effect(8, _)) || presets::supported(mask, previous),
                    "Unknown previous lighting effect"
                );
                edits.push(Change {
                    pid,
                    control,
                    previous,
                    next,
                });
            }
        }
        if let Some(raw) = level {
            for &zone in &zones {
                edits.push(Change {
                    pid,
                    control: zone.control(),
                    previous: Value::Brightness(zone.level),
                    next: Value::Brightness(raw),
                });
            }
        }
        ensure!(
            edits.iter().any(|c| c.previous != c.next),
            "All live zones already match"
        );
        Ok(Self {
            pid,
            edits,
            frame: None,
            zones: zones.into_iter().map(Zone::control).collect(),
        })
    }
    /// What to report once every step succeeded. A read-back effect counts
    /// as verified only on a model that is not known to ignore it.
    pub fn outcome(&self) -> &'static str {
        if self.frame.is_some() || self.pid == 0x02b7 {
            return static_frame::sent(self.pid);
        }
        self.edits
            .iter()
            .filter(|c| c.previous != c.next)
            .find_map(|c| static_frame::outcome(self.pid, c.control, c.next))
            .unwrap_or("Live lighting verified. Onboard profile settings unchanged.")
    }
    pub fn external(&self) -> bool {
        self.frame.is_some()
            || self
                .edits
                .iter()
                .any(|c| matches!(c.previous, Value::Effect(8, _)))
    }
    pub fn confirmation(&self) -> String {
        let mut msg = format!(
            "Apply lighting to {} (1532:{:04X})?\n",
            PRODUCTS[&self.pid].name, self.pid
        );
        if let Some(frame) = &self.frame {
            msg.push_str(&frame.confirmation());
            return msg;
        }
        for c in self.edits.iter().filter(|c| c.previous != c.next) {
            msg.push_str(&format!(
                "\n{} · {} → {}",
                c.control.label(),
                c.previous.display(),
                c.next.display()
            ));
        }
        if self.external() {
            msg.push_str("\n\nThis replaces live custom lighting (mode 8). UnSynapsed cannot reconstruct that effect. Close other lighting controllers first.");
        }
        msg.push_str("\n\nOnboard profile settings stay unchanged.");
        msg
    }
    fn verify_zones(&self, l: &mut Link) -> Result<()> {
        let mut all = Vec::new();
        for c in &PRODUCTS[&self.pid].controls {
            if let Control::Chroma(tx) = c {
                all.extend(regions(l, *tx)?);
            }
        }
        ensure!(
            all.len() == self.zones.len() && all.iter().all(|c| self.zones.contains(c)),
            "The lighting zones changed. Read controls again."
        );
        Ok(())
    }
}
impl Session {
    pub fn apply_quick_lighting(&mut self, plan: Plan) -> Result<()> {
        let (mut l, allowed) = self.0.take().context("Read controls first")?;
        let slot = self.2.take();
        ensure!(
            l.pid == plan.pid && scenes::candidate(l.pid),
            "Wrong lighting connection"
        );
        onboard::guard(&mut l, slot)?;
        if let Some(frame) = &plan.frame {
            return frame.apply(&mut l, &allowed);
        }
        plan.verify_zones(&mut l)?;
        for c in &plan.edits {
            ensure!(
                allowed.contains(&(c.control, c.previous)) && c.control.read(&mut l)? == c.previous,
                "Lighting changed since the last read"
            );
            if let Control::Effect { tx, zone, .. } = c.control {
                ensure!(
                    effect_control(&mut l, tx, zone)? == c.control,
                    "Effect list changed"
                );
            }
        }
        let mut attempted = Vec::new();
        let write = (|| -> Result<()> {
            for c in plan.edits.iter().filter(|c| c.previous != c.next) {
                onboard::guard(&mut l, slot)?;
                attempted.push(*c);
                c.control.change(&mut l, c.previous, c.next)?;
            }
            for c in &plan.edits {
                ensure!(
                    c.control.read(&mut l)? == c.next,
                    "Lighting changed during verification"
                );
            }
            onboard::guard(&mut l, slot)
        })();
        if let Err(e) = write {
            let mut uncertain = 0;
            for c in attempted.iter().rev() {
                let restore = (|| -> Result<()> {
                    onboard::guard(&mut l, slot)?;
                    let actual = c.control.read(&mut l)?;
                    if actual == c.previous {
                        return Ok(());
                    }
                    ensure!(
                        actual == c.next && !matches!(c.previous, Value::Effect(8, _)),
                        "Previous lighting cannot be restored"
                    );
                    c.control.change(&mut l, c.next, c.previous)
                })();
                uncertain += usize::from(restore.is_err());
            }
            ensure!(
                uncertain == 0,
                "{e:#}. Check lighting on {uncertain} zone settings that could not be restored."
            );
            return Err(e);
        }
        Ok(())
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    const TX: u8 = 0x1f;
    const ZONES: [u8; 2] = [4, 5];
    #[test]
    fn united_lighting_requires_both_live_zones_and_ignores_saved_logo() {
        let mut actual = vec![(
            Control::Brightness {
                zone: 4,
                tx: TX,
                extended: true,
            },
            Value::Brightness(2),
        )];
        for zone in ZONES {
            actual.push((
                Control::Effect {
                    tx: TX,
                    zone,
                    mask: 0x10f,
                },
                Value::Effect(8, [0; 3]),
            ));
            actual.push((Control::Zone { tx: TX, zone }, Value::Brightness(2)));
        }
        let make = |v: &[(Control, Value)]| {
            Plan::build(0xa7, v, Some(12), Some(Value::Effect(1, [0, 255, 0])))
        };
        let plan = make(&actual).unwrap();
        assert_eq!(plan.edits.len(), 4);
        assert!(plan.confirmation().contains("mode 8"));
        assert!(
            plan.edits
                .iter()
                .all(|c| matches!(c.control, Control::Zone { .. } | Control::Effect { .. }))
        );
        actual.remove(2);
        assert!(make(&actual).is_err());
    }
    #[test]
    fn mask_intersection_blocks_unsupported_presets_but_allows_brightness() {
        let rows = ZONES
            .into_iter()
            .flat_map(|zone| {
                [
                    (Control::Zone { tx: TX, zone }, Value::Brightness(2)),
                    (
                        Control::Effect {
                            tx: TX,
                            zone,
                            mask: if zone == 4 { 0x10f } else { 0x102 },
                        },
                        Value::Effect(8, [0; 3]),
                    ),
                ]
            })
            .collect::<Vec<_>>();
        assert!(Plan::build(0xa8, &rows, Some(0), Some(Value::Effect(3, [0; 3]))).is_err());
        assert!(Plan::build(0xa8, &rows, Some(0), None).is_ok());
        assert!(Plan::build(0xa9, &rows, Some(0), None).is_err());
        assert!(Plan::build(0xa8, &rows, Some(2), None).is_err());
    }
}
