//! Simulated protocol 2.5 mode, slot and identity replies around a live
//! Chroma zone. The parameter values are synthetic, not firmware defaults.
use super::*;
use crate::{catalog::tests::fake, link::Transport};
use std::{cell::RefCell, rc::Rc};

pub(super) struct State {
    pub(super) mode: Vec<u8>,
    // Get Edition Information carries the regional layout first,
    // followed by the product variant and then the firmware ID.
    edition: u8,
    variant: u8,
    pub(super) regions: Vec<u8>,
    frames: bool,
    pub(super) custom_echo: Option<Vec<u8>>,
    pub(super) paired: bool,
    pub(super) drop_row: Option<u8>,
    slot: u8,
    pub(super) identity: u8,
    reject_default_name: bool,
    lose_ack: bool,
    pub(super) fail_lighting: Option<(u8, u8)>,
    pub(super) writes: Vec<Vec<u8>>,
    pub(super) reads: Vec<(u8, u8)>,
    /// This read gets no reply.
    pub(super) deaf: Option<(u8, u8)>,
    /// The mouse shows its firmware Wave until something is written.
    wave: bool,
    asleep: bool,
    /// It falls asleep at the interrupted report.
    dozes: bool,
    /// It takes this write, but falls asleep before it can answer.
    dozes_after: Option<u8>,
    lights: Rc<RefCell<Link>>,
}
struct Device {
    pid: u16,
    state: Rc<RefCell<State>>,
    request: [u8; 90],
}
impl Transport for Device {
    fn paired_receiver(&self) -> Option<(u16, bool)> {
        self.state.borrow().paired.then_some((0x00a4, false))
    }
    fn send(&mut self, b: &[u8; 90]) -> Result<()> {
        self.request = *b;
        {
            let mut s = self.state.borrow_mut();
            let mut failed = false;
            if b[7] >= 128 {
                s.reads.push((b[6], b[7]));
            }
            ensure!(s.deaf != Some((b[6], b[7])), "No response");
            if b[6] == 15
                && let Some((op, remaining)) = &mut s.fail_lighting
                && b[7] == *op
                && *remaining > 0
            {
                *remaining -= 1;
                failed = *remaining == 0;
            }
            if failed {
                s.asleep = s.dozes;
                bail!("Simulated interrupted lighting report");
            }
            ensure!(!s.asleep, "No response");
        }
        let tx = match self.pid {
            0x290 | 0x296 | 0x2d5 => 0x80,
            0xa4 => 0xff,
            0xa7 | WIRED | BASILISK => 0x1f,
            _ => 0,
        };
        match (b[6], b[7]) {
            (0, 0x84) => {
                assert_eq!(b[1], tx);
                assert_eq!(&b[5..10], &[2, 0, 0x84, 0, 0]);
            }
            (5, 0x84 | 0x88) => assert_eq!(b[1], tx),
            (0, 0x86) | (15, _) => {
                let lighting_tx = if self.pid == 0x21e {
                    0x3f
                } else if self.pid == 0x226 && b[5..11] == [12, 15, 2, 0, 0, 8] {
                    // The report that shows its rows has its own ID.
                    0xff
                } else {
                    0x1f | tx
                };
                assert_eq!(b[1], lighting_tx);
                // Row transfers are write-only, unlike quick effects.
                if b[7] != 3 {
                    let s = self.state.borrow();
                    // The simulated zones know nothing about all of them at once.
                    if !(s.wave && b[7] == 2 && b[9] == 0) {
                        s.lights.borrow_mut().io.send(b)?;
                    }
                }
                if b[7] < 128 {
                    assert_eq!(b[8], 0);
                    let mut state = self.state.borrow_mut();
                    state.writes.push(b[6..8 + b[5] as usize].to_vec());
                    ensure!(
                        b[7] != 3 || state.drop_row != Some(b[10]),
                        "Dropped RGB row"
                    );
                    ensure!(!std::mem::take(&mut state.lose_ack), "Lost acknowledgment");
                    if state.dozes_after == Some(b[7]) {
                        state.dozes_after = None;
                        state.asleep = true;
                        bail!("No response");
                    }
                }
            }
            _ => panic!("Unexpected command {:?}", &b[6..8]),
        }
        Ok(())
    }
    fn recv(&mut self) -> Result<[u8; 90]> {
        let mut b = self.request;
        let s = self.state.borrow();
        let zone = match (self.pid, b[7]) {
            (0xa4, _) => 10,
            // Three zones, each asked for by number.
            (WIRED | BASILISK, 0x81) => b[8],
            (WIRED | BASILISK, _) => b[9],
            _ => 5,
        };
        let data = match (b[6], b[7]) {
            (0, 0x84) => s.mode.clone(),
            (5, 0x84) => vec![s.slot],
            (5, 0x88) => {
                let mut header = b[8..8 + usize::from(b[5])].to_vec();
                if header[2] == 0 {
                    header[5] = s.identity;
                }
                header
            }
            (0, 0x86) => vec![s.edition, s.variant, 0],
            (15, 0x80) => s.regions.clone(),
            (15, 3) => b[8..8 + usize::from(b[5])].to_vec(),
            (15, 2) if s.wave && b[9] == 0 => b[8..8 + usize::from(b[5])].to_vec(),
            (15, 0x81) if s.wave => vec![zone, 0, 1, 2, 3, 5, 8],
            (15, 0x82)
                if s.wave
                    && s.writes
                        .iter()
                        .rfind(|w| w[1] == 2 && (w[3] == 0 || w[3] == zone))
                        .is_none_or(|w| w.starts_with(&[15, 2, 0, 0, 4])) =>
            {
                vec![0, zone, 4, 1, 40, 0]
            }
            (15, 0x81) if !s.frames => vec![zone, 0, 1, 3, 5],
            (15, 0x81) => vec![zone, 0, 1, 3, 5, 8],
            (15, 0x82)
                if s.writes
                    .iter()
                    .rev()
                    // The mouse restores its zones one at a time.
                    .find(|w| w[1] == 2 && (!three_zones(self.pid) || w[3] == 0 || w[3] == zone))
                    .is_some_and(|w| w.starts_with(&[15, 2, 0, 0, 8])) =>
            {
                s.custom_echo.clone().unwrap_or_else(|| {
                    if self.pid == 0x022b {
                        vec![0, 5, 8]
                    } else {
                        vec![0, zone, 8, 0, 0, 0]
                    }
                })
            }
            (15, 0x82) if three_zones(self.pid) && !s.writes.iter().any(|v| v[1] == 2) => {
                vec![0, zone, 1, 0, 0, 1, 0, 255, 0]
            }
            // BlackWidow V4 Pro startup reports, through the first edit of
            // each register. Subsequent reads go back to the mock device.
            (15, 0x82) if self.pid == 0x028d && !s.writes.iter().any(|v| v[1] == 2) => {
                vec![0, 5, 3, 0, 0, 1, 255, 0, 0]
            }
            (15, 0x84) if self.pid == 0x028d && !s.writes.iter().any(|v| v[1] == 4) => {
                vec![0, 5, 102]
            }
            _ => return s.lights.borrow_mut().io.recv(),
        };
        b[0] = if s.reject_default_name && b[6..11] == [5, 0x88, 1, 0, 0] {
            3
        } else {
            2
        };
        b[5] = data.len() as u8;
        b[8..8 + data.len()].copy_from_slice(&data);
        b[88] = b[2..88].iter().fold(0, |a, v| a ^ v);
        Ok(b)
    }
}
pub(super) fn device(pid: u16, mode: &[u8]) -> (Link, Rc<RefCell<State>>) {
    let state = Rc::new(RefCell::new(State {
        mode: mode.to_vec(),
        edition: 1,
        variant: 0,
        regions: vec![if pid == 0xa4 { 10 } else { 5 }, 1, 3, 22, 6],
        frames: true,
        custom_echo: None,
        paired: false,
        drop_row: None,
        slot: 1,
        identity: 7,
        reject_default_name: false,
        lose_ack: false,
        fail_lighting: None,
        writes: Vec::new(),
        reads: Vec::new(),
        deaf: None,
        wave: false,
        asleep: false,
        dozes: false,
        dozes_after: None,
        lights: Rc::new(RefCell::new(fake(pid))),
    }));
    (reopen(pid, &state), state)
}
/// Another handle for the same device.
fn reopen(pid: u16, state: &Rc<RefCell<State>>) -> Link {
    let io = Box::new(Device {
        pid,
        state: state.clone(),
        request: [0; 90],
    });
    Link { pid, io }
}

fn deathstalker(mode: &[u8]) -> Result<(Player, Rc<RefCell<State>>)> {
    let (mut l, state) = device(0x295, mode);
    let routes = radio::Routes::new();
    let (panel, _, _) = Panel::capture(&mut l, &routes)?;
    assert_eq!(panel.lighting_map(), Some((1, true)));
    let group = Group {
        pid: 0,
        slot: 0,
        token: 1,
        targets: Default::default(),
        panels: Default::default(),
        replacing: Default::default(),
        start: Instant::now(),
    };
    let player = Player::prepare(
        l,
        &routes,
        &panel,
        &group,
        Program::Preset(Light::default()),
        None,
    )?;
    assert!(state.borrow().writes.is_empty());
    Ok((player, state))
}

#[test]
fn deathstalker_studio_keeps_the_parameter_and_restores_only_live_lighting() -> Result<()> {
    for mode in [&[0, 1][..], &[0], &[3]] {
        let (mut player, state) = deathstalker(mode)?;
        state.borrow_mut().lose_ack = true;
        player.frame()?;
        player.restore()?;
        assert_eq!(
            state.borrow().writes,
            [
                vec![15, 2, 0, 5, 3, 0, 0, 0],
                vec![15, 4, 0, 5, 84],
                vec![15, 2, 0, 5, 1, 0, 0, 1, 0, 255, 0],
                vec![15, 4, 0, 5, 127],
            ]
        );
    }
    Ok(())
}

#[test]
fn chroma_studio_probe_rejects_a_replaced_profile_without_writes() -> Result<()> {
    let (player, state) = deathstalker(&[0])?;
    let pid = player.link.pid;
    let mut bank = Bank::default();
    bank.0.insert(Output::Product(pid), player);
    let routes = radio::Routes::new();
    assert_eq!(bank.probe(pid, &routes)?.lighting_map(), Some((1, true)));
    state.borrow_mut().identity += 1;
    assert!(bank.probe(pid, &routes).is_err());
    assert!(state.borrow().writes.is_empty());
    Ok(())
}

#[test]
fn studio_preflight_rejects_a_reused_slot_between_discovery_and_play() -> Result<()> {
    let (mut link, state) = device(0x0298, &[3]);
    state.borrow_mut().regions = vec![5, 0x19, 3, 6, 22];
    let routes = radio::Routes::new();
    let panel = Panel::capture(&mut link, &routes)?.0;
    assert_eq!(panel.slot().unwrap().id, 1);
    assert_eq!(panel.lighting_map(), Some((1, true)));
    state.borrow_mut().identity += 1;
    let group = Group {
        pid: 0,
        slot: 0,
        token: 1,
        targets: Default::default(),
        panels: Default::default(),
        replacing: Default::default(),
        start: Instant::now(),
    };
    let program = Program::Layers(Default::default());
    assert!(Player::prepare(link, &routes, &panel, &group, program, None).is_err());
    assert!(state.borrow().writes.is_empty());
    Ok(())
}

#[test]
fn changing_only_the_parameter_blocks_further_frames_and_restore() -> Result<()> {
    let (mut player, state) = deathstalker(&[0, 1])?;
    player.frame()?;
    assert_eq!(state.borrow().writes.len(), 2);
    state.borrow_mut().mode = vec![0, 0];
    assert!(player.frame().is_err());
    assert!(player.restore().is_err());
    assert_eq!(state.borrow().writes.len(), 2);
    Ok(())
}

