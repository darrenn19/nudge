//! Windows: the mirror window. Shows another device's screen from a
//! real-time session: frames are decoded on the GPU and drawn as soon as the
//! display can take one, always the newest (see `spikes/mirror-latency`,
//! where this was measured).
//!
//! Two threads: a tokio task reads the session, and the window's own thread
//! decodes and draws (Win32 windows and Media Foundation want a thread of
//! their own). Closing the window ends the session; the session ending
//! closes the window.

mod audio;
mod media;
mod chrome;
mod control;
mod game;
mod helper;
mod settings;
mod touchpad;
mod video;

use std::cell::RefCell;
use std::collections::VecDeque;
use std::sync::{Arc, Mutex};
use std::sync::atomic::{AtomicU64, Ordering::SeqCst};
use std::sync::mpsc::{self, TryRecvError};
use std::time::{Duration, Instant};

use windows::Win32::Foundation::{CloseHandle, HANDLE};
use windows::Win32::System::Performance::{QueryPerformanceCounter, QueryPerformanceFrequency};
use windows::Win32::System::Threading::{CreateEventW, SetEvent};
use windows::Win32::UI::WindowsAndMessaging::{MWMO_INPUTAVAILABLE, MsgWaitForMultipleObjectsEx, QS_ALLINPUT};

use nudge_core::input::{self, Input};
use nudge_core::realtime::{Event, Session};
use tokio::sync::mpsc as tokio_mpsc;

use crate::api::nudge::runtime;

/// A frame for the window, with its capture time in this session's clock.
struct Shown {
    data: Vec<u8>,
    captured: Option<u64>,
    /// When its last fragment arrived, in this session's clock.
    arrived: u64,
}

/// Wakes the window's thread when a frame arrives, so it can wait for
/// frames and window messages (mouse, keys) at once: input goes out the
/// moment it happens, not at the next check.
struct Wake(HANDLE);

// SAFETY: an event handle can be signalled and waited on from any thread.
unsafe impl Send for Wake {}
unsafe impl Sync for Wake {}

impl Wake {
    fn new() -> windows::core::Result<Self> {
        // Auto-reset: one wake per signal.
        Ok(Self(unsafe { CreateEventW(None, false, false, None)? }))
    }

    fn signal(&self) {
        unsafe {
            let _ = SetEvent(self.0);
        }
    }

    /// Waits up to `ms` for a frame (a signal) or a window message.
    fn wait(&self, ms: u32) {
        unsafe {
            MsgWaitForMultipleObjectsEx(Some(&[self.0]), ms, QS_ALLINPUT, MWMO_INPUTAVAILABLE);
        }
    }
}

impl Drop for Wake {
    fn drop(&mut self) {
        unsafe {
            let _ = CloseHandle(self.0);
        }
    }
}

/// The newest window asked for: an older one closes itself.
static NEWEST: AtomicU64 = AtomicU64::new(0);

/// Held by the window there is, until it and its session are over. What the
/// window shows about the phone (its shape, buttons, notices) is kept once,
/// so two phones' windows must never overlap.
static ONE: Mutex<()> = Mutex::new(());

/// Opens a window showing `session` (the other device's screen), in place of
/// the one that's open, if any: showing another phone switches to it.
pub(crate) fn show(session: Session, title: String) {
    helper::ensure();
    let number = NEWEST.fetch_add(1, SeqCst) + 1;
    std::thread::Builder::new()
        .name("nudge-mirror".into())
        .spawn(move || {
            let _one = ONE.lock().unwrap_or_else(|e| e.into_inner());
            // Another was asked for while the last one was closing.
            if NEWEST.load(SeqCst) == number {
                run(session, &title, number);
            } else {
                session.close();
            }
        })
        .expect("couldn't start the mirror window");
}

