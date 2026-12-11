//! Controlling the phone from its mirror window: mouse and keyboard become
//! `nudge_core::input` messages, which the session task sends (`super::show`)
//! and the phone carries out (`ControlService.kt`).
//!
//! - Left button: a finger (click = tap, hold = long press, drag = swipe).
//! - Right button: what a long press does there, at once (`LongPress`).
//!   Mouse "back" button: Back. Middle button: Home. Mouse "forward"
//!   button: Recents.
//! - Two fingers moving apart or together on the touchpad, or Ctrl and the
//!   wheel: two fingers pinching on the phone (`Pinch`).
//! - Mouse wheel: scrolling where the pointer is (over the picture only), a
//!   fixed step per notch.
//!   Touchpad (two-finger) scrolling: like a finger on the phone. The
//!   content follows the fingers as it would on this PC, measured on the
//!   picture (`TOUCHPAD_PX_PER_NOTCH`); when they leave the pad the phone's
//!   finger lets go at their speed (`PanEnd`), so quick swipes fling and
//!   half swipes snap back. The touchpad's raw reports tell when fingers are
//!   on it (they flow only then); Windows' momentum scrolling after a lift
//!   is dropped, the phone flings by itself.
//! - Typing goes into the phone's focused text field, with the usual keys:
//!   Backspace / Delete (Ctrl: a word), arrows (Ctrl: by word; Shift:
//!   select), Home / End (Ctrl: whole text), Ctrl+A/C/X/V. Enter sends (in
//!   a chat, its Send button); Shift+Enter is a new line. Esc is Back once
//!   control works.
//!
//! Positions are fractions of the picture (not the window), so the black
//! bars around it and the window's size don't matter.
//!
//! **Game mode** (F2, or the title bar menu): WASD and the arrow keys work a
//! game's on-screen joystick, as a second finger, while the mouse taps the
//! buttons. The keys push a finger from the joystick's centre toward the
//! direction held (diagonals too) and lift it when let go. The joystick is
//! where most games have one, low on the left (`game::Joystick`): nothing to
//! place, and not drawn. The right button does nothing (Back would pause
//! the game).
//!
//! Key buttons: any other key can be bound to a spot on the picture (a
//! game's Shoot or Sprint button). Holding the key holds a finger there,
//! each key its own finger (pointers 2 and up), so they go together with
//! each other, the joystick and the mouse. A key press goes out the moment
//! it comes in, like a click. Set up in the editor (F3, or the "..." menu):
//! click to add a button, press its key; drag to move, scroll to resize,
//! right-click or Delete to remove; Esc when done. Meanwhile nothing goes to
//! the phone.
//!
//! The buttons are kept per phone, app in front
//! (`Input::App`) and orientation (`super::game`), so each game keeps its
//! own. Typing is off in game mode; Esc is still Back. The phone is told
//! (`Input::Mode`) and sends a smaller picture meanwhile, for less latency.
//!
//! Everything here runs on the window's thread, except `set_status`.

use std::cell::RefCell;
use std::collections::HashMap;
use std::sync::Mutex;
use std::sync::atomic::{AtomicU8, Ordering::Relaxed};
use std::time::{Duration, Instant};

use super::game::{self, Button, Joystick, Layout, Layouts};

use nudge_core::input::{self, ControlStatus, Input, Key, TouchAction};
use tokio::sync::mpsc::UnboundedSender;
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Gdi::ScreenToClient;
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::PCWSTR;

/// What the phone last said about control: 255 = nothing yet.
static STATUS: AtomicU8 = AtomicU8::new(255);

/// The app in front on the phone (ID, name), as it last said; taken by
/// `tick` on the window's thread.
static APP: Mutex<Option<(String, String)>> = Mutex::new(None);

/// While the button is held still, its position is sent again this often
/// (the phone lifts a finger it hears nothing about for a second).
const HOLD_REPEAT: Duration = Duration::from_millis(200);

/// The mouse's finger, and the game-mode joystick's. Key buttons take
/// the next free ones from `FIRST_BUTTON`.
const MOUSE: u8 = 0;
const JOYSTICK: u8 = 1;
const FIRST_BUTTON: u8 = 2;

/// Android plays at most this many fingers at once (`GestureDescription.
/// getMaxStrokeCount`, 20 on Android 8+): the mouse, the joystick and 18 keys.
const MAX_FINGERS: u8 = 20;

/// In the editor a circle can be grabbed this far out (px), however small.
const GRAB_PX: f64 = 14.0;

/// How long an editor note ("W moves the joystick") shows.
const NOTE_FOR: Duration = Duration::from_secs(4);

/// Movement keys held, as bits.
const UP: u8 = 1;
const DOWN: u8 = 2;
const LEFT: u8 = 4;
const RIGHT: u8 = 8;

/// Touchpad scrolling: how far the picture's content moves per 120 units of
/// scroll (one wheel notch's worth), in this window's pixels. About what
/// Windows apps scroll for the same finger movement.
const TOUCHPAD_PX_PER_NOTCH: f64 = 50.0;

/// After a scroll amount that isn't whole notches, treat scrolling as from
/// a touchpad for this long (touchpads sometimes send whole notches too).
const TOUCHPAD_MEMORY: Duration = Duration::from_millis(400);

/// The fingers have left the touchpad once its reports stop for this long
/// (a precision touchpad reports ~125 times a second while touched). Under
/// Android's 40 ms "finger stopped" limit, so a flick keeps its speed.
const TOUCHPAD_LIFT: Duration = Duration::from_millis(20);

/// Drags and touchpad scrolling go out at most this often; what comes in
/// between is merged (the newest position, the summed scrolling). A fast
/// mouse reports up to 1000 times a second: every one sent made a stream of
/// tiny packets competing with the video for Wi-Fi airtime, and gave the
/// phone more pieces of gesture than it can play smoothly.
const MOVE_EVERY: Duration = Duration::from_millis(4);

/// While two fingers rest on the touchpad mid-swipe, the phone hears this
/// often that they're still there (it lets go after 400 ms of nothing).
const SWIPE_KEEPALIVE: Duration = Duration::from_millis(200);

/// A touchpad reports ~100+ times a second while touched, resting fingers
/// included: this long without a report, the fingers have left it.
const PAD_SILENT: Duration = Duration::from_millis(60);

/// Two fingers on the pad are a swipe once their middle has moved this far
/// (mm), more than they moved apart; a pinch once they've moved apart (or
/// together) this far, more than their middle moved. A tap's jitter is neither.
const SWIPE_MM: f64 = 0.35;
const PINCH_MM: f64 = 1.0;

/// `MK_CONTROL`, in a wheel message.
const MK_CONTROL_BIT: usize = 8;

/// Ctrl + one wheel notch zooms this much.
const ZOOM_PER_NOTCH: f64 = 1.2;
/// The pinch it makes moves this often, and ends after this long without more.
const ZOOM_EVERY: Duration = Duration::from_millis(8);
const ZOOM_IDLE: Duration = Duration::from_millis(250);

/// Windows' own scrolling from the touchpad is ignored this long after
/// two fingers were on it: the measured swipe has it covered.
const PAD_WHEEL_QUIET: Duration = Duration::from_millis(500);

/// The picture's size goes to the phone once it has stayed put this long
/// (not on every step of a resize: each change restarts its encoder).
const VIEW_SETTLE: Duration = Duration::from_millis(400);

/// ...and only when it changed by more than this share.
const VIEW_CHANGE: f64 = 0.12;

/// Something in the editor: a button (its index).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Item {
    Button(usize),
}

/// A key held on a button: its finger and where it is.
struct Held {
    pointer: u8,
    x: u16,
    y: u16,
    sent: Instant,
}

/// The editor, while it's open.
#[derive(Default)]
struct Editor {
    /// Clicked last: a key pressed now binds to it (a button).
    selected: Option<Item>,
    /// Being dragged with the left button, and where in it it was grabbed
    /// (picture fractions from its centre).
    dragging: Option<(Item, f64, f64)>,
    /// Said under the editor's title for a moment ("W moves the joystick").
    note: Option<(String, Instant)>,
}

