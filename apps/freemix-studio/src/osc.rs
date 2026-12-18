use std::{
    io,
    net::{SocketAddr, UdpSocket},
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicU64, Ordering},
        mpsc::{self, Receiver, SyncSender, TryRecvError, TrySendError},
    },
    thread::{self, JoinHandle},
    time::Duration,
};

use fm_ui_egui::CueKey;
pub(crate) use fm_ui_model::device_workflow::OscName;
use fm_ui_model::device_workflow::{self, OscAction as ModelOscAction, OscCueKey};

use crate::notify::Repaint;

const DATAGRAM_CAPACITY: usize = 128;
const ACTION_CAPACITY: usize = 16;
const READ_TIMEOUT: Duration = Duration::from_millis(25);
/// The first pause after a receive error; each further error in a row
/// doubles it, up to [`MAX_ERROR_BACKOFF`].
const MIN_ERROR_BACKOFF: Duration = Duration::from_millis(10);
const MAX_ERROR_BACKOFF: Duration = Duration::from_secs(1);

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum OscAction {
    SelectPreview(u8),
    Cut,
    Fade,
    AlphaFade,
    Slide,
    Zoom,
    Wipe,
    FadeToBlack {
        active: bool,
    },
    /// `/freemix/switcher/manual/start/<kind>`: a mix token or
    /// `stinger_<slot>` (SW-004).
    StartManualTransition(fm_protocol::TransitionFavoriteEffect),
    /// `/freemix/switcher/manual/position` with one `i` argument, 0 through
    /// 10000 basis points (SW-004).
    SetManualTransitionPosition(fm_protocol::ManualTransitionPosition),
    CommitManualTransition,
    CancelManualTransition,
    /// `/freemix/cue/<key>`: a key of the Cues panel's shown list (RC-017),
    /// or `/freemix/cue/list/<n>/<key>` for the list at 1-based project
    /// order `n`; `/freemix/cue/list/<n>/cue/<m>/<key>` addresses one cue by
    /// its 1-based position. `/freemix/cue/arm` uses the panel's "Fire in"
    /// delay, or its first `i` argument in milliseconds. `go` takes an
    /// optional `i` and `arm` an optional second `i`: the selected input
    /// (RC-004, see [`OscSelected`]).
    Cue(fm_ui_egui::CueKey, OscSelected),
    /// `/freemix/cue/list/<n>/<key>`: a key of the cue list at 1-based
    /// position `n` in the project's list order (RC-017), instead of the
    /// list the Cues panel shows. `/freemix/cue/list/<n>/cue/<m>/<key>`
    /// targets the cue at 1-based position `m` of that list (only `go` and
    /// `arm` apply to a single cue).
    CueList(fm_ui_egui::CueKey, core::num::NonZeroU32, OscSelected),
    /// `/freemix/cue/list/<n>/cue/<m>/<key>`: a key of one cue in list `n`.
    CueAt(
        fm_ui_egui::CueKey,
        core::num::NonZeroU32,
        core::num::NonZeroU32,
        OscSelected,
    ),
    /// `/freemix/user/<name>`: the project shortcut with OSC name `name`
    /// (RC-004), with an optional `i` argument, the selected input, and an
    /// optional `f` argument after it, the control's value from 0.0 to 1.0
    /// (RC-004 dynamic values).
    User(OscName, OscSelected, Option<fm_protocol::FireValue>),
    /// `/freemix/page/<input>/<next|previous|first|last|goto/<page>>`: steps
    /// the paged input at that 1-based bank position (IN-014).
    Page(core::num::NonZeroU32, fm_protocol::PagedNavigation),
}

/// The input an OSC fire selects (RC-004): its 1-based number in the
/// input bank, as `/freemix/switcher/preview/<n>` numbers inputs. `None`
/// fires with this console's own selection.
pub(crate) type OscSelected = Option<core::num::NonZeroU32>;

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub(crate) struct OscCounters {
    pub(crate) malformed: u64,
    pub(crate) rejected: u64,
    pub(crate) overflow: u64,
    pub(crate) failed: u64,
}

#[derive(Default)]
struct SharedCounters {
    malformed: AtomicU64,
    rejected: AtomicU64,
    overflow: AtomicU64,
    failed: AtomicU64,
    /// Whether the worker still receives; cleared however it exits.
    listening: AtomicBool,
}

/// Clears [`SharedCounters::listening`] when the worker exits, even by a
/// panic, so a dead listener shows instead of silently ignoring OSC.
struct ListeningGuard<'a>(&'a AtomicBool);