#[test]
fn deathstalker_reactive_uses_the_advertised_preset_and_restores_both_values() -> Result<()> {
    use crate::studio::{Layer, Timeline};
    let (mut l, state) = device(0x295, &[0, 1]);
    let routes = radio::Routes::new();
    let (panel, _, _) = Panel::capture(&mut l, &routes)?;
    let group = Group {
        pid: 0,
        slot: 0,
        token: 2,
        targets: Default::default(),
        panels: Default::default(),
        replacing: Default::default(),
        start: Instant::now(),
    };
    let program = Program::Layers(Timeline {
        layers: vec![Layer::new(Kind::Reactive, 4000)],
        level: 10,
        ..Default::default()
    });
    let p = Player::prepare(l, &routes, &panel, &group, program, None)?;
    assert!(p.stream.is_none());
    let mut bank = Bank::default();
    bank.0.insert(Output::Product(0x295), p);
    assert!(!bank.animated());
    assert_eq!(bank.sample_keys(), None);
    assert!(state.borrow().writes.is_empty());
    bank.tick()?;
    bank.tick()?;
    bank.stop(Some(group.token), None, None)?;
    assert_eq!(
        state.borrow().writes,
        [
            vec![15, 2, 0, 5, 5, 0, 2, 1, 0, 255, 0],
            vec![15, 4, 0, 5, 26],
            vec![15, 2, 0, 5, 1, 0, 0, 1, 0, 255, 0],
            vec![15, 4, 0, 5, 127],
        ]
    );
    Ok(())
}

#[test]
fn lighting_checks_the_whole_mode_without_authorizing_mode_changes() -> Result<()> {
    for pid in [0x295, 0x290, 0x292, 0x296, 0x298, 0x2b4, 0x2eb, 0xa7] {
        let (mut l, state) = device(pid, &[3, 7]);
        let key = Profile::current(&mut l)?;
        key.check(&mut l, false)?;
        assert!(onboard::active_key(&mut l, 1).is_err());
        assert!(onboard::inspect(&mut l).is_err());
        for mode in [[3, 0], [3, 8], [0, 7]] {
            state.borrow_mut().mode = mode.to_vec();
            assert!(key.check(&mut l, false).is_err());
            assert!(key.check(&mut l, true).is_err());
        }
        assert!(state.borrow().writes.is_empty());
    }
    Ok(())
}

#[test]
fn blackwidow_short_mode_is_checked_for_every_lighting_session() -> Result<()> {
    for mode in [0, 3] {
        let (mut l, state) = device(0x028d, &[mode]);
        let key = Profile::current(&mut l)?;
        key.check(&mut l, true)?;
        for invalid in [
            vec![],
            vec![1],
            vec![2],
            vec![5],
            vec![255],
            vec![mode, 0, 0],
        ] {
            state.borrow_mut().mode = invalid;
            assert!(Profile::current(&mut l).is_err());
            assert!(key.check(&mut l, false).is_err());
        }
        for changed in [vec![3 - mode], vec![mode, 0], vec![mode, 7]] {
            state.borrow_mut().mode = changed;
            assert!(key.check(&mut l, true).is_err());
            assert!(key.check(&mut l, false).is_err());
        }
        assert!(onboard::driver_mode(&mut l, 0).is_err());
        assert!(state.borrow().writes.is_empty());
    }
    Ok(())
}

#[test]
fn single_byte_keyboard_modes_allow_lighting_and_stay_bound_to_the_full_reply() -> Result<()> {
    for pid in [0x026b, 0x026c, 0x0228, 0x0295] {
        let (mut link, state) = device(pid, &[3]);
        let (_, panel, _) = Panel::capture(&mut link, &Default::default())?;
        panel.check(&mut link, true)?;
        assert!(onboard::driver_mode(&mut link, 0).is_err());
        state.borrow_mut().mode = vec![3, 0];
        assert!(panel.check(&mut link, true).is_err());
        state.borrow_mut().mode = vec![2];
        assert!(Profile::current(&mut link).is_err());
        assert!(state.borrow().writes.is_empty());
    }
    let (mut link, _) = device(0xa7, &[0]);
    assert!(Profile::current(&mut link).is_err());
    Ok(())
}

#[test]
fn keyboard_row_first_reports_match_only_the_connected_frame_layout() -> Result<()> {
    for (pid, size) in [
        (0x26c, [6, 22]),
        (0x228, [6, 22]),
        (0x26b, [6, 17]),
        (0x2b0, [5, 15]),
    ] {
        let (mut link, state) = device(pid, &[3]);
        state.borrow_mut().regions[3..].copy_from_slice(&size);
        let (panel, _, _) = Panel::capture(&mut link, &Default::default())?;
        assert_eq!(panel.lighting_map(), Some((1, true)), "{pid:04X}");
        state.borrow_mut().regions[4] -= 1;
        let (other, _, _) = Panel::capture(&mut link, &Default::default())?;
        assert_eq!(other.lighting_map(), Some((1, false)));
        assert_eq!(
            other.frame_check(),
            Err(FrameIssue::Dimensions([size[0], size[1] - 1]))
        );
        state.borrow_mut().regions[4] += 1;
        state.borrow_mut().frames = false;
        let (zones, _, _) = Panel::capture(&mut link, &Default::default())?;
        assert_eq!(zones.lighting_map(), Some((1, false)));
        assert_eq!(zones.frame_check(), Err(FrameIssue::NoCustomFrame));
        assert!(state.borrow().writes.is_empty());
    }
    Ok(())
}

#[test]
fn regional_keyboards_reuse_only_matching_led_and_input_maps() -> Result<()> {
    use crate::studio::layout;
    // Additional per-edition LED tables in DeviceManifest_{599,614,647}_0.
    // Compare the complete LED and input maps, not just the dimensions.
    for (pid, size, canonical, editions) in [
        (0x257, [5, 15], 3, &[15][..]),
        (0x266, [8, 23], 15, &[13, 14, 17, 18]),
        (0x287, [8, 24], 1, &[5]),
        (0x287, [8, 24], 7, &[16, 17]),
    ] {
        let (mut link, state) = device(pid, &[0, 0]);
        state.borrow_mut().regions[3..].copy_from_slice(&size);
        for &edition in editions {
            state.borrow_mut().edition = edition;
            let (panel, _, _) = Panel::capture(&mut link, &Default::default())?;
            assert_eq!(panel.lighting_map(), Some((edition, true)));
            assert!(layout::same_frame_map(pid, edition, canonical));
        }
        assert!(state.borrow().writes.is_empty());
    }
    // The source for 0266.2 refers to visual rows outside its own grid.
    assert!(layout::find(0x266, 2).is_none());
    Ok(())
}

fn keyboard_map(pid: u16, id: u8, variant: u8) -> Result<Option<(u8, bool)>> {
    let (mut link, state) = device(pid, &[0, 0]);
    let map = crate::studio::layout::find(PRODUCTS[&pid].model, id).unwrap();
    state.borrow_mut().regions[3..].copy_from_slice(&[map.rows, map.cols]);
    state.borrow_mut().edition = id;
    state.borrow_mut().variant = variant;
    let panel = Panel::capture(&mut link, &Default::default())?.0;
    assert!(panel.supports(&Program::Preset(Light::default())));
    assert!(state.borrow().writes.is_empty());
    Ok(panel.lighting_map())
}

#[test]
fn edition_specific_layouts_require_the_exact_product_and_variant() -> Result<()> {
    for (pid, variant, same, ids) in [
        (0x257, 129, 3, &[18][..]),
        (0x293, 128, 3, &[16, 17, 18]),
        (0x296, 128, 1, &[5]),
        (0x296, 130, 1, &[5]),
        (0x298, 128, 1, &[5]),
        (0x2b1, 128, 1, &[2]),
        (0x2b1, 128, 4, &[10, 16, 18]),
    ] {
        for &id in ids {
            assert!(crate::studio::layout::same_frame_map(
                PRODUCTS[&pid].model,
                id,
                same
            ));
            assert_eq!(keyboard_map(pid, id, variant)?, Some((id, true)));
            for other in [0, 255] {
                assert_eq!(keyboard_map(pid, id, other)?, None);
            }
        }
    }
    assert_eq!(keyboard_map(0x298, 5, 130)?, None);
    assert_eq!(keyboard_map(0x257, 18, 128)?, None);
    Ok(())
}

#[test]
fn conflicting_led_or_input_maps_retain_only_quick_effects() -> Result<()> {
    for (pid, id, variant) in [
        (0x228, 2, 128),
        (0x228, 4, 129),
        (0x24e, 1, 128),
        (0x24e, 5, 134),
        (0x24e, 12, 129),
        (0x26c, 8, 128),
        (0x26c, 8, 129),
        (0x295, 16, 128),
        (0x2b0, 7, 128),
    ] {
        assert_eq!(keyboard_map(pid, id, 0)?, Some((id, true)));
        assert_eq!(keyboard_map(pid, id, variant)?, None);
        assert_eq!(keyboard_map(pid, id, 255)?, None);
    }
    for (pid, id, variant) in [
        (0x228, 1, 129),
        (0x228, 4, 128),
        (0x24e, 1, 134),
        (0x24e, 12, 134),
        (0x26c, 1, 129),
        (0x28d, 8, 128),
    ] {
        assert_eq!(keyboard_map(pid, id, variant)?, Some((id, true)));
    }
    // A matching layout number cannot carry a stream onto a different
    // product edition with fewer physical LEDs.
    let (mut player, state) = keyboard_player(0x24e, 6, 22, 0x62)?;
    state.borrow_mut().variant = 128;
    assert!(player.frame().is_err());
    assert!(state.borrow().writes.is_empty());
    Ok(())
}

#[test]
fn incomplete_or_foreign_keyboard_regions_cannot_authorize_frames() -> Result<()> {
    let (mut link, state) = device(0x26c, &[3]);
    for (regions, issue) in [
        (vec![5, 1, 3, 6, 0], FrameIssue::Dimensions([6, 0])),
        (vec![5, 1, 3, 0, 0], FrameIssue::Dimensions([0, 0])),
        (vec![5, 1, 1, 6, 22], FrameIssue::NotRgb),
        (
            vec![5, 1, 3, 6, 22, 0x72, 1, 3, 1, 1],
            FrameIssue::OtherRegions,
        ),
    ] {
        state.borrow_mut().regions = regions;
        let (panel, _, _) = Panel::capture(&mut link, &Default::default())?;
        assert_eq!(panel.frame_check(), Err(issue));
    }
    state.borrow_mut().edition = 99;
    let (panel, _, _) = Panel::capture(&mut link, &Default::default())?;
    assert_eq!(panel.frame_check(), Err(FrameIssue::UnknownLayout));
    assert!(state.borrow().writes.is_empty());
    Ok(())
}

#[test]
fn wired_tkl_and_tartarus_grid_reports_are_scoped_to_one_verified_backlight() {
    // The TKL capture advertises 22 columns over USB. Its receiver
    // must still report the actual 17-column layout.
    for (pid, tx, size, expected) in [
        (0x0298, 0x1f, [6, 22], true),
        (0x0298, 0x1f, [6, 17], true),
        (0x0298, 0x1f, [17, 6], true),
        (0x0298, 0x1f, [6, 21], false),
        (0x0298, 0x1f, [22, 6], false),
        (0x0296, 0x9f, [6, 22], false),
        (0x0296, 0x9f, [6, 17], true),
        (0x022b, 0x1f, [4, 6], true),
        (0x022b, 0x1f, [6, 4], true),
        (0x022b, 0x1f, [4, 0], false),
        (0x022b, 0x1f, [5, 6], false),
        (0x022b, 0x9f, [4, 6], false),
    ] {
        let (mut link, state) = device(pid, &[3]);
        let region = |id| Region::new(tx, id, 0x12b);
        let mut zones = BTreeMap::from([(5, region(5))]);
        state.borrow_mut().regions = vec![5, 0x19, 3, size[0], size[1]];
        let valid = |l: &mut Link, z: &BTreeMap<_, _>| matrix::probe(l, z).unwrap().frames.is_ok();
        assert_eq!(valid(&mut link, &zones), expected, "{pid:04X} {size:?}");
        if expected && pid != 0x0296 {
            state.borrow_mut().paired = true;
            assert!(!valid(&mut link, &zones));
            state.borrow_mut().paired = false;
            state.borrow_mut().regions[2] = 1;
            assert!(!valid(&mut link, &zones));
            state.borrow_mut().regions[2] = 3;
            state.borrow_mut().regions.extend([4, 1, 3, 1, 1]);
            zones.insert(4, region(4));
            assert!(!valid(&mut link, &zones));
            zones.remove(&5);
            state.borrow_mut().regions = vec![4, 0x19, 3, size[0], size[1]];
            assert!(!valid(&mut link, &zones));
        }
        assert!(state.borrow().writes.is_empty());
    }
}