#[derive(Default)]
struct State {
    to: Option<UnboundedSender<Input>>,
    hwnd: Option<HWND>,
    title: String,
    /// What the title shows now (control status, game mode), so it changes only with them.
    shown_status: Option<(u8, bool)>,
    /// Where the picture is drawn in the window (client pixels).
    picture: Option<RECT>,
    /// The finger, while the left button is down: its last position.
    down: Option<(u16, u16)>,
    last_sent: Option<Instant>,
    /// The first half of a character outside the BMP (emoji), from WM_CHAR.
    high_surrogate: Option<u16>,
    /// Game mode is on.
    game: bool,
    /// Movement keys held (`UP` | `DOWN` | ...).
    keys: u8,
    /// The joystick finger, while down: its position, and when it was last sent.
    joy_at: Option<(u16, u16)>,
    joy_sent: Option<Instant>,
    /// Game controls of every phone and app (`super::game`).
    layouts: Layouts,
    /// The app in front on the phone (ID and name; empty until it says).
    app: String,
    app_name: String,
    /// Key buttons held now, by virtual key.
    held: HashMap<u16, Held>,
    /// The game controls editor, while open.
    editor: Option<Editor>,
    /// The "turn on control on the phone" message was shown.
    explained: bool,
    /// When scrolling last came from a touchpad.
    touchpad_at: Option<Instant>,
    /// The touchpad's last raw report: fingers are on it while they flow.
    /// `None` until one comes (no precision touchpad, or not supported).
    touchpad_report: Option<Instant>,
    /// Fingers are on the touchpad now.
    touchpad_touched: bool,
    /// A touchpad swipe went to the phone during this touch: it gets `PanEnd`.
    panned: bool,
    /// A drag position not sent yet (`MOVE_EVERY`).
    move_pending: Option<(u16, u16)>,
    /// Touchpad scrolling not sent yet: where it started, and the content's
    /// movement summed (share of the picture, 32767 = all of it).
    pan_pending: Option<(u16, u16, f64, f64)>,
    /// When a drag or touchpad scroll last went out.
    moved_at: Option<Instant>,
    /// The touchpad's fingers, measured (`touchpad`).
    pad: super::touchpad::Touchpad,
    /// A two-finger swipe on the touchpad, while it lasts.
    swipe: Option<PadSwipe>,
    /// Swipe movement not sent yet: where, and mm moved (`MOVE_EVERY`).
    swipe_pending: Option<(u16, u16, f64, f64)>,
    /// A pinch on the touchpad not sent yet (`MOVE_EVERY`; the newest counts).
    pinch_pending: Option<Input>,
    /// Ctrl + wheel zooming, while it lasts.
    zoom: Option<Zoom>,
    /// When two or more fingers were last on the touchpad.
    two_fingers_at: Option<Instant>,
    /// The picture's longer side last told to the phone, and the one seen
    /// now with when it was first seen (`View`).
    view_sent: Option<u16>,
    view_seen: Option<(u16, Instant)>,
}

/// What fingers on the touchpad are doing.
#[derive(Clone, Copy, PartialEq)]
enum PadMove {
    /// Not enough movement yet to tell.
    Undecided,
    Swipe,
    /// The two fingers' distance and angle when it started, and the angle now.
    Pinch { apart: f64, angle: f64, turned: f64 },
}

/// Ctrl + wheel: a pinch at the cursor, gliding to the zoom asked for (both
/// as logarithms).
struct Zoom {
    x: u16,
    y: u16,
    now: f64,
    target: f64,
    sent: Instant,
    asked: Instant,
}

impl Zoom {
    fn input(&self) -> Input {
        Input::Pinch { x: self.x, y: self.y, scale: pinch_scale(self.now.exp()), angle: 0, dx: 0, dy: 0 }
    }
}

fn pinch_scale(s: f64) -> u16 {
    (s * 1000.0).round().clamp(1.0, 65535.0) as u16
}

/// A two-finger swipe on the touchpad, sent to the phone 1:1 in mm; or a pinch.
struct PadSwipe {
    /// The fingers making it: another finger joining or one leaving starts afresh.
    ids: Vec<u32>,
    /// Their centre (mm on the pad) as last seen.
    at: (f64, f64),
    /// Swipe or pinch, and how they were when they came down (the first two).
    what: PadMove,
    start: (f64, f64),
    start_pair: [(f64, f64); 2],
    /// Where on the picture the pointer was when it started.
    from: (u16, u16),
    /// Movement has gone to the phone (it gets `PanEnd` at the end).
    moved: bool,
    /// When something last went to the phone about it.
    sent: Instant,
}

/// Asks Windows for the precision touchpad's raw reports while this window
/// is in front: they say when fingers are on the pad.
pub(super) fn listen_to_touchpad(hwnd: HWND) {
    use windows::Win32::UI::Input::{RAWINPUTDEVICE, RAWINPUTDEVICE_FLAGS, RegisterRawInputDevices};
    let device = RAWINPUTDEVICE {
        usUsagePage: 0x0D, // digitizer
        usUsage: 0x05,     // touch pad
        dwFlags: RAWINPUTDEVICE_FLAGS(0), // while this window is in front
        hwndTarget: hwnd,
    };
    let ok = unsafe { RegisterRawInputDevices(&[device], std::mem::size_of::<RAWINPUTDEVICE>() as u32) };
    if let Err(e) = ok {
        log::info!("mirror: no touchpad reports ({e}); touchpad swipes end after a pause");
    }
}

/// Once per session: the phone ignores clicks until its user turns control
/// on. A message box of its own (another thread): the window keeps playing.
fn explain_setup(phone: &str) {
    let text = format!(
        "{phone} needs one setting before it can be controlled from here.\n\n\
         On the phone: tap \"Allow control\" on the \"Your screen is being shared\" \
         notification (or Settings > Accessibility > Installed apps > Nudge remote control), \
         and turn it on.\n\nAlready on? Turn it off and on again: an update can leave it stopped. Then click here again."
    );
    std::thread::spawn(move || {
        let text: Vec<u16> = text.encode_utf16().chain([0]).collect();
        unsafe {
            MessageBoxW(
                None,
                PCWSTR(text.as_ptr()),
                windows::core::w!("Control the phone"),
                MB_OK | MB_ICONINFORMATION | MB_TOPMOST | MB_SETFOREGROUND,
            );
        }
    });
}

thread_local! {
    static STATE: RefCell<State> = RefCell::new(State::default());
}

/// Where input goes (the session task).
pub(super) fn set_sender(to: UnboundedSender<Input>) {
    STATUS.store(255, Relaxed);
    *APP.lock().unwrap_or_else(|e| e.into_inner()) = None;
    STATE.with_borrow_mut(|s| *s = State { to: Some(to), ..State::default() });
}

pub(super) fn set_window(hwnd: HWND, title: &str) {
    STATE.with_borrow_mut(|s| {
        s.hwnd = Some(hwnd);
        s.title = title.to_owned();
        s.layouts = Layouts::load();
    });
}

pub(super) fn window() -> Option<HWND> {
    STATE.with_borrow(|s| s.hwnd)
}

/// From the session task: the app in front on the phone (`Input::App`).
pub(super) fn set_app(id: String, name: String) {
    *APP.lock().unwrap_or_else(|e| e.into_inner()) = Some((id, name));
}

/// Game mode is on.
pub(super) fn game() -> bool {
    STATE.with_borrow(|s| s.game)
}

/// The game controls editor is open.
pub(super) fn editing() -> bool {
    STATE.with_borrow(|s| s.editor.is_some())
}

/// Sends a message to the phone (from the window's menu).
pub(super) fn send_input(input: Input) {
    STATE.with_borrow_mut(|s| send(s, input));
}