impl Drop for ListeningGuard<'_> {
    fn drop(&mut self) {
        self.0.store(false, Ordering::Release);
    }
}

pub(crate) struct OscReceiver {
    actions: Receiver<OscAction>,
    counters: Arc<SharedCounters>,
    cancel: Arc<AtomicBool>,
    wake_socket: UdpSocket,
    local_address: SocketAddr,
    repaint: Repaint,
    worker: Option<JoinHandle<()>>,
}

impl OscReceiver {
    /// Listens on loopback `address`. Each queued action wakes `repaint`'s
    /// UI, which drains the queue in its next frame: OSC must not wait for
    /// an unrelated repaint, nor overflow while the console is idle.
    pub(crate) fn bind(address: SocketAddr, repaint: Repaint) -> io::Result<Self> {
        validate_listen_address(address)?;
        let socket = UdpSocket::bind(address)?;
        socket.set_read_timeout(Some(READ_TIMEOUT))?;
        let local_address = socket.local_addr()?;
        let wake_socket = socket.try_clone()?;
        let (action_sender, actions) = mpsc::sync_channel(ACTION_CAPACITY);
        let counters = Arc::new(SharedCounters::default());
        counters.listening.store(true, Ordering::Release);
        let cancel = Arc::new(AtomicBool::new(false));
        let worker_counters = Arc::clone(&counters);
        let worker_cancel = Arc::clone(&cancel);
        let worker_repaint = repaint.clone();
        let worker = thread::Builder::new()
            .name("freemix-osc".to_owned())
            .spawn(move || {
                let _listening = ListeningGuard(&worker_counters.listening);
                receive_loop(
                    &mut |datagram| socket.recv_from(datagram),
                    &mut thread::sleep,
                    &action_sender,
                    &worker_counters,
                    &worker_cancel,
                    &worker_repaint,
                );
            })?;

        Ok(Self {
            actions,
            counters,
            cancel,
            wake_socket,
            local_address,
            repaint,
            worker: Some(worker),
        })
    }

    /// Asks for another UI frame, for actions still queued after a drain.
    pub(crate) fn request_repaint(&self) {
        self.repaint.request_repaint();
    }

    #[cfg(test)]
    pub(crate) fn local_addr(&self) -> SocketAddr {
        self.local_address
    }

    pub(crate) fn try_recv(&self) -> Result<OscAction, TryRecvError> {
        self.actions.try_recv()
    }

    pub(crate) fn counters(&self) -> OscCounters {
        OscCounters {
            malformed: self.counters.malformed.load(Ordering::Relaxed),
            rejected: self.counters.rejected.load(Ordering::Relaxed),
            overflow: self.counters.overflow.load(Ordering::Relaxed),
            failed: self.counters.failed.load(Ordering::Relaxed),
        }
    }

    /// Whether the listener still receives OSC. A receive error only
    /// pauses it; it stops for good only if its worker exits, which the
    /// operator must see.
    pub(crate) fn is_listening(&self) -> bool {
        self.counters.listening.load(Ordering::Acquire)
    }

    pub(crate) fn shutdown(mut self) -> thread::Result<()> {
        self.stop()
    }

    fn stop(&mut self) -> thread::Result<()> {
        let Some(worker) = self.worker.take() else {
            return Ok(());
        };
        self.cancel.store(true, Ordering::Release);
        let _ = self.wake_socket.send_to(&[], self.local_address);
        worker.join()
    }
}

impl Drop for OscReceiver {
    fn drop(&mut self) {
        let _ = self.stop();
    }
}

fn validate_listen_address(address: SocketAddr) -> io::Result<()> {
    if address.ip().is_loopback() && address.port() != 0 {
        Ok(())
    } else {
        Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "OSC listen address must be loopback with a nonzero port",
        ))
    }
}

/// Reads one datagram into the buffer: its length and sender.
type ReceiveFn<'a> = dyn FnMut(&mut [u8]) -> io::Result<(usize, SocketAddr)> + 'a;