fn run(mut session: Session, title: &str, number: u64) {
    let wake = match Wake::new() {
        Ok(w) => Arc::new(w),
        Err(e) => {
            log::warn!("mirror window: {e}");
            return;
        }
    };
    let woken = wake.clone();
    let (frames, frames_rx) = mpsc::channel::<Shown>();
    // From the window: the decoder needs a keyframe (true), or the window
    // closed (false).
    let (back, mut back_rx) = tokio_mpsc::unbounded_channel::<bool>();
    // From the window: mouse and keyboard, for the phone (`control`).
    let (input_tx, mut input_rx) = tokio_mpsc::unbounded_channel::<Input>();
    let epoch = session.instant_of(0);
    let (over, is_over) = mpsc::channel::<()>();
    // Not the last phone's: this one says its own (`Input::Screen`).
    chrome::set_screen(None);
    chrome::set_buttons(Vec::new());
    chrome::set_recording(false);
    chrome::set_rotatable(true);
    chrome::set_notice(chrome::Notice::None);
    audio::set_stays(String::new());
    media::set_playing(false);
    control::set_sender(input_tx);

    runtime().spawn(async move {
        // The phone's sound, once it sends some (`audio`).
        let mut speaker: Option<audio::Speaker> = None;
        // When a notice went up (session clock): only a picture captured
        // after it takes it down, not one already on its way.
        let mut notice_since: Option<u64> = None;
        loop {
            tokio::select! {
                e = session.next_event() => match e {
                    Some(Event::Frame(f)) if f.stream == input::AUDIO_STREAM => {
                        speaker.get_or_insert_with(audio::Speaker::new).push(f.data);
                    }
                    // The phone's messages: whether it can be controlled, whether it's locked.
                    Some(Event::Frame(f)) if f.stream != 0 => match (f.stream, Input::parse(&f.data)) {
                        (input::STREAM, Some(Input::Status(st))) => {
                            log::info!("mirror: phone control {st:?}");
                            control::set_status(st);
                        }
                        // Unlocked: the notice stays until the picture moves again.
                        (input::STREAM, Some(Input::Locked(locked))) => {
                            log::info!("mirror: phone {}", if locked { "locked: paused" } else { "unlocked" });
                            if locked {
                                chrome::set_notice(chrome::Notice::Locked);
                                notice_since = Some(session.now_us());
                            }
                            woken.signal();
                        }
                        (input::STREAM, Some(Input::AudioStays(name))) => {
                            if name.is_empty() {
                                log::info!("mirror audio: the phone sends its sound again");
                            } else {
                                log::info!("mirror audio: stays on the phone, on its {name}");
                            }
                            audio::set_stays(name);
                        }
                        (input::STREAM, Some(Input::Playing(on))) => media::set_playing(on),
                        (input::STREAM, Some(Input::Volume(steps))) => {
                            if let Some(s) = &speaker {
                                s.turn(steps);
                            }
                        }
                        (input::STREAM, Some(Input::Buttons(places))) => {
                            log::info!("mirror: the phone's side buttons: {places:?}");
                            chrome::set_buttons(places);
                            woken.signal();
                        }
                        (input::STREAM, Some(Input::Rotatable(on))) => {
                            log::info!("mirror: the app in front {}", if on { "may be turned" } else { "keeps its orientation" });
                            chrome::set_rotatable(on);
                            woken.signal();
                        }
                        (input::STREAM, Some(Input::Recording(on))) => {
                            log::info!("mirror: the phone {} recording", if on { "is" } else { "stopped" });
                            chrome::set_recording(on);
                            woken.signal();
                        }
                        (input::STREAM, Some(Input::Screen(shape))) => {
                            log::info!(
                                "mirror: the phone's screen: {} x {} px, corners {:?}, {} cut-out(s)",
                                shape.width,
                                shape.height,
                                shape.radii,
                                shape.cutouts.len()
                            );
                            chrome::set_screen(Some(shape));
                            woken.signal();
                        }
                        (input::STREAM, Some(Input::App { id, name })) => {
                            control::set_app(id, name);
                            woken.signal();
                        }
                        (input::STREAM, Some(Input::Resuming)) => {
                            log::info!("mirror: phone unlocked; waiting for it to allow sharing again");
                            chrome::set_notice(chrome::Notice::AllowAgain);
                            notice_since.get_or_insert(session.now_us());
                            woken.signal();
                        }
                        _ => {}
                    },
                    Some(Event::Frame(f)) => {
                        let captured = session.to_local_us(f.capture_us);
                        // The picture is live again (only sent while unlocked and allowed).
                        if notice_since.is_some_and(|t| captured.is_some_and(|c| c > t)) {
                            notice_since = None;
                            chrome::set_notice(chrome::Notice::None);
                        }
                        if frames.send(Shown { data: f.data, captured, arrived: f.received_us }).is_err() {
                            break; // the window closed
                        }
                        woken.signal();
                    }
                    Some(Event::PathChanged(p)) => {
                        log::info!("mirror path: {:?}", p.map(|p| (p.remote, p.kind.name(), p.rtt_us)));
                    }
                    Some(Event::KeyframeRequested { .. }) => {}
                    Some(Event::Closed) | None => break,
                },
                Some(i) = input_rx.recv() => {
                    let _ = session.send_message(input::STREAM, i.encode());
                }
                b = back_rx.recv() => match b {
                    Some(true) => session.need_keyframe(0),
                    Some(false) | None => break,
                },
            }
        }
        let s = session.stats();
        log::info!(
            "mirror ended: {} frames, {} recovered, {} given up, {} keyframe requests",
            s.received.frames,
            s.received.frames_recovered,
            s.received.given_up,
            s.received.key_requests,
        );
        session.close();
        woken.signal(); // the window notices the end
        drop(speaker);
        let _ = over.send(());
    });

    // The settings it had last time (full screen and on top: `video`).
    if audio::wanted() {
        control::send_input(Input::Audio(true));
    }
    if settings::get().game {
        control::toggle_game();
    }
    if let Err(e) = window_loop(title, frames_rx, &back, epoch, &wake, number) {
        log::warn!("mirror window: {e}");
    }
    let _ = back.send(false);
    // The next one starts with nothing left of this one.
    if is_over.recv_timeout(Duration::from_secs(3)).is_err() {
        log::warn!("mirror: the session is slow to end");
    }
}

