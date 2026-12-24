//! One readable file for a bug report. Every device request is a read that
//! this model already gets, behind a transport that refuses writes. Unknown
//! devices are listed and never opened. Nothing is sent anywhere.
pub mod log;
mod passive;
mod privacy;
#[cfg(test)]
mod tests;

use crate::{
    catalog::{self, PRODUCTS, scenes},
    link::{self, Collection, Link, ReadOnly, Transport},
    model::ROUTES,
    pairing::radio::{self, Routes},
};
use anyhow::{Context, Result, ensure};
#[cfg(target_os = "macos")]
pub(crate) use passive::{Bus as MacBus, Hid as MacHid};
use privacy::Identity;
use std::{
    collections::BTreeSet,
    fmt::Write,
    path::PathBuf,
    sync::{
        Arc, Mutex, PoisonError,
        atomic::{AtomicBool, Ordering},
        mpsc::{Receiver, RecvTimeoutError, channel},
    },
    thread,
    time::{Duration, Instant},
};

/// What only the running app or the command line knows.
#[derive(Clone, Default)]
pub struct Facts {
    pub app: String,
    /// Report on this device only.
    pub pid: Option<u16>,
    pub routes: Routes,
    pub manage_lighting: Option<bool>,
    pub game_lighting: Option<bool>,
    /// The app is playing lighting on these models now.
    pub playing: BTreeSet<u16>,
    /// Profile, macro, scene and game names to keep out of the file.
    pub names: Vec<String>,
}
/// Opening a paired device asks its receiver first.
const OPEN: Duration = Duration::from_secs(4);
const FIRMWARE: Duration = Duration::from_secs(2);
const CONTROLS: Duration = Duration::from_secs(6);
const LIGHTING: Duration = Duration::from_secs(8);
/// Listing devices, which opens each of them for a moment.
const LIST: Duration = Duration::from_secs(10);
/// A call into the system that never returns.
const STUCK: Duration = Duration::from_secs(10);
const DEVICE: Duration = Duration::from_secs(20);
const TOTAL: Duration = Duration::from_secs(60);
const SLOW: &str = "Not read: this part took too long";

#[derive(Clone, Copy, Default)]
struct Replies {
    sent: u32,
    answered: u32,
    busy: u32,
}
/// One value that a transport and its owner both change.
#[derive(Clone)]
struct Shared<T>(Arc<Mutex<T>>);
impl<T: Copy> Shared<T> {
    fn new(value: T) -> Self {
        Self(Arc::new(Mutex::new(value)))
    }
    fn get(&self) -> T {
        *self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }
    fn set(&self, value: T) {
        *self.0.lock().unwrap_or_else(PoisonError::into_inner) = value;
    }
}
/// Stops a section at its deadline and counts what came back.
struct Watched {
    io: ReadOnly,
    until: Shared<Instant>,
    stop: Arc<AtomicBool>,
    replies: Shared<Replies>,
}
impl Watched {
    fn check(&self) -> Result<()> {
        ensure!(
            Instant::now() < self.until.get() && !self.stop.load(Ordering::Relaxed),
            SLOW
        );
        Ok(())
    }
}
impl Transport for Watched {
    fn paired_receiver(&self) -> Option<(u16, bool)> {
        self.io.paired_receiver()
    }
    fn send(&mut self, data: &[u8; 90]) -> Result<()> {
        self.check()?;
        self.io.send(data)?;
        let mut n = self.replies.get();
        n.sent += 1;
        self.replies.set(n);
        Ok(())
    }
    fn recv(&mut self) -> Result<[u8; 90]> {
        self.check()?;
        let reply = self.io.recv()?;
        let mut n = self.replies.get();
        match reply[0] {
            1 => n.busy += 1,
            2..=5 => n.answered += 1,
            _ => {}
        }
        self.replies.set(n);
        Ok(reply)
    }
}

