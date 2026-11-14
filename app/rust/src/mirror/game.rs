//! Game mode's controls: the joystick that WASD / the arrows work (always
//! where most games have it, low on the left; nothing to set up), and
//! buttons bound to keys (a circle on the picture plus a key: holding the
//! key holds a finger there). See `super::control` for how they're played
//! and edited.
//!
//! A button layout belongs to a phone, the app in front on it
//! (`Input::App`) and the picture's orientation, so each game keeps its own
//! once set up. Kept in `%APPDATA%\Nudge\game-layouts.txt`, tab-separated:
//!
//! ```text
//! B <phone> <app> <landscape|portrait> <virtual key> <x> <y> <r>
//! ```
//!
//! Positions are fractions of the picture, radii fractions of its shorter
//! side. (Joystick lines, "J", from the first version are ignored.)

use std::collections::HashMap;
use std::path::PathBuf;

use windows::Win32::UI::Input::KeyboardAndMouse::*;

/// A new button's radius (fraction of the picture's shorter side): about
/// a game's on-screen button.
pub(super) const BUTTON_R: f64 = 0.06;

/// Radii are kept within these.
pub(super) const MIN_R: f64 = 0.02;
pub(super) const MAX_R: f64 = 0.5;

/// A game's joystick: its centre as fractions of the picture, its radius as
/// a fraction of the picture's shorter side.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Joystick {
    pub x: f64,
    pub y: f64,
    pub r: f64,
}

impl Joystick {
    /// Where most games put it: low on the left (a floating joystick, as in
    /// FC Mobile, starts wherever the finger goes down there).
    pub fn default_for(landscape: bool) -> Self {
        if landscape {
            Self { x: 0.16, y: 0.70, r: 0.14 }
        } else {
            Self { x: 0.25, y: 0.80, r: 0.14 }
        }
    }
}

/// A spot on the picture that a key holds a finger on.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Button {
    /// The key (a Windows virtual-key code); 0 while it waits for one.
    pub vk: u16,
    pub x: f64,
    pub y: f64,
    pub r: f64,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub(super) struct Layout {
    pub buttons: Vec<Button>,
}

/// Every phone's layouts, by "<phone>\t<app>\t<orientation>".
#[derive(Default)]
pub(super) struct Layouts {
    all: HashMap<String, Layout>,
}

fn dir() -> Option<PathBuf> {
    Some(PathBuf::from(std::env::var_os("APPDATA")?).join("Nudge"))
}

/// Tabs and line breaks would break the file.
fn clean(s: &str) -> String {
    s.replace(['\t', '\n', '\r'], " ")
}

fn key(phone: &str, app: &str, landscape: bool) -> String {
    format!("{}\t{}\t{}", clean(phone), clean(app), if landscape { "landscape" } else { "portrait" })
}

impl Layouts {
    pub fn load() -> Self {
        let mut all: HashMap<String, Layout> = HashMap::new();
        let text = dir().and_then(|d| std::fs::read_to_string(d.join("game-layouts.txt")).ok()).unwrap_or_default();
        for line in text.lines() {
            let f: Vec<&str> = line.split('\t').collect();
            let ["B", phone, app, orientation, vk, x, y, r] = f[..] else { continue };
            let (Ok(vk), Ok(x), Ok(y), Ok(r)) = (vk.parse(), x.parse(), y.parse(), r.parse()) else { continue };
            all.entry(format!("{phone}\t{app}\t{orientation}")).or_default().buttons.push(Button { vk, x, y, r });
        }
        Self { all }
    }

    pub fn save(&self) {
        let Some(dir) = dir() else { return };
        let mut keys: Vec<&String> = self.all.keys().collect();
        keys.sort();
        let mut text = String::new();
        for k in keys {
            for b in self.all[k].buttons.iter().filter(|b| b.vk != 0) {
                text += &format!("B\t{k}\t{}\t{}\t{}\t{}\n", b.vk, b.x, b.y, b.r);
            }
        }
        let _ = std::fs::create_dir_all(&dir);
        if let Err(e) = std::fs::write(dir.join("game-layouts.txt"), text) {
            log::warn!("mirror: couldn't save the game controls: {e}");
        }
    }

    /// The layout for this phone, app and orientation (none set up: no buttons).
    pub fn get(&self, phone: &str, app: &str, landscape: bool) -> Layout {
        self.all.get(&key(phone, app, landscape)).cloned().unwrap_or_default()
    }

    /// Changes this app's layout. Not saved until `save` (a drag changes it
    /// on every mouse move).
    pub fn change(&mut self, phone: &str, app: &str, landscape: bool, f: impl FnOnce(&mut Layout)) {
        f(self.all.entry(key(phone, app, landscape)).or_default());
    }
}

/// Keys that can't be bound: they move the joystick or work the window.
pub(super) fn reserved(vk: VIRTUAL_KEY) -> bool {
    matches!(
        vk,
        VK_W | VK_A | VK_S | VK_D | VK_UP | VK_DOWN | VK_LEFT | VK_RIGHT | VK_ESCAPE | VK_F2 | VK_F3 | VK_F11 | VK_LWIN | VK_RWIN
    )
}

/// A key's name as printed on it (for the labels on the picture).
pub(super) fn key_name(vk: u16) -> String {
    let v = VIRTUAL_KEY(vk);
    let named = match v {
        VK_SPACE => "Space",
        VK_SHIFT | VK_LSHIFT => "Shift",
        VK_RSHIFT => "R Shift",
        VK_CONTROL | VK_LCONTROL => "Ctrl",
        VK_RCONTROL => "R Ctrl",
        VK_MENU | VK_LMENU => "Alt",
        VK_RMENU => "R Alt",
        VK_TAB => "Tab",
        VK_RETURN => "Enter",
        VK_BACK => "Bksp",
        VK_CAPITAL => "Caps",
        VK_DELETE => "Del",
        VK_INSERT => "Ins",
        VK_HOME => "Home",
        VK_END => "End",
        VK_PRIOR => "PgUp",
        VK_NEXT => "PgDn",
        _ => "",
    };
    if !named.is_empty() {
        return named.into();
    }
    match vk {
        0x30..=0x39 | 0x41..=0x5A => return char::from(vk as u8).to_string(),
        0x60..=0x69 => return format!("Num{}", vk - 0x60),
        0x70..=0x87 => return format!("F{}", vk - 0x6F),
        _ => {}
    }
    // Punctuation and the rest: the character it types on this keyboard.
    let ch = unsafe { MapVirtualKeyW(u32::from(vk), MAPVK_VK_TO_CHAR) } & 0x7FFF_FFFF;
    match char::from_u32(ch) {
        Some(c) if ch > 0x20 => c.to_uppercase().to_string(),
        _ => format!("#{vk}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_app_keeps_its_own_buttons() {
        let mut all = Layouts::default();
        all.change("S24", "com.game", true, |l| l.buttons.push(Button { vk: 0x20, x: 0.9, y: 0.8, r: 0.05 }));
        assert_eq!(all.get("S24", "com.game", true).buttons.len(), 1);
        assert!(all.get("S24", "com.other", true).buttons.is_empty());
        assert!(all.get("S24", "com.game", false).buttons.is_empty());
        assert!(all.get("Pixel", "com.game", true).buttons.is_empty());
    }

    #[test]
    fn key_names() {
        assert_eq!(key_name(VK_SPACE.0), "Space");
        assert_eq!(key_name(0x51), "Q");
        assert_eq!(key_name(0x35), "5");
        assert_eq!(key_name(VK_F5.0), "F5");
    }
}