/// Turns game mode on or off (F2, or the title bar menu).
pub(super) fn toggle_game() {
    STATE.with_borrow_mut(|s| set_game(s, !s.game));
}

fn set_game(s: &mut State, on: bool) {
    if s.game == on {
        return;
    }
    if !on {
        close_editor(s);
    }
    s.game = on;
    s.keys = 0;
    s.high_surrogate = None;
    update_joystick(s);
    release_buttons(s);
    // The phone sends a smaller picture in game mode: less time to encode
    // and to send each frame.
    let mode = if s.game { input::GAME } else { 0 };
    send(s, Input::Mode(mode));
    log::info!("mirror: game mode {}", if s.game { "on" } else { "off" });
    super::settings::change(|x| x.game = on);
    super::chrome::invalidate();
}

/// Opens or closes the game controls editor (F3, or the title bar menu);
/// opening it turns game mode on.
pub(super) fn toggle_editor() {
    STATE.with_borrow_mut(|s| {
        if s.editor.is_some() {
            close_editor(s);
            return;
        }
        set_game(s, true);
        // Nothing stays held on the phone while editing.
        s.keys = 0;
        update_joystick(s);
        release_buttons(s);
        if let Some((x, y)) = s.down.take() {
            send(s, Input::Touch { action: TouchAction::Cancel, pointer: MOUSE, x, y });
        }
        s.editor = Some(Editor::default());
        log::info!("mirror: editing game controls for {:?}", s.app);
        super::chrome::invalidate();
    });
}

/// Closes the editor: buttons still without a key go, the rest is saved.
fn close_editor(s: &mut State) {
    if s.editor.take().is_none() {
        return;
    }
    let (phone, app, landscape) = (s.title.clone(), s.app.clone(), landscape(s));
    s.layouts.change(&phone, &app, landscape, |l| l.buttons.retain(|b| b.vk != 0));
    s.layouts.save();
    log::info!("mirror: game controls for {app:?} saved: {} key button(s)", layout(s).buttons.len());
    super::chrome::invalidate();
}

fn landscape(s: &State) -> bool {
    s.picture.is_some_and(|r| r.right - r.left > r.bottom - r.top)
}

/// The controls for the app in front and the picture's orientation.
fn layout(s: &State) -> Layout {
    s.layouts.get(&s.title, &s.app, landscape(s))
}

/// Changes them (saved when the editor closes, or by the caller).
fn change_layout(s: &mut State, f: impl FnOnce(&mut Layout)) {
    let landscape = landscape(s);
    s.layouts.change(&s.title, &s.app, landscape, f);
}

fn joystick(s: &State) -> Joystick {
    Joystick::default_for(landscape(s))
}

/// The picture's size in client pixels, never 0.
fn picture_size(r: RECT) -> (f64, f64) {
    ((r.right - r.left).max(1) as f64, (r.bottom - r.top).max(1) as f64)
}

fn to_wire(f: f64) -> u16 {
    (f.clamp(0.0, 1.0) * 65535.0).round() as u16
}

/// Holds (`down`) or lets go of the finger on `vk`'s button. False if the
/// key has no button here (and none is held).
fn press(s: &mut State, vk: u16, down: bool) -> bool {
    if !down {
        let Some(h) = s.held.remove(&vk) else { return layout(s).buttons.iter().any(|b| b.vk == vk) };
        send_finger(s, Input::Touch { action: TouchAction::Up, pointer: h.pointer, x: h.x, y: h.y });
        super::chrome::invalidate();
        return true;
    }
    if s.held.contains_key(&vk) {
        return true; // the key repeating
    }
    let Some(b) = layout(s).buttons.into_iter().find(|b| b.vk == vk) else { return false };
    let free = (FIRST_BUTTON..MAX_FINGERS).find(|p| s.held.values().all(|h| h.pointer != *p));
    let Some(pointer) = free else {
        log::info!("mirror: key button {}: all of the phone's fingers are in use", game::key_name(vk));
        return true;
    };
    let (x, y) = (to_wire(b.x), to_wire(b.y));
    send_finger(s, Input::Touch { action: TouchAction::Down, pointer, x, y });
    s.held.insert(vk, Held { pointer, x, y, sent: Instant::now() });
    super::chrome::invalidate();
    true
}

/// Lets go of every key button.
fn release_buttons(s: &mut State) {
    for (_, h) in std::mem::take(&mut s.held) {
        send_finger(s, Input::Touch { action: TouchAction::Up, pointer: h.pointer, x: h.x, y: h.y });
    }
}

/// A key button's finger: sent straight away (not after merged mouse
/// moves: another finger), and not counted as the mouse's (`last_sent`).
fn send_finger(s: &State, input: Input) {
    if let Some(to) = &s.to {
        let _ = to.send(input);
    }
}

/// Moves the joystick finger to match the keys held: down at the centre
/// when the first key goes down, pushed toward the direction, lifted when
/// none is held.
fn update_joystick(s: &mut State) {
    let keys = if s.game { s.keys } else { 0 };
    let dir_x = f64::from(keys & RIGHT != 0) - f64::from(keys & LEFT != 0);
    let dir_y = f64::from(keys & DOWN != 0) - f64::from(keys & UP != 0);
    let Some(pic) = s.picture else { return };
    if dir_x == 0.0 && dir_y == 0.0 {
        // No keys, or opposite ones cancelling out: let go.
        if let Some((x, y)) = s.joy_at.take() {
            send_joy(s, Input::Touch { action: TouchAction::Up, pointer: JOYSTICK, x, y });
            super::chrome::invalidate();
        }
        return;
    }
    if s.joy_at.is_none() {
        super::chrome::invalidate(); // drawn as held
    }
    let j = joystick(s);
    let (w, h) = ((pic.right - pic.left).max(1) as f64, (pic.bottom - pic.top).max(1) as f64);
    let len = (dir_x * dir_x + dir_y * dir_y).sqrt();
    let reach = j.r * w.min(h);
    let to = |f: f64| (f.clamp(0.0, 1.0) * 65535.0).round() as u16;
    let target = (to(j.x + dir_x / len * reach / w), to(j.y + dir_y / len * reach / h));
    match s.joy_at {
        None => {
            let (cx, cy) = (to(j.x), to(j.y));
            send_joy(s, Input::Touch { action: TouchAction::Down, pointer: JOYSTICK, x: cx, y: cy });
            send_joy(s, Input::Touch { action: TouchAction::Move, pointer: JOYSTICK, x: target.0, y: target.1 });
        }
        Some(at) if at == target => return,
        Some(_) => send_joy(s, Input::Touch { action: TouchAction::Move, pointer: JOYSTICK, x: target.0, y: target.1 }),
    }
    s.joy_at = Some(target);
}

fn send_joy(s: &mut State, input: Input) {
    if let Some(to) = &s.to {
        let _ = to.send(input);
    }
    s.joy_sent = Some(Instant::now());
}

fn movement(vk: VIRTUAL_KEY) -> Option<u8> {
    Some(match vk {
        VK_W | VK_UP => UP,
        VK_S | VK_DOWN => DOWN,
        VK_A | VK_LEFT => LEFT,
        VK_D | VK_RIGHT => RIGHT,
        _ => return None,
    })
}