#[test]
fn blackwidow_v4_tkl_accepts_its_wider_grid_by_cable_and_receiver() {
    for (pid, tx) in [(0x02d7, 0x1f), (0x02d5, 0x9f)] {
        for (size, expected) in [
            ([6, 22], true),
            ([6, 18], true),
            ([18, 6], true),
            ([22, 6], false),
            ([6, 21], false),
            ([7, 22], false),
        ] {
            let (mut link, state) = device(pid, &[3]);
            let zones = BTreeMap::from([(5, Region::new(tx, 5, 0x12b))]);
            state.borrow_mut().regions = vec![5, 1, 3, size[0], size[1]];
            assert_eq!(
                matrix::probe(&mut link, &zones).unwrap().frames.is_ok(),
                expected,
                "{pid:04X} {size:?}"
            );
            // A shared mouse dock has not been tested with the wider grid.
            state.borrow_mut().paired = true;
            assert_eq!(
                matrix::probe(&mut link, &zones).unwrap().frames.is_ok(),
                expected && size != [6, 22]
            );
            assert!(state.borrow().writes.is_empty());
        }
    }
}

#[test]
fn applying_the_same_quick_effect_sends_the_full_picture_once() -> Result<()> {
    let routes = radio::Routes::new();
    for (pid, size, address, rows) in [
        (0x02d5, [6, 22], 0x62, 6),
        (0x02d7, [6, 22], 0x62, 6),
        (0x0226, [12, 23], 0x62, 9),
        (0x00ab, [0; 2], 0, 1),
    ] {
        let (mut player, state) = keyboard_player(pid, size[0], size[1], address)?;
        let mut link = Link {
            pid,
            io: Box::new(Device {
                pid,
                state: state.clone(),
                request: [0; 90],
            }),
        };
        let panel = Panel::capture(&mut link, &routes)?.0;
        let Program::Layers(t) = &mut player.program else {
            unreachable!()
        };
        t.layers[0].quick = Some(Default::default());
        let unit = Unit::new(pid, b"quick", 1);
        player.arrival = Some(unit);
        player.frame()?;

        let target = Output::Product(PRODUCTS[&pid].model);
        let program = player.program.clone();
        let group = Group {
            pid: 0,
            slot: 0,
            token: 2,
            targets: Default::default(),
            panels: Default::default(),
            replacing: [(target, 1)].into(),
            start: Instant::now(),
        };
        let before = state.borrow().writes.len();
        Scope::Device(unit)
            .run(|| player.retune_frame_quick(target, &panel, &group, program, &routes))?;
        assert_eq!(state.borrow().writes.len(), before, "{pid:04X}");
        player.frame()?;
        let ops: Vec<_> = state.borrow().writes[before..]
            .iter()
            .map(|w| w[1])
            .collect();
        let mut expected = vec![3; rows];
        expected.push(2);
        assert_eq!(ops, expected, "{pid:04X}");

        // The regular check afterwards sends nothing.
        let sent = state.borrow().writes.len();
        player.verified = Instant::now() - Duration::from_secs(11);
        player.frame()?;
        assert_eq!(state.borrow().writes.len(), sent, "{pid:04X}");
    }
    Ok(())
}

#[test]
fn an_interrupted_picture_is_sent_again_in_full() -> Result<()> {
    let (mut player, state) = keyboard_player(0x02d7, 6, 22, 0x62)?;
    player.frame()?;
    let first = player.program.clone();
    let Program::Layers(t) = &mut player.program else {
        unreachable!()
    };
    t.layers[0].stops.insert(0, [1, 2, 3]);
    // Its row arrives, but the command that shows it does not.
    state.borrow_mut().fail_lighting = Some((2, 1));
    player.frame()?;
    // The device still holds that row when the old picture comes back.
    player.program = first;
    let before = state.borrow().writes.len();
    player.frame()?;
    let ops: Vec<_> = state.borrow().writes[before..]
        .iter()
        .map(|w| w[1])
        .collect();
    assert_eq!(ops, [3, 3, 3, 3, 3, 3, 2]);
    Ok(())
}

#[test]
fn huntsman_elite_accepts_its_taller_grid() {
    for (size, expected) in [
        ([12, 23], true),
        ([9, 23], true),
        ([23, 9], true),
        ([23, 12], false),
        ([12, 22], false),
        ([11, 23], false),
    ] {
        let (mut link, state) = device(0x0226, &[3]);
        let zones = BTreeMap::from([(5, Region::new(0x1f, 5, 0x12b))]);
        state.borrow_mut().regions = vec![5, 0, 3, size[0], size[1]];
        assert_eq!(
            matrix::probe(&mut link, &zones).unwrap().frames.is_ok(),
            expected,
            "{size:?}"
        );
        assert!(state.borrow().writes.is_empty());
    }
}

#[test]
fn direct_keyboard_lighting_requires_a_matching_single_backlight() -> Result<()> {
    let usb = if cfg!(windows) { 2 } else { 1 };
    for (pid, rows, cols, interface, editions) in [
        (0x21e, 6, 22, usb, 17),
        (0x25d, 6, 22, 2, 16),
        (0x25e, 6, 22, usb, 15),
        (0x2e3, 5, 16, 2, 0),
        (0x2ea, 6, 18, 3, 9),
    ] {
        assert_eq!(PRODUCTS[&pid].interface, Some(interface));
        assert_eq!(crate::studio::layout::variants(pid).count(), editions);
        assert_eq!(
            crate::catalog::quick_lighting::StaticColor::capacity(pid),
            None
        );
        let (mut link, state) = device(pid, &[0, 0]);
        let tx = crate::catalog::keyboard_backlight(pid).unwrap().0;
        assert!(regions(&mut link, 0x9f).is_err());
        state.borrow_mut().paired = true;
        assert!(regions(&mut link, tx).is_err());
        state.borrow_mut().paired = false;
        for bad in [
            vec![5, 1, 3, rows, 0],
            vec![5, 1, 3, rows, cols + 1],
            vec![5, 1, 1, rows, cols],
            vec![4, 1, 3, rows, cols],
            vec![5, 1, 3, rows, cols, 4, 1, 3, 1, 1],
        ] {
            state.borrow_mut().regions = bad;
            assert!(Panel::capture(&mut link, &Default::default()).is_err());
        }
        state.borrow_mut().regions = vec![5, 1, 3, cols, rows];
        if pid == 0x2e3 {
            // The Reclusa X Mini reports a backlight but its nested LED
            // tables identify 02E4. Keep whole-zone effects only.
            let panel = Panel::capture(&mut link, &Default::default())?.0;
            assert!(panel.supports(&Program::Preset(Light::default())));
            assert_eq!(panel.lighting_map(), None);
            assert_eq!(panel.ambient_lights(), Some(0));
            let mut wrong = panel.clone();
            wrong.receiver = Some(0x00a4);
            assert_eq!(wrong.ambient_lights(), None);
            let mut wrong = panel.clone();
            wrong.zones.get_mut(&5).unwrap().tx = 0x9f;
            assert_eq!(wrong.ambient_lights(), None);
            let mut wrong = panel.clone();
            wrong.zones.get_mut(&5).unwrap().mask &= !2;
            assert_eq!(wrong.ambient_lights(), None);
            assert!(state.borrow().writes.is_empty());
            continue;
        }
        for (edition, map) in crate::studio::layout::variants(pid) {
            assert_eq!([map.rows, map.cols], [rows, cols]);
            state.borrow_mut().edition = edition;
            let panel = Panel::capture(&mut link, &Default::default())?.0;
            assert_eq!(panel.lighting_map(), Some((edition, true)));
        }
        if matches!(pid, 0x21e | 0x25d) {
            // The Japanese diagrams assign one wire address to two cells.
            state.borrow_mut().edition = 12;
            let panel = Panel::capture(&mut link, &Default::default())?.0;
            assert_eq!(panel.frame_check(), Err(FrameIssue::UnknownLayout));
            state.borrow_mut().edition = 1;
        }
        state.borrow_mut().frames = false;
        let panel = Panel::capture(&mut link, &Default::default())?.0;
        assert_eq!(panel.frame_check(), Err(FrameIssue::NoCustomFrame));
        assert!(state.borrow().writes.is_empty());
    }
    Ok(())
}

pub(super) fn keyboard_player(
    pid: u16,
    nrows: u8,
    cols: u8,
    address: u16,
) -> Result<(Player, Rc<RefCell<State>>)> {
    use crate::studio::{Layer, Timeline, layout};
    let (mut link, state) = device(
        pid,
        if matches!(pid, 0x2ea | 0xab) {
            &[0, 0]
        } else {
            &[3]
        },
    );
    state.borrow_mut().regions = match pid {
        0x0298 => vec![5, 0x19, 3, 6, 22],
        0x022b => vec![5, 0x19, 3, 4, 6],
        // A Basilisk V3 Pro reports three zones without a grid.
        0x00ab => vec![1, 0, 3, 0, 0, 4, 0, 3, 0, 0, 10, 0, 3, 0, 0],
        _ => vec![5, 1, 3, nrows, cols],
    };
    let routes = radio::Routes::new();
    let panel = Panel::capture(&mut link, &routes)?.0;
    let id = u8::from(!matches!(pid, 0x022b | 0x00ab));
    assert_eq!(panel.lighting_map(), Some((id, true)));
    let model = PRODUCTS[&pid].model;
    let key = layout::find(model, id)
        .unwrap()
        .visible()
        .find(|c| {
            if pid == 0x00ab {
                c.leds == [address]
            } else {
                c.key == Some(4)
            }
        })
        .unwrap();
    assert_eq!(key.leds, [address]);
    let mut layer = Layer::new(Kind::Static, 4000);
    layer.target = Some(Output::Product(model));
    layer.pixels = Some(layout::Selection {
        layout: id,
        cells: [key.id].into(),
    });
    layer.stops.insert(0, [12, 34, 56]);
    let program = Program::Layers(Timeline {
        layers: vec![layer],
        ..Default::default()
    });
    let group = Group {
        pid: 0,
        slot: 0,
        token: 1,
        targets: Default::default(),
        panels: Default::default(),
        replacing: Default::default(),
        start: Instant::now(),
    };
    Ok((
        Player::prepare(link, &routes, &panel, &group, program, None)?,
        state,
    ))
}

#[test]
fn staged_keyboard_frames_discard_partial_rows_and_restage_changes() -> Result<()> {
    for pid in [0x21e, 0x25d, 0x25e] {
        let (mut player, state) = keyboard_player(pid, 6, 22, 0x62)?;
        state.borrow_mut().drop_row = Some(2);
        assert!(player.frame().is_err());
        let writes = &state.borrow().writes;
        assert_eq!(writes.len(), 3);
        assert!(writes.iter().all(|w| w[1] == 3));

        let (mut player, state) = keyboard_player(pid, 6, 22, 0x62)?;
        player.frame()?;
        let first = state.borrow().writes.len();
        let Program::Layers(t) = &mut player.program else {
            unreachable!()
        };
        t.layers[0].stops.insert(0, [1, 2, 3]);
        player.frame()?;
        let writes = &state.borrow().writes[first..];
        assert_eq!(writes.len(), 7);
        assert!(writes[..6].iter().all(|w| w[1] == 3));
        assert_eq!(&writes[3][13..16], &[1, 2, 3]);
        assert_eq!(writes[6], [15, 2, 0, 0, 8, 0, 0, 0]);
    }
    Ok(())
}

