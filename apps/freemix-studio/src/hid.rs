//! HID button-panel input (RC-005): X-keys and similar HID button panels
//! hand the console each button press.
//!
//! Linux reads `/dev/input/event*` devices whose sysfs name looks like an
//! X-keys panel (`X-keys`, `XK-`, or `xkeys`); a scanner thread lists them
//! once a second, so a panel plugged in while Studio runs is read within a
//! second, and each panel is read on its own thread. The parser keeps Linux
//! `EV_KEY` presses and releases; the console's bindings decide what a button
//! does (see `fm_ui_egui::HidBindings`). Other platforms read no panels; the
//! console then reports none.

#[cfg(target_os = "linux")]
use std::collections::BTreeSet;
#[cfg(target_os = "linux")]
use std::fs::{self, File};
#[cfg(target_os = "linux")]
use std::io::Read;
#[cfg(target_os = "linux")]
use std::path::Path;
use std::path::PathBuf;
#[cfg(target_os = "linux")]
use std::sync::mpsc::SyncSender;
use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread;
#[cfg(target_os = "linux")]
use std::time::{Duration, Instant};

use fm_ui_egui::HidInput;
#[cfg(target_os = "linux")]
use fm_ui_model::device_io::{HID_EVENT_BYTES, decode_hid_key, is_xkeys_panel};

use crate::notify::Repaint;

/// Where Linux lists its input devices.
pub(crate) const HID_ROOT: &str = "/dev/input";
/// How often the panels are listed again.
#[cfg(target_os = "linux")]
const SCAN_INTERVAL: Duration = Duration::from_secs(1);
/// Events queued for the console before newer ones are dropped.
const EVENT_CAPACITY: usize = 1_024;
/// What the reader hands the console.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) enum HidEvent {
    /// The panels read now, by name.
    Devices(Vec<String>),
    /// One button press or release.
    #[cfg_attr(not(target_os = "linux"), allow(dead_code))]
    Input(HidInput),
}

/// The running reader; dropping it stops reading the panels.
pub(crate) struct HidReader {
    events: Receiver<HidEvent>,
    stop: Arc<Mutex<bool>>,
}

impl HidReader {
    /// Starts reading the platform's HID button panels; `repaint` wakes the
    /// console when a button changes. `root` is the Linux input directory and
    /// is ignored elsewhere.
    #[cfg_attr(
        not(target_os = "linux"),
        allow(clippy::needless_pass_by_value, unused_variables)
    )]
    pub(crate) fn start(root: PathBuf, repaint: Repaint) -> Self {
        let (sender, events) = mpsc::sync_channel(EVENT_CAPACITY);
        let stop = Arc::new(Mutex::new(false));
        let scanner_stop = Arc::clone(&stop);
        let _ = thread::Builder::new()
            .name("freemix-hid-scan".to_owned())
            .spawn(move || {
                #[cfg(target_os = "linux")]
                scan(&root, &sender, &scanner_stop, &repaint);
                #[cfg(not(target_os = "linux"))]
                {
                    let _ = root;
                    let _ = sender.send(HidEvent::Devices(Vec::new()));
                }
            });
        Self { events, stop }
    }

    /// The next event, if one is queued.
    pub(crate) fn try_recv(&self) -> Result<HidEvent, TryRecvError> {
        self.events.try_recv()
    }
}

impl Drop for HidReader {
    fn drop(&mut self) {
        *self.stop.lock().unwrap_or_else(PoisonError::into_inner) = true;
    }
}

#[cfg(target_os = "linux")]
fn scan(
    root: &std::path::Path,
    events: &SyncSender<HidEvent>,
    stop: &Arc<Mutex<bool>>,
    repaint: &Repaint,
) {
    let mut opened = BTreeSet::new();
    let mut last_devices = Vec::new();
    while !*stop.lock().unwrap_or_else(PoisonError::into_inner) {
        let mut names = Vec::new();
        if let Ok(entries) = fs::read_dir(root) {
            for entry in entries.filter_map(Result::ok) {
                let file_name = entry.file_name();
                let Some(file_name) = file_name.to_str() else {
                    continue;
                };
                if !file_name.starts_with("event") {
                    continue;
                }
                let path = entry.path();
                let name = fs::read_to_string(format!("/sys/class/input/{file_name}/device/name"))
                    .map_or_else(|_| file_name.to_owned(), |name| name.trim().to_owned());
                if !is_xkeys_panel(&name) {
                    continue;
                }
                names.push(name.clone());
                if !opened.insert(path.clone()) {
                    continue;
                }
                let events = events.clone();
                let stop = Arc::clone(stop);
                let repaint = repaint.clone();
                let _ = thread::Builder::new()
                    .name(format!("freemix-hid-{file_name}"))
                    .spawn(move || read_panel(&path, &name, &events, &stop, &repaint));
            }
        }
        names.sort();
        names.dedup();
        if names != last_devices {
            last_devices.clone_from(&names);
            let _ = events.try_send(HidEvent::Devices(names));
            repaint.request_repaint();
        }
        let started = Instant::now();
        while started.elapsed() < SCAN_INTERVAL {
            if *stop.lock().unwrap_or_else(PoisonError::into_inner) {
                return;
            }
            thread::sleep(Duration::from_millis(50));
        }
    }
}

#[cfg(target_os = "linux")]
fn read_panel(
    path: &Path,
    name: &str,
    events: &SyncSender<HidEvent>,
    stop: &Arc<Mutex<bool>>,
    repaint: &Repaint,
) {
    let Ok(mut file) = File::open(path) else {
        return;
    };
    let mut record = [0_u8; HID_EVENT_BYTES];
    while !*stop.lock().unwrap_or_else(PoisonError::into_inner) {
        if file.read_exact(&mut record).is_err() {
            return;
        }
        let Some(input) = decode_hid_key(name, &record) else {
            continue;
        };
        if events.try_send(HidEvent::Input(input)).is_ok() {
            repaint.request_repaint();
        }
    }
}