/// Receives datagrams until `cancel` is set or the UI drops its queue.
/// An interrupted receive retries at once; any other error is counted,
/// logged once per run of errors, and retried after a growing `pause`, so
/// a transient socket fault never kills the listener.
fn receive_loop(
    receive: &mut ReceiveFn<'_>,
    pause: &mut dyn FnMut(Duration),
    actions: &SyncSender<OscAction>,
    counters: &SharedCounters,
    cancel: &AtomicBool,
    repaint: &Repaint,
) {
    let mut datagram = [0_u8; DATAGRAM_CAPACITY];
    let mut backoff: Option<Duration> = None;
    while !cancel.load(Ordering::Acquire) {
        match receive(&mut datagram) {
            Ok((length, sender)) => {
                backoff = None;
                if cancel.load(Ordering::Acquire) {
                    break;
                }
                if !sender.ip().is_loopback() {
                    counters.rejected.fetch_add(1, Ordering::Relaxed);
                    continue;
                }
                let Ok(action) = decode(&datagram[..length]) else {
                    counters.malformed.fetch_add(1, Ordering::Relaxed);
                    continue;
                };
                match actions.try_send(action) {
                    Ok(()) => repaint.request_repaint(),
                    Err(TrySendError::Full(_)) => {
                        counters.overflow.fetch_add(1, Ordering::Relaxed);
                    }
                    Err(TrySendError::Disconnected(_)) => break,
                }
            }
            Err(error)
                if matches!(
                    error.kind(),
                    io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut
                ) =>
            {
                backoff = None;
            }
            Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
            Err(error) => {
                counters.failed.fetch_add(1, Ordering::Relaxed);
                let delay = backoff.map_or(MIN_ERROR_BACKOFF, |previous| {
                    previous.saturating_mul(2).min(MAX_ERROR_BACKOFF)
                });
                if backoff.is_none() {
                    eprintln!("freemix-studio: OSC receive failed, retrying: {error}");
                }
                backoff = Some(delay);
                pause(delay);
            }
        }
    }
}

/// Maps the model's OSC cue key onto the console's [`CueKey`].
const fn cue_key(key: OscCueKey) -> CueKey {
    match key {
        OscCueKey::Go => CueKey::Go,
        OscCueKey::Previous => CueKey::Previous,
        OscCueKey::Next => CueKey::Next,
        OscCueKey::Stop => CueKey::Stop,
        OscCueKey::Reset => CueKey::Reset,
        OscCueKey::Arm => CueKey::Arm,
        OscCueKey::ArmIn(in_ms) => CueKey::ArmIn(in_ms),
        OscCueKey::Disarm => CueKey::Disarm,
    }
}

/// Decodes one OSC datagram through the shared model contract.
fn decode(datagram: &[u8]) -> Result<OscAction, ()> {
    let action = device_workflow::decode_osc(datagram).map_err(|_| ())?;
    Ok(match action {
        ModelOscAction::SelectPreview(number) => OscAction::SelectPreview(number),
        ModelOscAction::Cut => OscAction::Cut,
        ModelOscAction::Fade => OscAction::Fade,
        ModelOscAction::AlphaFade => OscAction::AlphaFade,
        ModelOscAction::Slide => OscAction::Slide,
        ModelOscAction::Zoom => OscAction::Zoom,
        ModelOscAction::Wipe => OscAction::Wipe,
        ModelOscAction::FadeToBlack { active } => OscAction::FadeToBlack { active },
        ModelOscAction::StartManualTransition(effect) => OscAction::StartManualTransition(effect),
        ModelOscAction::SetManualTransitionPosition(position) => {
            OscAction::SetManualTransitionPosition(position)
        }
        ModelOscAction::CommitManualTransition => OscAction::CommitManualTransition,
        ModelOscAction::CancelManualTransition => OscAction::CancelManualTransition,
        ModelOscAction::Cue(key, selected) => OscAction::Cue(cue_key(key), selected),
        ModelOscAction::CueList(key, list, selected) => {
            OscAction::CueList(cue_key(key), list, selected)
        }
        ModelOscAction::CueAt(key, list, cue, selected) => {
            OscAction::CueAt(cue_key(key), list, cue, selected)
        }
        ModelOscAction::User(name, selected, value) => OscAction::User(name, selected, value),
        ModelOscAction::Page(input, navigation) => OscAction::Page(input, navigation),
    })
}

#[cfg(test)]
mod tests {
    use std::{
        net::UdpSocket,
        sync::{Arc, atomic::Ordering},
        thread::sleep,
        time::{Duration, Instant},
    };

    use crate::notify::{CountingRepaint, Repaint};

    use super::{
        CueKey, DATAGRAM_CAPACITY, ListeningGuard, MAX_ERROR_BACKOFF, MIN_ERROR_BACKOFF, OscAction,
        OscReceiver, SharedCounters, decode, receive_loop,
    };