#[test]
fn keyboards_play_the_selected_us_key_at_the_verified_wire_address() -> Result<()> {
    for (pid, nrows, cols, address) in [
        (0x0298, 6, 17, 0x61),
        (0x022b, 4, 6, 0x41),
        (0x26c, 6, 22, 0x61),
        (0x228, 6, 22, 0x62),
        (0x21e, 6, 22, 0x62),
        (0x25d, 6, 22, 0x62),
        (0x25e, 6, 22, 0x62),
        (0x2ea, 6, 18, 0x62),
    ] {
        let (mut player, state) = keyboard_player(pid, nrows, cols, address)?;
        state.borrow_mut().frames = false;
        assert!(player.frame().is_err());
        assert!(state.borrow().writes.is_empty());
        state.borrow_mut().frames = true;
        player.frame()?;
        player.restore()?;
        let writes = &state.borrow().writes;
        let activation = if matches!(pid, 0x21e | 0x25d | 0x25e) {
            usize::from(nrows)
        } else {
            0
        };
        assert_eq!(writes[activation], [15, 2, 0, 0, 8, 0, 0, 0]);
        let rows: Vec<_> = writes.iter().filter(|w| w[1] == 3).collect();
        assert_eq!(rows.len(), usize::from(nrows));
        for (row, packet) in rows.into_iter().enumerate() {
            assert_eq!(&packet[..7], &[15, 3, 0, 0, row as u8, 0, cols - 1]);
            assert_eq!(packet.len(), 7 + usize::from(cols) * 3);
            for (col, rgb) in packet[7..].chunks_exact(3).enumerate() {
                let selected = address == (32 * row + col) as u16;
                assert_eq!(rgb, if selected { [12, 34, 56] } else { [0; 3] });
            }
        }
        assert_eq!(
            writes[writes.len() - 2],
            [15, 2, 0, 5, 1, 0, 0, 1, 0, 255, 0]
        );
        assert_eq!(writes.last().unwrap(), &[15, 4, 0, 5, 127]);
    }
    Ok(())
}

#[test]
fn tkl_and_tartarus_confirm_custom_before_rows_and_restore_after_a_dropped_row() -> Result<()> {
    for (pid, rows, cols, key) in [(0x0298, 6, 17, 0x61), (0x022b, 4, 6, 0x41)] {
        let (mut player, state) = keyboard_player(pid, rows, cols, key)?;
        state.borrow_mut().custom_echo = Some(vec![0, 5, 8, 1, 0, 0]);
        assert!(player.frame().is_err());
        // Without a readable effect, nobody knows whose lighting this is.
        assert!(player.restore().is_err());
        assert_eq!(state.borrow().writes, [vec![15, 2, 0, 0, 8, 0, 0, 0]]);

        let (mut player, state) = keyboard_player(pid, rows, cols, key)?;
        state.borrow_mut().lose_ack = true;
        state.borrow_mut().drop_row = Some(1);
        assert!(player.frame().is_err());
        player.restore()?;
        let writes = &state.borrow().writes;
        let sent: Vec<_> = writes.iter().filter(|w| w[1] == 3).map(|w| w[4]).collect();
        assert_eq!(sent, [0, 1]);
        assert_eq!(
            writes[writes.len() - 2],
            [15, 2, 0, 5, 1, 0, 0, 1, 0, 255, 0]
        );
        assert_eq!(writes.last().unwrap(), &[15, 4, 0, 5, 127]);
    }
    Ok(())
}

#[test]
fn tartarus_can_reinspect_its_own_short_custom_echo_but_never_adopt_another_stream() -> Result<()> {
    let (mut player, state) = keyboard_player(0x022b, 4, 6, 0x41)?;
    player.frame()?;
    let original = state.borrow().writes.clone();
    let mut bank = Bank::default();
    let output = Output::Product(0x022b);
    let routes = radio::Routes::new();
    assert!(Panel::capture(&mut player.link, &routes).is_err());
    bank.0.insert(output, player);
    let panel = bank.probe(0x022b, &routes)?;
    assert_eq!(panel.lighting_map(), Some((0, true)));
    assert_eq!(panel.slot(), None);
    assert_eq!(state.borrow().writes, original);
    bank.stop(None, Some(output), None)?;
    Ok(())
}

#[test]
fn live_key_frames_yield_on_disconnect_opt_out_or_another_controller() -> Result<()> {
    for (pid, rows, cols, key) in [(0x0298, 6, 17, 0x61), (0x022b, 4, 6, 0x41)] {
        for reason in ["disconnect", "opt-out", "controller"] {
            let (mut player, state) = keyboard_player(pid, rows, cols, key)?;
            player.frame()?;
            player.verified -= Duration::from_secs(11);
            let original = state.borrow().writes.clone();
            let mut bank = Bank::default();
            bank.0.insert(Output::Product(pid), player);
            match reason {
                "disconnect" => bank.retain(&[]),
                "opt-out" => bank.relinquish(),
                _ => {
                    state.borrow_mut().custom_echo = Some(vec![0, 5, 1, 0, 0, 1, 10, 11, 12]);
                    assert!(bank.tick().is_err());
                }
            }
            assert!(bank.tokens().next().is_none());
            bank.stop(None, None, None)?;
            assert_eq!(state.borrow().writes, original, "{pid:04X} {reason}");
        }
    }
    Ok(())
}

const AREA: crate::studio::quick::Area = crate::studio::quick::Area([0, 0, 100, 100]);

fn ambient_keyboard() -> Result<(Player, Rc<RefCell<State>>)> {
    ambient_backlight(0x26c, [6, 22])
}

fn ambient_backlight(pid: u16, [rows, cols]: [u8; 2]) -> Result<(Player, Rc<RefCell<State>>)> {
    use crate::studio::ambient::Rate;
    let target = Output::Product(pid);
    let (mut link, state) = device(pid, &[3]);
    state.borrow_mut().regions = vec![5, 1, 3, rows, cols];
    let routes = radio::Routes::new();
    let panel = Panel::capture(&mut link, &routes)?.0;
    let programs = ambient_plan(
        &[(target, (panel.clone(), [0, 0]))].into(),
        AREA,
        Rate::TEN,
        true,
    )?;
    let group = Group {
        pid: 0,
        slot: 0,
        token: 77,
        targets: programs,
        panels: [(pid, panel.clone())].into(),
        replacing: Default::default(),
        start: Instant::now(),
    };
    let player = Player::prepare(
        link,
        &routes,
        &panel,
        &group,
        group.targets[&target].clone(),
        None,
    )?;
    Ok((player, state))
}

#[test]
fn quick_room_presets_map_to_live_frames_and_restore_the_previous_effect() -> Result<()> {
    for (pid, rows, cols) in [(0x28d, 9, 24), (0x26c, 6, 22)] {
        for effect in [4, 6, 8, 9] {
            let (mut link, state) = device(pid, &[3]);
            state.borrow_mut().regions = vec![5, 1, 3, rows, cols];
            let routes = radio::Routes::new();
            let (panel, _, saved) = Panel::capture(&mut link, &routes)?;
            assert!(panel.frame_check().is_ok());
            let program = Program::Preset(Light {
                effect,
                level: 34,
                ..Default::default()
            });
            assert!(panel.supports(&program), "{pid:04X} {effect}");
            if effect == 6 {
                let dual = Light {
                    effect,
                    rgb: [1, 240, 85],
                    alt: [55, 112, 35],
                    ..Default::default()
                };
                let preset = Program::Preset(dual);
                let live = panel.resolve(&preset).unwrap();
                let Program::Layers(t) = live.as_ref() else {
                    panic!("Expected two pulses")
                };
                let layer = &t.layers[0];
                for (phase, expected) in [
                    (0.0, [0; 3]),
                    (0.25, dual.rgb),
                    (0.5, [0; 3]),
                    (0.75, dual.alt),
                ] {
                    assert_eq!(layer.sample(phase, 0, None, 0.)?, expected);
                }
            }
            let can_play = |effect| {
                panel.supports(&Program::Preset(Light {
                    effect,
                    ..Default::default()
                }))
            };
            assert!([0, 1, 3].into_iter().all(can_play));
            assert!(can_play(5));
            assert!(!can_play(7));
            assert_eq!(can_play(10), crate::meter::AVAILABLE);
            assert!(!can_play(11));
            let target = Output::Product(pid);
            let group = Group {
                pid: 0,
                slot: 0,
                token: 88,
                targets: [(target, program.clone())].into(),
                panels: [(pid, panel.clone())].into(),
                replacing: Default::default(),
                start: Instant::now(),
            };
            let mut player = Player::prepare(link, &routes, &panel, &group, program, None)?;
            assert!(
                matches!(&player.program, Program::Layers(t) if t.level == 34 && !t.reactive())
            );
            player.start -= Duration::from_millis(360);
            player.frame()?;
            let frames = || {
                state
                    .borrow()
                    .writes
                    .iter()
                    .filter(|w| w[1] == 3)
                    .cloned()
                    .collect::<Vec<_>>()
            };
            let first = frames();
            assert_eq!(first.len(), if pid == 0x28d { 8 } else { 6 });
            player.start -= Duration::from_millis(730);
            player.frame()?;
            let all = frames();
            assert!(all.len() > first.len(), "{pid:04X} {effect}");
            assert!(
                all.iter()
                    .all(|row| row[4] < first.len() as u8 && row[6] < cols)
            );
            player.restore()?;
            let last = state.borrow();
            let restored = last.writes.iter().rev().find(|row| row[1] == 2).unwrap();
            assert_eq!(restored[2..4], [0, 5]);
            let color = super::super::presets::decode(&restored[2..], panel.zones[&5].mask, 0, 5)?;
            assert_eq!(color, saved[&5].color);
            if let Some(level) = last.writes.iter().rev().find(|row| row[1] == 4) {
                assert_eq!(Value::Brightness(level[4]), saved[&5].level);
            }
        }
    }
    Ok(())
}

#[test]
fn blackwidow_pro_ambient_uses_only_mapped_rows_of_the_reported_region() -> Result<()> {
    use crate::studio::ambient::{Grid, TILES};
    let (mut player, state) = ambient_backlight(0x28d, [9, 24])?;
    let grid = Grid([[9, 24, 48]; TILES]);
    player.frame_in(&mut ambient::Batch::synthetic(player.token, AREA, grid))?;
    player.restore()?;
    let writes = &state.borrow().writes;
    let rows: Vec<_> = writes.iter().filter(|w| w[1] == 3).collect();
    assert_eq!(rows.len(), 8);
    for (index, row) in rows.into_iter().enumerate() {
        assert_eq!(row[4..7], [index as u8, 0, 23]);
    }
    for (pid, shape, paired) in [
        (0x28d, [9, 23], false),
        (0x28d, [24, 9], false),
        (0x28d, [9, 24], true),
        (0x26c, [9, 24], false),
    ] {
        let (mut link, state) = device(pid, &[3]);
        state.borrow_mut().paired = paired;
        state.borrow_mut().regions = vec![5, 1, 3, shape[0], shape[1]];
        let capture = Panel::capture(&mut link, &Default::default());
        assert!(!capture.is_ok_and(|(panel, _, _)| panel.frame_check().is_ok()));
        assert!(state.borrow().writes.is_empty());
    }
    Ok(())
}

