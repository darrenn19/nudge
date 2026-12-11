//! Remote control during screen mirroring: the messages the viewing device
//! sends to control the shared one (taps, drags, scrolling, keys, text), and
//! the shared device's reply saying whether control works.
//!
//! They travel on the mirroring session as messages on [`STREAM`]
//! (`Session::send_message`): encrypted with the session, in order,
//! recovered when lost. Only the shared device's user can turn control on
//! (on Android, Nudge's Accessibility switch), and only while it's sharing:
//! a session exists only after they agreed, and ends when it locks.
//!
//! Positions are fractions of the shared picture as it's shown now (0 = left
//! or top edge, 65535 = right or bottom), so the viewer needs neither the
//! shared screen's size nor its rotation.
//!
//! Wire format (integers big-endian), one per message:
//!
//! | kind | body |
//! |---|---|
//! | 1 Touch | action u8 (0 down, 1 move, 2 up, 3 cancel), pointer u8, x u16, y u16 |
//! | 2 Scroll | x u16, y u16, dx i16, dy i16 (1/120 of a wheel notch; positive dy = wheel away from the user) |
//! | 3 Key | key u8 (see [`Key`]), then optionally mods u8 (1 Shift, 2 Ctrl) |
//! | 4 Text | UTF-8, at most [`MAX_TEXT`] bytes |
//! | 5 Status | u8 (see [`ControlStatus`]): from the shared device |
//! | 6 Pan | x u16, y u16, dx i16, dy i16: content dragged by this share of the picture (32767 = all of it); touchpad scrolling |
//! | 7 PanEnd | (none): the fingers left the touchpad: let go now, at the speed they were moving |
//! | 9 Swipe | x u16, y u16, dx i16, dy i16: the touchpad fingers moved this far, in 1/100 mm; the shared device's finger moves the same distance on its screen (1:1, as if on the phone) |
//! | 10 Locked | u8 (1 locked, 0 unlocked): from the shared device. While it's locked nothing is shared (no picture, input ignored); it resumes on unlock, or the session ends after a while |
//! | 12 Resuming | (none): from the shared device: it's unlocked, but its system stopped the screen capture at the lock (Android 16+), so its user is asked to allow sharing again; the picture carries on once they do |
//! | 13 View | long side u16: from the viewer: the picture's longer side as shown now, in its pixels. The shared device needn't send more: fewer pixels encode and travel faster |
//! | 11 Audio | u8 (1 on, 0 off): from the viewer: play the shared device's sound here. The shared device sends it on [`AUDIO_STREAM`] as raw PCM (48 kHz, stereo, 16-bit little-endian, 10 ms per frame, each a keyframe) |
//! | 14 AudioStays | UTF-8 name, at most [`MAX_TEXT`] bytes: from the shared device, after `Audio`: its sound plays on headphones there (named), so it stays there and isn't sent; empty: it's sent again |
//! | 8 Mode | flags u8 (1 = game mode): the viewer's mode; the shared device trades picture size for latency in game mode |
//! | 15 App | UTF-8 app ID, a 0 byte, UTF-8 name (at most [`MAX_TEXT`] bytes in all): from the shared device: the app in front now (Android: its package and label). The viewer keeps game controls per app |
//! | 16 Screen | width u16, height u16, corner radii 4 × u16 (top left, top right, bottom right, bottom left), then up to [`MAX_CUTOUTS`] cut-outs, each left, top, right, bottom u16: from the shared device: its screen's shape as it's turned now, in its pixels (Android: `RoundedCorner`, `DisplayCutout`). Sent at the start and when it turns; the viewer draws the device around the picture |
//! | 17 Rotate | (none): from the viewer: turn the shared screen to the other orientation and hold it there (until pressed again or the session ends) |
//! | 18 Capture | u8 (1 screenshot, 2 start recording, 3 stop recording): from the viewer: the shared device captures its own screen at full size, saves it there and sends the file to the viewer |
//! | 19 Recording | u8 (1 recording, 0 not): from the shared device: whether it's recording now (after `Capture`, or when a recording ended by itself) |
//! | 20 Buttons | up to [`MAX_BUTTONS`] of: button u8 (see [`SideButton`]), edge u8 (0 left, 1 top, 2 right, 3 bottom), from u16, to u16 (along that edge, 0 = its left or top end, 65535 = the other): from the shared device: its physical side buttons as the picture is turned now (a known layout for its model). Sent at the start and when it turns; the viewer draws them on the device's edge, and clicking one sends its `Key` |
//! | 21 Rotatable | u8 (1 yes, 0 no): from the shared device: whether the app in front lets the screen be turned (`Rotate`); no: its orientation is fixed (the viewer greys its rotate button). Sent when it changes; not sent: assume yes |
//! | 22 Volume | steps i8 (positive: louder): from the shared device, while the viewer plays its sound (`Audio`): its volume buttons were pressed; the viewer's volume changes instead |
//! | 23 Media | u8 (see [`MediaButton`]): from the viewer, while it plays the shared device's sound: a media button there (headphones, keyboard), for the shared device's player |
//! | 24 Playing | u8 (1 yes, 0 no): from the shared device, while the viewer plays its sound: whether media is playing there. Sent at the start and when it changes |
//! | 25 LongPress | x u16, y u16: from the viewer (a right click): the long press action of what is there, at once where the shared device can; otherwise a finger held that long |
//! | 26 Pinch | x u16, y u16, scale u16 (1/1000), angle i16 (1/1000 rad, clockwise), dx i16, dy i16 (1/100 mm): two fingers around a point, as they are now compared with the pinch's start: that much further apart, turned and moved. Scale 0: still there, unchanged; ends with PanEnd |
//!
//! Keys with mods: Ctrl+Backspace / Ctrl+Delete delete a word, Ctrl+Left /
//! Right move by a word, Shift with a move selects, Home / End go to the
//! line's start or end (with Ctrl, the text's), Enter sends (in a chat: its
//! Send button) and Shift+Enter starts a new line.
//!
//! A held touch: the viewer repeats the last `Move` at least every
//! [`HOLD_REPEAT_MS`] while a pointer stays down without moving, and the
//! shared device lifts a pointer that hears nothing for [`HOLD_TIMEOUT_MS`]
//! (its `Up` was lost, or the viewer went away). The shared device sends
//! `Status` once it has heard from the viewer, and again when it changes.

