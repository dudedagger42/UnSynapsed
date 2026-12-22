use super::*;
use std::cell::{Cell, RefCell};

struct Fake {
    display: RefCell<Panel>,
    writes: Cell<usize>,
    ignore: Cell<bool>,
    disappear: Cell<u8>,
    unavailable: Cell<u8>,
}
impl Fake {
    fn new() -> Self {
        Self {
            display: RefCell::new(Panel {
                key: "eDP-1".into(),
                size: (3840, 2400),
                rates: vec![240_000, 59_940, 240_000, 0, 60_000],
                rate: 240_000,
                colors: Ok(Profiles {
                    names: vec!["Native.icm".into(), "Print.icc".into()],
                    current: "Native.icm".into(),
                }),
            }),
            writes: Cell::new(0),
            ignore: Cell::new(false),
            disappear: Cell::new(0),
            unavailable: Cell::new(0),
        }
    }
}
impl Host for Fake {
    fn panel(&self) -> Result<Panel> {
        if self.unavailable.get() > 0 {
            self.unavailable.set(self.unavailable.get() - 1);
            bail!("Output unavailable");
        }
        Ok(self.display.borrow().clone())
    }
    fn set_rate(&self, _: &Panel, target: u32) -> Result<()> {
        self.writes.set(self.writes.get() + 1);
        if !self.ignore.get() {
            self.display.borrow_mut().rate = target;
            self.unavailable.set(self.disappear.take());
        }
        Ok(())
    }
    fn set_profile(&self, _: &Panel, name: &str) -> Result<()> {
        self.writes.set(self.writes.get() + 1);
        if !self.ignore.get() {
            self.display.borrow_mut().colors.as_mut().unwrap().current = name.into();
        }
        Ok(())
    }
}
fn edit(h: &Fake, s: &mut Service, before: View, action: Action) -> Result<View> {
    s.edit(
        h,
        Request { before, action },
        Instant::now(),
        Some(Source::Plugged),
    )
}
#[test]
fn panel_capabilities_match_the_declared_sections() {
    use crate::catalog::PRODUCTS;
    for (name, count) in [(RATE, 29), (DISPLAY, 12), (COLOR, 21), (ICC, 8)] {
        let mut active = 0;
        for p in PRODUCTS.values().filter(|p| p.family == "Laptop") {
            if handles(p.pid, name) {
                active += 1;
                let tabs = p.tabs();
                assert!(tabs.iter().any(|t| {
                    crate::panels::for_tab(p.model, t)
                        .iter()
                        .any(|g| g.title == name)
                }));
                assert!(p.matches_setting(&name.to_lowercase()));
            }
        }
        assert_eq!(active, count, "{name}");
    }
}
#[test]
fn conditional_laptop_panels_use_only_the_active_os_modes() -> Result<()> {
    let h = Fake::new();
    let mut s = Service::default();
    for pid in [
        0x0234, 0x023b, 0x026d, 0x0276, 0x0279, 0x027a, 0x028a, 0x028b, 0x028c,
    ] {
        h.display.borrow_mut().rates = vec![240_000];
        let one = s.read(pid, &h)?;
        assert!(edit(&h, &mut s, one, Action::Try(60_000)).is_err());
        h.display.borrow_mut().rates.push(60_000);
        let two = s.read(pid, &h)?;
        assert!(edit(&h, &mut s, two.clone(), Action::Battery(true)).is_err());
        let preview = edit(&h, &mut s, two, Action::Try(60_000))?;
        let restored = edit(&h, &mut s, preview, Action::Revert)?;
        assert_eq!(restored.panel.rate, 240_000);
    }
    assert_eq!(h.writes.get(), 18);
    assert!(s.read(0x0224, &h).is_err());
    Ok(())
}

