use super::*;

impl Switch {
    fn values(self) -> Result<[u8; 2]> {
        match self {
            Self::Razer => Ok([1, 40]),
            Self::Generic(v @ 20..=40) => Ok([2, v]),
            _ => bail!("Switch travel must be between 2.0 and 4.0 mm"),
        }
    }
    fn from_bytes(data: &[u8]) -> Result<Self> {
        match data {
            [1, 40] => Ok(Self::Razer),
            [2, n @ 20..=40] => Ok(Self::Generic(*n)),
            _ => bail!("Unknown switch type or travel"),
        }
    }
}

pub(super) struct Records<'a> {
    link: &'a mut Link,
    kind: Kind,
    keys: BTreeSet<u8>,
    pub(super) unit: [u8; 22],
    tx: u8,
}
impl<'a> Records<'a> {
    pub(super) fn new(link: &'a mut Link, kind: Kind, keys: BTreeSet<u8>) -> Result<Self> {
        let tx = tx(link, 1)?;
        let unit = Snapshot::serial(link)?;
        Ok(Self {
            link,
            kind,
            keys,
            unit,
            tx,
        })
    }
    pub(super) fn request(&mut self, class: u8, op: u8, len: u8, args: &[u8]) -> Result<Vec<u8>> {
        self.link.request(self.tx, class, op, len, args)
    }
    pub(super) fn verify_identity(&mut self) -> Result<()> {
        ensure!(
            Snapshot::serial(self.link)? == self.unit,
            "Keyboard changed. Check the connection."
        );
        Ok(())
    }
    pub(super) fn normal(&mut self) -> Result<u8> {
        Ok(if super::super::super::driver_mode(self.link, self.tx)? {
            3
        } else {
            0
        })
    }
    pub(super) fn require_mode(&mut self, v: u8) -> Result<()> {
        ensure!(
            self.request(0, 0x84, 2, &[])? == [v, 0],
            "Unexpected keyboard mode"
        );
        Ok(())
    }
    pub(super) fn restore_mode(&mut self, mode: u8) -> Result<()> {
        // Restore the user's original standalone or driver mode, including
        // after loss of the acknowledgement to Enter. Never exit pairing.
        match self.request(0, 0x84, 2, &[]).as_deref() {
            Ok([m, 0]) if *m == mode => return Ok(()),
            Ok([2, 0]) | Err(_) => {}
            _ => bail!("The keyboard changed mode"),
        }
        let sent = self.request(0, 4, 2, &[mode, 0]);
        if self.require_mode(mode).is_err() {
            sent?;
            bail!("Failed to restore keyboard mode");
        }
        Ok(())
    }
    fn read_rows(
        &mut self,
        op: u8,
        width: usize,
        mut collect: impl FnMut(u8, &[u8]) -> Result<()>,
    ) -> Result<()> {
        let keys = self.keys.iter().copied().collect::<Vec<_>>();
        for chunk in keys.chunks(80 / width) {
            let mut q = vec![0; chunk.len() * width];
            for (row, id) in q.chunks_exact_mut(width).zip(chunk) {
                row[0] = *id;
            }
            let bytes = self.request(2, op, q.len() as u8, &q)?;
            ensure!(bytes.len() == q.len(), "Incomplete calibration data");
            for (row, id) in bytes.chunks_exact(width).zip(chunk) {
                ensure!(row[0] == *id, "Switch order changed");
                collect(*id, &row[1..])?;
            }
        }
        Ok(())
    }
    pub(super) fn snapshot(&mut self) -> Result<Table> {
        let mut t = Table {
            unit: self.unit,
            calibrated: BTreeSet::new(),
            types: BTreeMap::new(),
        };
        if self.kind == Kind::Group {
            self.read_rows(0xc2, 2, |id, r| {
                match r {
                    [0] => {}
                    [1] => {
                        t.calibrated.insert(id);
                    }
                    _ => bail!("Unknown switch status"),
                }
                Ok(())
            })?;
            self.read_rows(0xc3, 3, |id, r| {
                t.types.insert(id, Switch::from_bytes(r)?);
                Ok(())
            })?;
        }
        self.verify_identity()?;
        Ok(t)
    }
    pub(super) fn check(&mut self, old: &Table, ids: &BTreeSet<u8>) -> Result<()> {
        ensure!(
            !ids.is_empty() && ids.is_subset(&self.keys),
            "Choose switches on this keyboard"
        );
        ensure!(old.unit == self.unit, "Another keyboard was connected");
        if self.kind == Kind::Group {
            ensure!(
                *old == self.snapshot()?,
                "Switch settings changed. Read calibration again."
            );
        }
        Ok(())
    }
    pub(super) fn reset(&mut self, old: &Table) -> Result<Reply> {
        ensure!(
            self.kind == Kind::Group,
            "No calibration reset on this device"
        );
        self.normal()?;
        self.check(old, &self.keys.clone())?;
        if !old.calibrated.is_empty() {
            ensure!(
                self.request(2, 0x41, 1, &[0])?.len() == 1,
                "Unconfirmed switch reset"
            );
            std::thread::sleep(Duration::from_secs(1));
            for _ in 0..20 {
                match self.request(2, 0xc1, 1, &[])?[..] {
                    [2] => {
                        let table = self.snapshot()?;
                        ensure!(
                            table.calibrated.is_empty() && table.types == old.types,
                            "Unexpected switch state after reset. Read again."
                        );
                        return Ok(Reply {
                            table,
                            outcome: Outcome::Reset,
                        });
                    }
                    [1] => std::thread::sleep(Duration::from_millis(100)),
                    _ => bail!("The switch reset failed. Check the keyboard."),
                }
            }
            bail!("Reset did not finish. Reconnect and read calibration again.");
        }
        Ok(Reply {
            table: old.clone(),
            outcome: Outcome::Reset,
        })
    }
    fn write_rows(&mut self, rows: &[(u8, Switch)]) -> Result<()> {
        for group in rows.chunks(26) {
            let mut bytes = Vec::with_capacity(group.len() * 3);
            for (id, kind) in group {
                ensure!(
                    self.keys.contains(id) && *id != 255,
                    "Unknown physical switch"
                );
                bytes.push(*id);
                bytes.extend(kind.values()?);
            }
            self.request(2, 0x43, bytes.len() as u8, &bytes)?;
        }
        Ok(())
    }
    pub(super) fn restore_switches(
        &mut self,
        old: &Table,
        staged: &Table,
        ids: &BTreeSet<u8>,
    ) -> Result<()> {
        let current = self.snapshot()?;
        let mut restore = vec![];
        for id in ids {
            let active = current.types[id];
            if active == old.types[id] {
                continue;
            }
            ensure!(
                active == staged.types[id],
                "Switch types changed externally. Review the keyboard."
            );
            restore.push((*id, old.types[id]));
        }
        self.write_rows(&restore)?;
        ensure!(
            self.snapshot()? == *old,
            "Could not verify the previous switch settings. Read the keyboard again."
        );
        Ok(())
    }
    pub(super) fn switch_types(
        &mut self,
        old: &Table,
        ids: &BTreeSet<u8>,
        switch: Switch,
    ) -> Result<Reply> {
        switch.values()?;
        ensure!(
            self.kind == Kind::Group,
            "No switch type settings on this keyboard"
        );
        self.normal()?;
        self.check(old, ids)?;
        let mut staged = old.clone();
        let rows = ids
            .iter()
            .filter_map(|&id| {
                (staged.types.insert(id, switch) != Some(switch)).then_some((id, switch))
            })
            .collect::<Vec<_>>();
        let result = self.write_rows(&rows).and_then(|_| {
            let actual = self.snapshot()?;
            ensure!(
                actual.types == staged.types,
                "The keyboard did not save those switches"
            );
            Ok(Reply {
                table: actual,
                outcome: Outcome::Changed,
            })
        });
        if result.is_err() {
            self.restore_switches(old, &staged, ids)?;
        }
        result
    }
}