/// The session stream input travels on (video is 0).
pub const STREAM: u8 = 1;

/// The stream the shared device's sound travels on, once the viewer asks
/// for it (`Input::Audio`): raw PCM, 48 kHz, stereo, 16-bit little-endian.
pub const AUDIO_STREAM: u8 = 2;
pub const AUDIO_RATE: u32 = 48_000;
pub const AUDIO_CHANNELS: u16 = 2;

/// Longest text in one message, bytes.
pub const MAX_TEXT: usize = 1000;

/// Most cut-outs (camera holes, notches) in a `Screen` message.
pub const MAX_CUTOUTS: usize = 8;

/// Most side buttons in a `Buttons` message.
pub const MAX_BUTTONS: usize = 8;

/// While a pointer is held still, the viewer repeats its position this often.
pub const HOLD_REPEAT_MS: u64 = 250;

/// A pointer down with no message for this long is lifted.
pub const HOLD_TIMEOUT_MS: u64 = 1000;

const TOUCH: u8 = 1;
const SCROLL: u8 = 2;
const KEY: u8 = 3;
const TEXT: u8 = 4;
const STATUS: u8 = 5;
const PAN: u8 = 6;
const PAN_END: u8 = 7;
const MODE: u8 = 8;
const SWIPE: u8 = 9;
const LOCKED: u8 = 10;
const AUDIO: u8 = 11;
const RESUMING: u8 = 12;
const VIEW: u8 = 13;
const AUDIO_STAYS: u8 = 14;
const APP: u8 = 15;
const SCREEN: u8 = 16;
const ROTATE: u8 = 17;
const CAPTURE: u8 = 18;
const RECORDING: u8 = 19;
const BUTTONS: u8 = 20;
const ROTATABLE: u8 = 21;
const VOLUME: u8 = 22;
const MEDIA: u8 = 23;
const PLAYING: u8 = 24;
const LONG_PRESS: u8 = 25;
const PINCH: u8 = 26;

/// A physical button on the shared device's edge (`Input::Buttons`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SideButton {
    VolumeUp = 1,
    VolumeDown = 2,
    Power = 3,
}

