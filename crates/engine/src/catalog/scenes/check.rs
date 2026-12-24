//! `--check-lighting`: walk the same reads as Studio and name the step that
//! blocks it. Every request passes a transport that refuses writes.
use super::*;
use crate::{catalog::dynamic_lighting::Owner, link::ReadOnly, studio::layout};
use std::fmt::Write;

pub(super) fn hex(data: &[u8]) -> String {
    data.iter()
        .map(|b| format!("{b:02X}"))
        .collect::<Vec<_>>()
        .join(" ")
}

pub fn run(pid: u16) -> Result<String> {
    let p = PRODUCTS.get(&pid).context("Unknown device")?;
    let mut out = format!("{} · {}\n", p.connection_id(), p.name);
    if pid == hanbo::PID {
        bail!("This cooler uses its own lighting protocol. Use --read-controls {pid:04X}");
    }
    if !candidate(pid) {
        writeln!(out, "Catalog     no Chroma address on this connection")?;
        writeln!(
            out,
            "\nRESULT  Studio is unavailable: this connection has no registered live lighting."
        )?;
        return Ok(out);
    }
    writeln!(
        out,
        "Catalog     Chroma address {}",
        addresses(pid)
            .map(|tx| format!("{tx:02X}"))
            .collect::<Vec<_>>()
            .join(", ")
    )?;
    let mut link = match p.open_controls() {
        Ok(l) => l,
        Err(e) => {
            writeln!(out, "Interface   FAILED · {e:#}")?;
            writeln!(
                out,
                "\nRESULT  Studio is unavailable: the control interface did not open."
            )?;
            return Ok(out);
        }
    };
    link.io = Box::new(ReadOnly(link.io));
    if let Some(warning) = rivals::check() {
        writeln!(out, "Other apps  {warning}")?;
    }
    writeln!(out, "Interface   open, read-only")?;
    out.push_str(&steps(&mut link));
    Ok(out)
}

/// One line per step. A failed step never hides the later ones.
pub(crate) fn steps(l: &mut Link) -> String {
    let mut out = String::new();
    let mut line = |name: &str, text: String| {
        let _ = writeln!(out, "{name:<12}{text}");
    };
    let failed = |e: anyhow::Error| format!("FAILED · {e:#}");
    let blocked = match crate::catalog::dynamic_lighting::status(l) {
        None => {
            line("Owner", "not asked: no Windows lighting here".into());
            None
        }
        Some(Ok(owner)) => {
            line(
                "Owner",
                if owner == Owner::App {
                    "apps (0F:90 = 1)"
                } else {
                    "Windows Dynamic Lighting (0F:90 = 0)"
                }
                .into(),
            );
            owner.blocked()
        }
        Some(Err(e)) => {
            line("Owner", failed(e));
            Owner::Unknown.blocked()
        }
    };
    if let Some(spec) = onboard::spec(l.pid).filter(|s| s.slots > 1) {
        let raw = l
            .request(spec.tx, 0, 0x84, 2, &[])
            .map_or_else(&failed, |b| hex(&b));
        line("Mode", raw);
    }
    let slot = match Profile::current(l) {
        Ok(key) => {
            line(
                "Profile",
                match &key.0 {
                    Some((slot, mode)) => format!(
                        "slot {} · {} mode",
                        slot.id,
                        if mode.driver() { "driver" } else { "normal" }
                    ),
                    None => "one profile, not checked".into(),
                },
            );
            key.id()
        }
        Err(e) => {
            line("Profile", failed(e));
            None
        }
    };
    let mut zones = BTreeMap::new();
    for tx in addresses(l.pid).collect::<Vec<_>>() {
        match l.request(tx, 15, 0x80, 80, &[]) {
            Ok(raw) => line("Regions", hex(&raw)),
            Err(e) => line("Regions", failed(e)),
        }
        let found = match regions(l, tx) {
            Ok(found) => found,
            Err(e) => {
                line("Zones", failed(e));
                continue;
            }
        };
        for c in found {
            let Control::Zone { zone, .. } = c else {
                continue;
            };
            let name = format!("Zone {zone}");
            line(
                &name,
                format!(
                    "level {}",
                    c.read_at(l, 0)
                        .map_or_else(&failed, |v| format!("{} ({v:?})", v.display()))
                ),
            );
            let mask = match effect_control(l, tx, zone) {
                Ok(Control::Effect { mask, .. }) => mask,
                Ok(_) => continue,
                Err(e) => {
                    line("", format!("effect list {}", failed(e)));
                    continue;
                }
            };
            let listed = (0..16)
                .filter(|id| mask & (1 << id) != 0)
                .map(|id| id.to_string())
                .collect::<Vec<_>>()
                .join(",");
            line("", format!("effect list {listed} · mask {mask:04X}"));
            let r = Region { tx, id: zone, mask };
            let raw = l
                .request(tx, 15, 0x82, 80, &[0, zone])
                .map_or_else(&failed, |b| hex(&b));
            let shown = r
                .color()
                .read_at(l, 0)
                .map_or_else(&failed, |v| v.display());
            line("", format!("live effect {shown} · {raw}"));
            if slot.is_some() {
                line(
                    "",
                    format!(
                        "stored effect {}",
                        r.stored(l, slot)
                            .map_or_else(|| "not readable".into(), |v| v.display())
                    ),
                );
            }
            zones.insert(zone, r);
        }
    }
    let model = PRODUCTS[&l.pid].model;
    let variants = layout::variants(model)
        .map(|(id, m)| format!("{id} ({} rows x {} columns)", m.rows, m.cols))
        .collect::<Vec<_>>();
    if variants.is_empty() {
        line("Layout", "no light map for this model".into());
    } else {
        line("Known maps", variants.join(", "));
        if layout::find(model, 0).is_some() {
            line("Edition", "fixed layout 0".into());
        } else if let Some(tx) = zones.values().next().map(|z| z.tx) {
            let raw = l
                .request(tx, 0, 0x86, 3, &[])
                .map_or_else(&failed, |b| hex(&b));
            let found = matrix::edition(l, model, tx)
                .map_or_else(|| "NO MATCH".into(), |id| format!("map {id}"));
            line("Edition", format!("{found} · {raw}"));
        }
    }
    // The verdict comes from Studio's own check, not from the lines above.
    let captured = if firefly::supported(l.pid) {
        firefly::probe(l, &Default::default(), false)
    } else {
        Panel::capture(l, &Default::default()).map(|(panel, ..)| panel)
    };
    let verdict = match captured {
        Err(e) => format!("Studio is unavailable: {e:#}"),
        Ok(panel) => {
            let mut text = if let Some(why) = blocked {
                format!("Studio is blocked: {why}")
            } else if let Some(t) = panel.takeover() {
                format!(
                    "Studio is ready after you confirm the takeover. {}",
                    t.notice()
                )
            } else {
                "Studio is ready.".into()
            };
            match (panel.lighting_map(), panel.frames_blocked()) {
                (Some((_, true)), _) => {
                    text.push_str(" Individual lights are available.");
                    if panel.experimental() {
                        text.push_str(" They are experimental on this model.");
                    }
                }
                (_, Some(why)) => {
                    let _ = write!(text, " Only whole zones are available: {why}.");
                }
                _ => text.push_str(" Only whole zones are available: no matching light map."),
            }
            text
        }
    };
    let _ = writeln!(out, "\nRESULT  {verdict}");
    out
}
