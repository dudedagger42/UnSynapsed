use super::*;
#[cfg(any(windows, target_os = "linux"))]
use platform::Endpoint;

pub(crate) struct Session {
    pub pid: u16,
    #[cfg(any(windows, target_os = "linux"))]
    target: Endpoint,
    #[cfg(any(windows, target_os = "linux"))]
    values: Vec<(Field, Panel)>,
}

#[cfg(any(windows, target_os = "linux"))]
fn target(pid: u16) -> Result<Endpoint> {
    let mut candidates = platform::displays()?;
    ensure!(
        crate::catalog::units::accepts(pid, crate::catalog::units::selected),
        "Choose an individual monitor on the dashboard."
    );
    if let Some(unit) = crate::catalog::units::selected() {
        ensure!(
            unit.pid == pid && pid == FAST,
            "Cannot safely match a USB stand to this display."
        );
        let raw =
            crate::catalog::PRODUCTS[&FAST]
                .open_controls()?
                .request(0x1f, 0, 0x82, 22, &[])?;
        let serial = stand_id(&raw).context("Cannot identify the selected monitor stand")?;
        candidates.retain(|endpoint| endpoint.serial() == Some(serial));
    }
    let mut found = candidates
        .into_iter()
        .filter(|d| series(d.product) == Some(pid));
    let first = found
        .next()
        .context("Connect the display using HDMI, DisplayPort or USB-C")?;
    ensure!(
        found.next().is_none(),
        "Multiple matching display connections. Keep one active video input while changing settings."
    );
    Ok(first)
}

pub(crate) fn open(pid: u16) -> Result<(Session, Readings)> {
    ensure!(supported(pid), "Unsupported monitor");
    #[cfg(any(windows, target_os = "linux"))]
    {
        let endpoint = target(pid)?;
        let mut io = endpoint.open()?;
        let mut values = Vec::new();
        let mut rows = Vec::new();
        for c in controls(pid) {
            let Control::Display(field) = c else {
                unreachable!()
            };
            let result = read(&mut io, pid, field).map(|v| {
                values.push((field, v));
                Value::Panel(v)
            });
            rows.push((c, result.map_err(|e| format!("{e:#}"))));
        }
        // Keep the controls visible with the same interlocks as the physical
        // screen. The writer independently checks again on the live path.
        let has = |f| values.iter().find(|r| r.0 == f).map(|r| r.1);
        let hdr = io.hdr_active() && has(Hdr) == Some(Panel::Enabled(true));
        let pip = matches!(has(Multi), Some(Panel::Dual { mode: 1 | 2, .. }));
        let thx = has(Cinema) == Some(Panel::Enabled(true));
        for (control, r) in &mut rows {
            let Control::Display(f) = *control else {
                continue;
            };
            let why = match f {
                Game | Temperature | Cinema | Multi if hdr => "Turn off HDR to edit this setting.",
                Hdr | Adaptive if pip && has(f) == Some(Panel::Enabled(false)) => {
                    "Turn off PiP or PBP first."
                }
                Game | Temperature if thx => "Turn off THX Cinema first.",
                Temperature if matches!(has(Game),Some(Panel::Gaming(g)) if g.gamut!=0) => {
                    "Choose Native in Color Gamut first."
                }
                Cinema
                    if !thx && matches!(has(Temperature), Some(Panel::Color { preset: 4, .. })) =>
                {
                    "Choose a color temperature other than sRGB first."
                }
                _ => continue,
            };
            *r = Err(why.into());
        }
        ensure!(
            !values.is_empty(),
            "No DDC/CI replies. Check the monitor controls and direct video connection."
        );
        ensure!(
            endpoint == target(pid)?,
            "Video connection changed during the read"
        );
        Ok((
            Session {
                pid,
                target: endpoint,
                values,
            },
            rows,
        ))
    }
    #[cfg(not(any(windows, target_os = "linux")))]
    bail!("Monitor controls unavailable")
}

impl Session {
    pub(crate) fn apply(self, c: Change) -> Result<()> {
        ensure!(
            self.pid == c.pid && supported(c.pid),
            "Different monitor selected"
        );
        #[cfg(any(windows, target_os = "linux"))]
        {
            let (Control::Display(f), Value::Panel(before), Value::Panel(after)) =
                (c.control, c.previous, c.next)
            else {
                bail!("Invalid monitor change")
            };
            ensure!(
                self.values.contains(&(f, before)),
                "Refresh display settings first"
            );
            let now = target(c.pid)?;
            ensure!(
                now == self.target,
                "Display connection changed. Refresh before editing."
            );
            write(&mut now.open()?, c.pid, f, before, after)
        }
        #[cfg(not(any(windows, target_os = "linux")))]
        bail!("Monitor controls unavailable")
    }
}
