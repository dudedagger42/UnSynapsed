//! Simulated devices only. No test here opens or lists a real one.
use super::*;
use std::sync::Mutex;

#[derive(Clone, Copy, PartialEq)]
enum Mood {
    Healthy,
    Dead,
    Busy,
    /// Answers settings but refuses every lighting command.
    Half,
    /// A system call that never comes back in time.
    Stuck,
    WindowsLights,
}
type Seen = Arc<Mutex<Vec<[u8; 90]>>>;
struct Keyboard {
    mood: Mood,
    seen: Seen,
    last: [u8; 90],
}
impl Transport for Keyboard {
    fn send(&mut self, b: &[u8; 90]) -> Result<()> {
        assert!(b[7] >= 0x80, "a report must never write");
        self.seen.lock().unwrap().push(*b);
        self.last = *b;
        if self.mood == Mood::Stuck {
            thread::sleep(Duration::from_millis(400));
        }
        Ok(())
    }
    fn recv(&mut self) -> Result<[u8; 90]> {
        let mut b = self.last;
        let mut status = 2;
        let reply = match (self.mood, b[6], b[7]) {
            (Mood::Dead, ..) => return Ok([0; 90]),
            (Mood::Busy, ..) => {
                status = 1;
                vec![]
            }
            (Mood::Half, 15, _) => {
                status = 3;
                vec![]
            }
            (Mood::Half, 0, 0xc0) => vec![b[8], 3],
            (_, 0, 0xc0) => vec![b[8], 8],
            (_, 2, 0x82) => vec![0, 20, 0, 40],
            (_, 7, 0x80) => vec![0, 230],
            (_, 7, 0x83) => vec![3, 132],
            (_, 7, 0x8b) => vec![0, 1, 1, 44, 50],
            (_, 5, 0x84) => vec![1],
            (_, 0, 0x84) => vec![0, 0],
            (_, 0, 0x86) => vec![1, 0, 0],
            (_, 0, 0x87) => vec![1, 4, 0, 0],
            (_, 15, 0x80) => vec![5, 25, 3, 6, 18],
            (_, 15, 0x81) => vec![b[8], 0, 1, 2, 3, 4, 5, 6, 7, 8],
            (_, 15, 0x82) => vec![b[8], 5, 1, 0, 0, 1, 255, 0, 0],
            (_, 15, 0x84) => vec![b[8], b[9], 0x80],
            (mood, 15, 0x90) => vec![u8::from(mood != Mood::WindowsLights)],
            _ => b[8..8 + b[5] as usize].to_vec(),
        };
        b[0] = status;
        b[5] = reply.len() as u8;
        b[8..].fill(0);
        b[8..8 + reply.len()].copy_from_slice(&reply);
        b[88] = b[2..88].iter().fold(0, |x, y| x ^ y);
        Ok(b)
    }
}
fn listed(pid: u16) -> Vec<Collection> {
    [(3, (1, 2)), (0, (1, 6)), (1, (12, 1))]
        .map(|(interface, usage)| Collection {
            pid,
            interface,
            usage,
        })
        .into()
}
fn facts(pid: Option<u16>) -> Facts {
    Facts {
        app: "UnSynapsed test".into(),
        pid,
        manage_lighting: Some(true),
        ..Default::default()
    }
}
pub(super) fn nobody() -> Identity {
    Identity::new(None, vec![])
}
fn report(mood: Mood) -> (String, Seen) {
    let seen = Seen::default();
    let log = seen.clone();
    let open: Opener = Arc::new(move |pid, guard| {
        Ok(Link {
            pid,
            io: guard(Box::new(Keyboard {
                mood,
                seen: log.clone(),
                last: [0; 90],
            })),
        })
    });
    let text = compose(
        &facts(Some(0x2d7)),
        (Ok(listed(0x2d7)), &Default::default()),
        &open,
        &BTreeSet::new(),
        nobody(),
        Default::default(),
        &mut |_| {},
    );
    (text, seen)
}
fn summary(text: &str) -> &str {
    text.split_once("SUMMARY")
        .unwrap()
        .1
        .split_once("THIS COMPUTER")
        .unwrap()
        .0
}
fn never() -> Opener {
    Arc::new(|pid, _| panic!("{pid:04X} must not be opened"))
}

