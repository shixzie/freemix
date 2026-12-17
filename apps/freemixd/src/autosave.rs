//! The daemon's periodic rotating project autosave (RC-012).
//!
//! Both daemons share one wall-clock cadence: when due and once the control
//! service is at an idle snapshot boundary, the current durable manifest is
//! snapshotted into the bundle's `autosave/` directory through the
//! persistence worker, retaining [`AUTOSAVE_RETAINED_GENERATIONS`] newest
//! generations. The write runs in the background, so an autosave never
//! delays a frame or a command; a failure is reported and retried on the
//! next interval.

use std::time::{Duration, Instant};

use fm_daemon_journal::DurableStore;
use fm_persistence::{DEFAULT_AUTOSAVE_GENERATIONS, StoredProject};

/// Environment variable naming the automatic autosave interval in whole
/// seconds; `0` disables automatic autosaves. An invalid value is reported
/// and the default is used.
pub(crate) const AUTOSAVE_INTERVAL_ENV: &str = "FREEMIXD_AUTOSAVE_SECONDS";
/// Default interval between automatic autosave generations: five minutes.
pub(crate) const DEFAULT_AUTOSAVE_INTERVAL_SECONDS: u64 = 300;
/// Largest accepted automatic autosave interval, one day.
const MAX_AUTOSAVE_INTERVAL_SECONDS: u64 = 86_400;
/// Generations retained by each automatic autosave write.
pub(crate) const AUTOSAVE_RETAINED_GENERATIONS: usize = DEFAULT_AUTOSAVE_GENERATIONS;

/// The daemon's automatic autosave schedule.
#[derive(Clone, Debug)]
pub(crate) struct DaemonAutosave {
    interval: Option<Duration>,
    retain: usize,
    next_due: Option<Instant>,
}

impl DaemonAutosave {
    /// Reads the interval from the environment, starting the first interval
    /// at `now`.
    pub(crate) fn from_env(now: Instant) -> Self {
        let seconds = match std::env::var(AUTOSAVE_INTERVAL_ENV) {
            Ok(value) => match value.parse::<u64>() {
                Ok(seconds) if seconds <= MAX_AUTOSAVE_INTERVAL_SECONDS => seconds,
                _ => {
                    eprintln!(
                        "FREEMIXD_AUTOSAVE\tv=1\tstatus=invalid_interval\tvalue={value}\tusing={DEFAULT_AUTOSAVE_INTERVAL_SECONDS}"
                    );
                    DEFAULT_AUTOSAVE_INTERVAL_SECONDS
                }
            },
            Err(_) => DEFAULT_AUTOSAVE_INTERVAL_SECONDS,
        };
        Self::new(seconds, AUTOSAVE_RETAINED_GENERATIONS, now)
    }

    /// Schedules an autosave every `seconds` seconds (`0` disables it),
    /// retaining `retain` generations, with the first due at `now + interval`.
    pub(crate) fn new(seconds: u64, retain: usize, now: Instant) -> Self {
        let interval = (seconds > 0).then(|| Duration::from_secs(seconds));
        Self {
            interval,
            retain,
            next_due: interval.and_then(|interval| now.checked_add(interval)),
        }
    }

    /// The configured interval in whole seconds; `0` when automatic autosave
    /// is disabled.
    pub(crate) fn interval_seconds(&self) -> u32 {
        self.interval.map_or(0, |interval| {
            u32::try_from(interval.as_secs()).unwrap_or(u32::MAX)
        })
    }

    /// Writes one background autosave generation when the interval is due,
    /// the store has no background work in flight, and the control service
    /// is at an idle snapshot boundary. Returns whether a generation was
    /// handed to the store.
    pub(crate) fn poll(
        &mut self,
        now: Instant,
        control: &crate::SharedControl,
        store: &dyn DurableStore,
        durable: &StoredProject,
    ) -> bool {
        let Some(interval) = self.interval else {
            return false;
        };
        let Some(due) = self.next_due else {
            return false;
        };
        if now < due || store.busy() {
            return false;
        }
        // Work in flight: retry on a later pass while still due.
        let Ok(snapshot) = control.borrow().idle_engine_snapshot() else {
            return false;
        };
        let project = match crate::command_window::stored_project_checkpoint(durable, &snapshot) {
            Ok(project) => project,
            Err(error) => {
                self.next_due = now.checked_add(interval);
                eprintln!(
                    "FREEMIXD_AUTOSAVE\tv=1\tautosave=failed\tstage=snapshot\trevision={}\terror={error}",
                    durable.position().revision
                );
                return false;
            }
        };
        self.next_due = now.checked_add(interval);
        match store.write_autosave(&project, self.retain) {
            Ok(()) => true,
            Err(error) => {
                eprintln!(
                    "FREEMIXD_AUTOSAVE\tv=1\tautosave=failed\tstage=queue\trevision={}\terror={error}",
                    project.position().revision
                );
                false
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cadence_accepts_a_disabled_interval_and_bounds_the_interval() {
        let now = Instant::now();
        assert_eq!(
            DaemonAutosave::new(0, AUTOSAVE_RETAINED_GENERATIONS, now).interval_seconds(),
            0
        );
        let bounded = DaemonAutosave::new(7, AUTOSAVE_RETAINED_GENERATIONS, now);
        assert_eq!(bounded.interval_seconds(), 7);
        assert!(bounded.next_due.is_some());
    }
}