/// What the summary needs from one device.
#[derive(Clone, Default)]
struct Findings {
    name: String,
    known: bool,
    common: bool,
    interface_missing: bool,
    opened: Option<Result<(), String>>,
    /// Found through a receiver instead of its own USB entry.
    routed: bool,
    /// The system does not list it at all.
    absent: bool,
    answered: bool,
    silent: bool,
    busy: bool,
    stuck: bool,
    firmware: bool,
    reads: Option<(usize, usize)>,
    studio: Option<String>,
    windows: bool,
    playing: bool,
}
enum Part {
    /// A finished section and everything known so far.
    Section(&'static str, String, Box<Findings>),
    /// Without this, the thread ended early.
    Done,
}
type Opener = Arc<dyn Fn(u16, &Guard) -> Result<Link> + Send + Sync>;

fn line(out: &mut String, name: &str, text: impl std::fmt::Display) {
    let text = text.to_string();
    let mut rows = text.lines();
    let _ = writeln!(out, "  {name:<14}{}", rows.next().unwrap_or_default());
    for row in rows {
        let _ = writeln!(out, "  {:<14}{row}", "");
    }
}
fn title(pid: u16) -> String {
    PRODUCTS.get(&pid).map_or_else(
        || format!("Unknown Razer device · {pid:04X}"),
        |p| format!("{} · {}", p.name, p.connection_id()),
    )
}
fn expected(pid: u16) -> Option<(i32, Option<(u16, u16)>)> {
    if let Some(r) = ROUTES.iter().find(|r| r.pid == pid) {
        return Some((r.interface, Some(r.usage)));
    }
    let p = PRODUCTS.get(&pid)?;
    Some((p.control_interface()?, None))
}
/// Puts the read-only check, the deadline and the counters on a transport.
type Guard = dyn Fn(Box<dyn Transport>) -> Box<dyn Transport>;
fn open(pid: u16, routes: &Routes, guard: &Guard) -> Result<Link> {
    if let Some(&receiver) = routes.get(&pid) {
        return radio::diagnostic_guarded(pid, receiver, guard);
    }
    let mut link = direct(pid)?;
    link.io = guard(link.io);
    Ok(link)
}
fn direct(pid: u16) -> Result<Link> {
    let p = PRODUCTS.get(&pid).context("Unknown device")?;
    if p.dedicated() {
        let r = ROUTES.iter().find(|r| r.pid == pid);
        return Link::connect(r.context("Unknown device")?.id);
    }
    ensure!(p.common_protocol(), "This device uses its own protocol");
    p.open_controls()
}

/// Runs on its own thread, so a call that never returns cannot hold the app.
fn inspect(
    pid: u16,
    mut f: Findings,
    open: &Opener,
    stop: Arc<AtomicBool>,
    emit: impl Fn(&'static str, String, &Findings) -> bool,
) {
    let until = Shared::new(Instant::now() + OPEN);
    let replies = Shared::new(Replies::default());
    let mut out = String::new();
    let guard = {
        let (until, replies) = (until.clone(), replies.clone());
        move |io| -> Box<dyn Transport> {
            Box::new(Watched {
                io: ReadOnly(io),
                until: until.clone(),
                stop: stop.clone(),
                replies: replies.clone(),
            })
        }
    };
    let mut link = match open(pid, &guard) {
        Ok(link) => {
            // The receiver's own answers say nothing about this device.
            replies.set(Replies::default());
            f.opened = Some(Ok(()));
            line(&mut out, "Opened", "yes, read-only");
            link
        }
        Err(e) => {
            line(&mut out, "Opened", format!("FAILED · {e:#}"));
            f.opened = Some(Err(format!("{e:#}")));
            emit("Open", out, &f);
            return;
        }
    };
    if !emit("Open", out, &f) {
        return;
    }
    let limit = |t| until.set(Instant::now() + t);

    let mut out = String::new();
    limit(FIRMWARE);
    let version = catalog::firmware::diagnostic_versions(&mut link);
    f.firmware = version.device.is_some() || version.receiver.is_some();
    let show = |v: Option<catalog::firmware::Version>| {
        v.map_or_else(|| "not reported".into(), |v| v.to_string())
    };
    line(&mut out, "Device", show(version.device));
    if version.receiver.is_some() {
        line(&mut out, "Receiver", show(version.receiver));
    }
    if !emit("Firmware", out, &f) {
        return;
    }

    let mut out = String::new();
    limit(CONTROLS);
    let p = &PRODUCTS[&pid];
    if p.dedicated() {
        mouse(&mut link, &mut out, &mut f);
    } else {
        let (slot, rows) = catalog::report_controls(p, &mut link);
        match slot {
            Ok(Some(id)) => line(&mut out, "Profile", format!("slot {id}")),
            Ok(None) => line(&mut out, "Profile", "one profile"),
            Err(e) => line(&mut out, "Profile", format!("FAILED · {e:#}")),
        }
        let mut good = 0;
        let mut total = 0;
        for (c, value) in rows {
            if matches!(c, catalog::Control::StreamBrightness) {
                continue;
            }
            total += 1;
            match value {
                Ok(v) => {
                    good += 1;
                    line(&mut out, "ok", format!("{} · {}", c.label(), v.display()));
                }
                Err(e) => line(&mut out, "FAILED", format!("{} · {e}", c.label())),
            }
        }
        f.reads = Some((good, total));
        if total == 0 {
            line(&mut out, "Settings", "none on this connection");
        }
    }
    let n = replies.get();
    line(
        &mut out,
        "Replies",
        format!(
            "{} requests, {} answers, {} busy",
            n.sent, n.answered, n.busy
        ),
    );
    f.busy = n.busy > n.answered;
    let nothing = f.reads.is_none_or(|r| r.0 == 0) && !f.firmware;
    // A receiver also answers for a paired device that does not.
    f.silent = !f.busy && n.sent > 0 && nothing && (n.answered == 0 || f.routed);
    f.answered = n.answered > 0 && !f.silent;
    if !emit("Settings", out, &f) || f.silent {
        return;
    }

    let mut out = String::new();
    limit(LIGHTING);
    if p.dedicated() || !scenes::candidate(pid) {
        line(
            &mut out,
            "Studio",
            "no per-device check for this connection",
        );
    } else {
        let text = scenes::check::steps(&mut link);
        f.windows = text.contains("Windows Dynamic Lighting (");
        f.studio = text
            .split_once("RESULT  ")
            .map(|(_, verdict)| verdict.trim().to_owned());
        for row in text.lines().filter(|r| !r.trim().is_empty()) {
            let _ = writeln!(out, "  {row}");
        }
    }
    emit("Lighting", out, &f);
}

/// The dedicated mice have their own reader. Print counts, never names.
fn mouse(link: &mut Link, out: &mut String, f: &mut Findings) {
    match link.snapshot(false) {
        Ok(s) => {
            let slot = match s.slot {
                0 => "FAILED · active slot not read".to_owned(),
                id => format!("slot {id}"),
            };
            line(out, "Profile", slot);
            let mut read = vec![format!("DPI · {} x {}", s.dpi[0], s.dpi[1])];
            if let Some(hz) = s.hz {
                read.push(format!("Polling · {hz} Hz"));
            }
            if let Some(level) = s.battery {
                read.push(format!("Battery · {level}%"));
            }
            if !s.profile.lights.is_empty() {
                read.push(format!("Lighting zones · {}", s.profile.lights.len()));
            }
            let good = read.len();
            for text in read {
                line(out, "ok", text);
            }
            let missing = s.missing_text();
            if !missing.is_empty() {
                line(out, "FAILED", missing);
            }
            f.reads = Some((good, good + s.unavailable.len()));
        }
        Err(e) => {
            line(out, "FAILED", format!("{e:#}"));
            f.reads = Some((0, 1));
        }
    }
}

/// Called about five times a second while the report waits, with the device
/// that is being read. The app keeps its fan control running here.
pub type Tick<'a> = &'a mut dyn FnMut(Option<u16>);

fn wait<T>(
    rx: &Receiver<T>,
    until: Instant,
    pid: Option<u16>,
    tick: &mut dyn FnMut(Option<u16>),
) -> Result<T, RecvTimeoutError> {
    loop {
        tick(pid);
        let left = until.saturating_duration_since(Instant::now());
        match rx.recv_timeout(left.min(Duration::from_millis(200))) {
            Err(RecvTimeoutError::Timeout) if Instant::now() < until => {}
            result => return result,
        }
    }
}
/// Run a system call that may never return.
fn within<T: Send + 'static>(
    limit: Duration,
    tick: &mut dyn FnMut(Option<u16>),
    call: impl FnOnce() -> T + Send + 'static,
) -> Result<T> {
    let (tx, rx) = channel();
    thread::Builder::new()
        .name("device-report-list".into())
        .spawn(move || tx.send(call()))?;
    wait(&rx, Instant::now() + limit, None, tick)
        .map_err(|_| anyhow::anyhow!("The system took too long"))
}

/// Collect sections until the device is done, stuck or out of time.
fn collect(
    rx: &Receiver<Part>,
    (pid, end): (u16, Instant),
    f: &mut Findings,
    out: &mut String,
    me: &Clean,
    tick: &mut dyn FnMut(Option<u16>),
) {
    loop {
        match wait(rx, end.min(Instant::now() + STUCK), Some(pid), tick) {
            Ok(Part::Section(name, text, now)) => {
                *f = *now;
                let _ = write!(out, "\n  {name}\n{}", me.text(&text));
            }
            Ok(Part::Done) => return,
            Err(e) => {
                f.stuck = true;
                out.push_str(if e == RecvTimeoutError::Timeout {
                    "\n  Stopped\n  The device took too long. Later checks were skipped.\n"
                } else {
                    "\n  Stopped\n  The check failed. Later checks were skipped.\n"
                });
                return;
            }
        }
    }
}

struct Clean<'a>(Identity, &'a [String]);
impl Clean<'_> {
    /// Device text. Names never reach it, so common words stay readable.
    fn text(&self, text: &str) -> String {
        let mut clean = self.0.clean(text, &[]);
        if text.ends_with('\n') {
            clean.push('\n');
        }
        clean
    }
    fn message(&self, text: &str) -> String {
        self.0.clean(text, self.1)
    }
}