fn window_loop(
    title: &str,
    frames: mpsc::Receiver<Shown>,
    back: &tokio_mpsc::UnboundedSender<bool>,
    epoch: Instant,
    wake: &Wake,
    number: u64,
) -> windows::core::Result<()> {
    let video = video::Video::new(title)?;
    PLAYER.set(Some(Player {
        video,
        frames,
        back: back.clone(),
        epoch,
        stats: Latency::default(),
        pending: None,
        on_screen: VecDeque::new(),
    }));
    while video::pump() {
        if NEWEST.load(SeqCst) != number {
            log::info!("mirror window: another device is shown instead");
            break;
        }
        control::tick();
        media::tick(control::window());
        chrome::tick();
        match PLAYER.with_borrow_mut(|p| p.as_mut().map(Player::step)) {
            Some(Step::Busy) => {}
            // Until a frame, a window message (input) or the next check.
            Some(Step::Idle { waiting }) => wake.wait(if waiting { 1 } else { 2 }),
            Some(Step::Ended) | None => break, // the session ended
        }
    }
    let started = Instant::now();
    media::close();
    if let Some(mut p) = PLAYER.take() {
        p.stats.report("mirror session");
        video::close(&p.video);
    }
    log::info!("mirror window: closed in {} ms", started.elapsed().as_millis());
    Ok(())
}

thread_local! {
    /// The window thread's player: the window loop runs it, and so does the
    /// window procedure while Windows runs a loop of its own (`step_now`).
    static PLAYER: RefCell<Option<Player>> = const { RefCell::new(None) };
}

