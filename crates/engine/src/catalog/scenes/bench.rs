//! Plays a Wave on the connected devices and prints how evenly the frames
//! leave. Run it by hand while UnSynapsed is closed:
//! `cargo test -p unsynapsed-engine --lib time_real_frames -- --ignored --nocapture`
use super::*;
use crate::{
    link::Transport,
    studio::{Layer, Timeline},
};
use std::sync::{Arc, Mutex, mpsc};

type Log = Arc<Mutex<Vec<(Instant, Duration, [u8; 2], u8)>>>;
struct Timed(Box<dyn Transport>, Log);
impl Transport for Timed {
    fn paired_receiver(&self) -> Option<(u16, bool)> {
        self.0.paired_receiver()
    }
    fn send(&mut self, b: &[u8; 90]) -> Result<()> {
        let at = Instant::now();
        let sent = self.0.send(b);
        let took = at.elapsed();
        self.1.lock().unwrap().push((at, took, [b[6], b[7]], 0xee));
        sent
    }
    fn recv(&mut self) -> Result<[u8; 90]> {
        let at = Instant::now();
        let reply = self.0.recv();
        let status = reply.as_ref().map_or(0xff, |b| b[0]);
        self.1
            .lock()
            .unwrap()
            .push((at, at.elapsed(), [0, 0], status));
        reply
    }
}

fn spread(name: &str, mut v: Vec<f32>) {
    if v.is_empty() {
        return println!("    {name}: none");
    }
    v.sort_by(f32::total_cmp);
    let at = |p: f32| v[((v.len() - 1) as f32 * p) as usize];
    println!(
        "    {name}: n {} median {:.1} p90 {:.1} p99 {:.1} max {:.1} ms",
        v.len(),
        at(0.5),
        at(0.9),
        at(0.99),
        at(1.)
    );
}

fn play(pids: &[u16], arrivals: &BTreeMap<u16, Unit>, time: Duration) -> Result<()> {
    println!("== {pids:04x?}");
    let routes = Default::default();
    let mut bank = Bank::default();
    let mut group = Group {
        pid: pids[0],
        slot: 0,
        token: 1,
        targets: BTreeMap::new(),
        panels: BTreeMap::new(),
        replacing: BTreeMap::new(),
        start: Instant::now(),
        takeover: true,
    };
    let layers = Timeline {
        length: 4000,
        level: 80,
        layers: vec![Layer::new(Kind::Wave, 4000)],
        ..Default::default()
    };
    for &pid in pids {
        let model = PRODUCTS[&pid].model;
        let panel = match bank.probe(pid, &routes) {
            Ok(panel) => panel,
            Err(e) => {
                println!("  {pid:04x} skipped: {e:#}");
                continue;
            }
        };
        println!(
            "  {pid:04x} map {:?} {:?}",
            panel.lighting_map(),
            panel.frames_blocked()
        );
        group
            .targets
            .insert(Output::Product(model), Program::Layers(layers.clone()));
        group.panels.insert(model, panel);
    }
    let logs: Mutex<BTreeMap<u16, Log>> = Mutex::default();
    let failed = bank.start_with(&group, &routes, arrivals, |pid| {
        let mut link = open(pid, &routes)?;
        let log = Log::default();
        logs.lock().unwrap().insert(pid, log.clone());
        link.io = Box::new(Timed(link.io, log));
        Ok(link)
    })?;
    println!("  not started: {failed:?}");
    let (_keep, request) = mpsc::channel::<()>();
    let begin = Instant::now();
    let mut ticks = Vec::new();
    let mut late = Vec::new();
    while begin.elapsed() < time {
        let start = Instant::now();
        bank.tick()?;
        let end = Instant::now();
        ticks.push((end - start).as_secs_f32() * 1000.);
        let due = bank.next(start, end);
        // The worker waits the same way.
        while Instant::now() < due {
            let _ = request.try_recv();
            std::thread::sleep(
                due.saturating_duration_since(Instant::now())
                    .min(Duration::from_millis(1)),
            );
        }
        late.push(due.elapsed().as_secs_f32() * 1000.);
    }
    spread("one round", ticks);
    spread("woke late by", late);
    for (pid, log) in logs.into_inner().unwrap() {
        let log = log.lock().unwrap();
        println!("  {pid:04x}");
        let shown: Vec<_> = log
            .iter()
            .filter(|e| e.0 > begin && matches!(e.2, [3, 10] | [15, 2]))
            .map(|e| e.0)
            .collect();
        spread(
            "between frames",
            shown
                .windows(2)
                .map(|w| (w[1] - w[0]).as_secs_f32() * 1000.)
                .collect(),
        );
        let part = |f: fn(&[u8; 2], u8) -> bool| {
            log.iter()
                .filter(|e| e.0 > begin && f(&e.2, e.3))
                .map(|e| e.1.as_secs_f32() * 1000.)
                .collect::<Vec<_>>()
        };
        spread(
            "send row",
            part(|c, s| s == 0xee && matches!(c, [3, 11 | 12] | [15, 3])),
        );
        spread("send question", part(|c, s| s == 0xee && c[1] >= 0x80));
        spread("receive", part(|_, s| s != 0xee));
        let mut kinds = BTreeMap::<_, usize>::new();
        for e in log.iter().filter(|e| e.0 > begin) {
            *kinds.entry((e.2, e.3)).or_default() += 1;
        }
        println!("    {kinds:02x?}");
    }
    bank.stop(None, None, None)
}

#[test]
#[ignore = "lights the connected devices"]
fn time_real_frames() {
    TIMING.store(true, std::sync::atomic::Ordering::Relaxed);
    let found = Scope::primary().run(super::super::units::discover).unwrap();
    let pids: Vec<_> = found
        .usb
        .iter()
        .copied()
        .filter(|&pid| candidate(pid))
        .collect();
    for &pid in &pids {
        if let Err(e) = play(&[pid], &found.arrivals, Duration::from_secs(4)) {
            println!("  {pid:04x} failed: {e:#}");
        }
    }
    if let Err(e) = play(&pids, &found.arrivals, Duration::from_secs(8)) {
        println!("  failed: {e:#}");
    }
}