    /// An interrupted receive retries at once and other errors back off
    /// and retry: neither stops the listener, which still decodes the next
    /// datagram. A good datagram resets the backoff.
    #[test]
    fn receive_errors_back_off_and_never_stop_the_listener() {
        use std::{
            io,
            net::SocketAddr,
            sync::{atomic::AtomicBool, mpsc},
        };
        let loopback: SocketAddr = "127.0.0.1:9000".parse().unwrap();
        let cut = message("/freemix/switcher/cut");
        let fade = message("/freemix/switcher/fade");
        let errors = |kind| Err::<Vec<u8>, _>(io::Error::from(kind));
        let mut script = vec![
            errors(io::ErrorKind::Interrupted),
            errors(io::ErrorKind::ConnectionRefused),
            errors(io::ErrorKind::Other),
            Ok(cut),
            errors(io::ErrorKind::Interrupted),
            errors(io::ErrorKind::ConnectionReset),
            Ok(fade),
        ];
        script.extend((0..12).map(|_| errors(io::ErrorKind::Other)));
        script.reverse();
        let counters = SharedCounters::default();
        let cancel = AtomicBool::new(false);
        let (sender, actions) = mpsc::sync_channel(4);
        let (repaint, _) = CountingRepaint::pair();
        let mut pauses = Vec::new();
        receive_loop(
            &mut |datagram| {
                let Some(next) = script.pop() else {
                    cancel.store(true, Ordering::Release);
                    return Err(io::ErrorKind::TimedOut.into());
                };
                let bytes = next?;
                datagram[..bytes.len()].copy_from_slice(&bytes);
                Ok((bytes.len(), loopback))
            },
            &mut |delay| pauses.push(delay),
            &sender,
            &counters,
            &cancel,
            &repaint,
        );
        assert_eq!(
            actions.try_iter().collect::<Vec<_>>(),
            [OscAction::Cut, OscAction::Fade]
        );
        // Interrupted receives are neither counted nor paused for.
        assert_eq!(counters.failed.load(Ordering::Relaxed), 15);
        let ms = |ms| Duration::from_millis(ms);
        let mut expected = vec![ms(10), ms(20), ms(10)];
        expected.extend([10, 20, 40, 80, 160, 320, 640].map(ms));
        expected.extend([MAX_ERROR_BACKOFF; 5]);
        assert_eq!(pauses, expected);
        assert_eq!(pauses[0], MIN_ERROR_BACKOFF);
    }

    /// A receiver on a free loopback port. The receiver takes no port 0, so
    /// the port comes from a probe socket that is closed before the
    /// receiver binds it; on a busy host another test can take the port in
    /// between, and then another free port is tried.
    fn bind_free_port(repaint: &Repaint) -> OscReceiver {
        let mut attempts = 0;
        loop {
            let address = UdpSocket::bind("127.0.0.1:0")
                .unwrap()
                .local_addr()
                .unwrap();
            match OscReceiver::bind(address, repaint.clone()) {
                Ok(receiver) => return receiver,
                Err(error) if error.kind() == std::io::ErrorKind::AddrInUse && attempts < 20 => {
                    attempts += 1;
                }
                Err(error) => panic!("cannot bind the OSC receiver on {address}: {error}"),
            }
        }
    }

    /// A worker that exits, even by a panic, clears the listening flag the
    /// console shows.
    #[test]
    fn a_dead_listener_is_reported() {
        let (repaint, _) = CountingRepaint::pair();
        let receiver = bind_free_port(&repaint);
        assert!(receiver.is_listening());
        let counters = Arc::clone(&receiver.counters);
        receiver.shutdown().unwrap();
        assert!(!counters.listening.load(Ordering::Acquire));

        let counters = Arc::new(SharedCounters::default());
        counters.listening.store(true, Ordering::Release);
        let worker = Arc::clone(&counters);
        let panicked = std::thread::spawn(move || {
            let _listening = ListeningGuard(&worker.listening);
            panic!("worker fault");
        })
        .join();
        assert!(panicked.is_err());
        assert!(!counters.listening.load(Ordering::Acquire));
    }