#[test]
fn rate_preview_reverts_unless_explicitly_kept() -> Result<()> {
    let h = Fake::new();
    let mut s = Service::default();
    let v = s.read(711, &h)?;
    assert_eq!(v.panel.rates, [59940, 60000, 240000]);
    assert_eq!(hz(59940), "59.94 Hz");
    assert_eq!(hz(60000), "60 Hz");
    assert_eq!(v.panel.battery(), Some(60000));
    assert!(edit(&h, &mut s, v.clone(), Action::Try(440000)).is_err());
    let preview = edit(&h, &mut s, v.clone(), Action::Try(60000))?;
    assert_eq!(h.panel()?.rate, 60000);
    assert!(edit(&h, &mut s, v, Action::Keep).is_err());
    let expire = preview.testing.unwrap();
    assert!(
        s.update(&h, expire - Duration::from_millis(1), None)
            .is_none()
    );
    assert!(
        s.edit(
            &h,
            Request {
                before: preview,
                action: Action::Keep
            },
            expire,
            None
        )
        .is_err()
    );
    let restored = s.update(&h, expire, None).unwrap()?;
    assert_eq!(restored.panel.rate, 240000);
    let next = edit(&h, &mut s, restored, Action::Try(59940))?;
    let kept = edit(&h, &mut s, next, Action::Keep)?;
    assert!(kept.testing.is_none() && s.running().is_none());
    assert_eq!(h.panel()?.rate, 59940);
    assert_eq!(h.writes.get(), 3);
    Ok(())
}
#[test]
fn power_transitions_never_take_over_a_new_display() -> Result<()> {
    let h = Fake::new();
    let mut s = Service::default();
    let now = Instant::now();
    let v = s.read(711, &h)?;
    edit(&h, &mut s, v, Action::Battery(true))?;
    assert!(s.update(&h, now, None).is_none());
    assert_eq!(h.writes.get(), 0);
    let dc = s.update(&h, now, Some(Source::Battery)).unwrap()?;
    assert_eq!(dc.panel.rate, 60000);
    assert!(s.update(&h, now, Some(Source::Battery)).is_none());
    let ac = s.update(&h, now, Some(Source::Plugged)).unwrap()?;
    assert_eq!(ac.panel.rate, 240000);
    h.display.borrow_mut().key = "eDP-2".into();
    assert!(s.update(&h, now, Some(Source::Battery)).unwrap().is_err());
    assert!(s.running().is_none());
    assert_eq!(h.writes.get(), 2);
    let v = s.read(711, &h)?;
    edit(&h, &mut s, v, Action::Try(60000))?;
    h.display.borrow_mut().rate = 59940;
    assert!(s.restore(&h).is_err());
    assert_eq!(h.panel()?.rate, 59940);
    assert_eq!(h.writes.get(), 3);
    Ok(())
}
#[test]
fn reject_changed_profile_lists_invalid_actions_and_ignored_writes() -> Result<()> {
    let h = Fake::new();
    let mut s = Service::default();
    let v = s.read(711, &h)?;
    assert!(edit(&h, &mut s, v.clone(), Action::Profile(99)).is_err());
    let v = edit(&h, &mut s, v, Action::Profile(1))?;
    assert_eq!(v.panel.colors.as_ref().unwrap().current, "Print.icc");
    h.display
        .borrow_mut()
        .colors
        .as_mut()
        .unwrap()
        .names
        .push("Other.icc".into());
    assert!(edit(&h, &mut s, v, Action::Profile(0)).is_err());
    let v = s.read(711, &h)?;
    h.ignore.set(true);
    assert!(edit(&h, &mut s, v.clone(), Action::Profile(0)).is_err());
    assert!(edit(&h, &mut s, v, Action::Try(60000)).is_err());
    assert_eq!(h.writes.get(), 3);
    assert!(s.running().is_none());
    Ok(())
}

#[test]
fn a_lost_confirmation_reverts_only_the_panel_and_mode_we_changed() -> Result<()> {
    for drift in 0..=2 {
        let h = Fake::new();
        let mut s = Service::default();
        let v = s.read(711, &h)?;
        h.disappear.set(2);
        assert!(edit(&h, &mut s, v, Action::Try(60_000)).is_err());
        assert_eq!(s.running(), Some(711));
        assert!(s.read(711, &h).is_err());
        let later = Instant::now() + Duration::from_secs(1);
        assert!(s.update(&h, later, None).is_none());
        assert_eq!(h.writes.get(), 1);
        match drift {
            1 => h.display.borrow_mut().key = "another".into(),
            2 => h.display.borrow_mut().rate = 59_940,
            _ => {}
        }
        let result = s.update(&h, later + Duration::from_secs(1), None).unwrap();
        if drift == 0 {
            assert_eq!(result?.panel.rate, 240_000);
            assert_eq!(h.writes.get(), 2);
        } else {
            assert!(result.is_err());
            assert_eq!(h.writes.get(), 1);
        }
        assert!(s.running().is_none());
    }
    Ok(())
}

#[test]
fn lost_read_during_restore_does_not_resend_the_rate() -> Result<()> {
    let h = Fake::new();
    let mut s = Service::default();
    let v = s.read(711, &h)?;
    edit(&h, &mut s, v, Action::Try(60_000))?;
    h.disappear.set(1);
    assert!(s.restore(&h).is_err());
    assert_eq!(s.restore(&h)?.panel.rate, 240_000);
    assert_eq!(h.writes.get(), 2);
    assert!(s.running().is_none());
    Ok(())
}

#[test]
fn external_screen_uses_its_own_modes_and_has_no_battery_rule() -> Result<()> {
    for name in [MONITOR_RATE, COLOR] {
        assert!(handles(FAST, name));
        assert!(!handles(crate::catalog::display::STANDARD, name));
        let p = &crate::catalog::PRODUCTS[&FAST];
        assert!(p.tabs().iter().any(|tab| {
            crate::panels::for_tab(p.model, tab)
                .iter()
                .any(|g| g.title == name)
        }));
    }
    let h = Fake::new();
    let mut s = Service::default();
    {
        let mut external = h.display.borrow_mut();
        external.key = "DP-1".into();
        external.rate = 165000;
        external.rates = vec![60000, 144000, 165000];
    }
    let before = s.read(FAST, &h)?;
    assert!(edit(&h, &mut s, before.clone(), Action::Battery(true)).is_err());
    assert!(edit(&h, &mut s, before.clone(), Action::Try(240000)).is_err());
    let preview = edit(&h, &mut s, before, Action::Try(144000))?;
    assert!(s.read(711, &Fake::new()).is_err());
    assert_eq!(s.running(), Some(FAST));
    let reverted = s.update(&h, preview.testing.unwrap(), None).unwrap()?;
    assert_eq!(reverted.panel.rate, 165000);
    let profile = edit(&h, &mut s, reverted, Action::Profile(1))?;
    assert_eq!(profile.panel.colors.unwrap().current, "Print.icc");
    Ok(())
}