/// Game mode's keys and right button. `None`: not for game mode.
fn handle_game(s: &mut State, msg: u32, wp: WPARAM, lp: LPARAM, capture: &mut Option<bool>) -> Option<LRESULT> {
    if s.editor.is_some() {
        return handle_editor(s, msg, wp, lp, capture);
    }
    match msg {
        WM_KEYDOWN | WM_KEYUP | WM_SYSKEYDOWN | WM_SYSKEYUP => {
            let vk = VIRTUAL_KEY(wp.0 as u16);
            let down = matches!(msg, WM_KEYDOWN | WM_SYSKEYDOWN);
            // With Alt held keys come as "system" keys: only bound ones are
            // ours (Alt itself, say); Alt+F4, Alt+Enter, Alt+Tab stay Windows'.
            let system = matches!(msg, WM_SYSKEYDOWN | WM_SYSKEYUP);
            // (Key-ups still let go of whatever the key held.)
            if system && down && matches!(vk, VK_F4 | VK_RETURN | VK_TAB | VK_SPACE) {
                return None;
            }
            if let Some(bit) = movement(vk) {
                if down {
                    s.keys |= bit;
                } else {
                    s.keys &= !bit;
                }
                update_joystick(s);
            } else if press(s, vk.0, down) {
                // A key button: held while the key is.
            } else if system || matches!(vk, VK_ESCAPE | VK_F2 | VK_F3 | VK_F11) {
                return None; // the window's (Esc is Back)
            }
            // Other keys do nothing in game mode.
        }
        WM_CHAR => {} // no typing in game mode
        // Another window has the keyboard: its key-ups won't come here.
        WM_KILLFOCUS => {
            s.keys = 0;
            update_joystick(s);
            release_buttons(s);
            return None;
        }
        // Not Back: that would pause the game.
        WM_RBUTTONDOWN | WM_RBUTTONUP | WM_RBUTTONDBLCLK => {}
        _ => return None,
    }
    Some(LRESULT(0))
}

/// The editor's mouse and keys; nothing goes to the phone meanwhile.
/// `None`: the window's (its bar, F2, F11, Alt+F4, touchpad reports).
fn handle_editor(s: &mut State, msg: u32, wp: WPARAM, lp: LPARAM, capture: &mut Option<bool>) -> Option<LRESULT> {
    match msg {
        WM_KEYDOWN | WM_SYSKEYDOWN => {
            let vk = VIRTUAL_KEY(wp.0 as u16);
            // Alt can be bound; Alt+F4 and other Alt+ keys stay Windows'.
            if msg == WM_SYSKEYDOWN && vk != VK_MENU {
                return None;
            }
            let selected = s.editor.as_ref().and_then(|e| e.selected);
            match vk {
                VK_F2 | VK_F11 => return None,
                VK_F3 => close_editor(s),
                VK_ESCAPE => match selected {
                    // A new button still without a key: dropped.
                    Some(Item::Button(i)) if layout(s).buttons.get(i).is_some_and(|b| b.vk == 0) => remove_button(s, i),
                    Some(_) => select(s, None),
                    None => close_editor(s),
                },
                VK_DELETE | VK_BACK => {
                    if let Some(Item::Button(i)) = selected {
                        remove_button(s, i);
                    }
                }
                _ => match selected {
                    Some(Item::Button(i)) => bind(s, i, vk),
                    None => note(s, "Click a button first, then press its key"),
                },
            }
        }
        WM_KEYUP | WM_CHAR => {}
        WM_SYSKEYUP if VIRTUAL_KEY(wp.0 as u16) == VK_MENU => {}
        WM_LBUTTONDOWN | WM_LBUTTONDBLCLK => {
            let (x, y) = client_point(lp);
            let Some(pic) = s.picture else { return Some(LRESULT(0)) };
            let (w, h) = picture_size(pic);
            let (fx, fy) = ((x - pic.left) as f64 / w, (y - pic.top) as f64 / h);
            if !(0.0..=1.0).contains(&fx) || !(0.0..=1.0).contains(&fy) {
                select(s, None);
                return Some(LRESULT(0));
            }
            let item = match item_at(s, x, y) {
                Some(item) => item,
                None => {
                    // A new button here, waiting for its key.
                    if layout(s).buttons.len() >= usize::from(MAX_FINGERS - FIRST_BUTTON) {
                        note(s, "That's as many buttons as the phone can press at once");
                        return Some(LRESULT(0));
                    }
                    let mut i = 0;
                    change_layout(s, |l| {
                        l.buttons.push(Button { vk: 0, x: fx, y: fy, r: game::BUTTON_R });
                        i = l.buttons.len() - 1;
                    });
                    Item::Button(i)
                }
            };
            let (cx, cy, _) = item_shape(&layout(s), item);
            select(s, Some(item));
            if let Some(e) = &mut s.editor {
                e.dragging = Some((item, fx - cx, fy - cy));
            }
            *capture = Some(true);
        }
        WM_MOUSEMOVE => {
            let Some((item, gx, gy)) = s.editor.as_ref().and_then(|e| e.dragging) else { return Some(LRESULT(0)) };
            let Some(pic) = s.picture else { return Some(LRESULT(0)) };
            let (x, y) = client_point(lp);
            let (w, h) = picture_size(pic);
            let fx = ((x - pic.left) as f64 / w - gx).clamp(0.0, 1.0);
            let fy = ((y - pic.top) as f64 / h - gy).clamp(0.0, 1.0);
            let Item::Button(i) = item;
            change_layout(s, |l| {
                if let Some(b) = l.buttons.get_mut(i) {
                    (b.x, b.y) = (fx, fy);
                }
            });
            super::chrome::invalidate();
        }
        WM_LBUTTONUP => {
            if let Some(e) = &mut s.editor {
                e.dragging = None;
            }
            s.layouts.save();
            *capture = Some(false);
        }
        WM_CAPTURECHANGED => {
            if let Some(e) = &mut s.editor {
                e.dragging = None;
            }
        }
        WM_RBUTTONDOWN | WM_RBUTTONDBLCLK | WM_MBUTTONDOWN | WM_MBUTTONUP => {}
        // Right-click: remove a button.
        WM_RBUTTONUP => {
            let (x, y) = client_point(lp);
            if let Some(Item::Button(i)) = item_at(s, x, y) {
                remove_button(s, i);
            }
        }
        WM_XBUTTONDOWN | WM_XBUTTONUP => return Some(LRESULT(1)),
        // Scrolling over a circle (or with one selected) resizes it.
        WM_MOUSEWHEEL => {
            let (sx, sy) = client_point(lp);
            let mut pt = POINT { x: sx, y: sy };
            unsafe {
                let _ = ScreenToClient(s.hwnd.unwrap_or_default(), &mut pt);
            }
            // Nothing there: nothing happens (no scrolling on the phone).
            let selected = s.editor.as_ref().and_then(|e| e.selected);
            let Some(item) = item_at(s, pt.x, pt.y).or(selected) else { return Some(LRESULT(0)) };
            let delta = f64::from(((wp.0 >> 16) & 0xFFFF) as u16 as i16) / 120.0;
            let grow = 1.1f64.powf(delta);
            let Item::Button(i) = item;
            change_layout(s, |l| {
                if let Some(b) = l.buttons.get_mut(i) {
                    b.r = (b.r * grow).clamp(game::MIN_R, game::MAX_R);
                }
            });
            s.layouts.save();
            super::chrome::invalidate();
        }
        WM_MOUSEHWHEEL => {}
        _ => return None,
    }
    Some(LRESULT(0))
}

fn select(s: &mut State, item: Option<Item>) {
    if let Some(e) = &mut s.editor {
        e.selected = item;
        e.note = None;
    }
    super::chrome::invalidate();
}

fn note(s: &mut State, text: &str) {
    if let Some(e) = &mut s.editor {
        e.note = Some((text.to_owned(), Instant::now()));
    }
    super::chrome::invalidate();
}

/// Binds `vk` to button `i`; a button that had it before goes.
fn bind(s: &mut State, i: usize, vk: VIRTUAL_KEY) {
    if game::reserved(vk) || matches!(vk, VK_DELETE | VK_BACK) {
        let why = match vk {
            VK_W | VK_A | VK_S | VK_D | VK_UP | VK_DOWN | VK_LEFT | VK_RIGHT => "moves the joystick",
            VK_DELETE | VK_BACK => "removes the button",
            VK_ESCAPE => "closes the editor",
            _ => "is the window's",
        };
        note(s, &format!("{} {why}: choose another key", game::key_name(vk.0)));
        return;
    }
    change_layout(s, |l| {
        if let Some(b) = l.buttons.get_mut(i) {
            b.vk = vk.0;
        }
        let mut j = 0;
        l.buttons.retain(|b| {
            j += 1;
            j - 1 == i || b.vk != vk.0
        });
    });
    s.layouts.save();
    log::info!("mirror: key button {} for {:?}", game::key_name(vk.0), s.app);
    select(s, None);
}

