//! All wire validation happens before report framing. GETs return a typed
//! snapshot with echoed selectors. SETs are bracketed by matching reads.
use super::*;
use anyhow::Context;
const AUDIO: u8 = 8;
const LIGHTS: u8 = 15;
const TX: u8 = 31;
const SWITCH: u8 = 22;
const HPF: u8 = 21;
const BAND: u8 = 26;
const PRESET: u8 = 2;

fn selector(i: u8) -> bool {
    matches!(i, 1..=4 | 6)
}
fn band(x: &[u8]) -> Result<Band> {
    let [id, 0, n, on, hi, lo, gain, q, filter] = *x else {
        bail!("Expected a microphone filter")
    };
    ensure!(
        selector(id) && n <= 9 && on <= 1,
        "Invalid microphone filter address"
    );
    let b = Band {
        frequency: u16::from_be_bytes([hi, lo]),
        gain: gain as i8,
        q,
        filter: Filter::from_id(filter).context("Unknown filter")?,
        on: on == 1,
    };
    ensure!(b.valid(), "Unsupported filter settings on band {}", n + 1);
    if n >= 8 {
        ensure!(
            q == 7
                && b.gain.unsigned_abs() <= 50
                && (b.frequency, b.filter)
                    == if n == 8 {
                        (300, Filter::LowShelf)
                    } else {
                        (6000, Filter::HighShelf)
                    },
            "Unexpected vocal filter"
        );
    }
    Ok(b)
}
fn params(op: u8, x: &[u8], enabled: bool) -> Result<Setting> {
    Ok(match (op, x) {
        (27, [1, 1, t, a, r0, r1, h, d0, d1]) => Setting::Gate(GateSettings {
            enabled,
            threshold: *t as i8,
            attack: *a,
            release: u16::from_be_bytes([*r0, *r1]),
            hold: *h,
            decay: i16::from_be_bytes([*d0, *d1]),
        }),
        (29, [1, 1, t, q0, q1, a0, a1, r0, r1]) => Setting::Compressor(CompressorSettings {
            enabled,
            threshold: *t as i8,
            ratio: u16::from_be_bytes([*q0, *q1]),
            attack: u16::from_be_bytes([*a0, *a1]),
            release: u16::from_be_bytes([*r0, *r1]),
        }),
        (28, [1, n]) => Setting::Suppression { enabled, level: *n },
        (31, [1, r, n]) => Setting::Reverb {
            enabled,
            room: *r,
            level: *n,
        },
        (27 | 29, [1, 0, tail @ ..]) if !enabled && tail.len() == 7 => {
            // Some firmware returns manual mode only when the effect is
            // enabled. Preserve the saved timing values on disabled reads.
            let mut data = x.to_vec();
            data[1] = 1;
            return params(op, &data, false);
        }
        _ => bail!("Unexpected microphone module response"),
    })
}