/// While the window is being moved or resized Windows runs its own message
/// loop until the mouse is let go, and the window loop stands still: the
/// picture froze, then raced through everything that had piled up. A timer
/// in that loop calls this to keep the picture going.
pub(super) fn step_now() {
    control::tick();
    media::tick(control::window());
    chrome::tick();
    PLAYER.with(|p| {
        // Busy: called from inside a step (a window message it caused).
        if let Ok(mut p) = p.try_borrow_mut()
            && let Some(p) = p.as_mut()
        {
            let _ = p.step();
        }
    });
}

enum Step {
    /// Frames came in.
    Busy,
    /// Nothing came; `waiting`: a picture waits for the display.
    Idle { waiting: bool },
    Ended,
}

struct Player {
    video: video::Video,
    frames: mpsc::Receiver<Shown>,
    back: tokio_mpsc::UnboundedSender<bool>,
    epoch: Instant,
    stats: Latency,
    /// The newest decoded picture, waiting for the display to be ready for it.
    pending: Option<(video::Picture, Option<u64>, u64, u64)>,
    /// Frames handed to the display, not yet seen on it: DXGI's present
    /// count, the performance counter then, and capture to present (µs).
    on_screen: VecDeque<(u32, i64, u64)>,
}

/// The performance counter now, and its ticks per second.
fn qpc() -> (i64, i64) {
    let (mut now, mut freq) = (0, 1);
    unsafe {
        let _ = QueryPerformanceCounter(&mut now);
        let _ = QueryPerformanceFrequency(&mut freq);
    }
    (now, freq)
}

impl Player {
    /// When frames reached the screen (`present` returning is earlier: the
    /// compositor and the refresh come after it).
    fn check_on_screen(&mut self) {
        if self.on_screen.is_empty() {
            return;
        }
        let Some((count, at)) = self.video.displayed() else { return };
        let freq = qpc().1;
        while let Some(&(n, presented, to_present)) = self.on_screen.front() {
            // Counts wrap only after years of frames; a newer one means this
            // one was replaced before it was ever shown.
            if n > count {
                break;
            }
            self.on_screen.pop_front();
            if n == count && at >= presented {
                let after = ((at - presented) as i128 * 1_000_000 / freq as i128) as u64;
                // Anything longer is a statistics hiccup (minimized, resized).
                if after < 200_000 {
                    self.stats.on_screen(to_present + after, after);
                }
            }
        }
        // The display stopped reporting: don't keep a growing list.
        while self.on_screen.len() > 120 {
            self.on_screen.pop_front();
        }
    }

    fn now_us(&self) -> u64 {
        self.epoch.elapsed().as_micros() as u64
    }