    /// A queued action wakes the UI: an idle console (no monitor timers, no
    /// state traffic) must not hold an OSC GO until something else repaints.
    #[test]
    fn a_queued_action_wakes_the_ui() {
        let (repaint, wakes) = CountingRepaint::pair();
        let receiver = bind_free_port(&repaint);
        let sender = UdpSocket::bind("127.0.0.1:0").unwrap();
        sender
            .send_to(&message("/freemix/switcher/cut"), receiver.local_addr())
            .unwrap();
        let deadline = Instant::now() + Duration::from_secs(2);
        let action = loop {
            if let Ok(action) = receiver.try_recv() {
                break Some(action);
            }
            if Instant::now() >= deadline {
                break None;
            }
            sleep(Duration::from_millis(5));
        };
        assert_eq!(action, Some(OscAction::Cut));
        assert!(wakes.load(Ordering::SeqCst) >= 1, "the UI was not woken");
        // A malformed datagram wakes nothing.
        let woken = wakes.load(Ordering::SeqCst);
        sender.send_to(b"/freemix", receiver.local_addr()).unwrap();
        let deadline = Instant::now() + Duration::from_secs(2);
        while receiver.counters().malformed == 0 && Instant::now() < deadline {
            sleep(Duration::from_millis(5));
        }
        assert_eq!(receiver.counters().malformed, 1);
        assert_eq!(wakes.load(Ordering::SeqCst), woken);
    }

    #[test]
    fn osc_decoder_accepts_only_the_exact_action_contract() {
        for input in 1..=8 {
            let address = format!("/freemix/switcher/preview/{input}");
            assert_eq!(
                decode(&message(&address)),
                Ok(OscAction::SelectPreview(input))
            );
        }
        let cases = [
            ("/freemix/switcher/cut", OscAction::Cut),
            ("/freemix/switcher/fade", OscAction::Fade),
            ("/freemix/switcher/alpha-fade", OscAction::AlphaFade),
            ("/freemix/switcher/slide", OscAction::Slide),
            ("/freemix/switcher/zoom", OscAction::Zoom),
            ("/freemix/switcher/wipe", OscAction::Wipe),
            (
                "/freemix/switcher/ftb/live",
                OscAction::FadeToBlack { active: false },
            ),
            (
                "/freemix/switcher/ftb/black",
                OscAction::FadeToBlack { active: true },
            ),
            (
                "/freemix/switcher/manual/commit",
                OscAction::CommitManualTransition,
            ),
            (
                "/freemix/switcher/manual/cancel",
                OscAction::CancelManualTransition,
            ),
        ];
        for (address, action) in cases {
            assert_eq!(decode(&message(address)), Ok(action));
        }
        // IN-014: `/freemix/page/<input>/<step>` steps a paged input; a
        // goto names its zero-based page in the address and takes no
        // argument.
        for (address, action) in [
            (
                "/freemix/page/3/next",
                OscAction::Page(
                    core::num::NonZeroU32::new(3).unwrap(),
                    fm_protocol::PagedNavigation::Next,
                ),
            ),
            (
                "/freemix/page/12/previous",
                OscAction::Page(
                    core::num::NonZeroU32::new(12).unwrap(),
                    fm_protocol::PagedNavigation::Previous,
                ),
            ),
            (
                "/freemix/page/1/first",
                OscAction::Page(
                    core::num::NonZeroU32::new(1).unwrap(),
                    fm_protocol::PagedNavigation::First,
                ),
            ),
            (
                "/freemix/page/8/last",
                OscAction::Page(
                    core::num::NonZeroU32::new(8).unwrap(),
                    fm_protocol::PagedNavigation::Last,
                ),
            ),
            (
                "/freemix/page/2/goto/7",
                OscAction::Page(
                    core::num::NonZeroU32::new(2).unwrap(),
                    fm_protocol::PagedNavigation::Goto(7),
                ),
            ),
        ] {
            assert_eq!(decode(&message(address)), Ok(action));
        }
        for address in [
            "/freemix/page/0/next",
            "/freemix/page/3",
            "/freemix/page/3/",
            "/freemix/page/3/Next",
            "/freemix/page/3/goto",
            "/freemix/page/3/goto/10000",
            "/freemix/page/3/goto/-1",
            "/freemix/page/3/next/1",
        ] {
            assert_eq!(decode(&message(address)), Err(()), "{address}");
        }
        assert_eq!(
            decode(&with_types(
                "/freemix/page/3/next",
                ",i",
                &1_i32.to_be_bytes()
            )),
            Err(())
        );
    }