#[test]
fn a_working_keyboard_fills_every_section() {
    let (text, seen) = report(Mood::Healthy);
    println!("{text}");
    for expected in [
        "UNSYNAPSED DEVICE REPORT",
        "BlackWidow V4 Tenkeyless Hyperspeed · USB 1532:02D7",
        "interface 3 · usage 0001:0002",
        "interface 3 · found",
        "\n  Open\n",
        "yes, read-only",
        "\n  Firmware\n",
        "\n  Settings\n",
        "\n  Lighting\n",
        "Regions     05 19 03 06 12",
        "RESULT  Studio is ready.",
    ] {
        assert!(text.contains(expected), "{expected}\n{text}");
    }
    let top = summary(&text);
    assert!(top.contains("Studio lighting"), "{text}");
    assert!(top.contains("No problem found."), "{text}");
    assert!(text.contains("Device        1.4.0.0"), "{text}");
    assert!(!seen.lock().unwrap().is_empty());
}

#[test]
fn a_silent_keyboard_is_named_quickly() {
    let start = Instant::now();
    let (text, _) = report(Mood::Dead);
    assert!(start.elapsed() < Duration::from_secs(15));
    let top = summary(&text);
    assert!(top.contains("It did not answer."), "{text}");
    assert!(top.contains("asleep, off"), "{text}");
    assert!(text.contains(" 0 answers"), "{text}");
    assert!(!text.contains("\n  Lighting\n"), "{text}");
}

#[test]
fn a_busy_keyboard_points_to_another_program() {
    let (text, _) = report(Mood::Busy);
    assert!(summary(&text).contains("device was busy"), "{text}");
}

#[test]
fn refused_lighting_does_not_hide_the_settings_that_work() {
    let (text, _) = report(Mood::Half);
    let top = summary(&text);
    assert!(top.contains("Works") && top.contains("settings"), "{text}");
    assert!(top.contains("Studio is"), "{text}");
    println!("{text}");
    assert!(top.contains("3 of 10 settings"), "{text}");
    assert!(text.contains("Regions     FAILED"), "{text}");
}

#[test]
fn windows_lighting_is_the_likely_cause() {
    let (text, _) = report(Mood::WindowsLights);
    assert!(
        summary(&text).contains("Windows Dynamic Lighting controls the lights."),
        "{text}"
    );
}

#[test]
fn a_stuck_call_keeps_the_finished_sections_and_stops_later_requests() {
    let (tx, rx) = channel();
    let me = Clean(nobody(), &[]);
    let mut ticks = 0;
    let mut f = Findings::default();
    let mut out = String::new();
    tx.send(Part::Section(
        "Open",
        "  Opened  yes\n".into(),
        Box::new(Findings {
            opened: Some(Ok(())),
            ..Default::default()
        }),
    ))
    .unwrap();
    // The sender stays alive, as it does while a system call hangs.
    collect(
        &rx,
        (0x2d7, Instant::now() + Duration::from_millis(450)),
        &mut f,
        &mut out,
        &me,
        &mut |pid| {
            assert_eq!(pid, Some(0x2d7));
            ticks += 1;
        },
    );
    drop(tx);
    // Fans stay under control meanwhile.
    assert!(ticks >= 3, "{ticks}");
    assert!(f.stuck && matches!(f.opened, Some(Ok(()))));
    assert!(out.contains("Opened  yes") && out.contains("Later checks were skipped"));

    let seen = Seen::default();
    let stop = Arc::new(AtomicBool::new(true));
    let mut io = Watched {
        io: ReadOnly(Box::new(Keyboard {
            mood: Mood::Healthy,
            seen: seen.clone(),
            last: [0; 90],
        })),
        until: Shared::new(Instant::now() + LIGHTING),
        stop: stop.clone(),
        replies: Shared::new(Default::default()),
    };
    let mut read = [0; 90];
    read[7] = 0x82;
    assert!(io.send(&read).is_err() && io.recv().is_err());
    stop.store(false, Ordering::Relaxed);
    assert!(io.send(&read).is_ok());
    let mut write = read;
    write[7] = 2;
    assert!(io.send(&write).unwrap_err().to_string().contains("refused"));
    io.until.set(Instant::now());
    assert_eq!(io.send(&read).unwrap_err().to_string(), SLOW);
    assert_eq!(seen.lock().unwrap().len(), 1);
}

#[test]
fn a_slow_keyboard_ends_within_its_time() {
    let start = Instant::now();
    let (text, _) = report(Mood::Stuck);
    assert!(start.elapsed() < DEVICE + Duration::from_secs(2));
    assert!(text.contains("took too long"), "{text}");
}

