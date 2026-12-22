use super::*;

struct Monitor {
    values: [u8; 256],
    changes: Vec<(u8, u8)>,
    fail: Option<u8>,
    hdr: bool,
}
impl Default for Monitor {
    fn default() -> Self {
        let mut values = [0; 256];
        for (code, value) in [
            (0x60, 15),
            (0xdc, 11),
            (0x14, 5),
            (0x10, 80),
            (0x12, 50),
            (0x72, 4),
            (0x5f, 2),
            (0x80, 1),
            (0x7e, 17),
        ] {
            values[code] = value;
        }
        Self {
            values,
            changes: vec![],
            fail: None,
            hdr: false,
        }
    }
}
impl Bus for Monitor {
    fn hdr_active(&self) -> bool {
        self.hdr
    }
    fn get(&mut self, code: u8) -> Result<u8> {
        if self.fail == Some(code) && self.changes.last().is_some_and(|v| v.0 == code) {
            bail!("No reply");
        }
        Ok(self.values[code as usize])
    }
    fn set(&mut self, code: u8, value: u8) -> Result<()> {
        self.changes.push((code, value));
        if self.fail == Some(code) && code != 0x60 {
            self.fail = None;
            bail!("No reply");
        }
        self.values[code as usize] = value;
        Ok(())
    }
}
#[test]
fn models_presets_and_custom_settings() {
    for product in [0x1400, 0x1401, 0x1402, 0x1405, 0x1406, 0x1407] {
        let pid = series(product).unwrap();
        let mut m = Monitor::default();
        assert_eq!(
            Gaming::preset(pid, 0).brightness,
            if product < 0x1405 { 70 } else { 50 }
        );
        for (id, code) in [(2, 14), (1, 12), (3, 13), (4, 15), (0, 11)] {
            let old = read(&mut m, pid, Game).unwrap();
            let next = Panel::Gaming(Gaming::preset(pid, id));
            write(&mut m, pid, Game, old, next).unwrap();
            assert_eq!(m.values[0xdc], code);
            assert_eq!(read(&mut m, pid, Game).unwrap(), next);
        }
        let before = read(&mut m, pid, Game).unwrap();
        let next = Panel::Gaming(Gaming {
            preset: 5,
            gamma: 0,
            brightness: 40,
            gamut: if pid == FAST { 1 } else { 0 },
            ..Gaming::preset(pid, 3)
        });
        write(&mut m, pid, Game, before, next).unwrap();
        assert_eq!(
            (m.values[0xdc], m.values[0x72], m.values[0x10]),
            (16, 8, 40)
        );
        assert_eq!(m.values[0x5f], if pid == FAST { 3 } else { 2 });
    }
    for code in [0x1404, 0x1403, 0x1408] {
        assert!(series(code).is_none());
    }
    assert!(io::checked(0x10, 101, 100).is_err());
    assert!(io::checked(0x10, 42, 255).is_err());
}
#[test]
fn partial_preset_restores_settings_and_stale_changes_are_rejected() {
    let mut m = Monitor::default();
    let start = m.values;
    let preset = read(&mut m, FAST, Game).unwrap();
    let custom = Panel::Gaming(Gaming {
        preset: 5,
        brightness: 4,
        contrast: 42,
        ..Gaming::preset(FAST, 0)
    });
    m.fail = Some(0x12);
    assert!(write(&mut m, FAST, Game, preset, custom).is_err());
    assert_eq!(m.values, start);
    assert_eq!(
        m.changes,
        [(0xdc, 16), (0x10, 4), (0x12, 42), (0x10, 80), (0xdc, 11)]
    );
    m.changes.clear();
    m.values[0xdc] = 15;
    assert!(write(&mut m, FAST, Game, preset, custom).is_err());
    m.values[0xdc] = 11;
    m.hdr = true;
    m.values[0xec] = 1;
    assert!(write(&mut m, FAST, Game, preset, custom).is_err());
    assert!(m.changes.is_empty());
}
#[test]
fn active_input_and_dual_picture_are_checked_before_switching() {
    let mut m = Monitor::default();
    let old = read(&mut m, FAST, Multi).unwrap();
    let pip = |input| Panel::Dual {
        mode: 1,
        input,
        size: 2,
        position: 3,
    };
    assert!(write(&mut m, FAST, Multi, old, pip(2)).is_err());
    assert!(m.changes.is_empty());
    write(&mut m, FAST, Multi, old, pip(1)).unwrap();
    assert_eq!(m.changes, [(0x7d, 1), (0x80, 3), (0x81, 3)]);
    for f in [Adaptive, Hdr] {
        assert!(write(&mut m, FAST, f, Panel::Enabled(false), Panel::Enabled(true)).is_err());
    }
    let dp = Panel::Input(2);
    assert!(write(&mut m, FAST, Input, dp, Panel::Input(1)).is_err());
    m.fail = Some(0x60);
    let err = write(&mut m, FAST, Input, dp, Panel::Input(3)).unwrap_err();
    assert!(err.to_string().contains("monitor buttons"));
    assert_eq!(m.changes.last(), Some(&(0x60, 19)));
}