fn device(
    pid: u16,
    (listed, listing): (&[Collection], bool),
    facts: &Facts,
    opener: &Opener,
    end: Instant,
    me: &Clean,
    tick: &mut dyn FnMut(Option<u16>),
) -> (Findings, String) {
    let mut f = Findings {
        name: title(pid),
        known: PRODUCTS.contains_key(&pid),
        routed: facts.routes.contains_key(&pid),
        playing: PRODUCTS
            .get(&pid)
            .is_some_and(|p| facts.playing.contains(&p.model)),
        ..Default::default()
    };
    let mut out = format!("\n{}\n", f.name);
    let own: Vec<_> = listed.iter().filter(|c| c.pid == pid).collect();
    if own.is_empty() {
        let via = facts.routes.get(&pid);
        line(
            &mut out,
            "Found",
            via.map_or("not in the USB HID list".into(), |rx| {
                format!("through receiver 1532:{rx:04X}")
            }),
        );
    }
    for c in &own {
        line(
            &mut out,
            "Found",
            format!(
                "interface {} · usage {:04X}:{:04X}",
                c.interface, c.usage.0, c.usage.1
            ),
        );
    }
    let Some(p) = PRODUCTS.get(&pid) else {
        line(
            &mut out,
            "Support",
            "not in this version. No command was sent. This is what the system knows.",
        );
        return (f, out);
    };
    if let Some((interface, usage)) = expected(pid).filter(|_| !facts.routes.contains_key(&pid)) {
        let usage = usage.map_or(String::new(), |u| {
            format!(" · usage {:04X}:{:04X}", u.0, u.1)
        });
        // Without a list, nothing shows that the device is gone.
        f.absent = own.is_empty() && listing;
        f.interface_missing = !own.is_empty() && !own.iter().any(|c| c.interface == interface);
        line(
            &mut out,
            "Expected",
            format!(
                "interface {interface}{usage} · {}",
                if own.is_empty() {
                    "not listed"
                } else if f.interface_missing {
                    "MISSING"
                } else {
                    "found"
                }
            ),
        );
    }
    f.common = p.dedicated() || p.common_protocol();
    if !f.common {
        line(
            &mut out,
            "Support",
            "This device uses its own protocol. The report lists only its connection.",
        );
        return (f, out);
    }
    if f.playing {
        line(
            &mut out,
            "Playing",
            "UnSynapsed is playing lighting here now",
        );
    }
    let (tx, rx) = channel();
    let stop = Arc::new(AtomicBool::new(false));
    let flag = stop.clone();
    let open = opener.clone();
    let start = f.clone();
    let spawned =
        thread::Builder::new()
            .name("device-report".into())
            .spawn(catalog::units::scoped(move || {
                inspect(pid, start, &open, flag, |name, text, f| {
                    tx.send(Part::Section(name, text, Box::new(f.clone())))
                        .is_ok()
                });
                let _ = tx.send(Part::Done);
            }));
    match spawned {
        Ok(_) => {
            let end = end.min(Instant::now() + DEVICE);
            collect(&rx, (pid, end), &mut f, &mut out, me, tick);
        }
        Err(e) => line(&mut out, "FAILED", me.text(&e.to_string())),
    }
    stop.store(true, Ordering::Relaxed);
    (f, out)
}