fn remove_button(s: &mut State, i: usize) {
    change_layout(s, |l| {
        if i < l.buttons.len() {
            l.buttons.remove(i);
        }
    });
    s.layouts.save();
    select(s, None);
}

/// A circle's centre (picture fractions) and radius (fraction of its shorter side).
fn item_shape(l: &Layout, item: Item) -> (f64, f64, f64) {
    let Item::Button(i) = item;
    l.buttons.get(i).map_or((0.0, 0.0, 0.0), |b| (b.x, b.y, b.r))
}

/// The circle under a client point: of those it's in (or near, for small
/// ones), the one whose centre is closest.
fn item_at(s: &State, x: i32, y: i32) -> Option<Item> {
    let pic = s.picture?;
    let (w, h) = picture_size(pic);
    let l = layout(s);
    let items = (0..l.buttons.len()).rev().map(Item::Button);
    let mut best: Option<(Item, f64)> = None;
    for item in items {
        let (cx, cy, r) = item_shape(&l, item);
        let (px, py) = (pic.left as f64 + cx * w, pic.top as f64 + cy * h);
        let d = ((x as f64 - px).powi(2) + (y as f64 - py).powi(2)).sqrt();
        if d <= (r * w.min(h)).max(GRAB_PX) && best.is_none_or(|(_, bd)| d < bd) {
            best = Some((item, d));
        }
    }
    best.map(|(item, _)| item)
}

/// What to draw over the picture in game mode: the controls (`super::chrome`).
pub(super) struct Overlay {
    pub editing: bool,
    pub circles: Vec<Circle>,
    /// The editor's title and its line of help.
    pub hint: Option<(String, String)>,
}

pub(super) struct Circle {
    /// Centre and radius, client pixels.
    pub x: f32,
    pub y: f32,
    pub r: f32,
    pub label: String,
    /// Held now.
    pub held: bool,
    /// Selected in the editor.
    pub selected: bool,
}

/// The controls to draw, if any: always in the editor; while playing,
/// unless switched off ("Show game controls" in the "..." menu).
pub(super) fn overlay() -> Option<Overlay> {
    STATE.with(|s| {
        let s = s.try_borrow().ok()?;
        if !s.game || (s.editor.is_none() && super::settings::get().hide_keys) {
            return None;
        }
        let pic = s.picture?;
        let (w, h) = picture_size(pic);
        let short = w.min(h);
        let l = layout(&s);
        let selected = s.editor.as_ref().and_then(|e| e.selected);
        let at = |x: f64, y: f64, r: f64| (pic.left as f32 + (x * w) as f32, pic.top as f32 + (y * h) as f32, (r * short) as f32);
        let mut circles = Vec::new();
        for (i, b) in l.buttons.iter().enumerate() {
            let (x, y, r) = at(b.x, b.y, b.r);
            circles.push(Circle {
                x,
                y,
                r,
                label: if b.vk == 0 { "?".into() } else { game::key_name(b.vk) },
                held: b.vk != 0 && s.held.contains_key(&b.vk),
                selected: selected == Some(Item::Button(i)),
            });
        }
        let hint = s.editor.as_ref().map(|e| {
            let app = if s.app_name.is_empty() { "this app".to_owned() } else { s.app_name.clone() };
            let title = format!("Game controls for {app}");
            let waiting = matches!(selected, Some(Item::Button(i)) if l.buttons.get(i).is_some_and(|b| b.vk == 0));
            let line = match (&e.note, selected) {
                (Some((n, at)), _) if at.elapsed() < NOTE_FOR => n.clone(),
                _ if waiting => "Press the key for this button (Esc: cancel)".to_owned(),
                (_, Some(Item::Button(_))) => "Press a key to change it, Delete to remove it, scroll to resize".to_owned(),
                _ => "Click where a key should tap, then press the key. Drag to move, scroll to resize, \
                      right-click to remove. Esc when done"
                    .to_owned(),
            };
            (title, line)
        });
        Some(Overlay { editing: s.editor.is_some(), circles, hint })
    })
}

/// Where the latest picture was drawn, in client pixels.
pub(super) fn set_picture(r: RECT) {
    STATE.with_borrow_mut(|s| s.picture = Some(r));
}

/// From the session task: the phone's `Status`.
pub(super) fn set_status(status: ControlStatus) {
    STATUS.store(status as u8, Relaxed);
}

/// The phone said control works.
pub(super) fn ready() -> bool {
    STATUS.load(Relaxed) == ControlStatus::Ready as u8
}

/// Sends `input`, after any merged drag or scrolling still waiting (so
/// everything stays in order).
fn send(s: &mut State, input: Input) {
    flush_moves(s);
    emit(s, input);
}

fn emit(s: &mut State, input: Input) {
    if let Some(to) = &s.to {
        let _ = to.send(input);
    }
    s.last_sent = Some(Instant::now());
}

/// Sends the merged drag position and touchpad scrolling, if any.
fn flush_moves(s: &mut State) {
    if let Some((x, y)) = s.move_pending.take() {
        emit(s, Input::Touch { action: TouchAction::Move, pointer: MOUSE, x, y });
        s.moved_at = Some(Instant::now());
    }
    if let Some((x, y, dx, dy)) = s.pan_pending.take() {
        let share = |v: f64| v.round().clamp(-32767.0, 32767.0) as i16;
        emit(s, Input::Pan { x, y, dx: share(dx), dy: share(dy) });
        s.moved_at = Some(Instant::now());
    }
    if let Some((x, y, dx, dy)) = s.swipe_pending.take() {
        let hundredths = |mm: f64| (mm * 100.0).round().clamp(-32767.0, 32767.0) as i16;
        emit(s, Input::Swipe { x, y, dx: hundredths(dx), dy: hundredths(dy) });
        s.moved_at = Some(Instant::now());
        if let Some(w) = &mut s.swipe {
            w.sent = Instant::now();
        }
    }
    if let Some(p) = s.pinch_pending.take() {
        emit(s, p);
        s.moved_at = Some(Instant::now());
        if let Some(w) = &mut s.swipe {
            w.sent = Instant::now();
        }
    }
}

/// Distance between two fingers, and the angle from the first to the second.
fn pair(p: [(f64, f64); 2]) -> (f64, f64) {
    let (dx, dy) = (p[1].0 - p[0].0, p[1].1 - p[0].1);
    (dx.hypot(dy), dy.atan2(dx))
}

/// Ctrl + wheel over the picture.
fn zoom_wheel(s: &mut State, x: u16, y: u16, delta: i16) {
    let by = f64::from(delta) / 120.0 * ZOOM_PER_NOTCH.ln();
    let now = Instant::now();
    // The other way, or as far as fingers go: a new pinch.
    if let Some(z) = &s.zoom
        && (z.target * by < 0.0 || z.target.abs() > 0.9)
    {
        s.zoom = None;
        send(s, Input::PanEnd);
    }
    let z = s.zoom.get_or_insert(Zoom { x, y, now: 0.0, target: 0.0, sent: now, asked: now });
    z.target += by;
    z.asked = now;
}

/// From `tick`: the pinch glides on, and ends.
fn zoom_step(s: &mut State) {
    let Some(z) = &mut s.zoom else { return };
    if z.sent.elapsed() < ZOOM_EVERY {
        return;
    }
    let left = z.target - z.now;
    if left.abs() > 0.004 {
        z.now += if left.abs() < 0.02 { left } else { left * 0.35 };
        z.sent = Instant::now();
        let input = z.input();
        send(s, input);
    } else if z.asked.elapsed() >= ZOOM_IDLE {
        s.zoom = None;
        send(s, Input::PanEnd);
    } else if z.sent.elapsed() >= SWIPE_KEEPALIVE {
        z.sent = Instant::now();
        let input = z.input();
        send(s, input);
    }
}