#[test]
fn same_native_group_keeps_one_wake_when_transfer_times_diverge() -> Result<()> {
    use crate::{
        live_effects::LiveEffects,
        studio::{
            Request,
            ambient::{Grid, Rate, TILES},
        },
    };
    let (mut player, _) = ambient_keyboard()?;
    let token = player.token;
    let mut batch = ambient::Batch::synthetic(token, AREA, Grid([[41; 3]; TILES]));
    player.frame_in(&mut batch)?;
    let mut bank = Bank::default();
    let target = Output::Product(player.link.pid);
    bank.0.insert(target, player);

    let mut link = LiveEffects::lit_mock()?;
    let mut live = LiveEffects::default();
    let targets = ambient_layers(
        &Default::default(),
        AREA,
        &AmbientOptions {
            rate: Rate::TEN,
            dedicated: [(Output::Mouse, [0, 0])].into(),
            ..Default::default()
        },
    )?;
    let request = Request {
        pid: link.pid,
        slot: link.slot()?,
        token,
        targets: targets
            .into_iter()
            .map(|(o, p)| (o.dedicated().unwrap(), p))
            .collect(),
        replacing: Default::default(),
        start: Instant::now(),
    };
    live.preview_in(&mut link, request, None, &mut batch)?;
    let early = Instant::now() + Duration::from_secs(1);
    let late = early + Duration::from_millis(13);
    assert_eq!(live.frame_deadlines(early, &bank, late), (late, late));
    assert_eq!(live.frame_deadlines(late, &bank, early), (late, late));

    // Coincident timestamps do not couple two independent captures.
    bank.0.get_mut(&target).unwrap().token += 1;
    assert_eq!(live.frame_deadlines(early, &bank, late), (early, late));
    live.stop_preview(&mut link, Some(token))?;
    bank.0.remove(&target).unwrap().restore()
}

#[test]
fn a_matrix_uses_its_selected_refresh_rate_without_speeding_up_other_effects() -> Result<()> {
    use crate::live_effects::FRAME;
    use crate::studio::ambient::Rate;
    let (mut player, _) = ambient_keyboard()?;
    let Program::Layers(t) = &mut player.program else {
        unreachable!()
    };
    let fast = Rate::new(30);
    t.layers[0].projection.as_mut().unwrap().rate = fast;
    let mut bank = Bank::default();
    bank.0.insert(Output::Product(player.link.pid), player);
    assert_eq!(bank.frame_interval(), fast.interval());
    for other in [Rate::TWO.interval(), FRAME] {
        for periods in [[other, fast.interval()], [fast.interval(), other]] {
            assert_eq!(FrameDeadline::interval(periods.into_iter()), FRAME);
        }
    }
    let mut program = bank.0.values().next().unwrap().program.clone();
    let Program::Layers(t) = &mut program else {
        unreachable!()
    };
    t.layers[0].projection.as_mut().unwrap().rate = Rate::TWO;
    assert_eq!(t.frame_interval(), Rate::TWO.interval());
    t.layers.push(crate::studio::Layer::new(
        crate::studio::Kind::Gradient,
        t.length,
    ));
    assert_eq!(t.frame_interval(), FRAME);
    t.layers.last_mut().unwrap().visible = false;
    assert_eq!(t.frame_interval(), Rate::TWO.interval());
    Ok(())
}

#[test]
fn only_a_measured_native_scene_waits_for_the_read_deadline() -> Result<()> {
    use crate::studio::ambient::{Grid, Rate, TILES};
    let (mut player, state) = ambient_keyboard()?;
    let Program::Layers(t) = &mut player.program else {
        unreachable!()
    };
    t.layers[0].projection.as_mut().unwrap().rate = Rate::FIVE;
    let mut bank = Bank::default();
    let target = Output::Product(player.link.pid);
    let start = Instant::now();
    bank.0.insert(target, player);
    assert_eq!(bank.frame_deadline(start).at, start);
    let p = bank.0.get_mut(&target).unwrap();
    let mut batch = ambient::Batch::synthetic(p.token, AREA, Grid([[41; 3]; TILES]));
    assert!(p.ambient.refresh(&mut p.program, p.token, &mut batch)?);
    let due = bank.frame_deadline(start).at;
    let period = Rate::FIVE.interval();
    assert!((start..=Instant::now()).contains(&(due - period)));
    // Last verification took 7 ms. The next one takes 6 ms, so a
    // tick-start deadline would miss the sample by just 1 ms.
    let floor = due - Duration::from_millis(7);
    let verify = Duration::from_millis(6);
    assert!(floor + verify < due);
    assert_eq!(bank.frame_deadline(floor).at, due);
    let quiet_end = due + Duration::from_millis(80);
    assert_eq!(bank.frame_deadline(quiet_end).at, quiet_end);

    // A different player can start or stop before this deadline.
    let (mut other, _) = deathstalker(&[0])?;
    other.program = Program::Layers(Default::default());
    let second = Output::Product(other.link.pid);
    bank.0.insert(second, other);
    assert_eq!(bank.frame_deadline(floor).at, floor);
    bank.0.remove(&second);
    assert_eq!(bank.frame_deadline(floor).at, due);
    bank.0.get_mut(&target).unwrap().ambient.interrupt();
    assert_eq!(bank.frame_deadline(floor).at, floor);
    assert!(state.borrow().writes.is_empty());
    Ok(())
}

fn dim(bank: &mut Bank, pid: u16, slot: Option<u8>) -> Result<u8> {
    use crate::brightness::{Scope, Turns};
    let mut turns = Turns::default();
    turns.push(crate::catalog::backlight::Action::Down);
    adaptive::Rules::default().brightness(
        bank,
        &Default::default(),
        &mut Default::default(),
        Scope {
            pid,
            slot,
            turns: &turns,
        },
    )
}

#[test]
fn brightness_rollback_after_a_failed_sample_keeps_only_the_last_verified_colors() -> Result<()> {
    use crate::studio::ambient::{Grid, TILES};
    let (mut player, state) = ambient_keyboard()?;
    let pid = player.link.pid;
    let target = Output::Product(pid);
    let mut prior = ambient::Batch::prior_sample(player.token, AREA, Grid([[41; 3]; TILES]));
    player.frame_in(&mut prior)?;
    let previous = player.program.clone();
    let start = state.borrow().writes.len();
    assert!(start > 0);
    let mut bank = Bank::default();
    bank.0.insert(target, player);
    // No sample is available during this adjustment. A second capture
    // during rollback would fail too and report an unverified level.
    let e = dim(&mut bank, pid, None).unwrap_err();
    assert_eq!(e.to_string(), "Could not read the selected screen region.");
    let mut player = bank.0.remove(&target).unwrap();
    assert_eq!(player.program, previous);
    let mut later = ambient::Batch::synthetic(player.token, AREA, Grid([[207; 3]; TILES]));
    player.frame_in(&mut later)?;
    assert_eq!(player.program, previous);
    assert_eq!(state.borrow().writes.len(), start);
    player.restore()
}

#[test]
fn a_stale_dial_request_is_harmless_but_a_changed_lighting_key_ends_capture() -> Result<()> {
    use crate::studio::ambient::{Grid, Rate, TILES};
    for stale in [true, false] {
        let (mut player, state) = deathstalker(&[0])?;
        player.program = ambient::spatial_sample(AREA, Rate::FIVE);
        let pid = player.link.pid;
        let target = Output::Product(pid);
        let mut bank = Bank::default();
        bank.0.insert(target, player);
        if !stale {
            state.borrow_mut().slot = 2;
        }
        let wanted = if stale { 2 } else { 1 };
        assert!(dim(&mut bank, pid, Some(wanted)).is_err());
        assert!(state.borrow().writes.is_empty());
        state.borrow_mut().slot = 1;
        let mut p = bank.0.remove(&target).unwrap();
        let mut batch = ambient::Batch::synthetic(p.token, AREA, Grid([[41; 3]; TILES]));
        let ready = p.ambient.refresh(&mut p.program, p.token, &mut batch);
        if stale {
            assert!(ready?);
        } else {
            assert_eq!(
                ready.unwrap_err().to_string(),
                "Ambient screen capture failed. The desktop closed the session."
            );
        }
    }
    Ok(())
}

#[test]
fn ambient_uses_only_the_verified_backlight_when_no_key_map_exists() -> Result<()> {
    use crate::studio::ambient::{Grid, TILES};
    for changed in [false, true] {
        let (mut player, state) = ambient_backlight(0x02e3, [5, 16])?;
        let Program::Layers(t) = &player.program else {
            unreachable!()
        };
        assert!(t.layers.iter().all(|l| l.pixels.is_none()));
        assert!(state.borrow().writes.is_empty());
        state.borrow_mut().lose_ack = true;
        for _ in 0..2 {
            let grid = Grid([[12, 34, 56]; TILES]);
            player.frame_in(&mut ambient::Batch::synthetic(player.token, AREA, grid))?;
        }
        let expected = vec![15, 2, 0, 5, 1, 0, 0, 1, 12, 34, 56];
        assert_eq!(state.borrow().writes, vec![expected.clone()]);
        if changed {
            // A second utility changed the zone after our last sample.
            // Its write is the last one, even when we try to Stop.
            let z = &player.zones[&5];
            z.region.color().write_at(
                &mut player.link,
                0,
                z.last.color,
                Value::Effect(1, [9, 8, 7]),
            )?;
            assert!(player.restore().is_err());
            assert_eq!(
                state.borrow().writes,
                vec![expected, vec![15, 2, 0, 5, 1, 0, 0, 1, 9, 8, 7]]
            );
        } else {
            player.restore()?;
            assert_eq!(
                state.borrow().writes,
                vec![expected, vec![15, 2, 0, 5, 1, 0, 0, 1, 0, 255, 0]]
            );
        }
    }
    Ok(())
}

#[test]
fn ambient_samples_verified_keyboard_leds_and_restores_without_changing_brightness() -> Result<()> {
    use crate::studio::{
        ambient::{Grid, WIDTH},
        layout,
    };
    let (mut player, state) = ambient_keyboard()?;
    let pid = player.link.pid;
    // A simulation has no capture permission. No placeholder frame or
    // mode change is allowed before the worker has received a sample.
    assert!(player.frame().is_err());
    assert!(state.borrow().writes.is_empty());
    let grid = Grid(std::array::from_fn(|i| {
        if i % WIDTH < WIDTH / 2 {
            [12, 34, 56]
        } else {
            [56, 34, 12]
        }
    }));
    let mut batch = ambient::Batch::synthetic(77, AREA, grid);
    player.frame_in(&mut batch)?;
    {
        let s = state.borrow();
        let rows: Vec<_> = s.writes.iter().filter(|w| w[1] == 3).collect();
        assert_eq!(rows.len(), 6);
        let map = layout::find(pid, 1).unwrap();
        for (code, rgb) in [(4, [12, 34, 56]), (89, [56, 34, 12])] {
            let key = map.visible().find(|c| c.key == Some(code)).unwrap();
            for led in &key.leds {
                let row = rows[usize::from(led / 32)];
                let offset = 7 + 3 * usize::from(led % 32);
                assert_eq!(row[offset..offset + 3], rgb);
            }
        }
    }
    // Brightness gestures affect the temporary frame, never the hardware
    // level. A toggle back on restores the measured colors without capture.
    for percent in [50, 0, 100] {
        let start = state.borrow().writes.len();
        player.program.set_brightness(percent)?;
        player.frame_in(&mut batch)?;
        let s = state.borrow();
        let original = s.writes[..start].iter().filter(|w| w[1] == 3).take(6);
        let next: Vec<_> = s.writes[start..].iter().filter(|w| w[1] == 3).collect();
        assert_eq!(next.len(), 6);
        for (a, b) in original.zip(next) {
            assert_eq!(a[..7], b[..7]);
            assert!(
                a[7..]
                    .iter()
                    .map(|&x| adaptive::scale(x, percent))
                    .eq(b[7..].iter().copied())
            );
        }
    }
    player.restore()?;
    let s = state.borrow();
    assert!(!s.writes.iter().any(|w| w[1] == 4));
    assert_eq!(
        s.writes.last().unwrap(),
        &[15, 2, 0, 5, 1, 0, 0, 1, 0, 255, 0]
    );
    Ok(())
}