impl Findings {
    fn summary(&self, rivals: &BTreeSet<&'static str>, facts: &Facts) -> String {
        let mut out = format!("{}\n", self.name);
        let mut works = vec![];
        if matches!(self.opened, Some(Ok(()))) {
            works.push("connection".to_owned());
        }
        if self.firmware {
            works.push("firmware version".into());
        }
        if let Some((good, total)) = self.reads.filter(|r| r.0 > 0) {
            works.push(format!("{good} of {total} settings"));
        }
        let studio = self.studio.as_deref().unwrap_or_default();
        if studio.starts_with("Studio is ready") {
            works.push("Studio lighting".into());
        }
        if !works.is_empty() {
            line(&mut out, "Works", works.join(", "));
        }
        let mut problems = vec![];
        if let Some(Err(e)) = &self.opened {
            problems.push(format!("The app could not open it. {e}"));
        }
        if self.absent {
            problems.push("It is not connected.".into());
        }
        if self.silent {
            problems.push("It did not answer.".into());
        } else if let Some((good, total)) = self.reads.filter(|(good, total)| good < total) {
            problems.push(format!(
                "{} of {total} settings could not be read.",
                total - good
            ));
        }
        if studio.contains("blocked") || studio.contains("unavailable") {
            problems.push(studio.to_owned());
        } else if let Some((_, why)) = studio.split_once("Only whole zones") {
            problems.push(format!("Only whole zones{why}"));
        }
        if self.stuck {
            problems.push("The check took too long and was stopped.".into());
        }
        if !problems.is_empty() {
            line(&mut out, "Problem", problems.join("\n"));
        }
        line(&mut out, "Likely cause", self.cause(rivals, facts));
        out
    }
    fn cause(&self, rivals: &BTreeSet<&'static str>, facts: &Facts) -> String {
        if !self.known {
            return "This version does not support the device yet. Attach this file so support can be added.".into();
        }
        if !self.common {
            return "Not checked. This device uses its own protocol.".into();
        }
        if self.absent {
            return "The device is unplugged, off or out of range.".into();
        }
        if self.interface_missing {
            return "The part of the device that the app needs is missing. Reconnect it, or try another USB port or cable.".into();
        }
        if let Some(Err(e)) = &self.opened {
            return if e.contains("No matching USB control") {
                "It was unplugged during the check, or two of this model are connected. Reconnect it, or report from its own page."
            } else if e.contains("Multiple") {
                "Two devices of this model are connected. Connect only one."
            } else if e.contains("Wake") {
                "The device is asleep, off or out of range."
            } else {
                "Another program uses it, or this user has no permission."
            }
            .into();
        }
        if self.busy {
            return "The device was busy. Another program may be talking to it.".into();
        }
        if self.silent || self.stuck {
            return "The device is asleep, off, out of range, or used by another program.".into();
        }
        if facts.manage_lighting == Some(false) {
            return "Manage device lighting is off in UnSynapsed's settings, so lights stay as they are.".into();
        }
        if self.windows {
            return "Windows Dynamic Lighting controls the lights.".into();
        }
        if !rivals.is_empty() {
            return format!(
                "If lights change back, it may be {}. Close it and try again.",
                rivals.iter().copied().collect::<Vec<_>>().join(" or ")
            );
        }
        if self.reads.is_some_and(|(good, total)| good < total)
            || self
                .studio
                .as_ref()
                .is_some_and(|s| !s.starts_with("Studio is ready"))
        {
            return "The device refused some reads or gave unexpected answers. The details show which.".into();
        }
        "No problem found. If the lights look wrong, describe what you see.".into()
    }
}