/// A frame of touchpad fingers: two or more moving together are a swipe,
/// sent as the distance they moved; fewer end it.
fn on_pad(s: &mut State, hwnd: HWND, fingers: Vec<super::touchpad::Contact>) {
    if fingers.len() < 2 {
        if let Some(w) = s.swipe.take()
            && w.moved
        {
            send(s, Input::PanEnd); // lifted: the phone's finger lets go at the speed it had
        }
        return;
    }
    s.two_fingers_at = Some(Instant::now());
    let mut ids: Vec<u32> = fingers.iter().map(|f| f.id).collect();
    ids.sort_unstable();
    let n = fingers.len() as f64;
    let at = (fingers.iter().map(|f| f.x).sum::<f64>() / n, fingers.iter().map(|f| f.y).sum::<f64>() / n);
    match &mut s.swipe {
        Some(w) if w.ids == ids => {
            let mut two = [at, at];
            if let [a, b, ..] = &w.ids[..] {
                for f in &fingers {
                    if f.id == *a {
                        two[0] = (f.x, f.y);
                    } else if f.id == *b {
                        two[1] = (f.x, f.y);
                    }
                }
            }
            if w.what == PadMove::Undecided {
                let moved = (at.0 - w.start.0).hypot(at.1 - w.start.1);
                let (before, _) = pair(w.start_pair);
                let (apart, angle) = pair(two);
                let spread = (apart - before).abs();
                if w.ids.len() == 2 && spread >= PINCH_MM && spread > moved * 1.2 && before > 1.0 {
                    w.what = PadMove::Pinch { apart: before, angle, turned: angle };
                    w.start = at;
                } else if moved >= SWIPE_MM && moved > spread * 0.8 {
                    w.what = PadMove::Swipe; // all of its movement so far goes
                } else {
                    return;
                }
            }
            if let PadMove::Pinch { apart, angle, turned } = &mut w.what {
                let (now, a) = pair(two);
                // Through half a turn it would jump: the short way round.
                let pi = std::f64::consts::PI;
                *turned += (a - *turned + pi).rem_euclid(2.0 * pi) - pi;
                let small = |v: f64| v.round().clamp(-32767.0, 32767.0) as i16;
                w.moved = true;
                w.at = at;
                s.pinch_pending = Some(Input::Pinch {
                    x: w.from.0,
                    y: w.from.1,
                    scale: pinch_scale(now / *apart),
                    angle: small((*turned - *angle) * 1000.0),
                    dx: small((at.0 - w.start.0) * 100.0),
                    dy: small((at.1 - w.start.1) * 100.0),
                });
                if move_due(s) {
                    flush_moves(s);
                }
                return;
            }
            let (dx, dy) = (at.0 - w.at.0, at.1 - w.at.1);
            w.at = at;
            if dx == 0.0 && dy == 0.0 {
                return;
            }
            w.moved = true;
            let from = w.from;
            let p = s.swipe_pending.get_or_insert((from.0, from.1, 0.0, 0.0));
            p.2 += dx;
            p.3 += dy;
            if move_due(s) {
                flush_moves(s);
            }
        }
        _ => {
            // A new swipe, or fingers joined or left: carry on from here (no jump).
            let mut moved = s.swipe.as_ref().is_some_and(|w| w.moved);
            let mut what = if moved { PadMove::Swipe } else { PadMove::Undecided };
            if s.swipe.as_ref().is_some_and(|w| matches!(w.what, PadMove::Pinch { .. })) {
                // A pinch is its two fingers': over, and the new ones start afresh.
                send(s, Input::PanEnd);
                moved = false;
                what = PadMove::Undecided;
            }
            if s.zoom.take().is_some() {
                send(s, Input::PanEnd);
            }
            let mut start_pair = [at, at];
            if let [a, b, ..] = &ids[..] {
                for f in &fingers {
                    if f.id == *a {
                        start_pair[0] = (f.x, f.y);
                    } else if f.id == *b {
                        start_pair[1] = (f.x, f.y);
                    }
                }
            }
            // A new one starts where the cursor is, like a finger put down
            // there: only over the picture (the touchpad reports come
            // wherever the cursor is, other windows included).
            let from = s.swipe.as_ref().map(|w| w.from).or_else(|| cursor_on_picture(s, hwnd));
            let Some(from) = from else { return };
            s.swipe = Some(PadSwipe { ids, at, what, start: at, start_pair, from, moved, sent: Instant::now() });
        }
    }
}

/// Where the cursor is on the picture, if it's over it and nothing else
/// (another window, this one's title bar) is in the way.
fn cursor_on_picture(s: &State, hwnd: HWND) -> Option<(u16, u16)> {
    let mut pt = POINT::default();
    unsafe {
        GetCursorPos(&mut pt).ok()?;
        let under = WindowFromPoint(pt);
        if under.is_invalid() || GetAncestor(under, GA_ROOT) != GetAncestor(hwnd, GA_ROOT) {
            return None;
        }
        let _ = ScreenToClient(hwnd, &mut pt);
    }
    place(s, pt.x, pt.y, false)
}

/// A drag or scroll may go out now (`MOVE_EVERY`).
fn move_due(s: &State) -> bool {
    s.moved_at.is_none_or(|t| t.elapsed() >= MOVE_EVERY)
}

/// A client position as a fraction of the picture; `None` outside it,
/// unless `clamp`.
fn place(s: &State, x: i32, y: i32, clamp: bool) -> Option<(u16, u16)> {
    let r = s.picture?;
    let (w, h) = ((r.right - r.left).max(1) as f64, (r.bottom - r.top).max(1) as f64);
    let fx = (x - r.left) as f64 / (w - 1.0).max(1.0);
    let fy = (y - r.top) as f64 / (h - 1.0).max(1.0);
    if !clamp && !((0.0..=1.0).contains(&fx) && (0.0..=1.0).contains(&fy)) {
        return None;
    }
    let to = |f: f64| (f.clamp(0.0, 1.0) * 65535.0).round() as u16;
    Some((to(fx), to(fy)))
}

fn client_point(lp: LPARAM) -> (i32, i32) {
    ((lp.0 & 0xFFFF) as u16 as i16 as i32, ((lp.0 >> 16) & 0xFFFF) as u16 as i16 as i32)
}

fn held(vk: VIRTUAL_KEY) -> bool {
    unsafe { GetKeyState(vk.0 as i32) < 0 }
}