#[test]
fn a_preview_only_selection_never_streams_to_a_keyboard_with_the_same_layout_id() -> Result<()> {
    use crate::studio::{Layer, Timeline, layout};

    let offline = 0x0221;
    let pid = 0x026c;
    let preview = layout::design::find(offline, 1).unwrap();
    let active = layout::find(pid, 1).unwrap();
    let common = *preview.all().intersection(&active.all()).next().unwrap();
    let mut layer = Layer::new(Kind::Static, 4000);
    layer.target = Some(Output::Product(offline));
    layer.pixels = Some(layout::Selection {
        layout: 1,
        cells: [common].into(),
    });
    let timeline = Timeline {
        layers: vec![layer],
        ..Default::default()
    };
    timeline.validate()?;
    assert!(timeline.selected(Output::Product(pid)).layers.is_empty());
    let (mut link, state) = device(pid, &[3]);
    let (panel, ..) = Panel::capture(&mut link, &Default::default())?;
    assert_eq!(panel.lighting_map(), Some((1, true)));
    let program = Program::Layers(timeline.clone());
    assert!(!panel.supports(&program));
    assert!(matrix::Stream::create(&panel, &program).is_err());

    // A mixed scene may contain a compatible target. Its output should get
    // only its own color, even under a higher preview layer on the same key.
    let mut mixed = timeline;
    let mut local = mixed.layers[0].clone();
    local.target = Some(Output::Product(pid));
    local.stops.insert(0, [31, 63, 127]);
    mixed.layers.push(local);
    mixed.validate()?;
    assert!(panel.stream_layout(&mixed).is_err());
    let selected = mixed.selected(Output::Product(pid)).into_owned();
    assert_eq!(selected.layers.len(), 1);
    let routed = Program::Layers(selected.clone());
    assert!(panel.supports(&routed));
    let mut stream = matrix::Stream::create(&panel, &routed)?.unwrap();
    let frame = stream.render(&selected, 0, 0.)?;
    let cell = active.visible().find(|c| c.id == common).unwrap();
    for &led in &cell.leds {
        let offset = usize::from(led / 32 * u16::from(active.cols) + led % 32) * 3;
        assert_eq!(frame[offset..offset + 3], [31, 63, 127]);
    }
    assert!(state.borrow().writes.is_empty());
    Ok(())
}

#[test]
fn huntsman_studio_uses_the_connected_edition_only_for_identical_led_maps() -> Result<()> {
    use crate::studio::{Layer, Timeline, layout};

    let pid = 0x026c;
    let (mut link, state) = device(pid, &[3]);
    let mut layer = Layer::new(Kind::Static, 4000);
    layer.target = Some(Output::Product(pid));
    let map = layout::find(pid, 1).unwrap();
    let key = map.visible().find(|c| c.key == Some(4)).unwrap();
    layer.pixels = Some(layout::Selection {
        layout: 1,
        cells: [key.id].into(),
    });
    layer.stops.insert(0, [12, 34, 56]);
    let timeline = Timeline {
        layers: vec![layer],
        ..Default::default()
    };
    let program = Program::Layers(timeline.clone());
    for edition in [1, 5, 8, 9] {
        state.borrow_mut().edition = edition;
        let (mut panel, profile, original) = Panel::capture(&mut link, &Default::default())?;
        assert_eq!(panel.lighting_map(), Some((edition, true)));
        assert!(panel.supports(&program), "edition {edition}");
        assert_eq!(panel.stream_layout(&timeline)?, Some(edition));
        let mut stream = matrix::Stream::create(&panel, &program)?.unwrap();
        let frame = stream.render(&timeline, 0, 0.)?;
        for &led in &key.leds {
            let offset = usize::from(led / 32 * u16::from(map.cols) + led % 32) * 3;
            assert_eq!(frame[offset..offset + 3], [12, 34, 56]);
        }
        // Even a compatible replacement must not inherit a running stream.
        state.borrow_mut().edition = if edition == 1 { 5 } else { 1 };
        let zone = Zone {
            region: panel.zones[&5],
            saved: original[&5],
            last: original[&5],
            pending: None,
            foreign: false,
            lost: false,
        };
        let mut zones = BTreeMap::from([(5, zone)]);
        let error = stream
            .update(&mut link, &profile, &mut zones, frame, None, true)
            .unwrap_err();
        assert_eq!(error.to_string(), "Lighting layout changed");
        panel.map.as_mut().unwrap().frames = Err(FrameIssue::NoCustomFrame);
        assert!(!panel.supports(&program));
        assert!(matrix::Stream::create(&panel, &program).is_err());
    }
    // The same 6 × 22 grid can have different keys. Unknown editions also stay offline.
    for edition in [6, 12, 99] {
        state.borrow_mut().edition = edition;
        let (panel, _, _) = Panel::capture(&mut link, &Default::default())?;
        assert!(!panel.supports(&program));
        assert!(matrix::Stream::create(&panel, &program).is_err());
    }
    assert!(state.borrow().writes.is_empty());
    Ok(())
}

#[test]
fn battery_effect_follows_one_live_mouse_then_restores_without_a_brightness_write() -> Result<()> {
    let pid = 0x7e;
    let (mut link, state) = device(pid, &[0, 0]);
    let routes = radio::Routes::new();
    let (panel, _, _) = Panel::capture(&mut link, &routes)?;
    let mut program = panel.battery_level(None).unwrap();
    let target = Output::Product(pid);
    let group = Group {
        pid: 0,
        slot: 0,
        token: 91,
        targets: Default::default(),
        panels: Default::default(),
        replacing: Default::default(),
        start: Instant::now(),
    };
    let mut bank = Bank::default();
    assert!(bank.prepare_dock(pid, &mut program.clone()).is_err());
    let mut devices = BTreeMap::from([
        (pid, Unit::new(pid, b"dock", 0)),
        (0x7b, Unit::new(0x7b, b"mouse", 0)),
    ]);
    let mut levels = BTreeMap::from([(0x7b, (4, false))]);
    bank.dock_levels(&devices, &[], &routes, &levels);
    bank.prepare_dock(pid, &mut program)?;
    let player = Player::prepare(link, &routes, &panel, &group, program, None)?;
    bank.0.insert(target, player);
    bank.tick()?;
    bank.tick()?;
    levels.insert(0x7b, (45, true));
    bank.dock_levels(&devices, &[], &routes, &levels);
    bank.tick()?;
    // A different arrival at the same port is not the selected device.
    devices.insert(0x7b, Unit::new(0x7b, b"mouse", 1));
    bank.dock_levels(&devices, &[], &routes, &levels);
    assert!(bank.tick().is_err());
    assert!(bank.0.is_empty());
    assert_eq!(
        state.borrow().writes,
        [
            vec![15, 2, 0, 5, 1, 0, 0, 1, 255, 0, 0],
            vec![15, 2, 0, 5, 1, 0, 0, 1, 255, 180, 0],
            vec![15, 2, 0, 5, 1, 0, 0, 1, 0, 255, 0],
        ]
    );
    Ok(())
}

#[test]
fn linked_profiles_switch_live_effects_and_restore_omitted_fields_and_original_levels() -> Result<()>
{
    use crate::product::{Preference, Profiles, preference_key};
    // The mouse, keyboard and lighting-only dock have independent protocols.
    // The dock accepts its own underglow, never the mouse or keyboard zone.
    for (pid, zone) in [(0xa7, 5), (0x28d, 5), (0xa4, 10)] {
        let mode: &[u8] = if pid == 0x028d { &[0] } else { &[0, 0] };
        let (mut link, state) = device(pid, mode);
        state.borrow_mut().reject_default_name = pid == 0x028d;
        let routes = radio::Routes::new();
        let (panel, _, _) = Panel::capture(&mut link, &routes)?;
        let group = Group {
            pid: 0,
            slot: 0,
            token: 9,
            targets: Default::default(),
            panels: Default::default(),
            replacing: Default::default(),
            start: Instant::now(),
        };
        let mut profiles = Profiles::default();
        let key = |group, name| preference_key("Lighting", group, name);
        let effect = key("Effects", "Quick Effect");
        for name in ["A", "B"] {
            profiles.entries.insert(name.into(), Default::default());
        }
        profiles.preferences.insert(
            "A".into(),
            [
                (key("Brightness", "Brightness"), Preference::Number(25)),
                (effect.clone(), Preference::Choice("Static".into())),
                (key("Effects", "Color"), Preference::Color([11, 22, 33])),
            ]
            .into(),
        );
        profiles.preferences.insert(
            "B".into(),
            [(effect, Preference::Choice("Spectrum Cycling".into()))].into(),
        );
        let a = panel.profile(&profiles, "A").unwrap();
        let b = panel.profile(&profiles, "B").unwrap();
        let mut incompatible = panel.clone();
        incompatible.zones.get_mut(&zone).unwrap().mask &= !2;
        assert!(incompatible.profile(&profiles, "A").is_none());
        assert!(incompatible.profile(&profiles, "B").is_some());
        assert!(!incompatible.supports(&a));
        assert!(state.borrow().writes.is_empty());
        let mut player = Player::prepare(link, &routes, &panel, &group, a.clone(), None)?;
        player.frame()?;
        for next in [b, a] {
            let link = std::mem::replace(&mut player.link, fake(pid));
            player = Player::prepare(link, &routes, &panel, &group, next, Some(&player))?;
            player.frame()?;
        }
        player.restore()?;
        let (level, original) = if pid == 0x028d {
            (102, vec![15, 2, 0, zone, 3, 0, 0, 0])
        } else {
            (127, vec![15, 2, 0, zone, 1, 0, 0, 1, 0, 255, 0])
        };
        assert_eq!(
            state.borrow().writes,
            [
                vec![15, 2, 0, zone, 1, 0, 0, 1, 11, 22, 33],
                vec![15, 4, 0, zone, 64],
                vec![15, 2, 0, zone, 3, 0, 0, 0],
                vec![15, 4, 0, zone, level],
                vec![15, 2, 0, zone, 1, 0, 0, 1, 11, 22, 33],
                vec![15, 4, 0, zone, 64],
                original,
                vec![15, 4, 0, zone, level],
            ]
        );
    }
    Ok(())
}

#[test]
fn invalid_mode_and_stale_slot_or_identity_block_live_writes() -> Result<()> {
    let (mut l, state) = device(0x295, &[0, 0]);
    let (panel, key, frames) = Panel::capture(&mut l, &Default::default())?;
    let mut zone = Zone {
        region: panel.zones[&5],
        saved: frames[&5],
        last: frames[&5],
        pending: None,
        foreign: false,
        lost: false,
    };
    // Even a valid short reply cannot replace the long reply captured
    // above. A fresh lighting session has to observe the same shape twice.
    state.borrow_mut().mode = vec![0];
    assert!(key.check(&mut l, true).is_err());
    assert!(
        zone.put(&mut l, &key, Frame::from_light(Light::default()))
            .is_err()
    );
    for invalid in [
        &[][..],
        &[2],
        &[0, 0, 0],
        &[1, 0],
        &[2, 0],
        &[5, 1],
        &[255, 0],
    ] {
        state.borrow_mut().mode = invalid.to_vec();
        assert!(Panel::capture(&mut l, &Default::default()).is_err());
        assert!(
            zone.put(&mut l, &key, Frame::from_light(Light::default()))
                .is_err()
        );
    }
    state.borrow_mut().mode = vec![0, 0];
    state.borrow_mut().identity += 1;
    assert!(key.check(&mut l, true).is_err());
    state.borrow_mut().slot = 2;
    assert!(key.check(&mut l, false).is_err());
    assert!(state.borrow().writes.is_empty());
    Ok(())
}

