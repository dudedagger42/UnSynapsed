//! Unix children require wait(), even after the launch check has finished.
//! Share one worker and reserve a slot before spawning so a full table or a
//! thread creation failure never leaves an untracked child.
use std::{io, sync::Mutex};

const MAX_CHILDREN: usize = 128;

struct Children<T> {
    live: Vec<T>,
    starting: usize,
    watching: bool,
}
impl<T> Children<T> {
    const fn new() -> Self {
        Self {
            live: Vec::new(),
            starting: 0,
            watching: false,
        }
    }

    fn launch(
        table: &Mutex<Self>,
        watch: impl FnOnce() -> io::Result<()>,
        spawn: impl FnOnce() -> io::Result<T>,
    ) -> io::Result<()> {
        {
            let mut state = table.lock().unwrap_or_else(|e| e.into_inner());
            if state.live.len() + state.starting >= MAX_CHILDREN {
                return Err(io::Error::other(
                    "Too many launched programs are still running.",
                ));
            }
            if !state.watching {
                watch()?;
                state.watching = true;
            }
            state.starting += 1;
        }
        // Process creation must not block a different verification worker.
        let child = spawn();
        let mut state = table.lock().unwrap_or_else(|e| e.into_inner());
        state.starting -= 1;
        state.live.push(child?);
        Ok(())
    }

    fn sweep(&mut self, mut finished: impl FnMut(&mut T) -> bool) -> bool {
        self.live.retain_mut(|child| !finished(child));
        self.watching = self.starting != 0 || !self.live.is_empty();
        self.watching
    }
}

#[cfg(unix)]
pub(super) fn spawn(cmd: &mut std::process::Command) -> io::Result<()> {
    use std::{process::Child, thread, time::Duration};
    static TABLE: Mutex<Children<Child>> = Mutex::new(Children::new());
    let watch = || {
        thread::Builder::new()
            .name("reap applications".into())
            .spawn(|| {
                loop {
                    thread::sleep(Duration::from_millis(500));
                    let mut state = TABLE.lock().unwrap_or_else(|e| e.into_inner());
                    if !state.sweep(|child| match child.try_wait() {
                        Ok(status) => status.is_some(),
                        // Another system handler can already have collected it.
                        // Keep the child for the next pass on transient errors.
                        Err(e) => e.raw_os_error() == Some(libc::ECHILD),
                    }) {
                        break;
                    }
                }
            })?;
        Ok(())
    };
    Children::launch(&TABLE, watch, || cmd.spawn())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn concurrent_starts_share_one_worker_and_never_lose_a_child() -> io::Result<()> {
        let table = Mutex::new(Children::new());
        let once = || panic!("second worker");
        Children::launch(
            &table,
            || Ok(()),
            || {
                // Sweep between reservation and handoff, with no live children.
                assert!(table.lock().unwrap().sweep(|_| true));
                for id in 1..MAX_CHILDREN {
                    Children::launch(&table, once, || Ok(id))?;
                }
                assert!(Children::launch(&table, once, || panic!("over limit")).is_err());
                Ok(0)
            },
        )?;
        let mut state = table.lock().unwrap();
        assert!(state.sweep(|id| *id != 1));
        assert_eq!(state.live, [1]);
        assert!(!state.sweep(|_| true));
        assert!(state.live.is_empty());
        Ok(())
    }

    #[test]
    fn startup_failures_do_not_leak_capacity_or_create_untracked_processes() {
        let table = Mutex::new(Children::<u8>::new());
        let fail = || Err(io::Error::other("no worker"));
        assert!(Children::launch(&table, fail, || panic!("no reaper")).is_err());
        assert!(Children::launch(&table, || Ok(()), || Err(io::Error::other("failed"))).is_err());
        let mut state = table.lock().unwrap();
        assert!(!state.sweep(|_| panic!("child was not started")));
    }
}
