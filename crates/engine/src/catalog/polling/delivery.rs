//! One-shot Windows Raw Input diagnostic. Counts delivered mouse packets,
//! not USB transactions or the configured polling rate. Like Razer's tester,
//! use a single Raw Input handle and one-second intervals. Do not register
//! from the desktop process, which owns its own mouse input registration.
use crate::catalog::{
    PRODUCTS,
    onboard::local::raw_wheel::{Receiver, mouse_paths, mouse_sender},
    units,
};
use crate::{matching::windows::target_path, pairing::RECEIVERS};
use anyhow::{Context, Result, bail, ensure};
use std::{
    ptr::{null, null_mut},
    time::{Duration, Instant},
};
use windows_sys::Win32::{
    Foundation::{HWND, RECT},
    Graphics::Gdi::{DEFAULT_GUI_FONT, GetStockObject},
    System::SystemServices::SS_CENTER,
    UI::WindowsAndMessaging::*,
};

const INTERVALS: usize = 10;
const SECOND: Duration = Duration::from_secs(1);

#[derive(Default)]
struct Counter {
    sender: Option<usize>,
    since: Duration,
    warming: bool,
    count: u32,
    samples: Vec<(Duration, u32)>,
}

impl Counter {
    // A receiver can expose several mouse collections. Bind to the one
    // sending reports during movement. Never sum or switch collections.
    fn observe(&mut self, now: Duration, sender: Option<usize>) -> Result<bool> {
        if self.sender.is_none() {
            ensure!(
                now < SECOND * 5,
                "No mouse reports. Check the connection ID and move the mouse."
            );
            if sender.is_some() {
                self.sender = sender;
                self.since = now;
                self.warming = true;
            }
            return Ok(false);
        }
        ensure!(
            sender.is_none() || self.sender == sender,
            "Several mouse inputs active on this device. Retry without pressing buttons."
        );
        // WM_TIMER keeps the test bounded even when motion stops. Use
        // monotonic elapsed time, never assume timer messages are on time.
        let elapsed = now - self.since;
        if elapsed >= SECOND {
            ensure!(
                elapsed < SECOND * 2,
                "Sampling interrupted. Retry the test."
            );
            if self.warming {
                self.warming = false;
            } else {
                self.samples.push((elapsed, self.count));
                if self.samples.len() == INTERVALS {
                    return Ok(true);
                }
            }
            self.count = 0;
            self.since = now;
        }
        self.count += u32::from(sender.is_some());
        Ok(false)
    }

    fn average(&self) -> Result<f64> {
        ensure!(
            self.samples.len() == INTERVALS && self.samples.iter().all(|&(_, count)| count > 0),
            "Incomplete measurement. Keep moving the mouse throughout the test."
        );
        let duration = self.samples.iter().map(|&(elapsed, _)| elapsed).sum();
        let total = self.samples.iter().map(|&(_, count)| count).sum();
        Ok(rate(duration, total))
    }
}

fn rate(elapsed: Duration, count: u32) -> f64 {
    f64::from(count) / elapsed.as_secs_f64()
}

// Windows 11 can coalesce background raw mouse notifications to about
// 125 Hz. A message-only RIDEV_INPUTSINK would measure that ceiling.
fn show_test() -> Result<(Receiver, HWND)> {
    let receiver = Receiver::foreground()?;
    let mut rect = RECT::default();
    // SAFETY: this thread owns the parent. Windows destroys its child
    // with it and retains ownership of the stock font.
    unsafe {
        ensure!(
            GetClientRect(receiver.0, &mut rect) != 0,
            "Cannot size the polling window"
        );
        let label = CreateWindowExW(
            0,
            windows_sys::w!("STATIC"),
            windows_sys::w!(
                "\r\nClick this window to start the mouse test.\r\nThen move the mouse in wide, steady circles."
            ),
            WS_CHILD | WS_VISIBLE | SS_CENTER,
            0,
            0,
            rect.right,
            rect.bottom,
            receiver.0,
            null_mut(),
            null_mut(),
            null(),
        );
        ensure!(!label.is_null(), "Cannot show polling instructions");
        SendMessageW(
            label,
            WM_SETFONT,
            GetStockObject(DEFAULT_GUI_FONT) as usize,
            0,
        );
        ShowWindow(receiver.0, SW_SHOWNORMAL);
        // A launcher can override the first ShowWindow with SW_HIDE.
        // Show the interactive test without forcing a foreground switch.
        if IsWindowVisible(receiver.0) == 0 || IsIconic(receiver.0) != 0 {
            ShowWindow(receiver.0, SW_SHOWNOACTIVATE);
        }
        ensure!(
            IsWindowVisible(receiver.0) != 0 && IsIconic(receiver.0) == 0,
            "Cannot show the mouse test. Run it from an interactive Windows desktop."
        );
        Ok((receiver, label))
    }
}