    /// RC-004: `/freemix/user/<name>` names a project shortcut by its OSC
    /// name, with an optional selected input.
    #[test]
    fn osc_decoder_accepts_user_shortcut_names() {
        let longest = "a".repeat(fm_protocol::MAX_SHORTCUT_OSC_BYTES);
        for name in ["lower-third", "s_1", "9", longest.as_str()] {
            let Ok(OscAction::User(decoded, None, None)) =
                decode(&message(&format!("/freemix/user/{name}")))
            else {
                panic!("{name} was not decoded");
            };
            assert_eq!(decoded.as_str(), name);
        }
        let too_long = format!("/freemix/user/{longest}a");
        for datagram in [
            message("/freemix/user/"),
            message("/freemix/user/Intro"),
            message("/freemix/user/in/tro"),
            message("/freemix/user/in tro"),
            message(&too_long),
            with_types("/freemix/user/intro", ",i", &0_i32.to_be_bytes()),
            with_types("/freemix/user/intro", ",i", &(-1_i32).to_be_bytes()),
            with_types("/freemix/user/intro", ",i", &[0, 0, 1]),
            with_types("/freemix/user/intro", ",ii", &[0, 0, 0, 1, 0, 0, 0, 1]),
            with_types("/freemix/user/intro", ",f", &1.5_f32.to_be_bytes()),
            with_types("/freemix/user/intro", ",f", &(-0.1_f32).to_be_bytes()),
            with_types("/freemix/user/intro", ",f", &f32::NAN.to_be_bytes()),
            with_types("/freemix/user/intro", ",f", &[0, 0, 0]),
            with_types("/freemix/user/intro", ",fi", &[0; 8]),
            with_types("/freemix/user/intro", ",ff", &[0; 8]),
            with_types("/freemix/user/intro", ",if", &3_i32.to_be_bytes()),
        ] {
            assert_eq!(decode(&datagram), Err(()));
        }
        // RC-004: one `i` argument selects input 3 for the fire.
        let Ok(OscAction::User(name, selected, None)) = decode(&with_types(
            "/freemix/user/intro",
            ",i",
            &3_i32.to_be_bytes(),
        )) else {
            panic!("a fire with a selected input was not decoded");
        };
        assert_eq!(name.as_str(), "intro");
        assert_eq!(selected, core::num::NonZeroU32::new(3));
        let Ok(OscAction::User(_, selected, None)) = decode(&message("/freemix/user/intro")) else {
            panic!("a bare fire was not decoded");
        };
        assert_eq!(selected, None);
        // RC-004 dynamic values: an `f` argument is the control's value,
        // alone or after the selected input.
        let Ok(OscAction::User(_, None, value)) = decode(&with_types(
            "/freemix/user/intro",
            ",f",
            &0.25_f32.to_be_bytes(),
        )) else {
            panic!("a fire with a value was not decoded");
        };
        assert_eq!(value, fm_protocol::FireValue::new(250));
        let mut both = 2_i32.to_be_bytes().to_vec();
        both.extend_from_slice(&1.0_f32.to_be_bytes());
        let Ok(OscAction::User(_, selected, value)) =
            decode(&with_types("/freemix/user/intro", ",if", &both))
        else {
            panic!("a fire with a selection and a value was not decoded");
        };
        assert_eq!(selected, core::num::NonZeroU32::new(2));
        assert_eq!(value, fm_protocol::FireValue::new(1_000));
    }

    /// RC-017: the Cues panel's keys, and `arm`'s optional delay.
    #[test]
    fn osc_decoder_accepts_the_cue_keys() {
        for (address, key) in [
            ("/freemix/cue/go", CueKey::Go),
            ("/freemix/cue/previous", CueKey::Previous),
            ("/freemix/cue/next", CueKey::Next),
            ("/freemix/cue/stop", CueKey::Stop),
            ("/freemix/cue/reset", CueKey::Reset),
            ("/freemix/cue/arm", CueKey::Arm),
            ("/freemix/cue/disarm", CueKey::Disarm),
        ] {
            assert_eq!(decode(&message(address)), Ok(OscAction::Cue(key, None)));
        }
        assert_eq!(
            decode(&with_types(
                "/freemix/cue/arm",
                ",i",
                &30_000_i32.to_be_bytes()
            )),
            Ok(OscAction::Cue(CueKey::ArmIn(30_000), None))
        );
        // RC-004: GO's one `i` and arm's second `i` select an input.
        let input = core::num::NonZeroU32::new(2);
        assert_eq!(
            decode(&with_types("/freemix/cue/go", ",i", &2_i32.to_be_bytes())),
            Ok(OscAction::Cue(CueKey::Go, input))
        );
        let mut arguments = 30_000_i32.to_be_bytes().to_vec();
        arguments.extend_from_slice(&2_i32.to_be_bytes());
        assert_eq!(
            decode(&with_types("/freemix/cue/arm", ",ii", &arguments)),
            Ok(OscAction::Cue(CueKey::ArmIn(30_000), input))
        );
        let longest = i32::try_from(fm_protocol::MAX_CUE_ARM_MS).unwrap();
        for datagram in [
            with_types("/freemix/cue/arm", ",i", &0_i32.to_be_bytes()),
            with_types("/freemix/cue/arm", ",i", &(-5_i32).to_be_bytes()),
            with_types("/freemix/cue/arm", ",i", &(longest + 1).to_be_bytes()),
            with_types("/freemix/cue/arm", ",f", &[0, 0, 0, 0]),
            with_types("/freemix/cue/arm", ",i", &[0, 0, 1]),
            with_types("/freemix/cue/go", ",i", &0_i32.to_be_bytes()),
            with_types("/freemix/cue/go", ",ii", &[0, 0, 0, 1, 0, 0, 0, 1]),
            with_types("/freemix/cue/next", ",i", &[0, 0, 0, 1]),
            with_types("/freemix/cue/arm", ",ii", &[0, 0, 0, 1, 0, 0, 0, 0]),
            with_types("/freemix/cue/arm", ",ii", &[0, 0, 0, 1, 0, 0, 0]),
            message("/freemix/cue/GO"),
            message("/freemix/cue"),
        ] {
            assert_eq!(decode(&datagram), Err(()));
        }
    }

