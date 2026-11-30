//! Nudge as a media app to Windows, while the phone's sound plays here.
//!
//! Headphone taps and keyboard media keys go to Windows' current media
//! session: the app that last started playing. Without one of Nudge's own
//! they worked whatever else was open (a paused video in the browser), not
//! the phone's music playing in the same headphones. So the mirror window
//! has a session (System Media Transport Controls) and passes the buttons to
//! the phone (`Input::Media`), which says whether it's playing
//! (`Input::Playing`): headphones choose between "play" and "pause" by that.

use std::cell::RefCell;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::time::{Duration, Instant};

use nudge_core::input::{Input, MediaButton};
use windows::Foundation::{EventRegistrationToken, TypedEventHandler};
use windows::Media::{
    MediaPlaybackStatus, MediaPlaybackType, SystemMediaTransportControls, SystemMediaTransportControlsButton as Button,
    SystemMediaTransportControlsButtonPressedEventArgs as Pressed,
};
use windows::Win32::Foundation::HWND;
use windows::Win32::System::WinRT::ISystemMediaTransportControlsInterop;
use windows::core::{HSTRING, Result, factory};

/// Shown as playing for at least this long at the start, even if the phone
/// is paused: Windows' current session is the one that last started playing.
const TAKE_OVER: Duration = Duration::from_millis(700);

/// A "play" this soon after the start is the headphones reacting to the
/// sound moving to this PC, not the user.
const SETTLE: Duration = Duration::from_millis(2000);

/// After a button, the phone's own word counts again once it has had time to act.
const ACTING: Duration = Duration::from_millis(1200);

/// The phone's music is playing, as it last said.
static PLAYING: AtomicBool = AtomicBool::new(false);

/// A button was passed on: what it makes of the music, and when.
static EXPECTED: Mutex<Option<(bool, Instant)>> = Mutex::new(None);

/// Buttons on their way to the phone (sent from the window's thread).
static PRESSED: Mutex<Vec<MediaButton>> = Mutex::new(Vec::new());

/// When the session was last switched on.
static SINCE: Mutex<Option<Instant>> = Mutex::new(None);

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// From the session task: the phone's music plays, or doesn't.
pub(super) fn set_playing(on: bool) {
    PLAYING.store(on, Relaxed);
}

struct Controls {
    smtc: SystemMediaTransportControls,
    token: EventRegistrationToken,
    on: bool,
    shown: Option<bool>,
}

thread_local! {
    /// The window thread's (it belongs to its window). `Err`: couldn't be made, not tried again.
    static CONTROLS: RefCell<Option<std::result::Result<Controls, ()>>> = const { RefCell::new(None) };
}

/// Called often from the window loop.
pub(super) fn tick(hwnd: Option<HWND>) {
    let Some(hwnd) = hwnd else { return };
    let pressed = std::mem::take(&mut *lock(&PRESSED));
    for b in pressed {
        super::control::send_input(Input::Media(b));
    }
    let on = super::audio::wanted() && super::audio::stays().is_none();
    CONTROLS.with_borrow_mut(|slot| {
        if slot.is_none() {
            if !on {
                return;
            }
            *slot = Some(Controls::new(hwnd).map_err(|e| log::warn!("mirror media: no media session: {e}")));
        }
        if let Some(Ok(c)) = slot
            && let Err(e) = c.update(on)
        {
            log::warn!("mirror media: {e}");
        }
    });
}

/// The window is closing.
pub(super) fn close() {
    if let Some(Ok(c)) = CONTROLS.take() {
        let _ = c.smtc.RemoveButtonPressed(c.token);
        let _ = c.smtc.SetPlaybackStatus(MediaPlaybackStatus::Closed);
        let _ = c.smtc.SetIsEnabled(false);
    }
    PLAYING.store(false, Relaxed);
    *lock(&EXPECTED) = None;
    *lock(&SINCE) = None;
    lock(&PRESSED).clear();
}

impl Controls {
    fn new(hwnd: HWND) -> Result<Self> {
        let interop = factory::<SystemMediaTransportControls, ISystemMediaTransportControlsInterop>()?;
        let smtc: SystemMediaTransportControls = unsafe { interop.GetForWindow(hwnd)? };
        smtc.SetIsPlayEnabled(true)?;
        smtc.SetIsPauseEnabled(true)?;
        smtc.SetIsNextEnabled(true)?;
        smtc.SetIsPreviousEnabled(true)?;
        let token = smtc.ButtonPressed(&TypedEventHandler::<_, Pressed>::new(|_, e| {
            if let Some(e) = e {
                pressed(e.Button()?);
            }
            Ok(())
        }))?;
        let shown = smtc.DisplayUpdater()?;
        shown.SetType(MediaPlaybackType::Music)?;
        shown.MusicProperties()?.SetTitle(&HSTRING::from("Phone audio"))?;
        shown.MusicProperties()?.SetArtist(&HSTRING::from("Nudge"))?;
        shown.Update()?;
        smtc.SetIsEnabled(false)?;
        Ok(Self { smtc, token, on: false, shown: None })
    }

    fn update(&mut self, on: bool) -> Result<()> {
        if on != self.on {
            self.on = on;
            self.shown = None;
            *lock(&SINCE) = on.then(Instant::now);
            *lock(&EXPECTED) = None;
            log::info!("mirror media: buttons go to {}", if on { "the phone" } else { "this PC" });
            if !on {
                self.smtc.SetPlaybackStatus(MediaPlaybackStatus::Stopped)?;
            }
            self.smtc.SetIsEnabled(on)?;
        }
        if !on {
            return Ok(());
        }
        let expected = *lock(&EXPECTED);
        let playing = match expected {
            Some((p, at)) if at.elapsed() < ACTING => p,
            _ => PLAYING.load(Relaxed) || lock(&SINCE).is_some_and(|t| t.elapsed() < TAKE_OVER),
        };
        if self.shown != Some(playing) {
            self.shown = Some(playing);
            log::info!("mirror media: {}", if playing { "playing" } else { "paused" });
            self.smtc.SetPlaybackStatus(if playing { MediaPlaybackStatus::Playing } else { MediaPlaybackStatus::Paused })?;
        }
        Ok(())
    }
}

/// From Windows, on a thread of its own.
fn pressed(button: Button) {
    let Some(since) = *lock(&SINCE) else { return };
    let (to, then) = match button {
        Button::Play => (MediaButton::Play, Some(true)),
        Button::Pause | Button::Stop => (MediaButton::Pause, Some(false)),
        Button::Next => (MediaButton::Next, None),
        Button::Previous => (MediaButton::Previous, None),
        _ => return,
    };
    if to == MediaButton::Play && since.elapsed() < SETTLE {
        log::info!("mirror media: {to:?} ignored (the sound just moved here)");
        return;
    }
    log::info!("mirror media: {to:?} to the phone");
    if let Some(playing) = then {
        *lock(&EXPECTED) = Some((playing, Instant::now()));
    }
    lock(&PRESSED).push(to);
}