    /// Decodes what has arrived and shows the newest picture once the display can take it.
    fn step(&mut self) -> Step {
        let mut batch = Vec::new();
        loop {
            match self.frames.try_recv() {
                Ok(f) => batch.push(f),
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => return Step::Ended,
            }
        }
        let busy = !batch.is_empty();
        // Only the bar changed (hover, the phone locked): drawn with the next picture, or now.
        let redraw = chrome::take_redraw();
        let mut drawn = false;
        // Every frame is decoded (later ones refer to it); only the newest
        // picture is shown.
        for f in batch {
            match self.video.decode(&f.data, false, f.captured.unwrap_or(0)) {
                Ok(Some(picture)) => {
                    self.stats.skipped += self.pending.is_some() as u64;
                    self.pending = Some((picture, f.captured, self.now_us(), f.arrived));
                }
                Ok(None) => {}
                Err(e) => {
                    log::warn!("mirror decode: {e}");
                    let _ = self.back.send(true);
                }
            }
        }
        // Draw when the display can take a frame right away; if it stops
        // signalling (window covered, starting up), draw anyway after about
        // a refresh, or the picture looks frozen; but never wait for it
        // (minimizing, maximizing: everything else would wait too).
        let overdue = self.pending.as_ref().is_some_and(|p| self.now_us().saturating_sub(p.2) > 20_000);
        if self.pending.is_some() && (self.video.ready_to_present() || overdue) {
            let (picture, captured, decoded, arrived) = self.pending.take().unwrap();
            match self.video.present(&picture) {
                Ok(true) => {
                    drawn = true;
                    let shown = self.now_us();
                    self.stats.shown(shown);
                    if let Some(c) = captured {
                        self.stats.add(shown.saturating_sub(c), arrived.saturating_sub(c), shown.saturating_sub(arrived));
                        if let Some(n) = self.video.present_count() {
                            self.on_screen.push_back((n, qpc().0, shown.saturating_sub(c)));
                        }
                    }
                }
                // Minimized, or the display still busy: kept for later (a newer one replaces it).
                Ok(false) => self.pending = Some((picture, captured, decoded, arrived)),
                Err(e) => log::warn!("mirror display: {e}"),
            }
        }
        self.check_on_screen();
        if redraw && !drawn {
            if self.pending.is_some() || !matches!(self.video.redraw(), Ok(true)) {
                chrome::invalidate(); // with the picture waiting, or next time
            }
        }
        self.stats.report_every(Duration::from_secs(10), true);
        if busy { Step::Busy } else { Step::Idle { waiting: self.pending.is_some() } }
    }
}

/// Capture-to-screen times, logged now and then: the same measure as the
/// spike's "TOTAL" (before the monitor's own delay).
#[derive(Default)]
struct Latency {
    window: Vec<u64>,
    all: Vec<u64>,
    /// The two halves, for the periodic report: capture to arrival (the
    /// other side's encoder and the network), and arrival to screen (here).
    there: Vec<u64>,
    here: Vec<u64>,
    /// Frames seen on screen: capture to screen for real, and present to
    /// screen (the compositor and the refresh); since the last report, and
    /// the whole session's first.
    displayed: Vec<u64>,
    after_present: Vec<u64>,
    all_displayed: Vec<u64>,
    since: Option<Instant>,
    /// Pictures decoded but never shown, since the last report.
    skipped: u64,
    /// Gaps between two shown frames longer than 25 ms (a visible stutter
    /// at 60 fps), since the last report, and when the last was shown.
    hitches: u64,
    last_shown: Option<u64>,
}

impl Latency {
    fn add(&mut self, total: u64, there: u64, here: u64) {
        self.window.push(total);
        self.all.push(total);
        self.there.push(there);
        self.here.push(here);
    }

    fn on_screen(&mut self, total: u64, after_present: u64) {
        self.displayed.push(total);
        self.all_displayed.push(total);
        self.after_present.push(after_present);
    }

    fn shown(&mut self, at: u64) {
        if self.last_shown.is_some_and(|t| at.saturating_sub(t) > 25_000) {
            self.hitches += 1;
        }
        self.last_shown = Some(at);
    }

    fn report_every(&mut self, every: Duration, _smooth: bool) {
        let since = *self.since.get_or_insert_with(Instant::now);
        if since.elapsed() >= every && !self.window.is_empty() {
            let fps = self.window.len() as f64 / since.elapsed().as_secs_f64();
            log::info!(
                "mirror: {fps:.0} fps, {}; to arrival {}; arrival to screen {}; on screen: present to display {}, capture to display {} ({} frames); {} hitches, {} skipped",
                summary(&mut self.window),
                brief(&mut self.there),
                brief(&mut self.here),
                brief(&mut self.after_present),
                brief(&mut self.displayed),
                self.displayed.len(),
                self.hitches,
                self.skipped,
            );
            self.hitches = 0;
            self.skipped = 0;
            self.displayed.clear();
            self.after_present.clear();
            self.window.clear();
            self.there.clear();
            self.here.clear();
            self.since = Some(Instant::now());
        }
    }

