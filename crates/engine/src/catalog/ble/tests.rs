use super::*;
use std::{cell::RefCell, collections::VecDeque};
#[test]
fn paired_service_selection_requires_an_unambiguous_peer() {
    let first = Unit::paired(0x566, b"service a");
    let second = Unit::paired(0x566, b"service b");
    let both = [first, second];
    assert!(unique(first.pid, both.iter()).is_err());
    units::Scope::Device(first).run(|| {
        assert_eq!(unique(first.pid, both.iter()).unwrap(), first);
        assert!(unique(first.pid, [second].iter()).is_err());
    });
    let usb = Unit::new(first.pid, b"service a", 0);
    units::Scope::Device(usb).run(|| assert!(unique(first.pid, both.iter()).is_err()));
}

struct Fake(RefCell<VecDeque<(Vec<u8>, Vec<u8>)>>);
impl Channel for Fake {
    fn send(&self, b: &[u8]) -> Result<()> {
        ensure!(
            self.0.borrow().front().unwrap().0 == b,
            "Unexpected request"
        );
        Ok(())
    }
    fn receive(&self) -> Result<Vec<u8>> {
        Ok(self.0.borrow_mut().pop_front().unwrap().1)
    }
}
pub(in crate::catalog) fn check_route(p: &Product) {
    match Family::of(p.pid).unwrap() {
        Family::Rz30 => assert_eq!(p.controls, [Control::BluetoothLight]),
        Family::Pod => assert_eq!(p.controls, [Control::PodBattery]),
        Family::Kitty => {
            let [hi, lo] = p.pid.to_be_bytes();
            let mut replies = VecDeque::from([
                (vec![3, 0, 0], vec![3, 1, 2, hi, lo]),
                (vec![65, 0, 0], vec![65, 1, 1, 126]),
            ]);
            if p.pid == 0x562 {
                replies.push_back((vec![4, 0, 0], vec![4, 1, 1, 134]));
            }
            replies.push_back((vec![39, 0, 0], vec![39, 1, 1, 3]));
            let io = Fake(RefCell::new(replies));
            assert_eq!(kitty_id(&io).unwrap(), p.pid);
            assert_eq!(
                read(&io, p.pid, p.controls[0]).unwrap(),
                if p.pid == 0x562 {
                    Value::LimitedBrightness(126)
                } else {
                    Value::Brightness(126)
                }
            );
            assert_eq!(
                read(&io, p.pid, p.controls[1]).unwrap(),
                Value::PowerMinutes(30)
            );
            assert!(io.0.borrow().is_empty());
        }
    }
}
#[test]
#[cfg(windows)]
fn select_supported_write_mode_before_dispatch() {
    use super::transport::write_mode;
    use GattCharacteristicProperties as P;
    use GattWriteOption as Mode;
    use windows::Devices::Bluetooth::GenericAttributeProfile::*;
    let both = P::Write | P::WriteWithoutResponse;
    assert_eq!(
        write_mode(Family::Kitty, both).unwrap(),
        Mode::WriteWithoutResponse
    );
    for accessory in [Family::Pod, Family::Rz30] {
        assert_eq!(
            write_mode(accessory, both).unwrap(),
            Mode::WriteWithResponse
        );
        assert_eq!(
            write_mode(accessory, P::WriteWithoutResponse).unwrap(),
            Mode::WriteWithoutResponse
        );
    }
    assert_eq!(
        write_mode(Family::Kitty, P::Write).unwrap(),
        Mode::WriteWithResponse
    );
    assert!(write_mode(Family::Kitty, P::Read).is_err());
}

#[test]
fn naga_v3_pro_bluetooth_vendor_source_is_model_specific() {
    let naga = [2, 0x8e, 0x06, 0xe9, 0, 1, 0];
    assert_eq!(parse_pnp(&naga, Family::Rz30).unwrap(), 0xe9);
    assert!(parse_pnp(&naga, Family::Pod).is_err());
    assert!(parse_pnp(&[2, 0x8e, 0x06, 0x66, 5, 1, 0], Family::Pod).is_err());
}