/// One effect on everything, with no lights selected.
fn everything(kind: Kind) -> Program {
    use crate::studio::{Layer, Timeline};
    let mut layer = Layer::new(kind, 4000);
    layer.angle = 330;
    Program::Layers(Timeline {
        layers: vec![layer],
        ..Default::default()
    })
}
fn replace(link: Link, panel: &Panel, program: Program, prior: Option<&Player>) -> Result<Player> {
    let group = Group {
        pid: 0,
        slot: 0,
        token: if prior.is_none() { 1 } else { 2 },
        targets: Default::default(),
        panels: Default::default(),
        replacing: Default::default(),
        start: Instant::now(),
    };
    Player::prepare(link, &radio::Routes::new(), panel, &group, program, prior)
}
/// The Basilisk V3 Pro on its cable and on its receiver.
const WIRED: u16 = 0x00aa;
const BASILISK: u16 = 0x00ab;
fn three_zones(pid: u16) -> bool {
    matches!(pid, WIRED | BASILISK)
}
fn basilisk(pid: u16, wave: bool) -> (Link, Rc<RefCell<State>>) {
    let (link, state) = device(pid, &[0, 0]);
    state.borrow_mut().regions = vec![1, 0, 3, 0, 0, 4, 0, 3, 0, 0, 10, 0, 3, 0, 0];
    state.borrow_mut().wave = wave;
    (link, state)
}
fn whole_device(pid: u16, frames: bool, kind: Kind) -> Result<(Player, Rc<RefCell<State>>)> {
    let (mut link, state) = if pid == BASILISK {
        basilisk(BASILISK, false)
    } else {
        let (link, state) = device(pid, &[3]);
        let rows = if pid == 0x0226 { [12, 23] } else { [6, 22] };
        state.borrow_mut().regions = vec![5, 1, 3, rows[0], rows[1]];
        (link, state)
    };
    state.borrow_mut().frames = frames;
    let panel = Panel::capture(&mut link, &radio::Routes::new())?.0;
    let id = u8::from(pid != BASILISK);
    assert_eq!(panel.lighting_map(), Some((id, frames)), "{pid:04X}");
    let program = everything(kind);
    assert!(panel.supports(&program), "{pid:04X} {kind:?}");
    let mut player = replace(link, &panel, program, None)?;
    player.start -= Duration::from_millis(700);
    Ok((player, state))
}
/// Play one frame. Returns the simulated colors for every moment it can show.
fn played(player: &mut Player, frames: bool) -> Result<Vec<BTreeMap<u16, [u8; 3]>>> {
    let from = player.start.elapsed().as_millis() as u32;
    player.frame()?;
    let to = player.start.elapsed().as_millis() as u32;
    let Program::Layers(t) = &player.program else {
        unreachable!()
    };
    let pid = player.link.pid;
    let (id, zones): (_, &[u8]) = if pid == BASILISK {
        (0, &[1, 4, 10])
    } else {
        (1, &[5])
    };
    (from..=to)
        .map(|ms| simulated_colors(pid, (id, frames), zones, t, ms))
        .collect()
}

#[test]
fn a_traveling_effect_on_everything_lights_every_key_and_restores() -> Result<()> {
    for pid in [0x0226, 0x02d5, 0x02d7, 0x026c, BASILISK] {
        let id = u8::from(pid != BASILISK);
        let map = crate::studio::layout::find(PRODUCTS[&pid].model, id).unwrap();
        for kind in [
            Kind::Wave,
            Kind::Wheel,
            Kind::Ripple,
            Kind::Starlight,
            Kind::Fire,
            Kind::Tidal,
        ] {
            let (mut player, state) = whole_device(pid, true, kind)?;
            let expected = played(&mut player, true)?;
            let sent: BTreeMap<_, _> = {
                let writes = &state.borrow().writes;
                let rows: Vec<_> = writes.iter().filter(|w| w[1] == 3).collect();
                assert_eq!(rows.len(), usize::from(map.rows), "{pid:04X} {kind:?}");
                map.visible()
                    .map(|c| {
                        let row = rows[usize::from(c.leds[0] / 32)];
                        let at = 7 + 3 * usize::from(c.leds[0] % 32);
                        (c.id, [row[at], row[at + 1], row[at + 2]])
                    })
                    .collect()
            };
            assert!(expected.contains(&sent), "{pid:04X} {kind:?}");
            player.restore()?;
            let writes = &state.borrow().writes;
            let zones: &[u8] = if pid == BASILISK { &[1, 4, 10] } else { &[5] };
            for &zone in zones {
                let effect = writes
                    .iter()
                    .rfind(|w| w[1] == 2 && (w[3] == 0 || w[3] == zone))
                    .unwrap();
                assert_eq!(effect, &[15, 2, 0, zone, 1, 0, 0, 1, 0, 255, 0]);
            }
        }
    }
    Ok(())
}

#[test]
fn one_color_and_zone_only_keyboards_keep_the_native_route() -> Result<()> {
    for (frames, kind) in [
        (true, Kind::Static),
        (true, Kind::Breathing),
        (true, Kind::Spectrum),
        (true, Kind::Gradient),
        (false, Kind::Spectrum),
        (false, Kind::Wave),
        (false, Kind::Fire),
    ] {
        let (mut player, state) = whole_device(0x026c, frames, kind)?;
        assert!(player.stream.is_none());
        let expected = played(&mut player, frames)?;
        let writes = &state.borrow().writes;
        assert!(writes.iter().all(|w| w[1] != 3));
        let effect = writes.iter().rfind(|w| w[1] == 2).unwrap();
        assert_eq!(effect[..8], [15, 2, 0, 5, 1, 0, 0, 1]);
        let color = &effect[8..11];
        assert!(
            expected
                .iter()
                .any(|e| e.values().all(|rgb| rgb[..] == *color)),
            "{kind:?} {color:?}"
        );
    }
    Ok(())
}

const WAVE: [u8; 8] = [15, 2, 0, 0, 4, 1, 40, 0];
fn last_effect(state: &Rc<RefCell<State>>, zone: u8) -> Vec<u8> {
    let writes = &state.borrow().writes;
    let mut effects = writes.iter().filter(|w| w[1] == 2).rev();
    effects.find(|w| [0, zone].contains(&w[3])).unwrap().clone()
}
fn target(pid: u16) -> Output {
    Output::Product(PRODUCTS[&pid].model)
}
fn part_of_a_wave() -> Program {
    let Program::Layers(mut part) = everything(Kind::Wave) else {
        unreachable!()
    };
    part.layers[0].mask = [4].into();
    Program::Layers(part)
}

#[test]
fn a_scene_over_the_firmware_wave_keeps_it_restorable() -> Result<()> {
    let map = crate::studio::layout::find(PRODUCTS[&BASILISK].model, 0).unwrap();
    for replaces in [false, true] {
        for program in [part_of_a_wave(), everything(Kind::Static)] {
            let (mut link, state) = basilisk(BASILISK, true);
            let panel = Panel::capture(&mut link, &radio::Routes::new())?.0;
            assert!(panel.supports(&program));
            let mut old = None;
            if replaces {
                let mut wave = replace(link, &panel, everything(Kind::Wave), None)?;
                wave.frame()?;
                old = Some(wave);
                link = reopen(BASILISK, &state);
            }
            let mut player = replace(link, &panel, program, old.as_ref())?;
            assert!(player.zones.keys().eq([&1, &4, &10]));
            player.start -= Duration::from_millis(700);
            state.borrow_mut().writes.retain(|w| w[1] != 3);
            let expected = played(&mut player, true)?;
            let sent: BTreeMap<_, _> = {
                let writes = &state.borrow().writes;
                let rows: Vec<_> = writes.iter().filter(|w| w[1] == 3).collect();
                assert_eq!(rows.len(), usize::from(map.rows));
                map.visible()
                    .map(|c| {
                        let row = rows[usize::from(c.leds[0] / 32)];
                        let at = 7 + 3 * usize::from(c.leds[0] % 32);
                        (c.id, [row[at], row[at + 1], row[at + 2]])
                    })
                    .collect()
            };
            // The zones left out are dark, the rest looks like the preview.
            assert!(expected.iter().any(|shown| {
                sent.iter()
                    .all(|(id, rgb)| shown.get(id).copied().unwrap_or_default() == *rgb)
            }));
            player.restore()?;
            assert_eq!(last_effect(&state, 4), WAVE);
        }
    }
    // Without the firmware Wave a scene still leaves the other zones alone.
    let (mut link, state) = basilisk(BASILISK, false);
    let panel = Panel::capture(&mut link, &radio::Routes::new())?.0;
    let mut wave = replace(link, &panel, everything(Kind::Wave), None)?;
    wave.frame()?;
    let link = reopen(BASILISK, &state);
    let next = replace(link, &panel, part_of_a_wave(), Some(&wave))?;
    assert!(next.zones.keys().eq([&4]) && next.stream.is_none());
    Ok(())
}

#[test]
fn a_mouse_that_must_keep_its_wave_does_not_stop_the_other_devices() -> Result<()> {
    let keyboard = 0x026c;
    let routes = radio::Routes::new();
    let (mut mouse, state) = basilisk(BASILISK, true);
    let (mut keys, other) = device(keyboard, &[3]);
    other.borrow_mut().regions = vec![5, 1, 3, 6, 22];
    let mut panels = BTreeMap::new();
    for link in [&mut mouse, &mut keys] {
        let panel = Panel::capture(link, &routes)?.0;
        panels.insert(PRODUCTS[&link.pid].model, panel);
    }
    let light = Program::Preset(Light::default());
    let group = Group {
        pid: 0,
        slot: 0,
        token: 3,
        targets: [BASILISK, keyboard]
            .map(|pid| (target(pid), light.clone()))
            .into(),
        panels,
        replacing: Default::default(),
        start: Instant::now(),
    };
    let arrivals = [BASILISK, keyboard]
        .map(|pid| (pid, Unit::new(pid, b"usb", 1)))
        .into();
    let mut bank = Bank::default();
    let mut batch = AmbientBatch::default();
    let failed = crate::simulation::with_control_links(vec![mouse, keys], || {
        bank.start_in(&group, &routes, &arrivals, &mut batch)
    })?;
    assert!(failed.keys().eq([&target(BASILISK)]));
    assert_eq!(failed[&target(BASILISK)].to_string(), KEEPS_WAVE);
    assert!(bank.tokens().eq([(target(keyboard), 3)]));
    assert!(state.borrow().writes.is_empty() && !other.borrow().writes.is_empty());
    Ok(())
}

#[test]
fn a_lost_reply_is_no_takeover() -> Result<()> {
    let target = Output::Product(0x026c);
    for (lost, taken) in [(true, false), (true, true), (false, false)] {
        let (mut player, state) = whole_device(0x026c, true, Kind::Wave)?;
        player.frame()?;
        player.verified -= Duration::from_secs(11);
        if lost {
            state.borrow_mut().fail_lighting = Some((0x80, 1));
        } else {
            state.borrow_mut().edition = 3;
        }
        if taken {
            // The restoration finds the lighting of another controller.
            state.borrow_mut().custom_echo = Some(vec![0, 5, 1, 0, 0, 1, 10, 11, 12]);
        }
        let mut bank = Bank::default();
        bank.0.insert(target, player);
        assert!(bank.tick().is_err());
        assert_eq!(bank.take_lost().contains(&target), lost && !taken);
        assert!(!bank.owes_lighting());
    }
    Ok(())
}

/// A mouse whose scene ended while it slept.
fn asleep(pid: u16, wave: bool, dozes: bool) -> Result<(Bank, Rc<RefCell<State>>)> {
    let (mut link, state) = basilisk(pid, wave);
    let panel = Panel::capture(&mut link, &radio::Routes::new())?.0;
    let mut player = replace(link, &panel, everything(Kind::Wave), None)?;
    player.arrival = Some(Unit::new(pid, b"mouse", 1));
    player.frame()?;
    if dozes {
        // It answers until the layout is read again.
        player.verified -= Duration::from_secs(11);
        state.borrow_mut().fail_lighting = Some((0x80, 1));
        state.borrow_mut().dozes = true;
    } else {
        state.borrow_mut().asleep = true;
    }
    let mut bank = Bank::default();
    bank.0.insert(target(pid), player);
    // A mouse with smooth frames may miss a few of them first.
    let start = Instant::now();
    while bank.tick().is_ok() {
        assert!(start.elapsed() < Duration::from_secs(60));
        std::thread::sleep(Duration::from_millis(2));
    }
    assert!(state.borrow().asleep);
    assert!(bank.tokens().next().is_none() && bank.owes_lighting());
    assert_eq!(bank.take_lost(), [target(pid)].into());
    Ok((bank, state))
}
/// The next try, without waiting for it.
fn retry(bank: &mut Bank) {
    bank.retry_owed(Instant::now() + owed::LONGEST);
}