#[test]
fn unknown_devices_and_other_protocols_are_listed_but_never_opened() {
    let mut all = listed(0xfffe);
    // A headset, a microphone and a camera have their own protocols.
    let others = [0x57d, 0x53e];
    for pid in others {
        assert!(!PRODUCTS[&pid].common_protocol(), "{pid:04X}");
        all.extend(listed(pid));
    }
    let text = compose(
        &facts(None),
        (Ok(all), &Default::default()),
        &never(),
        &BTreeSet::new(),
        nobody(),
        Default::default(),
        &mut |_| {},
    );
    assert!(text.contains("Unknown Razer device · FFFE"), "{text}");
    assert!(text.contains("not in this version. No command was sent."));
    assert!(text.contains("does not support the device yet"));
    assert_eq!(text.matches("uses its own protocol. The report").count(), 2);
    let block = text
        .split_once("DEVICE DATA 1 -----\n")
        .unwrap()
        .1
        .split_once("----- END")
        .unwrap()
        .0;
    let rows: Vec<serde_json::Value> = block
        .lines()
        .map(|row| serde_json::from_str(row).unwrap())
        .collect();
    assert_eq!(rows[0]["format"], "unsynapsed-device-report");
    assert_eq!(
        (&rows[0]["version"], &rows[0]["devices"]),
        (&1.into(), &3.into())
    );
    assert_eq!(rows[3]["pid"], "FFFE");
    assert_eq!(rows[3]["kind"], "unknown");
    assert!(open(0xfffe, &Routes::new(), &|io| io).is_err());
    assert!(open(0x57d, &Routes::new(), &|io| io).is_err());
}

#[test]
fn a_missing_interface_a_failed_open_and_a_failed_list_are_explained() {
    let deny: Opener =
        Arc::new(|_, _| anyhow::bail!("Unable to open HID device: Access is denied."));
    let run = |list: Result<Vec<Collection>>| {
        compose(
            &facts(Some(0x2d7)),
            (list, &Default::default()),
            &deny,
            &["Razer Synapse"].into(),
            nobody(),
            Default::default(),
            &mut |_| {},
        )
    };
    let text = run(Ok(listed(0x2d7)));
    assert!(summary(&text).contains("Access is denied"), "{text}");
    assert!(summary(&text).contains("Another program uses it"), "{text}");
    assert!(text.contains("Razer Synapse running"));
    let mut few = listed(0x2d7);
    few.retain(|c| c.interface != 3);
    let text = run(Ok(few));
    assert!(text.contains("interface 3 · MISSING"), "{text}");
    assert!(summary(&text).contains("Reconnect it"), "{text}");
    let text = run(Err(anyhow::anyhow!("hidapi stopped")));
    assert!(
        text.contains("USB list      FAILED · hidapi stopped"),
        "{text}"
    );
    assert!(text.contains("DETAILS"));
    assert!(!summary(&text).contains("not connected"), "{text}");
    let text = run(Ok(vec![]));
    assert!(summary(&text).contains("It is not connected."), "{text}");
}

#[test]
fn errors_the_last_start_and_open_failures_carry_nothing_personal() {
    let mut facts = facts(Some(0x2d7));
    facts.names = vec!["Night Raid".into(), "Boss Macro".into()];
    let fail: Opener = Arc::new(|_, _| {
        anyhow::bail!(r"Could not open \\?\hid#vid_1532#7&2a3b&0&0000 for jane at C:\Users\jane\x")
    });
    let text = compose(
        &facts,
        (Ok(listed(0x2d7)), &Default::default()),
        &fail,
        &BTreeSet::new(),
        Identity::new(Some(r"C:\Users\jane".into()), vec!["jane".into()]),
        (
            vec!["5 s ago · 02D7 · Boss Macro failed on PM2143H12345678".into()],
            Some("1 min ago · Failed “Night Raid” for night raid".into()),
        ),
        &mut |_| {},
    );
    for secret in [
        "jane", "Jane", "Raid", "raid", "Boss", "2143", "hid#", "2a3b", "Users",
    ] {
        assert!(!text.contains(secret), "{secret}\n{text}");
    }
    assert!(
        text.contains("5 s ago · 02D7 · [name] failed on [id]"),
        "{text}"
    );
}

#[test]
fn the_file_is_new_and_the_issue_link_carries_no_report() -> Result<()> {
    let folder = tempfile::tempdir()?;
    let path = save_in(folder.path(), "one\ntwo\n", Some(0x2d7))?;
    let name = path.file_name().unwrap().to_str().unwrap();
    assert!(name.starts_with("UnSynapsed-report-02D7-") && name.ends_with(".txt"));
    assert_eq!(std::fs::read_to_string(&path)?.lines().count(), 2);
    assert!(file_name(None).starts_with("UnSynapsed-report-all-"));
    let url = issue_url(Some(0x2d7));
    assert!(url.starts_with(
        "https://github.com/remesis/UnSynapsed/issues/new?title=Problem%20with%20BlackWidow"
    ));
    assert!(crate::launcher::Launch::approve(&url, true).is_ok());
    assert!(!url.contains("1532") && !url.contains("DEVICE"));
    Ok(())
}