#[cfg(windows)]
fn windows_version() -> String {
    use windows_sys::{Win32::System::Registry::*, core::w};
    let mut build = [0u16; 16];
    let mut size = std::mem::size_of_val(&build) as u32;
    // SAFETY: the value is read into a fixed buffer of the given size, and
    // only REG_SZ is accepted.
    let rc = unsafe {
        RegGetValueW(
            HKEY_LOCAL_MACHINE,
            w!("SOFTWARE\\Microsoft\\Windows NT\\CurrentVersion"),
            w!("CurrentBuildNumber"),
            RRF_RT_REG_SZ,
            std::ptr::null_mut(),
            build.as_mut_ptr().cast(),
            &mut size,
        )
    };
    let build = String::from_utf16_lossy(&build);
    match build.trim_end_matches('\0').parse::<u32>() {
        Ok(n) if rc == 0 => format!("Windows {} build {n}", if n >= 22000 { 11 } else { 10 }),
        _ => "Windows".into(),
    }
}
fn system() -> String {
    #[cfg(windows)]
    {
        windows_version()
    }
    #[cfg(target_os = "linux")]
    {
        std::fs::read_to_string("/etc/os-release")
            .ok()
            .and_then(|s| {
                s.lines()
                    .find_map(|l| l.strip_prefix("PRETTY_NAME="))
                    .map(|v| v.trim_matches('"').to_owned())
            })
            .unwrap_or_else(|| "Linux".into())
    }
    #[cfg(target_os = "macos")]
    {
        std::process::Command::new("/usr/bin/sw_vers")
            .arg("-productVersion")
            .output()
            .ok()
            .and_then(|o| String::from_utf8(o.stdout).ok())
            .map_or_else(|| "macOS".into(), |v| format!("macOS {}", v.trim()))
    }
}