#[test]
fn a_mouse_that_slept_through_the_restore_gets_its_lighting_back() -> Result<()> {
    for (pid, paired, wave) in [
        (WIRED, false, false),
        (WIRED, false, true),
        (BASILISK, false, false),
        (BASILISK, false, true),
        (BASILISK, true, false),
    ] {
        for dozes in [false, true] {
            let (mut bank, state) = asleep(pid, wave, dozes)?;
            state.borrow_mut().paired = paired;
            let written = state.borrow().writes.len();
            retry(&mut bank);
            assert!(bank.owes_lighting(), "still asleep");
            state.borrow_mut().asleep = false;
            bank.tick()?;
            assert!(bank.owes_lighting(), "not on every frame");
            assert_eq!(state.borrow().writes.len(), written);
            bank.retry_owed(Instant::now() + 2 * owed::LONGEST);
            assert!(!bank.owes_lighting());
            for zone in [1, 4, 10] {
                let effect = last_effect(&state, zone);
                if wave {
                    assert_eq!(effect, WAVE);
                } else {
                    assert_eq!(effect, [15, 2, 0, zone, 1, 0, 0, 1, 0, 255, 0]);
                }
            }
        }
    }
    Ok(())
}

#[test]
fn a_game_over_a_scene_keeps_its_clock_and_restore_point() -> Result<()> {
    let routes = radio::Routes::new();
    let paint = crate::chroma::fixture(
        crate::chroma::Kind::Keyboard,
        serde_json::json!({"effect":"CHROMA_STATIC","param":{"color":0xff}}),
    );
    // Staged pictures, rows that need the mode again, and plain rows.
    for pid in [0x021e, 0x0226, 0x026c] {
        let (player, state) = whole_device(pid, true, Kind::Wave)?;
        let start = player.start;
        let mut bank = Bank::default();
        bank.0.insert(target(pid), player);
        bank.tick()?;
        bank.game(pid, &paint, true, &routes)?;
        bank.tick()?;
        let written = state.borrow().writes.len();
        bank.tick()?;
        assert_eq!(
            state.borrow().writes.len(),
            written,
            "{pid:04X} same picture"
        );
        bank.end_games(&Default::default())?;
        assert!(state.borrow().writes[written..].iter().any(|w| w[1] == 3));
        assert!(bank.clocks().eq([(target(pid), (1, start))]));
        // The keyboard sleeps through the end of the scene.
        state.borrow_mut().asleep = true;
        assert!(bank.stop(None, None, None).is_err());
        assert!(bank.owes_lighting());
        state.borrow_mut().asleep = false;
        retry(&mut bank);
        assert!(!bank.owes_lighting(), "{pid:04X}");
        assert_eq!(last_effect(&state, 5)[..5], [15, 2, 0, 5, 1], "{pid:04X}");
    }
    Ok(())
}

#[test]
fn owed_lighting_never_replaces_what_somebody_else_chose() -> Result<()> {
    type Change = fn(&mut Bank, &Rc<RefCell<State>>) -> Result<()>;
    let changes: [Change; 4] = [
        |_, state| {
            let mut other = reopen(WIRED, state);
            other.request(0x1f, 15, 2, 9, &[0, 4, 1, 0, 0, 1, 9, 8, 7])?;
            Ok(())
        },
        |_, state| {
            // The first profile of a mouse has no identity, only its mode.
            state.borrow_mut().mode = vec![0, 1];
            Ok(())
        },
        |bank, _| {
            bank.retain(&[]);
            Ok(())
        },
        |bank, _| {
            bank.relinquish();
            Ok(())
        },
    ];
    for change in changes {
        let (mut bank, state) = asleep(WIRED, false, false)?;
        state.borrow_mut().asleep = false;
        change(&mut bank, &state)?;
        let written = state.borrow().writes.len();
        retry(&mut bank);
        assert!(!bank.owes_lighting());
        assert_eq!(state.borrow().writes.len(), written);
    }
    // Other lighting for the same mouse starts from its own lighting.
    let (mut bank, state) = asleep(WIRED, false, false)?;
    bank.stop(None, None, Some(WIRED))?;
    assert!(bank.owes_lighting());
    state.borrow_mut().asleep = false;
    bank.stop(None, None, Some(WIRED))?;
    assert!(!bank.owes_lighting());
    assert_eq!(last_effect(&state, 4)[4], 1);
    Ok(())
}

#[test]
fn a_new_scene_inherits_the_lighting_that_is_owed() -> Result<()> {
    let routes = radio::Routes::new();
    for pid in [WIRED, BASILISK] {
        let (mut bank, state) = asleep(pid, false, false)?;
        state.borrow_mut().asleep = false;
        let panel = bank.probe(pid, &routes)?;
        assert!(bank.owes_lighting());
        let group = Group {
            pid: 0,
            slot: 0,
            token: 5,
            targets: [(target(pid), part_of_a_wave())].into(),
            panels: [(PRODUCTS[&pid].model, panel)].into(),
            replacing: Default::default(),
            start: Instant::now(),
        };
        let arrivals = [(pid, Unit::new(pid, b"mouse", 1))].into();
        crate::simulation::with_control_links(vec![reopen(pid, &state)], || {
            bank.start(&group, &routes, &arrivals)
        })?;
        assert!(bank.tokens().eq([(target(pid), 5)]) && !bank.owes_lighting());
        bank.stop(Some(5), None, None)?;
        for zone in [1, 4, 10] {
            assert_eq!(
                last_effect(&state, zone),
                [15, 2, 0, zone, 1, 0, 0, 1, 0, 255, 0]
            );
        }
    }
    Ok(())
}

#[test]
fn a_mouse_that_dozes_off_while_a_scene_starts_gets_its_lighting_back() -> Result<()> {
    let routes = radio::Routes::new();
    for (pid, wave) in [(WIRED, false), (WIRED, true), (BASILISK, true)] {
        let (mut link, state) = basilisk(pid, wave);
        let panel = Panel::capture(&mut link, &routes)?.0;
        let player = replace(link, &panel, everything(Kind::Wave), None)?;
        state.borrow_mut().dozes_after = Some(2);
        let mut bank = Bank::default();
        bank.0.insert(target(pid), player);
        assert!(bank.tick().is_err());
        assert!(state.borrow().asleep && bank.owes_lighting());
        assert_eq!(last_effect(&state, 4)[..5], [15, 2, 0, 0, 8]);
        assert_eq!(bank.take_lost(), [target(pid)].into(), "no takeover");
        // Awake again, its page opens even though it still shows our mode.
        state.borrow_mut().asleep = false;
        bank.probe(pid, &routes)?;
        bank.tick()?;
        assert!(!bank.owes_lighting());
        for zone in [1, 4, 10] {
            let effect = last_effect(&state, zone);
            if wave {
                assert_eq!(effect, WAVE);
            } else {
                assert_eq!(effect, [15, 2, 0, zone, 1, 0, 0, 1, 0, 255, 0]);
            }
        }
    }
    Ok(())
}

#[test]
fn an_unconfirmed_write_of_our_own_is_no_other_controller() -> Result<()> {
    let out = target(0x295);
    // The color and then the brightness of the first frame.
    for op in [2, 4] {
        for taken in [false, true] {
            let (player, state) = deathstalker(&[0, 1])?;
            state.borrow_mut().dozes_after = Some(op);
            let mut bank = Bank::default();
            bank.0.insert(out, player);
            assert!(bank.tick().is_err());
            assert!(state.borrow().asleep && bank.owes_lighting());
            assert_eq!(bank.take_lost(), [out].into(), "no takeover");
            state.borrow_mut().asleep = false;
            if taken {
                let mut other = reopen(0x295, &state);
                other.request(0x1f, 15, 2, 9, &[0, 5, 1, 0, 0, 1, 9, 8, 7])?;
            }
            let written = state.borrow().writes.len();
            retry(&mut bank);
            assert!(!bank.owes_lighting());
            let writes = &state.borrow().writes[written..];
            if taken {
                assert!(writes.is_empty());
                continue;
            }
            assert_eq!(writes[0], [15, 2, 0, 5, 1, 0, 0, 1, 0, 255, 0]);
            let level = [15, 4, 0, 5, 127];
            assert!(writes[1..].iter().eq((op == 4).then_some(&level.to_vec())));
        }
    }
    Ok(())
}

#[test]
fn owed_lighting_waits_for_the_user_after_half_an_hour() -> Result<()> {
    let (mut bank, state) = asleep(WIRED, false, false)?;
    state.borrow_mut().asleep = false;
    let written = state.borrow().writes.len();
    let late = Instant::now() + owed::TIMEOUT + Duration::from_secs(1);
    bank.retry_owed(late);
    assert!(bank.owes_lighting());
    assert_eq!(state.borrow().writes.len(), written);
    // Other lighting from the user starts from what the mouse had before.
    bank.stop(None, None, Some(WIRED))?;
    assert!(!bank.owes_lighting());
    assert_eq!(last_effect(&state, 4)[4], 1);
    Ok(())
}

#[test]
fn a_paired_mouse_never_loses_its_firmware_wave_to_a_scene() -> Result<()> {
    let routes = radio::Routes::new();
    let (mut link, state) = basilisk(BASILISK, true);
    state.borrow_mut().paired = true;
    let error = Panel::capture(&mut link, &routes).err().unwrap();
    assert_eq!(error.to_string(), KEEPS_WAVE);
    assert!(state.borrow().writes.is_empty());
    // Nor does it when only the lighting from before the scene is a Wave.
    let (mut link, state) = basilisk(BASILISK, true);
    let panel = Panel::capture(&mut link, &routes)?.0;
    let mut wave = replace(link, &panel, everything(Kind::Wave), None)?;
    wave.frame()?;
    let written = state.borrow().writes.len();
    state.borrow_mut().paired = true;
    let link = reopen(BASILISK, &state);
    let next = replace(link, &panel, everything(Kind::Static), Some(&wave));
    assert_eq!(next.err().unwrap().to_string(), KEEPS_WAVE);
    assert_eq!(state.borrow().writes.len(), written);
    Ok(())
}

#[test]
fn staged_keyboards_run_the_full_checks_once_a_second() -> Result<()> {
    for pid in [0x021e, 0x025d, 0x025e] {
        let (mut player, state) = whole_device(pid, true, Kind::Wave)?;
        player.frame()?;
        // The simulated mode follows from all writes, so keep the earlier ones.
        let next = |player: &mut Player| {
            player.start -= Duration::from_millis(300);
            let before = state.borrow().writes.len();
            let result = player.frame();
            (result, state.borrow().writes[before..].to_vec())
        };
        // The layout isn't read again for the next picture.
        state.borrow_mut().fail_lighting = Some((0x80, 1));
        let (result, writes) = next(&mut player);
        result?;
        assert_eq!(writes.len(), 7, "{pid:04X}");
        assert!(writes[..6].iter().all(|w| w[1] == 3));
        assert_eq!(writes[6], [15, 2, 0, 0, 8, 0, 0, 0]);
        player.verified -= Duration::from_secs(11);
        let (result, writes) = next(&mut player);
        assert!(result.is_err() && writes.is_empty());
        // Another controller is noticed before the very next picture.
        state.borrow_mut().custom_echo = Some(vec![0, 5, 1, 0, 0, 1, 10, 11, 12]);
        let (result, writes) = next(&mut player);
        let error = result.unwrap_err();
        assert!(crate::live_effects::displaced(&error), "{error:#}");
        assert!(writes.is_empty());
    }
    Ok(())
}