/// One side button: which, on which edge (0 left, 1 top, 2 right, 3
/// bottom, as the picture is turned now), from and to along that edge
/// (0..=65535 from its left or top end).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ButtonPlace {
    pub button: SideButton,
    pub edge: u8,
    pub from: u16,
    pub to: u16,
}

/// A media button on headphones or a keyboard (`Input::Media`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MediaButton {
    Play = 1,
    Pause = 2,
    Next = 3,
    Previous = 4,
}

/// What `Input::Capture` asks for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Capture {
    Screenshot = 1,
    StartRecording = 2,
    StopRecording = 3,
}

/// `Mode` flag: game mode is on.
pub const GAME: u8 = 1;

/// Modifier bits sent with a key.
pub const SHIFT: u8 = 1;
pub const CTRL: u8 = 2;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TouchAction {
    Down = 0,
    Move = 1,
    Up = 2,
    /// Lift without acting (the pointer left the window mid-drag).
    Cancel = 3,
}

/// Keys and system buttons.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Key {
    Back = 1,
    Home = 2,
    Recents = 3,
    Notifications = 4,
    QuickSettings = 5,
    /// The side buttons: the media volume one step, the power button
    /// pressed (locks the screen) or held (the power menu).
    VolumeUp = 6,
    VolumeDown = 7,
    Power = 8,
    PowerMenu = 9,
    Enter = 10,
    Backspace = 11,
    Delete = 12,
    Left = 13,
    Right = 14,
    Up = 15,
    Down = 16,
    /// Start of the line (with Ctrl: of the text).
    LineStart = 17,
    LineEnd = 18,
    SelectAll = 20,
    Copy = 21,
    Cut = 22,
    Paste = 23,
}

impl Key {
    fn from_u8(b: u8) -> Option<Self> {
        use Key::*;
        Some(match b {
            1 => Back,
            2 => Home,
            3 => Recents,
            4 => Notifications,
            5 => QuickSettings,
            6 => VolumeUp,
            7 => VolumeDown,
            8 => Power,
            9 => PowerMenu,
            10 => Enter,
            11 => Backspace,
            12 => Delete,
            13 => Left,
            14 => Right,
            15 => Up,
            16 => Down,
            17 => LineStart,
            18 => LineEnd,
            20 => SelectAll,
            21 => Copy,
            22 => Cut,
            23 => Paste,
            _ => return None,
        })
    }
}

