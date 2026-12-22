//! Recent device errors, in memory only. Nothing is written to disk.
use std::{
    collections::VecDeque,
    sync::Mutex,
    time::{Duration, Instant},
};

const LIMIT: usize = 30;

struct Entry {
    at: Instant,
    count: u32,
    pid: Option<u16>,
    text: String,
}
#[derive(Default)]
struct Log {
    errors: VecDeque<Entry>,
    lighting: Option<(Instant, String)>,
}
static LOG: Mutex<Log> = Mutex::new(Log {
    errors: VecDeque::new(),
    lighting: None,
});

impl Log {
    fn error(&mut self, pid: Option<u16>, text: &str) {
        if let Some(last) = self.errors.back_mut()
            && last.pid == pid
            && last.text == text
        {
            last.at = Instant::now();
            last.count += 1;
            return;
        }
        if self.errors.len() == LIMIT {
            self.errors.pop_front();
        }
        self.errors.push_back(Entry {
            at: Instant::now(),
            count: 1,
            pid,
            text: text.chars().take(500).collect(),
        });
    }
}

pub fn error(pid: Option<u16>, text: &str) {
    if let Ok(mut log) = LOG.lock() {
        log.error(pid, text);
    }
}
/// The outcome of the last time lighting was started.
pub fn lighting(text: String) {
    if let Ok(mut log) = LOG.lock() {
        log.lighting = Some((Instant::now(), text));
    }
}
fn ago(t: Duration) -> String {
    match t.as_secs() {
        s @ 0..=59 => format!("{s} s ago"),
        s @ 60..=3599 => format!("{} min ago", s / 60),
        s => format!("{} h ago", s / 3600),
    }
}
/// The errors, then the last lighting start. Not yet cleaned.
pub(super) fn recent() -> (Vec<String>, Option<String>) {
    LOG.lock().map(|log| log.lines()).unwrap_or_default()
}
impl Log {
    fn lines(&self) -> (Vec<String>, Option<String>) {
        let errors = self
            .errors
            .iter()
            .map(|e| {
                format!(
                    "{}{}{} · {}",
                    ago(e.at.elapsed()),
                    if e.count > 1 {
                        format!(" ({} times)", e.count)
                    } else {
                        String::new()
                    },
                    e.pid.map_or(String::new(), |id| format!(" · {id:04X}")),
                    e.text
                )
            })
            .collect();
        let lighting = self
            .lighting
            .as_ref()
            .map(|(t, text)| format!("{} · {text}", ago(t.elapsed())));
        (errors, lighting)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn repeats_are_counted_and_old_errors_make_room() {
        let mut log = Log::default();
        for _ in 0..3 {
            log.error(Some(0x2d7), "No reply");
        }
        assert_eq!(log.lines().0, ["0 s ago (3 times) · 02D7 · No reply"]);
        for i in 0..40 {
            log.error(None, &format!("Error {i}"));
        }
        assert_eq!(log.errors.len(), LIMIT);
        assert_eq!(log.errors.back().unwrap().text, "Error 39");
        assert_eq!(ago(Duration::from_secs(7300)), "2 h ago");
    }
}