#[test]
fn require_vendor_and_service_specific_identity() {
    assert_eq!(
        parse_pnp(&[2, 50, 21, 102, 5, 1, 0], Family::Pod).unwrap(),
        0x566
    );
    assert!(parse_pnp(&[2, 50, 21, 102, 5, 1, 0], Family::Rz30).is_err());
    assert!(parse_pnp(&[1, 50, 21, 102, 5, 1, 0], Family::Pod).is_err());
    assert_eq!(
        Family::Kitty.ids()[2],
        0x416d0001_2d52_617a_6572_424c4501f40a
    );
}
#[test]
fn reject_unrelated_and_incomplete_notifications() {
    for data in [
        vec![65, 1, 1, 1],
        vec![39, 2, 1, 1],
        vec![39, 1, 2, 2],
        vec![39, 1, 1, 6],
    ] {
        let io = Fake(RefCell::new(VecDeque::from([(vec![39, 0, 0], data)])));
        assert!(read(&io, 0x530, Control::BluetoothSleep).is_err());
    }
    assert!(is_headset_event(Family::Kitty, &[41, 2, 1, 1]));
    assert!(!is_headset_event(Family::Kitty, &[39, 1, 1, 1]));
    assert!(!is_headset_event(Family::Kitty, &[41, 2, 2, 1]));
    assert!(!is_headset_event(Family::Rz30, &[1, 2, 1, 1]));
}

#[test]
fn bluetooth_profiles_require_an_explicit_route_and_verified_identity() {
    let supported: Vec<_> = super::super::PRODUCTS
        .keys()
        .copied()
        .filter(|&pid| supports_profiles(pid))
        .collect();
    assert_eq!(
        supported,
        [
            0x61, 0x82, 0x92, 0x95, 0x9d, 0xa9, 0xb5, 0xba, 0xd5, 0xe1, 0xe9, 0x2f6
        ]
    );
    for pid in supported {
        let [lo, hi] = pid.to_le_bytes();
        assert_eq!(
            parse_pnp(&[2, 50, 21, lo, hi, 1, 0], Family::Rz30).unwrap(),
            pid
        );
        assert_eq!(
            profile_capacity(pid),
            Some(match pid {
                0x92 | 0xa9 | 0xe9 => 5,
                0x2f6 => 6,
                _ => 1,
            })
        );
    }
    for pid in [0xa7u16, 0xa8, 0xe7, 0xe8, 0x272] {
        let [lo, hi] = pid.to_le_bytes();
        assert!(parse_pnp(&[2, 50, 21, lo, hi, 1, 0], Family::Rz30).is_err());
    }
}
#[test]
fn kitty_sleep_uses_presets_and_requires_success() {
    for (index, minutes) in [(0, 0), (1, 5), (2, 15), (3, 30), (4, 45), (5, 60)] {
        let io = Fake(RefCell::new(VecDeque::from([
            (vec![167, 0, 1, index], vec![167, 1, 1, 0]),
            (vec![39, 0, 0], vec![39, 1, 1, index]),
        ])));
        set_kitty_timer(&io, minutes).unwrap();
        assert_eq!(
            read(&io, 0x530, Control::BluetoothSleep).unwrap(),
            Value::PowerMinutes(minutes)
        );
        assert!(io.0.borrow().is_empty());
    }
    let io = Fake(RefCell::new(VecDeque::from([(
        vec![167, 0, 1, 1],
        vec![167, 1, 1, 255],
    )])));
    assert!(set_kitty_timer(&io, 5).is_err());
    assert!(io.0.borrow().is_empty());
    assert!(set_kitty_timer(&io, 10).is_err());
}
#[test]
fn kitty_v2_requires_edition_for_scale() {
    for (edition, raw, expected) in [
        (134, 154, None),
        (137, 153, Some(Value::LimitedBrightness(153))),
        (0, 255, Some(Value::Brightness(255))),
    ] {
        let io = Fake(RefCell::new(VecDeque::from([
            (vec![65, 0, 0], vec![65, 1, 1, raw]),
            (vec![4, 0, 0], vec![4, 1, 1, edition]),
        ])));
        assert_eq!(read(&io, 0x562, Control::BluetoothLight).ok(), expected);
        assert!(io.0.borrow().is_empty());
    }
}