/// Bump this when a field changes its meaning or goes away.
const FORMAT: u32 = 1;

impl Findings {
    fn data(&self, pid: u16, listed: &[Collection]) -> serde_json::Value {
        serde_json::json!({
            "kind": "known",
            "vid": "1532",
            "pid": format!("{pid:04X}"),
            "name": PRODUCTS.get(&pid).map(|p| p.name),
            "collections": listed.iter().filter(|c| c.pid == pid).map(|c| serde_json::json!({
                "interface": c.interface, "usage_page": c.usage.0, "usage": c.usage.1,
            })).collect::<Vec<_>>(),
            "own_protocol": !self.common,
            "interface_missing": self.interface_missing,
            "opened": self.opened.as_ref().map(Result::is_ok),
            "answered": self.reads.map(|_| self.answered),
            "settings_read": self.reads.map(|r| r.0),
            "settings_total": self.reads.map(|r| r.1),
            "studio_ready": self.studio.as_ref().map(|s| s.starts_with("Studio is ready")),
            "stopped_early": self.stuck,
        })
    }
}

fn compose(
    facts: &Facts,
    (listed, capture): (Result<Vec<Collection>>, &passive::Capture),
    opener: &Opener,
    rivals: &BTreeSet<&'static str>,
    identity: Identity,
    (errors, started): (Vec<String>, Option<String>),
    tick: Tick,
) -> String {
    let me = Clean(identity, &facts.names);
    let mut list_error = None;
    let listed = listed.unwrap_or_else(|e| {
        list_error = Some(me.message(&format!("{e:#}")));
        vec![]
    });
    let nearby: BTreeSet<u16> = listed
        .iter()
        .map(|c| c.pid)
        .chain(facts.routes.keys().copied())
        .chain(capture.unknown())
        .collect();
    let pids = facts.pid.map_or_else(|| nearby.clone(), |pid| [pid].into());
    let mut data = String::new();
    let end = Instant::now() + TOTAL;
    let mut summary = String::new();
    let mut details = String::new();
    for pid in pids {
        let (f, text) = if Instant::now() < end {
            device(
                pid,
                (&listed, list_error.is_none()),
                facts,
                opener,
                end,
                &me,
                tick,
            )
        } else {
            let f = Findings {
                name: title(pid),
                known: PRODUCTS.contains_key(&pid),
                common: true,
                stuck: true,
                ..Default::default()
            };
            (
                f,
                format!("\n{}\n  Not checked: no time left\n", title(pid)),
            )
        };
        summary.push('\n');
        // Open errors are borrowed text as well.
        summary.push_str(&me.text(&f.summary(rivals, facts)));
        details.push_str(&text);
        let row = if f.known {
            f.data(pid, &listed)
        } else {
            let (text, row) = passive::describe(pid, capture, &nearby, &me);
            details.push_str(&text);
            row
        };
        let _ = writeln!(data, "{row}");
    }
    for e in &capture.errors {
        let _ = writeln!(details, "\n  Not complete  {}", me.message(e));
    }
    if summary.is_empty() {
        summary.push_str("\nNo Razer device was found.\n");
    }
    let [y, mo, d, h, mi, ..] = crate::daytime::local().unwrap_or_default();
    let mut out = format!(
        "UNSYNAPSED DEVICE REPORT\n{} · {} · {y}-{mo:02}-{d:02} {h:02}:{mi:02}\n\nSUMMARY\n{summary}",
        facts.app,
        me.text(&system()),
    );
    out.push_str("\nTHIS COMPUTER\n\n");
    if let Some(e) = list_error {
        line(&mut out, "USB list", format!("FAILED · {e}"));
    }
    let state = |v: Option<bool>| match v {
        Some(true) => "on",
        Some(false) => "off",
        None => "not known",
    };
    line(&mut out, "Lighting", state(facts.manage_lighting));
    line(&mut out, "Game lights", state(facts.game_lighting));
    line(
        &mut out,
        "Other apps",
        if rivals.is_empty() {
            "no known lighting programs running".into()
        } else {
            format!(
                "{} running",
                rivals.iter().copied().collect::<Vec<_>>().join(", ")
            )
        },
    );
    line(
        &mut out,
        "Last start",
        started.map_or("no lighting started since the app opened".into(), |s| {
            me.message(&s)
        }),
    );
    if errors.is_empty() {
        line(&mut out, "Errors", "none since the app opened");
    }
    for e in errors {
        line(&mut out, "Error", me.message(&e));
    }
    if let Some(pid) = facts.pid {
        let others: BTreeSet<_> = listed
            .iter()
            .map(|c| c.pid)
            .filter(|&id| id != pid)
            .collect();
        for id in others {
            line(&mut out, "Also found", title(id));
        }
    }
    let _ = write!(out, "\nDETAILS\n{details}");
    let head = serde_json::json!({
        "format": "unsynapsed-device-report",
        "version": FORMAT,
        "app": facts.app,
        "system": me.text(&system()),
        "devices": data.lines().count(),
    });
    let _ = write!(
        out,
        "\nDATA FOR TOOLS\n\n----- BEGIN UNSYNAPSED DEVICE DATA {FORMAT} -----\n{head}\n{data}----- END UNSYNAPSED DEVICE DATA -----\n"
    );
    out.push_str("\nThis file has no serial numbers, user names, folders, or profile, macro and game names.\n");
    out
}