/// Whether the shared device can be controlled.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ControlStatus {
    /// It can't be (no way to inject input there).
    Unavailable = 0,
    Ready = 1,
    /// Its user has to turn it on first (Android: the Accessibility switch);
    /// they've been shown how.
    NeedsSetup = 2,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Input {
    Touch {
        action: TouchAction,
        pointer: u8,
        x: u16,
        y: u16,
    },
    /// Mouse wheel or touchpad scrolling at a point.
    Scroll {
        x: u16,
        y: u16,
        dx: i16,
        dy: i16,
    },
    /// A key, with modifiers (`SHIFT` | `CTRL`).
    Key(Key, u8),
    /// Typed text, inserted at the cursor (replacing a selection).
    Text(String),
    Status(ControlStatus),
    /// Touchpad scrolling at a point: drag the content by `dx`, `dy` as a
    /// share of the picture (32767 = its whole width or height). Moves the
    /// phone's content as far as the PC's would move, whatever the sizes.
    Pan {
        x: u16,
        y: u16,
        dx: i16,
        dy: i16,
    },
    /// The fingers left the touchpad: the phone's finger lets go at once,
    /// so a quick swipe flings and a slow one stops where it is.
    PanEnd,
    /// Touchpad scrolling measured on the touchpad itself: its fingers moved
    /// `dx`, `dy` (1/100 mm; down and right positive). The shared device's
    /// finger moves as far on its own screen, so a swipe feels as on the
    /// phone. Ends with `PanEnd`.
    Swipe {
        x: u16,
        y: u16,
        dx: i16,
        dy: i16,
    },
    /// From the shared device: it locked (true) or unlocked. While locked
    /// the session is paused (`realtime::Handle::pause`).
    Locked(bool),
    /// From the shared device: unlocked, waiting for its user to allow
    /// sharing again (the system stopped the capture at the lock).
    Resuming,
    /// From the viewer: the picture's longer side as shown there, in its
    /// pixels (sent when the window settles at a new size).
    View(u16),
    /// From the viewer: play the shared device's sound on the viewer
    /// (true), or leave it on the shared device.
    Audio(bool),
    /// From the shared device, while the viewer wants its sound: it plays
    /// on headphones there (their name), so it stays there; empty: it's
    /// sent again. Headphones on both sides are often the same pair, which
    /// plays one device at a time, and the phone can't go quiet on them
    /// (its volume is the headphones' own).
    AudioStays(String),
    /// The viewer's mode (`GAME`): sent when it changes. Older shared
    /// devices ignore it.
    Mode(u8),
    /// From the shared device: the app in front now, by its ID (Android:
    /// the package, e.g. `com.ea.gp.fifamobile`) and the name its user
    /// knows it by. Sent when it changes; older viewers ignore it.
    App {
        id: String,
        name: String,
    },
    /// From the shared device: its screen's shape as it's turned now, in
    /// its pixels: size, corner radii (top left, top right, bottom right,
    /// bottom left) and cut-outs (camera holes, notches: left, top, right,
    /// bottom). Sent at the start and when it turns; older viewers ignore it.
    Screen(ScreenShape),
    /// From the viewer: turn the shared screen to the other orientation
    /// and hold it there.
    Rotate,
    /// From the viewer: a screenshot or a recording of the shared screen,
    /// made there at full size, kept there and sent to the viewer.
    Capture(Capture),
    /// From the shared device: whether it's recording now.
    Recording(bool),
    /// From the shared device: its side buttons as the picture is turned now.
    Buttons(Vec<ButtonPlace>),
    /// From the shared device: whether the app in front lets the screen be
    /// turned (false: its orientation is fixed, `Rotate` does nothing).
    Rotatable(bool),
    /// From the shared device, while its sound plays at the viewer: its
    /// volume buttons, in steps (positive: louder), for the viewer's volume.
    Volume(i8),
    /// From the viewer, while it plays the shared device's sound: a media button.
    Media(MediaButton),
    /// From the shared device, while its sound plays at the viewer: media is playing.
    Playing(bool),
    /// From the viewer: the long press action of what is at this point (a
    /// right click), without a long press's wait where possible.
    LongPress {
        x: u16,
        y: u16,
    },
    /// From the viewer: two fingers around (x, y), compared with how the
    /// pinch started: `scale` in 1/1000, `angle` in 1/1000 rad clockwise,
    /// moved by `dx`, `dy` 1/100 mm. Ends with `PanEnd`.
    Pinch {
        x: u16,
        y: u16,
        scale: u16,
        angle: i16,
        dx: i16,
        dy: i16,
    },
}

/// A screen's shape (`Input::Screen`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ScreenShape {
    pub width: u16,
    pub height: u16,
    pub radii: [u16; 4],
    pub cutouts: Vec<[u16; 4]>,
}

/// `t`, cut to at most [`MAX_TEXT`] bytes on a character.
fn cut(t: &str) -> &str {
    cut_to(t, MAX_TEXT)
}

/// `t`, cut to at most `max` bytes on a character.
fn cut_to(t: &str, max: usize) -> &str {
    let mut end = t.len().min(max);
    while !t.is_char_boundary(end) {
        end -= 1;
    }
    &t[..end]
}