    /// RC-017: a cue key may name its list by 1-based project order.
    #[test]
    fn osc_decoder_accepts_list_addressed_cue_keys() {
        let list = core::num::NonZeroU32::new(2).unwrap();
        for (address, key) in [
            ("/freemix/cue/list/2/go", CueKey::Go),
            ("/freemix/cue/list/2/previous", CueKey::Previous),
            ("/freemix/cue/list/2/next", CueKey::Next),
            ("/freemix/cue/list/2/stop", CueKey::Stop),
            ("/freemix/cue/list/2/reset", CueKey::Reset),
            ("/freemix/cue/list/2/arm", CueKey::Arm),
            ("/freemix/cue/list/2/disarm", CueKey::Disarm),
        ] {
            assert_eq!(
                decode(&message(address)),
                Ok(OscAction::CueList(key, list, None))
            );
        }
        // GO takes an optional selected input; arm an optional delay and then
        // an optional selected input.
        assert_eq!(
            decode(&with_types(
                "/freemix/cue/list/2/go",
                ",i",
                &3_i32.to_be_bytes()
            )),
            Ok(OscAction::CueList(
                CueKey::Go,
                list,
                core::num::NonZeroU32::new(3)
            ))
        );
        assert_eq!(
            decode(&with_types(
                "/freemix/cue/list/2/arm",
                ",i",
                &30_000_i32.to_be_bytes()
            )),
            Ok(OscAction::CueList(CueKey::ArmIn(30_000), list, None))
        );
        let mut arguments = 30_000_i32.to_be_bytes().to_vec();
        arguments.extend_from_slice(&3_i32.to_be_bytes());
        assert_eq!(
            decode(&with_types("/freemix/cue/list/2/arm", ",ii", &arguments)),
            Ok(OscAction::CueList(
                CueKey::ArmIn(30_000),
                list,
                core::num::NonZeroU32::new(3)
            ))
        );
        for datagram in [
            message("/freemix/cue/list/0/go"),
            message("/freemix/cue/list/x/go"),
            message("/freemix/cue/list/2/GO"),
            message("/freemix/cue/list/2"),
            message("/freemix/cue/list/2/next/extra"),
            with_types("/freemix/cue/list/2/next", ",i", &[0, 0, 0, 1]),
            with_types("/freemix/cue/list/2/go", ",ii", &[0, 0, 0, 1, 0, 0, 0, 1]),
            with_types("/freemix/cue/list/2/arm", ",i", &0_i32.to_be_bytes()),
            with_types("/freemix/cue/list/2/arm", ",f", &[0, 0, 0, 0]),
        ] {
            assert_eq!(decode(&datagram), Err(()));
        }
    }