fn permitted(pid: u16, class: u8, op: u8, x: &[u8]) -> bool {
    if !supported(pid) {
        return false;
    }
    if class == LIGHTS {
        return pid == CHROMA
            && matches!(
                (op, x),
                (146, [1, 0 | 1 | 3, 0])
                    | (18, [1, 0 | 1 | 3, 0 | 1])
                    | (147, [1, 0, 0, 0])
                    | (19, [1, 1 | 2, 0, 1])
            );
    }
    if class != AUDIO {
        return false;
    }
    match (op, x) {
        (130, [0, 0]) | (2, [1, 6..=9 | 16]) => true,
        (148 | 149 | 152 | 156 | 158, [1, 0]) | (159, [1, 0, 0]) => true,
        (150, [1, 1..=6, 0]) | (22, [1, 1..=6, 0 | 1]) => true,
        (20 | 24, [1, 0 | 1]) | (21, [1, 0 | 1 | 3 | 5]) | (30, [1, 0..=100]) => true,
        (154, [id, 0, 0..=9, 0, 0, 0, 0, 0, 0]) => selector(*id),
        (155 | 157, [1, 0, 0, 0, 0, 0, 0, 0, 0]) => true,
        (26, _) => band(x).is_ok(),
        (27 | 28 | 29 | 31, _) => {
            let f = match op {
                27 => Gate,
                28 => Suppression,
                29 => Compressor,
                _ => Reverb,
            };
            params(op, x, true).is_ok_and(|s| f.accepts(pid, s))
        }
        _ => false,
    }
}
pub(in crate::catalog) fn allowed(pid: u16, p: &[u8; 90]) -> bool {
    let n = p[5] as usize;
    n <= 9
        && p[..5] == [0, TX, 0, 0, 0]
        && p[8 + n..88].iter().all(|v| *v == 0)
        && permitted(pid, p[6], p[7], &p[8..8 + n])
}
fn get<const N: usize>(l: &mut Link, class: u8, op: u8, prefix: &[u8]) -> Result<[u8; N]> {
    let mut data = [0; N];
    data[..prefix.len()].copy_from_slice(prefix);
    ensure!(
        permitted(l.pid, class, op | 128, &data),
        "Unknown microphone query"
    );
    let reply = l.request(TX, class, op | 128, N as u8, prefix)?;
    ensure!(
        reply.len() == N && reply.starts_with(prefix),
        "Wrong microphone response for command {op}"
    );
    Ok(reply.try_into().unwrap())
}
fn put(l: &mut Link, class: u8, op: u8, x: &[u8]) -> Result<()> {
    ensure!(
        op < 128 && permitted(l.pid, class, op, x),
        "Unsupported microphone edit"
    );
    let r = l.request(TX, class, op, x.len() as u8, x)?;
    ensure!(
        r.is_empty() || r == x,
        "Unexpected acknowledgement from the microphone"
    );
    Ok(())
}
fn module(f: Field) -> Option<(u8, u8)> {
    Some(match f {
        Automatic => (AUDIO, 1),
        Gate => (AUDIO, 2),
        Suppression => (AUDIO, 3),
        Compressor => (AUDIO, 4),
        Limiter => (AUDIO, 5),
        Reverb => (AUDIO, 6),
        Headphones => (LIGHTS, 0),
        Input => (LIGHTS, 1),
        MuteLight => (LIGHTS, 3),
        _ => return None,
    })
}
fn switch(f: Field, l: &mut Link) -> Result<bool> {
    let (class, id) = module(f).context("No microphone switch")?;
    let [_, _, state] = get(
        l,
        class,
        if class == LIGHTS { 18 } else { SWITCH },
        &[1, id],
    )?;
    ensure!(state <= 1, "Unsupported microphone switch");
    Ok(state == 1)
}
fn read_preset(l: &mut Link) -> Result<Preset> {
    let [_, id] = get(l, AUDIO, PRESET, &[0])?;
    Preset::from_id(id).context("Unknown parametric preset")
}
fn read_band(l: &mut Link, p: Preset, i: u8) -> Result<Band> {
    band(&get::<9>(l, AUDIO, BAND, &[p.profile(), 0, i])?)
}
fn read_bank(l: &mut Link, preset: Preset) -> Result<Curve> {
    let mut c = Curve::new(preset);
    for (i, b) in c.bands.iter_mut().enumerate() {
        *b = read_band(l, preset, i as u8)?;
    }
    for (v, i) in [(&mut c.bass, 8), (&mut c.exciter, 9)] {
        let b = read_band(l, preset, i)?;
        v.level = (i16::from(b.gain) + 50) as u8;
        v.on = b.on;
    }
    let [_, code] = get(l, AUDIO, HPF, &[1])?;
    c.cutoff = match code {
        0 => 0,
        1 => 40,
        3 => 80,
        5 => 160,
        _ => bail!("Unknown high pass filter"),
    };
    ensure!(
        read_preset(l)? == preset,
        "Parametric preset changed during read"
    );
    Ok(c)
}
pub(super) fn read(f: Field, l: &mut Link) -> Result<Setting> {
    Ok(match f {
        Dial | Peak | DeEsser => {
            let [_, v] = get(
                l,
                AUDIO,
                match f {
                    Dial => 24,
                    Peak => 20,
                    _ => 30,
                },
                &[1],
            )?;
            if f == DeEsser {
                Setting::DeEsser(v)
            } else {
                ensure!(v <= 1, "Unexpected microphone selection");
                if f == Dial {
                    Setting::HeadphoneDial(v == 1)
                } else {
                    Setting::Switch(v == 1)
                }
            }
        }
        Multi => {
            let [_, s, t, a] = get(l, LIGHTS, 19, &[1])?;
            ensure!(
                matches!(s, 1 | 2) && t == 0 && a == 1,
                "Mute button has a different tap action"
            );
            Setting::Switch(s == 1)
        }
        Gate | Compressor | Suppression | Reverb => {
            let enabled = switch(f, l)?;
            let setting = match f {
                Gate => params(27, &get::<9>(l, AUDIO, 27, &[1])?, enabled)?,
                Compressor => params(29, &get::<9>(l, AUDIO, 29, &[1])?, enabled)?,
                Suppression => params(28, &get::<2>(l, AUDIO, 28, &[1])?, enabled)?,
                _ => params(31, &get::<3>(l, AUDIO, 31, &[1])?, enabled)?,
            };
            ensure!(
                switch(f, l)? == enabled,
                "{} changed while reading",
                f.group()
            );
            setting
        }
        Eq => {
            let p = read_preset(l)?;
            Setting::Eq(read_bank(l, p)?)
        }
        _ => Setting::Switch(switch(f, l)?),
    })
}
fn processing(s: Setting) -> Option<(bool, u8, Vec<u8>)> {
    Some(match s {
        Setting::Gate(g) => {
            let [r0, r1] = g.release.to_be_bytes();
            let [d0, d1] = g.decay.to_be_bytes();
            (
                g.enabled,
                27,
                vec![1, 1, g.threshold as u8, g.attack, r0, r1, g.hold, d0, d1],
            )
        }
        Setting::Suppression { enabled, level } => (enabled, 28, vec![1, level]),
        Setting::Compressor(c) => {
            let [q0, q1] = c.ratio.to_be_bytes();
            let [a0, a1] = c.attack.to_be_bytes();
            let [r0, r1] = c.release.to_be_bytes();
            (
                c.enabled,
                29,
                vec![1, 1, c.threshold as u8, q0, q1, a0, a1, r0, r1],
            )
        }
        Setting::Reverb {
            enabled,
            room,
            level,
        } => (enabled, 31, vec![1, room, level]),
        _ => return None,
    })
}
fn select(l: &mut Link, from: Preset, to: Preset) -> Result<()> {
    ensure!(read_preset(l)? == from, "Parametric preset changed");
    put(l, AUDIO, PRESET, &[1, to.id()])?;
    ensure!(read_preset(l)? == to, "Preset selection was not confirmed");
    Ok(())
}
fn set_band(l: &mut Link, p: Preset, i: u8, b: Band) -> Result<()> {
    let [hi, lo] = b.frequency.to_be_bytes();
    put(
        l,
        AUDIO,
        BAND,
        &[
            p.profile(),
            0,
            i,
            b.on.into(),
            hi,
            lo,
            b.gain as u8,
            b.q,
            b.filter as u8,
        ],
    )?;
    ensure!(
        read_band(l, p, i)? == b,
        "Filter {} was not confirmed",
        i + 1
    );
    Ok(())
}
fn high_pass(l: &mut Link, cutoff: u16) -> Result<()> {
    let v = match cutoff {
        0 => 0,
        40 => 1,
        80 => 3,
        160 => 5,
        _ => bail!("Invalid high pass filter"),
    };
    put(l, AUDIO, HPF, &[1, v])?;
    ensure!(
        get::<2>(l, AUDIO, HPF, &[1])? == [1, v],
        "High pass filter was not confirmed"
    );
    Ok(())
}
fn edit_curve(l: &mut Link, old: Curve, new: Curve) -> Result<()> {
    let p = new.preset;
    let switching = old.preset != p;
    let mut before = None;
    let mut pending = vec![];
    let mut changed_hpf = false;
    let bands = new.all_bands();
    let attempt = (|| -> Result<()> {
        let selected = if switching {
            select(l, old.preset, p)?;
            read_bank(l, p)?
        } else {
            old
        };
        before = Some(selected);
        for (i, (a, b)) in selected.all_bands().into_iter().zip(bands).enumerate() {
            if a == b {
                continue;
            }
            let i = i as u8;
            ensure!(
                read_preset(l)? == p && read_band(l, p, i)? == a,
                "Filter changed before edit"
            );
            pending.push((i, a, b));
            set_band(l, p, i, b)?;
        }
        if selected.cutoff != new.cutoff {
            ensure!(
                read_preset(l)? == p,
                "Preset changed before editing high pass filter"
            );
            changed_hpf = true;
            high_pass(l, new.cutoff)?;
        }
        ensure!(
            read_bank(l, p)? == new,
            "The microphone did not confirm this EQ"
        );
        Ok(())
    })();
    if let Err(error) = attempt {
        let recovered = (|| -> Result<()> {
            if read_preset(l)? == p {
                if let Some(c) = before {
                    if changed_hpf {
                        let cutoff = read_bank(l, p)?.cutoff;
                        if cutoff == new.cutoff {
                            high_pass(l, c.cutoff)?
                        } else {
                            ensure!(cutoff == c.cutoff, "Filter changed again");
                        }
                    }
                    for (i, a, b) in pending.into_iter().rev() {
                        ensure!(read_preset(l)? == p, "Preset changed again");
                        let now = read_band(l, p, i)?;
                        if now == b {
                            set_band(l, p, i, a)?
                        } else {
                            ensure!(now == a, "Band was changed by another controller");
                        }
                    }
                    ensure!(
                        read_bank(l, p)? == c,
                        "Could not verify the destination preset"
                    );
                }
                if switching {
                    select(l, p, old.preset)?;
                }
            }
            ensure!(
                read_preset(l)? == old.preset && read_bank(l, old.preset)? == old,
                "Original preset could not be verified"
            );
            Ok(())
        })();
        match recovered {
            Ok(()) => bail!("{error:#}. Previous EQ confirmed."),
            Err(e) => bail!("{error:#}. Recovery incomplete. {e:#}. Read the microphone again."),
        }
    }
    Ok(())
}
fn set_switch(f: Field, l: &mut Link, on: bool) -> Result<()> {
    let (class, id) = module(f).context("Unknown microphone switch")?;
    put(
        l,
        class,
        if class == LIGHTS { 18 } else { SWITCH },
        &[1, id, on.into()],
    )?;
    ensure!(
        switch(f, l)? == on,
        "{} switch was not confirmed",
        f.group()
    );
    Ok(())
}
pub(super) fn change(f: Field, l: &mut Link, old: Setting, new: Setting) -> Result<()> {
    if let (Some((on, op, a)), Some((target, _, b))) = (processing(old), processing(new)) {
        // Configure an inactive module first, then enable it. Turn it off
        // before editing parameters if it should end up disabled.
        let attempt = (|| -> Result<()> {
            if on && !target {
                set_switch(f, l, false)?
            }
            if a != b {
                put(l, AUDIO, op, &b)?;
                let (_, _, check) = processing(read(f, l)?).context("No microphone parameters")?;
                ensure!(check == b, "Unconfirmed {} edit", f.group());
            }
            if !on && target {
                set_switch(f, l, true)?
            }
            ensure!(read(f, l)? == new, "Incomplete microphone edit");
            Ok(())
        })();
        if let Err(error) = attempt {
            let recovered = (|| -> Result<()> {
                let current = read(f, l)?;
                let (now, _, v) = processing(current).context("No current microphone settings")?;
                ensure!(v == a || v == b, "Microphone changed outside the app");
                if now && !on {
                    set_switch(f, l, false)?;
                }
                if v != a {
                    put(l, AUDIO, op, &a)?;
                }
                if !now && on {
                    set_switch(f, l, true)?;
                }
                ensure!(
                    read(f, l)? == old,
                    "Previous settings could not be verified"
                );
                Ok(())
            })();
            if let Err(e) = recovered {
                bail!("{error:#}. Recovery incomplete. {e:#}. Read the microphone again.")
            }
            bail!("{error:#}. Previous settings confirmed.");
        }
        return Ok(());
    }
    match (f, old, new) {
        (Eq, Setting::Eq(a), Setting::Eq(b)) => edit_curve(l, a, b),
        (Peak, _, Setting::Switch(on)) => put(l, AUDIO, 20, &[1, on.into()]),
        (Multi, _, Setting::Switch(on)) => put(l, LIGHTS, 19, &[1, if on { 1 } else { 2 }, 0, 1]),
        (Dial, _, Setting::HeadphoneDial(phones)) => put(l, AUDIO, 24, &[1, phones.into()]),
        (DeEsser, _, Setting::DeEsser(n)) => put(l, AUDIO, 30, &[1, n]),
        (_, _, Setting::Switch(on)) => set_switch(f, l, on),
        _ => bail!("Incompatible microphone control"),
    }
}