impl Input {
    pub fn encode(&self) -> Vec<u8> {
        match self {
            Input::Touch {
                action,
                pointer,
                x,
                y,
            } => {
                let mut m = vec![TOUCH, *action as u8, *pointer];
                m.extend_from_slice(&x.to_be_bytes());
                m.extend_from_slice(&y.to_be_bytes());
                m
            }
            Input::Scroll { x, y, dx, dy } => {
                let mut m = vec![SCROLL];
                for v in [*x, *y, *dx as u16, *dy as u16] {
                    m.extend_from_slice(&v.to_be_bytes());
                }
                m
            }
            Input::Key(k, 0) => vec![KEY, *k as u8],
            Input::Key(k, mods) => vec![KEY, *k as u8, *mods],
            Input::Text(t) => {
                let mut m = vec![TEXT];
                m.extend_from_slice(cut(t).as_bytes());
                m
            }
            Input::Status(s) => vec![STATUS, *s as u8],
            Input::Pan { x, y, dx, dy } => {
                let mut m = vec![PAN];
                for v in [*x, *y, *dx as u16, *dy as u16] {
                    m.extend_from_slice(&v.to_be_bytes());
                }
                m
            }
            Input::PanEnd => vec![PAN_END],
            Input::Mode(flags) => vec![MODE, *flags],
            Input::Locked(l) => vec![LOCKED, u8::from(*l)],
            Input::Audio(on) => vec![AUDIO, u8::from(*on)],
            Input::Resuming => vec![RESUMING],
            Input::AudioStays(name) => {
                let mut m = vec![AUDIO_STAYS];
                m.extend_from_slice(cut(name).as_bytes());
                m
            }
            Input::App { id, name } => {
                let mut m = vec![APP];
                let id = cut_to(id, 255);
                m.extend_from_slice(id.as_bytes());
                m.push(0);
                m.extend_from_slice(cut_to(name, MAX_TEXT - id.len() - 1).as_bytes());
                m
            }
            Input::Rotate => vec![ROTATE],
            Input::Capture(c) => vec![CAPTURE, *c as u8],
            Input::Recording(on) => vec![RECORDING, u8::from(*on)],
            Input::Rotatable(on) => vec![ROTATABLE, u8::from(*on)],
            Input::Volume(steps) => vec![VOLUME, *steps as u8],
            Input::Media(b) => vec![MEDIA, *b as u8],
            Input::Playing(on) => vec![PLAYING, u8::from(*on)],
            Input::LongPress { x, y } => {
                let mut m = vec![LONG_PRESS];
                for v in [*x, *y] {
                    m.extend_from_slice(&v.to_be_bytes());
                }
                m
            }
            Input::Pinch {
                x,
                y,
                scale,
                angle,
                dx,
                dy,
            } => {
                let mut m = vec![PINCH];
                for v in [*x, *y, *scale, *angle as u16, *dx as u16, *dy as u16] {
                    m.extend_from_slice(&v.to_be_bytes());
                }
                m
            }
            Input::Buttons(all) => {
                let mut m = vec![BUTTONS];
                for b in all.iter().take(MAX_BUTTONS) {
                    m.push(b.button as u8);
                    m.push(b.edge);
                    m.extend_from_slice(&b.from.to_be_bytes());
                    m.extend_from_slice(&b.to.to_be_bytes());
                }
                m
            }
            Input::Screen(s) => {
                let mut m = vec![SCREEN];
                let cutouts = s.cutouts.iter().take(MAX_CUTOUTS).flatten();
                for v in [s.width, s.height].iter().chain(&s.radii).chain(cutouts) {
                    m.extend_from_slice(&v.to_be_bytes());
                }
                m
            }
            Input::View(long) => {
                let mut m = vec![VIEW];
                m.extend_from_slice(&long.to_be_bytes());
                m
            }
            Input::Swipe { x, y, dx, dy } => {
                let mut m = vec![SWIPE];
                for v in [*x, *y, *dx as u16, *dy as u16] {
                    m.extend_from_slice(&v.to_be_bytes());
                }
                m
            }
        }
    }