    /// RC-017: a cue key may name one cue of a list directly.
    #[test]
    fn osc_decoder_accepts_cue_addressed_cue_keys() {
        let list = core::num::NonZeroU32::new(2).unwrap();
        let cue = core::num::NonZeroU32::new(5).unwrap();
        assert_eq!(
            decode(&message("/freemix/cue/list/2/cue/5/go")),
            Ok(OscAction::CueAt(CueKey::Go, list, cue, None))
        );
        assert_eq!(
            decode(&message("/freemix/cue/list/2/cue/5/arm")),
            Ok(OscAction::CueAt(CueKey::Arm, list, cue, None))
        );
        assert_eq!(
            decode(&with_types(
                "/freemix/cue/list/2/cue/5/go",
                ",i",
                &3_i32.to_be_bytes()
            )),
            Ok(OscAction::CueAt(
                CueKey::Go,
                list,
                cue,
                core::num::NonZeroU32::new(3)
            ))
        );
        let mut arguments = 30_000_i32.to_be_bytes().to_vec();
        arguments.extend_from_slice(&3_i32.to_be_bytes());
        assert_eq!(
            decode(&with_types(
                "/freemix/cue/list/2/cue/5/arm",
                ",ii",
                &arguments
            )),
            Ok(OscAction::CueAt(
                CueKey::ArmIn(30_000),
                list,
                cue,
                core::num::NonZeroU32::new(3)
            ))
        );
        for datagram in [
            message("/freemix/cue/list/2/cue/0/go"),
            message("/freemix/cue/list/2/cue/x/go"),
            message("/freemix/cue/list/2/cue/5/next"),
            message("/freemix/cue/list/2/cue/5/stop"),
            message("/freemix/cue/list/2/cue/5"),
            with_types("/freemix/cue/list/2/cue/5/next", ",", &[]),
            with_types(
                "/freemix/cue/list/2/cue/5/go",
                ",ii",
                &[0, 0, 0, 1, 0, 0, 0, 1],
            ),
        ] {
            assert_eq!(decode(&datagram), Err(()));
        }
    }

    #[test]
    fn osc_decoder_bounds_manual_transitions_and_rejects_the_rest() {
        assert_eq!(
            decode(&message("/freemix/switcher/manual/start/cube_zoom")),
            Ok(OscAction::StartManualTransition(
                fm_protocol::TransitionFavoriteEffect::Mix(
                    fm_protocol::AutoTransitionKind::CubeZoom
                )
            ))
        );
        assert_eq!(
            decode(&message("/freemix/switcher/manual/start/stinger_2")),
            Ok(OscAction::StartManualTransition(
                fm_protocol::TransitionFavoriteEffect::Stinger(
                    fm_protocol::WireStingerSlotId::new(2).unwrap()
                )
            ))
        );
        assert_eq!(
            decode(&with_types(
                "/freemix/switcher/manual/position",
                ",i",
                &2_500_i32.to_be_bytes()
            )),
            Ok(OscAction::SetManualTransitionPosition(
                fm_protocol::ManualTransitionPosition::new(2_500).unwrap()
            ))
        );
        for datagram in [
            message("/freemix/switcher/manual/start/cut"),
            message("/freemix/switcher/manual/start/FADE"),
            message("/freemix/switcher/manual/position"),
            with_types(
                "/freemix/switcher/manual/position",
                ",i",
                &10_001_i32.to_be_bytes(),
            ),
            with_types(
                "/freemix/switcher/manual/position",
                ",i",
                &(-1_i32).to_be_bytes(),
            ),
            with_types("/freemix/switcher/manual/position", ",f", &[0, 0, 0, 0]),
            with_types("/freemix/switcher/manual/position", ",i", &[0, 0, 0]),
        ] {
            assert_eq!(decode(&datagram), Err(()));
        }

        let rejected = [
            bundle(),
            message("/freemix/switcher/preview/0"),
            message("/freemix/switcher/preview/9"),
            message("/freemix/switcher/CUT"),
            with_types("/freemix/switcher/cut", ",i", &[0, 0, 0, 1]),
            malformed_padding(),
            trailing_bytes(),
            vec![b'/'; DATAGRAM_CAPACITY + 1],
        ];
        for datagram in rejected {
            assert_eq!(decode(&datagram), Err(()));
        }
    }

    fn message(address: &str) -> Vec<u8> {
        with_types(address, ",", &[])
    }

    fn bundle() -> Vec<u8> {
        let mut bundle = b"#bundle\0".to_vec();
        bundle.extend_from_slice(&[0; 8]);
        bundle
    }

    fn with_types(address: &str, types: &str, arguments: &[u8]) -> Vec<u8> {
        let mut message = Vec::new();
        push_string(&mut message, address);
        push_string(&mut message, types);
        message.extend_from_slice(arguments);
        message
    }

    fn push_string(message: &mut Vec<u8>, value: &str) {
        message.extend_from_slice(value.as_bytes());
        message.push(0);
        while !message.len().is_multiple_of(4) {
            message.push(0);
        }
    }

    fn malformed_padding() -> Vec<u8> {
        let mut message = message("/freemix/switcher/cut");
        message[23] = 1;
        message
    }

    fn trailing_bytes() -> Vec<u8> {
        let mut message = message("/freemix/switcher/cut");
        message.extend_from_slice(&[0; 4]);
        message
    }
}
