//! The mirror window's settings (its "..." menu), kept between sessions in
//! `%APPDATA%\Nudge\mirror-window.txt`, one `name=on|off` per line: game
//! mode, full screen, keep on top, where the phone's sound plays, whether
//! game controls show while playing, and the phone frame. Saved
//! as soon as one changes; applied when a mirror window opens.

use std::sync::Mutex;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Settings {
    pub game: bool,
    pub fullscreen: bool,
    pub on_top: bool,
    /// The phone's sound plays on this PC.
    pub audio: bool,
    /// Game mode's controls aren't drawn over the picture while playing.
    pub hide_keys: bool,
    /// The window is the phone: see-through, the phone drawn around the
    /// picture (`video::SEE_THROUGH`). Read when a window opens. On unless
    /// the file says `phone_frame=off`.
    pub phone_frame: bool,
    /// Control through the helper on the phone (`super::helper`).
    pub helper: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Self { game: false, fullscreen: false, on_top: false, audio: false, hide_keys: false, phone_frame: true, helper: false }
    }
}

static CURRENT: Mutex<Option<Settings>> = Mutex::new(None);

fn dir() -> Option<std::path::PathBuf> {
    Some(std::path::PathBuf::from(std::env::var_os("APPDATA")?).join("Nudge"))
}

fn load() -> Settings {
    let mut s = Settings::default();
    let Some(dir) = dir() else { return s };
    // Before this file, the sound's place had a file of its own.
    if let Ok(t) = std::fs::read_to_string(dir.join("mirror-audio.txt")) {
        s.audio = t.trim() == "pc";
    }
    let text = std::fs::read_to_string(dir.join("mirror-window.txt")).unwrap_or_default();
    for line in text.lines() {
        let Some((name, value)) = line.split_once('=') else { continue };
        let on = value.trim() == "on";
        match name.trim() {
            "game" => s.game = on,
            "fullscreen" => s.fullscreen = on,
            "on_top" => s.on_top = on,
            "audio" => s.audio = on,
            "hide_keys" => s.hide_keys = on,
            "phone_frame" => s.phone_frame = on,
            "helper" => s.helper = on,
            _ => {}
        }
    }
    s
}

/// The settings as saved.
pub(super) fn get() -> Settings {
    *CURRENT.lock().unwrap_or_else(|e| e.into_inner()).get_or_insert_with(load)
}

/// Changes one and saves them all.
pub(super) fn change(f: impl FnOnce(&mut Settings)) {
    let mut current = CURRENT.lock().unwrap_or_else(|e| e.into_inner());
    let s = current.get_or_insert_with(load);
    f(s);
    let on = |b: bool| if b { "on" } else { "off" };
    let text = format!(
        "game={}\nfullscreen={}\non_top={}\naudio={}\nhide_keys={}\nphone_frame={}\nhelper={}\n",
        on(s.game),
        on(s.fullscreen),
        on(s.on_top),
        on(s.audio),
        on(s.hide_keys),
        on(s.phone_frame),
        on(s.helper)
    );
    let Some(dir) = dir() else { return };
    let _ = std::fs::create_dir_all(&dir);
    if let Err(e) = std::fs::write(dir.join("mirror-window.txt"), text) {
        log::warn!("mirror: couldn't save the window's settings: {e}");
    }
}