    fn report(&mut self, what: &str) {
        if !self.all.is_empty() {
            log::info!("{what}: {} frames shown, {}", self.all.len(), summary(&mut self.all));
        }
        if !self.all_displayed.is_empty() {
            log::info!(
                "{what}: {} frames seen on screen, to display: {}",
                self.all_displayed.len(),
                summary(&mut self.all_displayed)
            );
        }
    }
}

fn summary(v: &mut [u64]) -> String {
    v.sort_unstable();
    let p = |q: f64| v[((v.len() - 1) as f64 * q).round() as usize] as f64 / 1000.0;
    format!(
        "capture to screen p50 {:.1} ms, p95 {:.1}, p99 {:.1}, max {:.1}",
        p(0.5),
        p(0.95),
        p(0.99),
        p(1.0)
    )
}

/// p50 / p95 / max, ms.
fn brief(v: &mut [u64]) -> String {
    if v.is_empty() {
        return "-".into();
    }
    v.sort_unstable();
    let p = |q: f64| v[((v.len() - 1) as f64 * q).round() as usize] as f64 / 1000.0;
    format!("{:.1} / {:.1} / {:.1}", p(0.5), p(0.95), p(1.0))
}

#[cfg(test)]
mod tests {
    use super::*;
    use nudge_core::realtime::{Config, OutFrame};
    use nudge_core::{Identity, Tls, TrustedPeers};
    use tokio::net::{TcpListener, TcpStream};
    use windows::Win32::UI::WindowsAndMessaging::FindWindowW;
    use windows::core::{HSTRING, w};

    async fn sessions() -> (Session, Session) {
        let (a, b) = (Identity::generate().unwrap(), Identity::generate().unwrap());
        let ta = Tls::new(&a, TrustedPeers::new([b.fingerprint()])).unwrap();
        let tb = Tls::new(&b, TrustedPeers::new([a.fingerprint()])).unwrap();
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let phone = tokio::spawn(async move {
            let (s, _) = tb.accept(listener.accept().await.unwrap().0).await.unwrap();
            Session::accept(s, Config::default()).await.unwrap()
        });
        let (s, _) = ta.connect(TcpStream::connect(addr).await.unwrap()).await.unwrap();
        (Session::open(s, Config::default()).await.unwrap(), phone.await.unwrap())
    }

    /// Opens real windows: showing another phone closes the first one's
    /// window and tells it to stop, over and over, also without a pause.
    #[test]
    #[ignore = "opens windows"]
    fn showing_another_phone_switches_to_it() {
        // Windows with this title, shown by some thread.
        let open = |n: usize| unsafe {
            FindWindowW(w!("NudgeMirror"), &HSTRING::from(format!("Switch test {n}"))).is_ok_and(|h| !h.is_invalid())
        };
        let phones: Vec<_> = (0..8)
            .map(|n| {
                let (pc, mut phone) = runtime().block_on(sessions());
                show(pc, format!("Switch test {n}"));
                let (tx, ended) = mpsc::channel();
                runtime().spawn(async move {
                    while !matches!(phone.next_event().await, Some(Event::Closed) | None) {
                        let data = vec![0; 100];
                        let _ = phone.send(OutFrame { stream: 0, data, key: true, intra_refresh: false, capture_us: phone.now_us() });
                    }
                    let _ = tx.send(());
                });
                // The last few come while the one before is still opening.
                if n < 4 {
                    std::thread::sleep(Duration::from_secs(2));
                    assert!(open(n), "window {n} isn't open");
                    assert!((0..n).all(|k| !open(k)), "an older window is still open");
                }
                ended
            })
            .collect();
        std::thread::sleep(Duration::from_secs(3));
        assert!(open(7) && (0..7).all(|k| !open(k)));
        for (n, ended) in phones.iter().enumerate() {
            let told = ended.recv_timeout(Duration::from_secs(if n < 7 { 3 } else { 1 })).is_ok();
            assert_eq!(told, n < 7, "phone {n}");
        }
    }
}