/// Read everything and return the text. This can take over a minute.
pub fn run(facts: &Facts, tick: Tick) -> String {
    let routes = facts.routes.clone();
    let listed = within(LIST, tick, || {
        catalog::units::Scope::Unfiltered.run(link::collections)
    })
    .and_then(|list| list);
    let capture = passive::Capture::read(facts.pid, tick);
    compose(
        facts,
        (listed, &capture),
        &(Arc::new(move |pid, guard: &Guard| open(pid, &routes, guard)) as Opener),
        &scenes::rivals::running(),
        Identity::current(),
        log::recent(),
        tick,
    )
}
/// The paired devices, for a report without the app. Reads receivers only.
pub fn routes() -> Routes {
    within(LIST, &mut |_| {}, || {
        link::connected().map(|usb| radio::discover(&usb).0)
    })
    .and_then(|found| found)
    .unwrap_or_default()
}

/// `UnSynapsed-report-02D7-20261222-1130.txt`
pub fn file_name(pid: Option<u16>) -> String {
    let [y, mo, d, h, mi, s, _] = crate::daytime::local().unwrap_or_default();
    let id = pid.map_or("all".into(), |id| format!("{id:04X}"));
    format!("UnSynapsed-report-{id}-{y:04}{mo:02}{d:02}-{h:02}{mi:02}{s:02}.txt")
}
/// Save to the desktop, or to the current folder without one. Never
/// replaces an existing file.
pub fn save(text: &str, pid: Option<u16>) -> Result<PathBuf> {
    let folder = directories::UserDirs::new()
        .and_then(|d| d.desktop_dir().map(PathBuf::from))
        .filter(|d| d.is_dir())
        .map_or_else(std::env::current_dir, Ok)?;
    save_in(&folder, text, pid)
}
fn save_in(folder: &std::path::Path, text: &str, pid: Option<u16>) -> Result<PathBuf> {
    use std::io::Write as _;
    let path = folder.join(file_name(pid));
    let mut file = std::fs::File::create_new(&path).context("Could not create the report file")?;
    // Older Windows editors need these line endings.
    let text = if cfg!(windows) {
        text.replace('\n', "\r\n")
    } else {
        text.to_owned()
    };
    file.write_all(text.as_bytes())
        .context("Could not write the report file")?;
    Ok(path)
}
/// A new issue with a title and a short form. It carries no device data
/// beyond the product name. The user attaches the file.
pub fn issue_url(pid: Option<u16>) -> String {
    let encode = |s: &str| {
        s.bytes().fold(String::new(), |mut out, b| {
            if b.is_ascii_alphanumeric() || b"-_.".contains(&b) {
                out.push(char::from(b));
            } else {
                let _ = write!(out, "%{b:02X}");
            }
            out
        })
    };
    let name = pid
        .and_then(|id| PRODUCTS.get(&id))
        .map_or("my device", |p| p.name);
    format!(
        "https://github.com/remesis/UnSynapsed/issues/new?title={}&body={}",
        encode(&format!("Problem with {name}")),
        encode(
            "What went wrong?\n\n\nWhat did you expect?\n\n\nDrag the saved report file here:\n\n"
        )
    )
}