/// Handles a window message that's input for the phone. `None`: not ours,
/// the window handles it as usual.
pub(super) fn handle(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> Option<LRESULT> {
    // Capture calls send messages to this window straight away, which come
    // back here: make them once the state is let go of.
    let mut capture: Option<bool> = None;
    let r = STATE.with_borrow_mut(|s| {
        s.to.as_ref()?;
        if s.game
            && let Some(r) = handle_game(s, msg, wp, lp, &mut capture)
        {
            return Some(r);
        }
        match msg {
            WM_LBUTTONDOWN => {
                let (x, y) = client_point(lp);
                let (px, py) = place(s, x, y, false)?;
                capture = Some(true);
                s.down = Some((px, py));
                send(s, Input::Touch { action: TouchAction::Down, pointer: MOUSE, x: px, y: py });
            }
            WM_MOUSEMOVE => {
                s.down?;
                let (x, y) = client_point(lp);
                let p = place(s, x, y, true)?;
                if s.down == Some(p) {
                    return Some(LRESULT(0));
                }
                s.down = Some(p);
                // Merged with the moves of the next few ms (`MOVE_EVERY`).
                s.move_pending = Some(p);
                if move_due(s) {
                    flush_moves(s);
                }
            }
            WM_LBUTTONUP => {
                let last = s.down.take()?;
                let (x, y) = client_point(lp);
                let (px, py) = place(s, x, y, true).unwrap_or(last);
                send(s, Input::Touch { action: TouchAction::Up, pointer: MOUSE, x: px, y: py });
                // `down` is cleared first: releasing sends WM_CAPTURECHANGED.
                capture = Some(false);
            }
            // Another window took the mouse mid-drag (Alt+Tab, a popup).
            WM_CAPTURECHANGED => {
                let (x, y) = s.down.take()?;
                send(s, Input::Touch { action: TouchAction::Cancel, pointer: MOUSE, x, y });
            }
            // Like a click: on the phone's picture, not the bars around it.
            // On the press, as it's quickest (a long press has to be held
            // where the phone can't do it at once).
            WM_RBUTTONDOWN | WM_RBUTTONDBLCLK => {
                let (x, y) = client_point(lp);
                let (x, y) = place(s, x, y, false)?;
                if s.down.is_none() {
                    send(s, Input::LongPress { x, y });
                }
            }
            WM_RBUTTONUP => {}
            WM_MBUTTONUP => {
                let (x, y) = client_point(lp);
                place(s, x, y, false)?;
                send(s, Input::Key(Key::Home, 0));
            }
            WM_XBUTTONUP => {
                let key = if (wp.0 >> 16) & 0xFFFF == XBUTTON1 as usize { Key::Back } else { Key::Recents };
                send(s, Input::Key(key, 0));
                return Some(LRESULT(1)); // XBUTTON messages want TRUE
            }
            WM_MBUTTONDOWN => {}
            WM_XBUTTONDOWN => return Some(LRESULT(1)),
            // A touchpad report: fingers are on it. Windows still needs it.
            WM_INPUT => {
                if s.touchpad_report.is_none() {
                    log::info!("mirror: touchpad reports coming (swipes end when the fingers lift)");
                }
                s.touchpad_report = Some(Instant::now());
                s.touchpad_touched = true;
                if let Some(fingers) = s.pad.on_input(lp) {
                    on_pad(s, hwnd, fingers);
                }
                return None;
            }
            WM_MOUSEWHEEL | WM_MOUSEHWHEEL => {
                // Wheel messages carry screen coordinates.
                let (sx, sy) = client_point(lp);
                let mut pt = POINT { x: sx, y: sy };
                unsafe {
                    let _ = ScreenToClient(hwnd, &mut pt);
                }
                // Over the black bars or the title bar it isn't the phone's.
                let (x, y) = place(s, pt.x, pt.y, false)?;
                // Positive: away from the user (vertical), right (horizontal).
                let delta = ((wp.0 >> 16) & 0xFFFF) as u16 as i16;
                if delta % 120 != 0 {
                    s.touchpad_at = Some(Instant::now());
                }
                let touchpad = s.touchpad_at.is_some_and(|t| t.elapsed() < TOUCHPAD_MEMORY);
                // A touchpad measured from its own reports: swipes go 1:1 from
                // there (`on_pad`), Windows' version of them is left out.
                if s.pad.works()
                    && (touchpad || s.two_fingers_at.is_some_and(|t| t.elapsed() < PAD_WHEEL_QUIET))
                {
                    return Some(LRESULT(0));
                }
                // Ctrl + wheel (and a pinch on a touchpad that can't be
                // measured, which Windows turns into that): zoom.
                if msg == WM_MOUSEWHEEL && wp.0 & MK_CONTROL_BIT != 0 {
                    zoom_wheel(s, x, y, delta);
                    return Some(LRESULT(0));
                }
                // Windows' momentum after the fingers left: the phone's own
                // fling takes over instead.
                if touchpad && s.touchpad_report.is_some() && !s.touchpad_touched {
                    return Some(LRESULT(0));
                }
                if touchpad {
                    s.panned = true;
                    // The content moves as far as it would here, as a share
                    // of the picture: right scrolling moves content left.
                    let pic = s.picture?;
                    let px = f64::from(delta) / 120.0 * TOUCHPAD_PX_PER_NOTCH;
                    let share = |len: i32| px / f64::from(len.max(1)) * 32767.0;
                    let (dx, dy) = if msg == WM_MOUSEWHEEL {
                        (0.0, share(pic.bottom - pic.top))
                    } else {
                        (-share(pic.right - pic.left), 0.0)
                    };
                    // Summed with the next few ms of scrolling (`MOVE_EVERY`).
                    let p = s.pan_pending.get_or_insert((x, y, 0.0, 0.0));
                    p.2 += dx;
                    p.3 += dy;
                    if move_due(s) {
                        flush_moves(s);
                    }
                } else {
                    let (dx, dy) = if msg == WM_MOUSEWHEEL { (0, delta) } else { (delta, 0) };
                    send(s, Input::Scroll { x, y, dx, dy });
                }
            }
            WM_KEYDOWN => {
                let ctrl = held(VK_CONTROL) && !held(VK_MENU); // Ctrl+Alt is AltGr: a character
                let mods = if held(VK_SHIFT) { input::SHIFT } else { 0 } | if ctrl { input::CTRL } else { 0 };
                let (key, mods) = match VIRTUAL_KEY(wp.0 as u16) {
                    VK_BACK => (Key::Backspace, mods),
                    VK_DELETE => (Key::Delete, mods),
                    VK_RETURN => (Key::Enter, mods),
                    VK_LEFT => (Key::Left, mods),
                    VK_RIGHT => (Key::Right, mods),
                    VK_UP => (Key::Up, mods),
                    VK_DOWN => (Key::Down, mods),
                    VK_HOME => (Key::LineStart, mods),
                    VK_END => (Key::LineEnd, mods),
                    VK_BROWSER_BACK => (Key::Back, 0),
                    VK_BROWSER_HOME => (Key::Home, 0),
                    VK_A if ctrl => (Key::SelectAll, 0),
                    VK_C if ctrl => (Key::Copy, 0),
                    VK_X if ctrl => (Key::Cut, 0),
                    VK_V if ctrl => (Key::Paste, 0),
                    _ => return None, // Esc, F11 and the rest: the window's
                };
                send(s, Input::Key(key, mods));
            }
            WM_CHAR => {
                let unit = wp.0 as u16;
                let text = match unit {
                    0xD800..=0xDBFF => {
                        s.high_surrogate = Some(unit);
                        return Some(LRESULT(0));
                    }
                    0xDC00..=0xDFFF => {
                        let high = s.high_surrogate.take()?;
                        String::from_utf16(&[high, unit]).ok()?
                    }
                    // Control characters (Enter, Backspace, Ctrl+letter) went as keys.
                    u if u < 0x20 || u == 0x7F => return Some(LRESULT(0)),
                    u => String::from_utf16(&[u]).ok()?,
                };
                s.high_surrogate = None;
                send(s, Input::Text(text));
            }
            _ => return None,
        }
        Some(LRESULT(0))
    });
    unsafe {
        match capture {
            Some(true) => {
                SetCapture(hwnd);
            }
            Some(false) => {
                let _ = ReleaseCapture();
            }
            None => {}
        }
    }
    r
}

/// Esc: Back on the phone (once control works).
pub(super) fn back() {
    STATE.with_borrow_mut(|s| send(s, Input::Key(Key::Back, 0)));
}

/// Called often from the window loop: keeps a held button alive on the
/// phone, and shows in the title whether control needs turning on.
pub(super) fn tick() {
    // Setting the title sends the window a message: done after the state is let go of.
    let retitle = STATE.with_borrow_mut(|s| {
        let pending = s.move_pending.is_some()
            || s.pan_pending.is_some()
            || s.swipe_pending.is_some()
            || s.pinch_pending.is_some();
        if pending && move_due(s) {
            flush_moves(s);
        }
        zoom_step(s);
        // The picture's size settled at a new one: the phone encodes just that much.
        if let Some(r) = s.picture {
            let long = (r.right - r.left).max(r.bottom - r.top).clamp(1, u16::MAX as i32) as u16;
            match s.view_seen {
                Some((seen, _)) if seen == long => {}
                _ => s.view_seen = Some((long, Instant::now())),
            }
            if let Some((seen, since)) = s.view_seen
                && since.elapsed() >= VIEW_SETTLE
                && s.view_sent.is_none_or(|sent| (f64::from(seen) / f64::from(sent) - 1.0).abs() > VIEW_CHANGE)
            {
                s.view_sent = Some(seen);
                log::info!("mirror: picture shown {seen} px long: the phone sends no more than that");
                send(s, Input::View(seen));
            }
        }
        // Reports stopped without saying the fingers lifted: they did.
        if s.swipe.is_some() && s.touchpad_report.is_none_or(|t| t.elapsed() >= PAD_SILENT) {
            on_pad(s, s.hwnd.unwrap_or_default(), Vec::new());
        }
        // Two fingers resting mid-swipe: still there (no movement).
        if let Some(w) = &s.swipe
            && w.moved
            && s.swipe_pending.is_none()
            && w.sent.elapsed() >= SWIPE_KEEPALIVE
        {
            let (x, y) = w.from;
            if w.what == PadMove::Swipe {
                s.swipe_pending = Some((x, y, 0.0, 0.0));
            } else if let PadMove::Pinch { .. } = w.what {
                // Scale 0: as it was.
                s.pinch_pending = Some(Input::Pinch { x, y, scale: 0, angle: 0, dx: 0, dy: 0 });
            }
            flush_moves(s);
        }
        if let Some((x, y)) = s.down
            && s.last_sent.is_none_or(|t| t.elapsed() >= HOLD_REPEAT)
        {
            send(s, Input::Touch { action: TouchAction::Move, pointer: MOUSE, x, y });
        }
        // The fingers left the touchpad: the phone lets go.
        if s.touchpad_touched && s.touchpad_report.is_some_and(|t| t.elapsed() >= TOUCHPAD_LIFT) {
            s.touchpad_touched = false;
            if std::mem::take(&mut s.panned) {
                log::info!("mirror: touchpad fingers lifted: swipe ends");
                send(s, Input::PanEnd);
            }
        }
        if let Some((x, y)) = s.joy_at
            && s.joy_sent.is_none_or(|t| t.elapsed() >= HOLD_REPEAT)
        {
            send_joy(s, Input::Touch { action: TouchAction::Move, pointer: JOYSTICK, x, y });
        }
        // Keys held on buttons: still there.
        let due: Vec<(u8, u16, u16)> = s
            .held
            .values_mut()
            .filter(|h| h.sent.elapsed() >= HOLD_REPEAT)
            .map(|h| {
                h.sent = Instant::now();
                (h.pointer, h.x, h.y)
            })
            .collect();
        for (pointer, x, y) in due {
            send_finger(s, Input::Touch { action: TouchAction::Move, pointer, x, y });
        }
        // Another app in front on the phone: its own controls.
        if let Some((id, name)) = APP.lock().unwrap_or_else(|e| e.into_inner()).take()
            && id != s.app
        {
            log::info!("mirror: the phone shows {name:?} ({id})");
            s.app = id;
            s.app_name = name;
            if let Some(e) = &mut s.editor {
                e.selected = None;
                e.dragging = None;
            }
            // A joystick held now moves to this app's.
            if let Some((x, y)) = s.joy_at.take() {
                send_joy(s, Input::Touch { action: TouchAction::Up, pointer: JOYSTICK, x, y });
                update_joystick(s);
            }
            super::chrome::invalidate();
        }
        // An editor note ran its time: back to the help line.
        if let Some(e) = &mut s.editor
            && e.note.as_ref().is_some_and(|(_, at)| at.elapsed() >= NOTE_FOR)
        {
            e.note = None;
            super::chrome::invalidate();
        }
        let status = STATUS.load(Relaxed);
        if s.shown_status == Some((status, s.game)) {
            return None;
        }
        if status == ControlStatus::NeedsSetup as u8 && !s.explained {
            s.explained = true;
            explain_setup(&s.title);
        }
        s.shown_status = Some((status, s.game));
        let hint = match status {
            x if x == ControlStatus::NeedsSetup as u8 => " (to control it, turn on Nudge on the phone)",
            x if x == ControlStatus::Unavailable as u8 => " (can't be controlled)",
            _ => "",
        };
        // Game mode shows only as the tick in the "..." menu.
        Some((s.hwnd?, format!("{}{hint}", s.title)))
    });
    if let Some((hwnd, title)) = retitle {
        let title: Vec<u16> = title.encode_utf16().chain([0]).collect();
        unsafe {
            let _ = SetWindowTextW(hwnd, PCWSTR(title.as_ptr()));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::touchpad::Contact;
    use super::*;

    /// What the phone hears when two fingers (25 mm apart) move by these steps, 10 times, and lift.
    fn gesture(a: (f64, f64), b: (f64, f64)) -> Vec<Input> {
        let (to, mut from) = tokio::sync::mpsc::unbounded_channel();
        let mut s = State { to: Some(to), ..State::default() };
        let at = |k: f64| {
            vec![
                Contact { id: 1, x: 40.0 + a.0 * k, y: 30.0 + a.1 * k },
                Contact { id: 2, x: 65.0 + b.0 * k, y: 30.0 + b.1 * k },
            ]
        };
        s.swipe = Some(PadSwipe {
            ids: vec![1, 2],
            at: (52.5, 30.0),
            what: PadMove::Undecided,
            start: (52.5, 30.0),
            start_pair: [(40.0, 30.0), (65.0, 30.0)],
            from: (100, 200),
            moved: false,
            sent: Instant::now(),
        });
        for k in 1..=10 {
            on_pad(&mut s, HWND::default(), at(f64::from(k)));
        }
        on_pad(&mut s, HWND::default(), Vec::new());
        std::iter::from_fn(|| from.try_recv().ok()).collect()
    }

    fn pinches(v: &[Input]) -> Vec<(u16, i16)> {
        v.iter().filter_map(|i| if let Input::Pinch { scale, angle, .. } = i { Some((*scale, *angle)) } else { None }).collect()
    }

    #[test]
    fn swipes_stay_swipes() {
        // Straight, sideways, and with one finger leading.
        for (a, b) in [((0.0, 1.0), (0.0, 1.0)), ((1.0, 0.0), (1.0, 0.0)), ((1.0, 0.0), (0.8, 0.0)), ((0.1, -1.0), (-0.1, -0.8))] {
            let v = gesture(a, b);
            assert!(pinches(&v).is_empty(), "{a:?} {b:?}: {v:?}");
            assert!(v.iter().any(|i| matches!(i, Input::Swipe { .. })), "{a:?} {b:?}: {v:?}");
            assert_eq!(v.last(), Some(&Input::PanEnd));
        }
    }

    #[test]
    fn pinches_are_pinches() {
        // Both fingers, then only one of them, apart and together.
        for (a, b, out) in [
            ((-0.5, 0.0), (0.5, 0.0), true),
            ((0.5, 0.0), (-0.5, 0.0), false),
            ((0.0, 0.0), (1.0, 0.0), true),
            ((1.0, 0.0), (0.0, 0.0), false),
        ] {
            let v = gesture(a, b);
            assert!(!v.iter().any(|i| matches!(i, Input::Swipe { .. })), "{a:?} {b:?}: {v:?}");
            let (scale, _) = *pinches(&v).last().expect("no pinch");
            assert!(if out { scale > 1300 } else { scale < 700 }, "{a:?} {b:?}: {scale}");
            assert_eq!(v.last(), Some(&Input::PanEnd));
        }
    }

    #[test]
    fn a_tap_is_neither() {
        assert!(gesture((0.02, 0.01), (-0.03, 0.02)).is_empty());
    }
}