pub fn run(pid: u16) -> Result<()> {
    ensure!(
        PRODUCTS
            .get(&pid)
            .is_some_and(|p| p.family == "Mouse" && !p.bluetooth)
            || RECEIVERS.iter().any(|r| r.0 == pid),
        "Use the USB connection ID for the mouse, receiver or dock from --inventory"
    );
    let unit = units::unique_usb(pid)?;
    let handles: Vec<_> = mouse_paths()?
        .into_iter()
        .filter(|(_, path)| target_path(path, pid) && units::matches_input(pid, path, unit.token()))
        .map(|(handle, _)| handle as usize)
        .collect();
    ensure!(!handles.is_empty(), "No matching USB mouse input");
    let (receiver, label) = show_test()?;
    eprintln!(
        "USB 1532:{pid:04X}  Activate the test window and move in steady circles for 11 seconds.\n\
        Windows report counts depend on motion. The first second is excluded."
    );
    let mut counter = Counter::default();
    let mut msg = MSG::default();
    let start = Instant::now();
    let mut focused = None;
    loop {
        // SAFETY: receiver owns this thread's message window and timer.
        ensure!(
            unsafe { GetMessageW(&mut msg, receiver.0, 0, 0) } > 0,
            "Mouse input stopped"
        );
        let now = Instant::now();
        let mut sender = None;
        match msg.message {
            WM_INPUT => {
                let handle = mouse_sender(msg.lParam as _);
                // Clean up even when the header could not be read.
                unsafe { DefWindowProcW(msg.hwnd, msg.message, msg.wParam, msg.lParam) };
                ensure!(
                    msg.wParam & 0xff == RIM_INPUT as usize,
                    "Mouse test lost focus"
                );
                let id = handle.context("Cannot identify a mouse report")? as usize;
                sender = handles.contains(&id).then_some(id);
            }
            WM_INPUT_DEVICE_CHANGE
                if msg.wParam == GIDC_REMOVAL as usize
                    && handles.contains(&(msg.lParam as usize)) =>
            {
                bail!("Mouse disconnected during the test")
            }
            WM_CLOSE => bail!("Mouse test stopped"),
            WM_TIMER => (),
            _ => unsafe {
                DispatchMessageW(&msg);
            },
        }
        if unsafe { GetForegroundWindow() } != receiver.0 {
            ensure!(
                focused.is_none() && now - start < SECOND * 45,
                "Keep the polling test window in the foreground. Retry the test."
            );
            continue;
        }
        // The child label belongs to the receiver until it closes. Only
        // repaint at phase changes, outside the ten measured intervals.
        if focused.is_none() {
            unsafe {
                SetWindowTextW(
                    label,
                    windows_sys::w!(
                        "\r\nWaiting for mouse movement.\r\nMove in wide, steady circles for 11 seconds."
                    ),
                );
            }
        }
        if counter.sender.is_none() && sender.is_some() {
            unsafe {
                SetWindowTextW(
                    label,
                    windows_sys::w!(
                        "\r\nMeasuring mouse reports. Keep moving in circles.\r\nDo not click or switch windows until this test closes."
                    ),
                );
            }
        }
        if counter.observe(now - *focused.get_or_insert(now), sender)? {
            break;
        }
    }
    drop(receiver);
    ensure!(
        units::unique_usb(pid)? == unit,
        "USB device changed during the test"
    );
    for (i, &(elapsed, count)) in counter.samples.iter().enumerate() {
        println!(
            "{:2}  {count} reports in {:.3} s  {:.1} Hz",
            i + 1,
            elapsed.as_secs_f64(),
            rate(elapsed, count)
        );
    }
    println!(
        "USB 1532:{pid:04X}  Average Windows delivery  {:.1} Hz",
        counter.average()?
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn polling_excludes_warmup_and_counts_boundary_reports_once() -> Result<()> {
        for hz in [125, 250, 500, 1000, 2000, 4000, 8000] {
            let mut counter = Counter::default();
            assert!(!counter.observe(SECOND, None)?);
            let interval = SECOND / hz;
            for i in 0..11 * hz {
                assert!(!counter.observe(SECOND + interval * i, Some(1))?);
            }
            assert!(counter.observe(SECOND * 12, Some(1))?);
            assert_eq!(counter.samples, [(SECOND, hz); 10]);
            assert_eq!(counter.average()?, f64::from(hz));
        }
        Ok(())
    }

    #[test]
    fn polling_uses_actual_elapsed_time_and_rejects_ambiguous_or_missing_sources() -> Result<()> {
        let mut counter = Counter::default();
        assert!(counter.observe(SECOND * 5, None).is_err());
        counter.observe(Duration::ZERO, Some(1))?;
        counter.observe(SECOND, Some(1))?;
        counter.observe(SECOND * 2, None)?;
        counter.observe(SECOND * 3, None)?;
        assert_eq!(counter.samples, [(SECOND, 1), (SECOND, 0)]);
        assert!(counter.observe(SECOND * 3, Some(2)).is_err());
        assert!(counter.observe(SECOND * 5, Some(1)).is_err());
        assert!(counter.average().is_err());
        counter.samples.resize(INTERVALS, (SECOND, 1000));
        assert!(counter.average().is_err()); // An empty second invalidates the average.
        assert!((rate(Duration::from_millis(1025), 8200) - 8000.).abs() < 1e-6);
        Ok(())
    }
}