    /// `None` for anything malformed or unknown (a newer peer): ignore it.
    pub fn parse(m: &[u8]) -> Option<Self> {
        let (&kind, b) = m.split_first()?;
        let u16_at = |i: usize| u16::from_be_bytes([b[i], b[i + 1]]);
        Some(match kind {
            TOUCH if b.len() >= 6 => Input::Touch {
                action: match b[0] {
                    0 => TouchAction::Down,
                    1 => TouchAction::Move,
                    2 => TouchAction::Up,
                    3 => TouchAction::Cancel,
                    _ => return None,
                },
                pointer: b[1],
                x: u16_at(2),
                y: u16_at(4),
            },
            SCROLL if b.len() >= 8 => Input::Scroll {
                x: u16_at(0),
                y: u16_at(2),
                dx: u16_at(4) as i16,
                dy: u16_at(6) as i16,
            },
            KEY if !b.is_empty() => Input::Key(
                Key::from_u8(b[0])?,
                b.get(1).copied().unwrap_or(0) & (SHIFT | CTRL),
            ),
            TEXT if b.len() <= MAX_TEXT => Input::Text(String::from_utf8(b.to_vec()).ok()?),
            STATUS if !b.is_empty() => Input::Status(match b[0] {
                0 => ControlStatus::Unavailable,
                1 => ControlStatus::Ready,
                2 => ControlStatus::NeedsSetup,
                _ => return None,
            }),
            PAN if b.len() >= 8 => Input::Pan {
                x: u16_at(0),
                y: u16_at(2),
                dx: u16_at(4) as i16,
                dy: u16_at(6) as i16,
            },
            PAN_END => Input::PanEnd,
            MODE if !b.is_empty() => Input::Mode(b[0]),
            LOCKED if !b.is_empty() => Input::Locked(b[0] != 0),
            AUDIO if !b.is_empty() => Input::Audio(b[0] != 0),
            RESUMING => Input::Resuming,
            AUDIO_STAYS if b.len() <= MAX_TEXT => {
                Input::AudioStays(String::from_utf8(b.to_vec()).ok()?)
            }
            VIEW if b.len() >= 2 => Input::View(u16_at(0)),
            APP if b.len() <= MAX_TEXT => {
                let zero = b.iter().position(|&c| c == 0)?;
                Input::App {
                    id: String::from_utf8(b[..zero].to_vec()).ok()?,
                    name: String::from_utf8(b[zero + 1..].to_vec()).ok()?,
                }
            }
            ROTATE => Input::Rotate,
            CAPTURE if !b.is_empty() => Input::Capture(match b[0] {
                1 => Capture::Screenshot,
                2 => Capture::StartRecording,
                3 => Capture::StopRecording,
                _ => return None,
            }),
            RECORDING if !b.is_empty() => Input::Recording(b[0] != 0),
            ROTATABLE if !b.is_empty() => Input::Rotatable(b[0] != 0),
            VOLUME if !b.is_empty() => Input::Volume(b[0] as i8),
            MEDIA if !b.is_empty() => Input::Media(match b[0] {
                1 => MediaButton::Play,
                2 => MediaButton::Pause,
                3 => MediaButton::Next,
                4 => MediaButton::Previous,
                _ => return None,
            }),
            PLAYING if !b.is_empty() => Input::Playing(b[0] != 0),
            LONG_PRESS if b.len() >= 4 => Input::LongPress {
                x: u16_at(0),
                y: u16_at(2),
            },
            PINCH if b.len() >= 12 => Input::Pinch {
                x: u16_at(0),
                y: u16_at(2),
                scale: u16_at(4),
                angle: u16_at(6) as i16,
                dx: u16_at(8) as i16,
                dy: u16_at(10) as i16,
            },
            BUTTONS => Input::Buttons(
                b.chunks_exact(6)
                    .take(MAX_BUTTONS)
                    .filter_map(|c| {
                        let button = match c[0] {
                            1 => SideButton::VolumeUp,
                            2 => SideButton::VolumeDown,
                            3 => SideButton::Power,
                            _ => return None, // a newer kind: skipped
                        };
                        Some(ButtonPlace {
                            button,
                            edge: c[1] & 3,
                            from: u16::from_be_bytes([c[2], c[3]]),
                            to: u16::from_be_bytes([c[4], c[5]]),
                        })
                    })
                    .collect(),
            ),
            SCREEN if b.len() >= 12 => {
                let at = |i: usize| u16_at(2 * i);
                let cutouts = (b.len() - 12) / 8;
                Input::Screen(ScreenShape {
                    width: at(0),
                    height: at(1),
                    radii: [at(2), at(3), at(4), at(5)],
                    cutouts: (0..cutouts.min(MAX_CUTOUTS))
                        .map(|c| {
                            let i = 6 + 4 * c;
                            [at(i), at(i + 1), at(i + 2), at(i + 3)]
                        })
                        .collect(),
                })
            }
            SWIPE if b.len() >= 8 => Input::Swipe {
                x: u16_at(0),
                y: u16_at(2),
                dx: u16_at(4) as i16,
                dy: u16_at(6) as i16,
            },
            _ => return None,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trips() {
        let all = [
            Input::Touch {
                action: TouchAction::Down,
                pointer: 0,
                x: 0,
                y: 65535,
            },
            Input::Touch {
                action: TouchAction::Cancel,
                pointer: 3,
                x: 1234,
                y: 4321,
            },
            Input::Scroll {
                x: 10,
                y: 20,
                dx: -120,
                dy: 360,
            },
            Input::Key(Key::Back, 0),
            Input::Key(Key::Paste, 0),
            Input::Key(Key::Backspace, CTRL),
            Input::Key(Key::LineEnd, SHIFT | CTRL),
            Input::Pan {
                x: 1,
                y: 2,
                dx: -300,
                dy: 4000,
            },
            Input::PanEnd,
            Input::Mode(GAME),
            Input::Mode(0),
            Input::Locked(true),
            Input::Locked(false),
            Input::Audio(true),
            Input::Resuming,
            Input::AudioStays("soundcore Liberty 5 Pro".into()),
            Input::AudioStays(String::new()),
            Input::View(1400),
            Input::App {
                id: "com.ea.gp.fifamobile".into(),
                name: "FC Mobile".into(),
            },
            Input::App {
                id: String::new(),
                name: String::new(),
            },
            Input::Swipe {
                x: 3,
                y: 4,
                dx: -250,
                dy: 1234,
            },
            Input::Screen(ScreenShape {
                width: 1080,
                height: 2340,
                radii: [101, 101, 99, 99],
                cutouts: vec![[496, 0, 584, 88]],
            }),
            Input::Rotate,
            Input::Capture(Capture::Screenshot),
            Input::Capture(Capture::StartRecording),
            Input::Capture(Capture::StopRecording),
            Input::Recording(true),
            Input::Recording(false),
            Input::Buttons(vec![
                ButtonPlace {
                    button: SideButton::VolumeUp,
                    edge: 2,
                    from: 14000,
                    to: 19600,
                },
                ButtonPlace {
                    button: SideButton::Power,
                    edge: 1,
                    from: 27500,
                    to: 33400,
                },
            ]),
            Input::Buttons(Vec::new()),
            Input::Rotatable(false),
            Input::Rotatable(true),
            Input::Volume(-1),
            Input::Volume(2),
            Input::Media(MediaButton::Play),
            Input::Media(MediaButton::Previous),
            Input::Playing(true),
            Input::LongPress { x: 1, y: 65535 },
            Input::Pinch {
                x: 1,
                y: 2,
                scale: 1500,
                angle: -300,
                dx: -7,
                dy: 8,
            },
            Input::Key(Key::VolumeUp, 0),
            Input::Key(Key::PowerMenu, 0),
            Input::Screen(ScreenShape {
                width: 2340,
                height: 1080,
                radii: [0; 4],
                cutouts: Vec::new(),
            }),
            Input::Text("héllo 👋".into()),
            Input::Text(String::new()),
            Input::Status(ControlStatus::NeedsSetup),
        ];
        for i in all {
            assert_eq!(Input::parse(&i.encode()), Some(i));
        }
    }

    #[test]
    fn long_text_is_cut_on_a_character() {
        let t = "é".repeat(MAX_TEXT); // 2 bytes each
        let Some(Input::Text(got)) = Input::parse(&Input::Text(t).encode()) else {
            panic!()
        };
        assert_eq!(got.len(), MAX_TEXT);
        assert!(got.chars().all(|c| c == 'é'));
    }

    #[test]
    fn rejects_malformed() {
        assert_eq!(Input::parse(&[]), None);
        assert_eq!(Input::parse(&[TOUCH, 0, 0, 1]), None);
        assert_eq!(Input::parse(&[TOUCH, 9, 0, 0, 0, 0, 0]), None);
        assert_eq!(Input::parse(&[KEY, 99]), None);
        assert_eq!(Input::parse(&[TEXT, 0xFF]), None);
        assert_eq!(Input::parse(&[77]), None);
        assert_eq!(Input::parse(&[SCREEN, 0, 1, 0, 2]), None);
        assert_eq!(Input::parse(&[CAPTURE, 9]), None);
        assert_eq!(Input::parse(&[CAPTURE]), None);
    }

    #[test]
    fn screen_keeps_at_most_max_cutouts() {
        let shape = ScreenShape {
            width: 10,
            height: 20,
            radii: [1, 2, 3, 4],
            cutouts: vec![[1, 2, 3, 4]; MAX_CUTOUTS + 3],
        };
        let Some(Input::Screen(got)) = Input::parse(&Input::Screen(shape).encode()) else {
            panic!()
        };
        assert_eq!(got.cutouts.len(), MAX_CUTOUTS);
    }
}
