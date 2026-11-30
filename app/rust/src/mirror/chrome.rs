//! The mirror window's top bar, drawn by us in the style of Windows 11 apps
//! (like Phone Link): Back (the phone's Back), the phone's name, a "..."
//! menu with the window's settings, then minimize, maximize and close.
//!
//! The window has no Windows title bar: `WM_NCCALCSIZE` gives its space to
//! the client area (`super::video`), and the bar is drawn with Direct2D onto
//! the same swap chain as the picture, so the picture keeps its own fast
//! path. `WM_NCHITTEST` makes the empty part of the bar drag the window and
//! the three window buttons Windows' own (snap layouts on maximize); Back
//! and "..." are handled here.
//!
//! Also drawn here: the notice over the picture while the phone is locked,
//! and game mode's controls over the picture (`super::control::overlay`).

use std::cell::{Cell, RefCell};
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};

use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Direct2D::Common::*;
use windows::Win32::Graphics::Direct2D::*;
use windows::Win32::Graphics::DirectWrite::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::Win32::Graphics::Dxgi::IDXGISurface;
use windows::Win32::UI::HiDpi::GetDpiForWindow;
use windows::core::{Result, w};

/// The bar needs drawing again; set from any thread.
static REDRAW: AtomicBool = AtomicBool::new(true);
/// What to say over the picture (`Notice`).
static NOTICE: std::sync::atomic::AtomicU8 = std::sync::atomic::AtomicU8::new(0);

/// A notice over the picture.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Notice {
    None = 0,
    /// The phone is locked: nothing is shared until it's unlocked.
    Locked = 1,
    /// Unlocked, but Android stopped the capture at the lock: its user has
    /// to allow sharing again.
    AllowAgain = 2,
}

/// The bar's height, and the widths of its buttons, in DIPs (96 per inch).
const BAR_DIP: f32 = 40.0;
const BACK_DIP: f32 = 44.0;
const MORE_DIP: f32 = 46.0;
const CAPTION_DIP: f32 = 46.0;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Part {
    Back,
    More,
    Min,
    Max,
    Close,
    // The phone-shaped window's pill only:
    Screenshot,
    Record,
    Rotate,
    /// The phone as big as the screen allows, or back to its size before.
    Fit,
}

impl Part {
    /// Handled as a click in the client area (not Windows' own caption
    /// buttons): Back and "..." on the bar, everything on the pill.
    pub(super) fn ours(self, pill: bool) -> bool {
        pill || matches!(self, Part::Back | Part::More)
    }
}

/// The phone-shaped window's pill (`super::video::see_through`): its
/// height, a button's width, the room between groups, its padding, and the
/// strip it sits in above the phone, DIPs.
const PILL_DIP: f32 = 36.0;
const PILL_BUTTON_DIP: f32 = 36.0;
const PILL_GROUP_GAP_DIP: f32 = 9.0;
const PILL_PAD_DIP: f32 = 4.0;
/// The strip above the phone's frame. The pill reaches down past it, into
/// the room the phone's shadow takes, to sit just above the bezel.
const PILL_AREA_DIP: f32 = 40.0;
/// Between the pill and the phone's bezel: nearly touching, like a device
/// simulator's toolbar.
const PILL_GAP_DIP: f32 = 2.0;
/// Room for the recording's time next to its button.
const PILL_TIMER_DIP: f32 = 40.0;

/// Recording since (`Input::Recording`, or the button just pressed).
static RECORDING: std::sync::Mutex<Option<std::time::Instant>> = std::sync::Mutex::new(None);

/// The app in front on the phone may be turned (`Input::Rotatable`; yes
/// until it says otherwise).
static ROTATABLE: AtomicBool = AtomicBool::new(true);

pub(super) fn set_rotatable(on: bool) {
    if ROTATABLE.swap(on, Relaxed) != on {
        invalidate();
    }
}

pub(super) fn rotatable() -> bool {
    ROTATABLE.load(Relaxed)
}

/// From the session or the button.
pub(super) fn set_recording(on: bool) {
    let mut r = RECORDING.lock().unwrap_or_else(|e| e.into_inner());
    if on != r.is_some() {
        *r = on.then(std::time::Instant::now);
        invalidate();
    }
}

pub(super) fn recording() -> bool {
    RECORDING.lock().unwrap_or_else(|e| e.into_inner()).is_some()
}

/// A button's brief confirmation (the screenshot: a check mark).
const FLASH_MS: u128 = 1500;

pub(super) fn flash(part: Part) {
    FLASH.set(Some((part, std::time::Instant::now())));
    invalidate();
}

/// Called from the window loop: redraws for what changes with time (the
/// recording's clock, a confirmation ending).
pub(super) fn tick() {
    side_tick();
    if let Some((_, at)) = FLASH.get()
        && at.elapsed().as_millis() >= FLASH_MS
    {
        FLASH.set(None);
        invalidate();
    }
    let since = *RECORDING.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(since) = since {
        let secs = since.elapsed().as_secs();
        if CLOCK_SHOWN.replace(secs) != secs {
            invalidate();
        }
    }
}

/// The pill and its buttons in client pixels.
struct Pill {
    rect: D2D_RECT_F,
    buttons: Vec<(Part, D2D_RECT_F)>,
    /// Where the lines between groups go (x).
    gaps: Vec<f32>,
    /// Its own scale on top of the DPI's (below 1 in a narrow window).
    k: f32,
}

fn pill(hwnd: HWND, s: f32) -> Pill {
    let mut client = RECT::default();
    let _ = unsafe { windows::Win32::UI::WindowsAndMessaging::GetClientRect(hwnd, &mut client) };
    let w = client.right as f32;
    let groups: [&[Part]; 3] = [&[Part::Screenshot, Part::Record, Part::Rotate], &[Part::More], &[Part::Min, Part::Fit, Part::Close]];
    let timer = if recording() { PILL_TIMER_DIP } else { 0.0 };
    let buttons: usize = groups.iter().map(|g| g.len()).sum();
    let natural = 2.0 * PILL_PAD_DIP + buttons as f32 * PILL_BUTTON_DIP + 2.0 * PILL_GROUP_GAP_DIP + timer;
    let k = ((w - 8.0 * s) / (natural * s)).clamp(0.5, 1.0);
    let u = s * k;
    let (pw, ph) = (natural * u, PILL_DIP * u);
    // Its bottom just above the bezel (the frame's shadow is above that),
    // or above the side buttons when the phone is turned so they're on top:
    // the same gap to whatever is there.
    let buttons_on_top = side_now().iter().any(|b| b.edge == 1);
    let raise = if buttons_on_top { SIDE_REST_DIP } else { 0.0 };
    let top = ((PILL_AREA_DIP + SHADOW_DIP - PILL_GAP_DIP - raise) * s - ph).max(0.0).round();
    let left = ((w - pw) / 2.0).round();
    let mut x = left + PILL_PAD_DIP * u;
    let mut out = Vec::new();
    let mut gaps = Vec::new();
    for (i, g) in groups.iter().enumerate() {
        if i > 0 {
            gaps.push(x + PILL_GROUP_GAP_DIP * u / 2.0);
            x += PILL_GROUP_GAP_DIP * u;
        }
        for &p in g.iter() {
            let bw = (PILL_BUTTON_DIP + if p == Part::Record { timer } else { 0.0 }) * u;
            out.push((p, D2D_RECT_F { left: x, top, right: x + bw, bottom: top + ph }));
            x += bw;
        }
    }
    Pill { rect: D2D_RECT_F { left, top, right: left + pw, bottom: top + ph }, buttons: out, gaps, k }
}

thread_local! {
    /// The phone-shaped window's "..." menu is open; the row under the
    /// mouse (or chosen with the arrow keys), and the one pressed.
    static MENU_OPEN: Cell<bool> = const { Cell::new(false) };
    static MENU_HOVER: Cell<Option<usize>> = const { Cell::new(None) };
    static MENU_PRESSED: Cell<Option<usize>> = const { Cell::new(None) };
    /// Where the phone's screen was drawn last: the menu stays inside it.
    static SCREEN_AT: Cell<Option<RECT>> = const { Cell::new(None) };
}

/// The menu's width, a row's height, a note's, the room a line takes, and
/// its padding, DIPs.
const MENU_W_DIP: f32 = 220.0;
const MENU_ROW_DIP: f32 = 30.0;
const MENU_NOTE_DIP: f32 = 20.0;
const MENU_LINE_DIP: f32 = 9.0;
const MENU_PAD_DIP: f32 = 5.0;

pub(super) fn menu_open() -> bool {
    MENU_OPEN.get()
}

pub(super) fn toggle_menu() {
    MENU_OPEN.set(!MENU_OPEN.get());
    log::info!("mirror menu: {}", if MENU_OPEN.get() { "open" } else { "closed by \"...\"" });
    MENU_HOVER.set(None);
    MENU_PRESSED.set(None);
    invalidate();
}

#[track_caller]
pub(super) fn close_menu() {
    if MENU_OPEN.replace(false) {
        log::info!("mirror menu: closed ({})", std::panic::Location::caller());
        MENU_HOVER.set(None);
        MENU_PRESSED.set(None);
        invalidate();
    }
}

/// The menu and its rows (index into `items`, rect), in client pixels:
/// under the pill, centred on "..." but kept inside the phone's screen.
fn menu_layout(hwnd: HWND, items: &[super::video::MenuItem]) -> (D2D_RECT_F, Vec<(usize, D2D_RECT_F)>) {
    let s = scale(hwnd);
    let p = pill(hwnd, s);
    let more = p.buttons.iter().find(|(part, _)| *part == Part::More).map(|(_, r)| *r).unwrap_or(p.rect);
    let w = MENU_W_DIP * s;
    let h: f32 = 2.0 * MENU_PAD_DIP * s
        + items
            .iter()
            .map(|i| (if i.note { MENU_NOTE_DIP } else { MENU_ROW_DIP }) + if i.line_before { MENU_LINE_DIP } else { 0.0 })
            .sum::<f32>()
            * s;
    let mut left = (more.left + more.right) / 2.0 - w / 2.0;
    let mut top = p.rect.bottom + 6.0 * s;
    if let Some(sc) = SCREEN_AT.get() {
        let (l, r) = (sc.left as f32 + 8.0 * s, sc.right as f32 - 8.0 * s);
        left = left.min(r - w).max(l);
        top = top.max(sc.top as f32 + 8.0 * s);
    }
    let mut y = top + MENU_PAD_DIP * s;
    let rows = items
        .iter()
        .enumerate()
        .map(|(i, item)| {
            if item.line_before {
                y += MENU_LINE_DIP * s;
            }
            let rh = (if item.note { MENU_NOTE_DIP } else { MENU_ROW_DIP }) * s;
            let r = D2D_RECT_F { left: left + MENU_PAD_DIP * s, top: y, right: left + w - MENU_PAD_DIP * s, bottom: y + rh };
            y += rh;
            (i, r)
        })
        .collect();
    (D2D_RECT_F { left, top, right: left + w, bottom: top + h }, rows)
}

/// What's at a client point while the menu is open: `Some(Some(i))` a row
/// that can be chosen, `Some(None)` the menu but no such row, `None`
/// outside it.
pub(super) fn menu_at(hwnd: HWND, x: i32, y: i32) -> Option<Option<usize>> {
    let items = super::video::menu_items(hwnd);
    let (panel, rows) = menu_layout(hwnd, &items);
    let (x, y) = (x as f32, y as f32);
    if x < panel.left || x >= panel.right || y < panel.top || y >= panel.bottom {
        return None;
    }
    Some(
        rows.into_iter()
            .find(|(i, r)| y >= r.top && y < r.bottom && items[*i].enabled && !items[*i].note)
            .map(|(i, _)| items[i].id),
    )
}

pub(super) fn set_menu_hover(id: Option<usize>) {
    if MENU_HOVER.replace(id) != id {
        invalidate();
    }
}

pub(super) fn set_menu_pressed(id: Option<usize>) {
    MENU_PRESSED.set(id);
}

pub(super) fn menu_pressed() -> Option<usize> {
    MENU_PRESSED.get()
}

pub(super) fn menu_hover() -> Option<usize> {
    MENU_HOVER.get()
}

/// The arrow keys: the next row that can be chosen up (-1) or down (1).
pub(super) fn menu_step(hwnd: HWND, dir: i32) {
    let ids: Vec<usize> = super::video::menu_items(hwnd).into_iter().filter(|i| i.enabled && !i.note).map(|i| i.id).collect();
    if ids.is_empty() {
        return;
    }
    let at = MENU_HOVER.get().and_then(|h| ids.iter().position(|&i| i == h));
    let next = match at {
        None if dir > 0 => 0,
        None => ids.len() - 1,
        Some(i) => (i as i32 + dir).rem_euclid(ids.len() as i32) as usize,
    };
    set_menu_hover(Some(ids[next]));
}

/// The "..." menu over the phone's screen, in the pill's style.
unsafe fn paint_menu(d: &Drawer, hwnd: HWND, s: f32) {
    let dc = &d.dc;
    let items = super::video::menu_items(hwnd);
    let (panel, rows) = menu_layout(hwnd, &items);
    let brush = |c: D2D1_COLOR_F| unsafe { dc.CreateSolidColorBrush(&c, None) };
    let fg = rgb(0xEC, 0xEC, 0xEF);
    let dim = rgb(0x8A, 0x8A, 0x92);
    let red = rgb(0xFF, 0x6B, 0x6B);
    let green = GAME_GREEN;
    let hover = MENU_HOVER.get();
    unsafe {
        // A soft shadow, then the panel.
        for k in 1..=8 {
            let g = k as f32 * s;
            if let Ok(b) = brush(alpha(rgb(0, 0, 0), 0.05 * (1.0 - k as f32 / 9.0))) {
                let r = D2D1_ROUNDED_RECT {
                    rect: D2D_RECT_F { left: panel.left - g, top: panel.top - g + 2.0 * s, right: panel.right + g, bottom: panel.bottom + g + 2.0 * s },
                    radiusX: 12.0 * s + g,
                    radiusY: 12.0 * s + g,
                };
                dc.DrawRoundedRectangle(&r, &b, s, None);
            }
        }
        let shape = D2D1_ROUNDED_RECT { rect: panel, radiusX: 12.0 * s, radiusY: 12.0 * s };
        if let Ok(b) = brush(rgb(0x0E, 0x0E, 0x10)) {
            dc.FillRoundedRectangle(&shape, &b);
        }
        if let Ok(b) = brush(alpha(rgb(0xFF, 0xFF, 0xFF), 0.09)) {
            dc.DrawRoundedRectangle(&shape, &b, s, None);
        }
        let text = |t: &str, format: &IDWriteTextFormat, r: D2D_RECT_F, c: D2D1_COLOR_F| {
            let t: Vec<u16> = t.encode_utf16().collect();
            if let Ok(b) = brush(c) {
                dc.DrawText(&t, format, &r, &b, D2D1_DRAW_TEXT_OPTIONS_CLIP, DWRITE_MEASURING_MODE_NATURAL);
            }
        };
        for (i, r) in rows {
            let item = &items[i];
            if item.line_before
                && let Ok(b) = brush(alpha(rgb(0xFF, 0xFF, 0xFF), 0.08))
            {
                let y = r.top - MENU_LINE_DIP * s / 2.0;
                dc.DrawLine(D2D_POINT_2F { x: r.left + 6.0 * s, y }, D2D_POINT_2F { x: r.right - 6.0 * s, y }, &b, s, None);
            }
            if item.note {
                let at = D2D_RECT_F { left: r.left + 30.0 * s, top: r.top, right: r.right - 8.0 * s, bottom: r.bottom };
                text(&item.label, &d.menu_note, at, dim);
                continue;
            }
            if hover == Some(item.id)
                && item.enabled
                && let Ok(b) = brush(alpha(rgb(0xFF, 0xFF, 0xFF), 0.09))
            {
                dc.FillRoundedRectangle(&D2D1_ROUNDED_RECT { rect: r, radiusX: 7.0 * s, radiusY: 7.0 * s }, &b);
            }
            let color = if !item.enabled {
                alpha(fg, 0.35)
            } else if item.danger {
                red
            } else if item.game {
                green
            } else {
                fg
            };
            if item.checked {
                let at = D2D_RECT_F { left: r.left, top: r.top, right: r.left + 28.0 * s, bottom: r.bottom };
                text("\u{E73E}", &d.menu_check, at, color);
            }
            let at = D2D_RECT_F { left: r.left + 30.0 * s, top: r.top, right: r.right - 8.0 * s, bottom: r.bottom };
            text(&item.label, &d.menu, at, color);
            if !item.key.is_empty() {
                text(item.key, &d.menu_key, at, if item.enabled { dim } else { alpha(dim, 0.5) });
            }
        }
    }
}

/// The phone-shaped window's top: a round, see-through pill of icons.
unsafe fn paint_pill(d: &Drawer, hwnd: HWND, bar: &Bar<'_>, s: f32) {
    let dc = &d.dc;
    let light = light_theme();
    let p = pill(hwnd, s);
    let u = s * p.k;
    let brush = |c: D2D1_COLOR_F| unsafe { dc.CreateSolidColorBrush(&c, None) };
    // Solid near-black in either theme, like the phone's bezel below it.
    let _ = light;
    let (fill, edge, fg, hover, press) = (
        rgb(0x0E, 0x0E, 0x10),
        alpha(rgb(0xFF, 0xFF, 0xFF), 0.09),
        rgb(0xEC, 0xEC, 0xEF),
        alpha(rgb(0xFF, 0xFF, 0xFF), 0.12),
        alpha(rgb(0xFF, 0xFF, 0xFF), 0.18),
    );
    let fg = if bar.active { fg } else { alpha(fg, 0.6) };
    let r = (p.rect.bottom - p.rect.top) / 2.0;
    let shape = D2D1_ROUNDED_RECT { rect: p.rect, radiusX: r, radiusY: r };
    unsafe {
        // The strip around it is the desktop: clear it (copied, not blended).
        if let Ok(clear) = brush(alpha(rgb(0, 0, 0), 0.0)) {
            dc.SetPrimitiveBlend(D2D1_PRIMITIVE_BLEND_COPY);
            let mut client = RECT::default();
            let _ = windows::Win32::UI::WindowsAndMessaging::GetClientRect(hwnd, &mut client);
            dc.FillRectangle(&D2D_RECT_F { left: 0.0, top: 0.0, right: client.right as f32, bottom: height(hwnd) as f32 }, &clear);
            dc.SetPrimitiveBlend(D2D1_PRIMITIVE_BLEND_SOURCE_OVER);
        }
        if let Ok(b) = brush(fill) {
            dc.FillRoundedRectangle(&shape, &b);
        }
        if let Ok(b) = brush(edge) {
            let half = 0.5 * s;
            let inner = D2D1_ROUNDED_RECT {
                rect: D2D_RECT_F { left: p.rect.left + half, top: p.rect.top + half, right: p.rect.right - half, bottom: p.rect.bottom - half },
                radiusX: r - half,
                radiusY: r - half,
            };
            dc.DrawRoundedRectangle(&inner, &b, s, None);
            for x in &p.gaps {
                let (y0, y1) = (p.rect.top + 10.0 * u, p.rect.bottom - 10.0 * u);
                dc.DrawLine(D2D_POINT_2F { x: *x, y: y0 }, D2D_POINT_2F { x: *x, y: y1 }, &b, s, None);
            }
        }
        let hovered = HOVER.get();
        let pressed = PRESSED.get();
        let flash = FLASH.get().map(|(part, _)| part);
        let recording = *RECORDING.lock().unwrap_or_else(|e| e.into_inner());
        let red = rgb(0xE5, 0x48, 0x4D);
        for (part, rect) in &p.buttons {
            let (part, rect) = (*part, *rect);
            // Hover: a soft circle behind the icon (close: red).
            let (cx, cy) = (rect.left + 18.0 * u, (rect.top + rect.bottom) / 2.0);
            // Rotate, while the app in front keeps one orientation: greyed, inert.
            let off = part == Part::Rotate && !rotatable();
            let down = pressed == Some(part) && !off;
            let over = hovered == Some(part) && pressed.is_none() && !off;
            let mut color = if off { alpha(fg, 0.28) } else { fg };
            if down || over {
                let c = match part {
                    Part::Close => {
                        color = WHITE;
                        if down { CLOSE_PRESS } else { CLOSE_HOVER }
                    }
                    _ if down => press,
                    _ => hover,
                };
                if let Ok(b) = brush(c) {
                    let rr = 14.0 * u;
                    dc.FillEllipse(&D2D1_ELLIPSE { point: D2D_POINT_2F { x: cx, y: cy }, radiusX: rr, radiusY: rr }, &b);
                }
            }
            let glyph = match part {
                Part::Screenshot if flash == Some(Part::Screenshot) => "\u{E73E}",
                Part::Screenshot => "\u{E722}",
                Part::Record if recording.is_some() => "\u{E71A}",
                Part::Record => "\u{E7C8}",
                Part::Rotate => "\u{E7AD}",
                Part::More => "\u{E712}",
                Part::Min => "\u{E921}",
                Part::Fit if super::video::is_fitted(hwnd) => "\u{E73F}",
                Part::Fit => "\u{E740}",
                Part::Close => "\u{E8BB}",
                _ => continue,
            };
            if part == Part::Record && recording.is_some() && !(down || over) {
                color = red;
            }
            if part == Part::More && super::control::game() {
                color = if bar.active { GAME_GREEN } else { alpha(GAME_GREEN, 0.6) };
            }
            let icon = D2D_RECT_F { left: cx - 18.0 * u, top: rect.top, right: cx + 18.0 * u, bottom: rect.bottom };
            let format = if matches!(part, Part::Min | Part::Fit | Part::Close) { &d.caption_icons } else { &d.icons };
            let t: Vec<u16> = glyph.encode_utf16().collect();
            if let Ok(b) = brush(color) {
                dc.DrawText(&t, format, &icon, &b, D2D1_DRAW_TEXT_OPTIONS_CLIP, DWRITE_MEASURING_MODE_NATURAL);
            }
            // The recording's time, next to its button.
            if part == Part::Record
                && let Some(since) = recording
            {
                let secs = since.elapsed().as_secs();
                let t: Vec<u16> = format!("{}:{:02}", secs / 60, secs % 60).encode_utf16().collect();
                let at = D2D_RECT_F { left: cx + 16.0 * u, top: rect.top, right: rect.right, bottom: rect.bottom };
                if let Ok(b) = brush(red) {
                    dc.DrawText(&t, &d.title, &at, &b, D2D1_DRAW_TEXT_OPTIONS_CLIP, DWRITE_MEASURING_MODE_NATURAL);
                }
            }
        }
    }
}

thread_local! {
    /// The part under the mouse, and the one pressed.
    static HOVER: Cell<Option<Part>> = const { Cell::new(None) };
    static PRESSED: Cell<Option<Part>> = const { Cell::new(None) };
    /// Where "..." was drawn last (px from the left): it follows the name.
    static MORE_AT: Cell<(f32, f32)> = const { Cell::new((0.0, 0.0)) };
    static DRAWER: RefCell<Option<Drawer>> = const { RefCell::new(None) };
    /// A button's confirmation and when it started (`flash`).
    static FLASH: Cell<Option<(Part, std::time::Instant)>> = const { Cell::new(None) };
    /// The recording's time as last drawn (s).
    static CLOCK_SHOWN: Cell<u64> = const { Cell::new(u64::MAX) };
}

/// The bar needs drawing again (hover, a resize, the title changed).
pub(super) fn invalidate() {
    REDRAW.store(true, Relaxed);
}

/// True once after `invalidate`.
pub(super) fn take_redraw() -> bool {
    REDRAW.swap(false, Relaxed)
}

/// From the session (any thread).
pub(super) fn set_notice(n: Notice) {
    if NOTICE.swap(n as u8, Relaxed) != n as u8 {
        invalidate();
    }
}

pub(super) fn notice() -> Notice {
    match NOTICE.load(Relaxed) {
        1 => Notice::Locked,
        2 => Notice::AllowAgain,
        _ => Notice::None,
    }
}

pub(super) fn scale(hwnd: HWND) -> f32 {
    let dpi = unsafe { GetDpiForWindow(hwnd) };
    if dpi == 0 { 1.0 } else { dpi as f32 / 96.0 }
}

/// The bar's height in pixels (none in full screen; the phone-shaped
/// window: the strip its pill sits in).
pub(super) fn height(hwnd: HWND) -> i32 {
    if super::video::is_fullscreen() { 0 } else { height_for_dpi(unsafe { GetDpiForWindow(hwnd) }) }
}

/// The bar's height for a DPI, before there's a window.
pub(super) fn height_for_dpi(dpi: u32) -> i32 {
    let dip = if super::video::see_through() { PILL_AREA_DIP } else { BAR_DIP };
    (dip * if dpi == 0 { 1.0 } else { dpi as f32 / 96.0 }).round() as i32
}

/// The bar's part at a client point, if any (`None` also for the empty
/// part, which drags the window).
pub(super) fn part_at(hwnd: HWND, x: i32, y: i32) -> Option<Part> {
    let h = height(hwnd);
    let s = scale(hwnd);
    if super::video::see_through() && y >= 0 {
        let (x, y) = (x as f32, y as f32);
        return pill(hwnd, s)
            .buttons
            .into_iter()
            .find(|(_, r)| x >= r.left && x < r.right && y >= r.top && y < r.bottom)
            .map(|(p, _)| p);
    }
    if y < 0 || y >= h {
        return None;
    }
    let mut client = RECT::default();
    let _ = unsafe { windows::Win32::UI::WindowsAndMessaging::GetClientRect(hwnd, &mut client) };
    let (x, w) = (x as f32, client.right as f32);
    let caption = CAPTION_DIP * s;
    let (more_from, more_to) = MORE_AT.get();
    Some(match x {
        x if x >= w - caption => Part::Close,
        x if x >= w - 2.0 * caption => Part::Max,
        x if x >= w - 3.0 * caption => Part::Min,
        x if x < BACK_DIP * s => Part::Back,
        x if x >= more_from && x < more_to => Part::More,
        _ => return None,
    })
}

/// On the drawn phone's frame (its bezel, not the screen): it drags the
/// window, like a device simulator's.
pub(super) fn on_frame(x: i32, y: i32) -> bool {
    let (Some((body, _)), Some(screen)) = (BODY_AT.get(), SCREEN_AT.get()) else { return false };
    let (x, y) = (x as f32, y as f32);
    let in_body = x >= body.left && x < body.right && y >= body.top && y < body.bottom;
    let in_screen = x >= screen.left as f32 && x < screen.right as f32 && y >= screen.top as f32 && y < screen.bottom as f32;
    in_body && !in_screen
}

/// The shapes the phone-shaped window is cut to, in client pixels: rounded
/// rectangles (left, top, right, bottom, corner radius): the phone with
/// the ring around it, and the pill. `None` before the phone is drawn.
pub(super) fn region(hwnd: HWND) -> Option<Vec<[i32; 5]>> {
    let (body, s) = BODY_AT.get()?;
    let ring = SHADOW_DIP * s;
    let r = BODY_RADIUS.get() + ring;
    let phone = [
        (body.left - ring).floor() as i32,
        (body.top - ring).floor() as i32,
        (body.right + ring).ceil() as i32,
        (body.bottom + ring).ceil() as i32,
        r.round() as i32,
    ];
    let p = pill(hwnd, s).rect;
    let pill = [
        p.left.floor() as i32 - 1,
        p.top.floor() as i32 - 1,
        p.right.ceil() as i32 + 1,
        p.bottom.ceil() as i32 + 1,
        ((p.bottom - p.top) / 2.0).round() as i32 + 1,
    ];
    Some(vec![phone, pill])
}

/// Where on the ring around the phone a client point is, for resizing:
/// `(dx, dy)`, each -1, 0 or 1 (left/top, none, right/bottom); `None` off
/// the ring (on the phone, or outside the window's shape).
pub(super) fn ring_at(x: i32, y: i32) -> Option<(i32, i32)> {
    let (body, s) = BODY_AT.get()?;
    let ring = SHADOW_DIP * s;
    let (x, y) = (x as f32, y as f32);
    let outside = |lo: f32, hi: f32, v: f32| if v < lo { -1 } else if v >= hi { 1 } else { 0 };
    if x < body.left - ring || x >= body.right + ring || y < body.top - ring || y >= body.bottom + ring {
        return None;
    }
    let (dx, dy) = (outside(body.left, body.right, x), outside(body.top, body.bottom, y));
    if (dx, dy) == (0, 0) {
        return None; // on the phone
    }
    // Near a corner along an edge: the corner (both ways), as on a window.
    let corner = (BODY_RADIUS.get() + ring).max(16.0 * s);
    let near = |lo: f32, hi: f32, v: f32| if v < lo + corner { -1 } else if v >= hi - corner { 1 } else { 0 };
    Some(match (dx, dy) {
        (0, dy) => (near(body.left, body.right, x), dy),
        (dx, 0) => (dx, near(body.top, body.bottom, y)),
        both => both,
    })
}

/// On the phone-shaped window's pill (a button or its empty part).
pub(super) fn on_pill(hwnd: HWND, x: i32, y: i32) -> bool {
    let r = pill(hwnd, scale(hwnd)).rect;
    let (x, y) = (x as f32, y as f32);
    x >= r.left && x < r.right && y >= r.top && y < r.bottom
}

pub(super) fn set_hover(part: Option<Part>) {
    if HOVER.replace(part) != part {
        invalidate();
    }
}

pub(super) fn set_pressed(part: Option<Part>) {
    if PRESSED.replace(part) != part {
        invalidate();
    }
}

pub(super) fn pressed() -> Option<Part> {
    PRESSED.get()
}

/// Windows' app theme: light (true) or dark.
pub(super) fn light_theme() -> bool {
    use windows::Win32::System::Registry::*;
    let mut value = 1u32;
    let mut size = 4u32;
    let r = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            w!("Software\\Microsoft\\Windows\\CurrentVersion\\Themes\\Personalize"),
            w!("AppsUseLightTheme"),
            RRF_RT_REG_DWORD,
            None,
            Some((&mut value as *mut u32).cast()),
            Some(&mut size),
        )
    };
    r.is_err() || value != 0
}

struct Theme {
    bar: D2D1_COLOR_F,
    text: D2D1_COLOR_F,
    dim: D2D1_COLOR_F,
    hover: D2D1_COLOR_F,
    press: D2D1_COLOR_F,
}

const fn rgb(r: u8, g: u8, b: u8) -> D2D1_COLOR_F {
    D2D1_COLOR_F { r: r as f32 / 255.0, g: g as f32 / 255.0, b: b as f32 / 255.0, a: 1.0 }
}

const LIGHT: Theme = Theme {
    bar: rgb(0xF3, 0xF3, 0xF3),
    text: rgb(0x1A, 0x1A, 0x1A),
    dim: rgb(0x8A, 0x8A, 0x8A),
    hover: rgb(0xE3, 0xE3, 0xE3),
    press: rgb(0xD6, 0xD6, 0xD6),
};
const DARK: Theme = Theme {
    bar: rgb(0x20, 0x20, 0x20),
    text: rgb(0xFF, 0xFF, 0xFF),
    dim: rgb(0x9A, 0x9A, 0x9A),
    hover: rgb(0x2D, 0x2D, 0x2D),
    press: rgb(0x29, 0x29, 0x29),
};
const CLOSE_HOVER: D2D1_COLOR_F = rgb(0xC4, 0x2B, 0x1C);
const CLOSE_PRESS: D2D1_COLOR_F = rgb(0xB2, 0x2A, 0x1B);
const WHITE: D2D1_COLOR_F = rgb(0xFF, 0xFF, 0xFF);
/// Game mode is on: its rows in the "..." menu, and "..." itself.
const GAME_GREEN: D2D1_COLOR_F = rgb(0x4A, 0xDE, 0x80);

/// Direct2D and DirectWrite, made once per window on the swap chain's device.
struct Drawer {
    dc: ID2D1DeviceContext,
    write: IDWriteFactory,
    /// The DPI scale its text formats were made for.
    scale: f32,
    title: IDWriteTextFormat,
    icons: IDWriteTextFormat,
    caption_icons: IDWriteTextFormat,
    /// Game controls: a key's name on its circle, and the editor's banner.
    key: IDWriteTextFormat,
    hint: IDWriteTextFormat,
    /// The "..." menu: a row, its shortcut (right), its check mark, a note.
    menu: IDWriteTextFormat,
    menu_key: IDWriteTextFormat,
    menu_check: IDWriteTextFormat,
    menu_note: IDWriteTextFormat,
}

impl Drawer {
    fn new(device: &windows::Win32::Graphics::Dxgi::IDXGIDevice, scale: f32) -> Result<Self> {
        unsafe {
            let factory: ID2D1Factory1 = D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, None)?;
            let dc = factory.CreateDevice(device)?.CreateDeviceContext(D2D1_DEVICE_CONTEXT_OPTIONS_NONE)?;
            let write: IDWriteFactory = DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED)?;
            let format = |family: windows::core::PCWSTR, size: f32, weight: DWRITE_FONT_WEIGHT| -> Result<IDWriteTextFormat> {
                let f = write.CreateTextFormat(
                    family,
                    None,
                    weight,
                    DWRITE_FONT_STYLE_NORMAL,
                    DWRITE_FONT_STRETCH_NORMAL,
                    size * scale,
                    w!("en-us"),
                )?;
                f.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER)?;
                f.SetWordWrapping(DWRITE_WORD_WRAPPING_NO_WRAP)?;
                Ok(f)
            };
            // Windows 11's icon font; Windows 10's has the same glyphs.
            let icon_font = if font_exists(&write, w!("Segoe Fluent Icons")) {
                w!("Segoe Fluent Icons")
            } else {
                w!("Segoe MDL2 Assets")
            };
            let icons = format(icon_font, 14.0, DWRITE_FONT_WEIGHT_NORMAL)?;
            icons.SetTextAlignment(DWRITE_TEXT_ALIGNMENT_CENTER)?;
            let caption_icons = format(icon_font, 10.0, DWRITE_FONT_WEIGHT_NORMAL)?;
            caption_icons.SetTextAlignment(DWRITE_TEXT_ALIGNMENT_CENTER)?;
            let title = format(w!("Segoe UI Variable Text"), 12.0, DWRITE_FONT_WEIGHT_NORMAL)?;
            let key = format(w!("Segoe UI Variable Text"), 13.0, DWRITE_FONT_WEIGHT_SEMI_BOLD)?;
            key.SetTextAlignment(DWRITE_TEXT_ALIGNMENT_CENTER)?;
            let hint = format(w!("Segoe UI Variable Text"), 13.0, DWRITE_FONT_WEIGHT_NORMAL)?;
            hint.SetTextAlignment(DWRITE_TEXT_ALIGNMENT_CENTER)?;
            hint.SetWordWrapping(DWRITE_WORD_WRAPPING_WRAP)?;
            let menu = format(w!("Segoe UI Variable Text"), 13.0, DWRITE_FONT_WEIGHT_NORMAL)?;
            let menu_key = format(w!("Segoe UI Variable Text"), 12.0, DWRITE_FONT_WEIGHT_NORMAL)?;
            menu_key.SetTextAlignment(DWRITE_TEXT_ALIGNMENT_TRAILING)?;
            let menu_check = format(icon_font, 11.0, DWRITE_FONT_WEIGHT_NORMAL)?;
            menu_check.SetTextAlignment(DWRITE_TEXT_ALIGNMENT_CENTER)?;
            let menu_note = format(w!("Segoe UI Variable Text"), 11.5, DWRITE_FONT_WEIGHT_NORMAL)?;
            Ok(Self {
                dc,
                write,
                scale,
                title,
                icons,
                caption_icons,
                key,
                hint,
                menu,
                menu_key,
                menu_check,
                menu_note,
            })
        }
    }
}

fn font_exists(write: &IDWriteFactory, name: windows::core::PCWSTR) -> bool {
    unsafe {
        let mut fonts = None;
        if write.GetSystemFontCollection(&mut fonts, false).is_err() {
            return false;
        }
        let Some(fonts) = fonts else { return false };
        let mut index = 0;
        let mut exists = BOOL(0);
        fonts.FindFamilyName(name, &mut index, &mut exists).is_ok() && exists.as_bool()
    }
}

/// What the bar shows.
pub(super) struct Bar<'a> {
    pub title: &'a str,
    pub active: bool,
    pub maximized: bool,
    /// No picture was drawn: start from black (see-through: transparent).
    pub clear: bool,
    pub see_through: bool,
    /// See-through window: where the picture is, and the bezel's width
    /// (px): the phone is drawn around it.
    pub phone: Option<(RECT, f32)>,
}

/// The phone's screen shape as it's turned now (`Input::Screen`); `None`:
/// not told (an older phone), a typical phone's is drawn.
///
/// Kept per orientation (0 upright, 1 sideways): the phone says its shape
/// when it turns, which isn't always when the picture does. Locking it
/// turns it upright while the PC still shows the last, sideways picture;
/// each is drawn with the shape that matches it.
static SCREEN: std::sync::Mutex<[Option<nudge_core::input::ScreenShape>; 2]> = std::sync::Mutex::new([None, None]);
/// Which orientation the phone said last (its side buttons come right after).
static SAID_SIDEWAYS: AtomicBool = AtomicBool::new(false);

/// From the session (any thread); `None` when a session starts.
pub(super) fn set_screen(shape: Option<nudge_core::input::ScreenShape>) {
    let mut all = SCREEN.lock().unwrap_or_else(|e| e.into_inner());
    match shape {
        Some(s) => {
            let sideways = s.width > s.height;
            SAID_SIDEWAYS.store(sideways, Relaxed);
            all[usize::from(sideways)] = Some(s);
        }
        None => *all = [None, None],
    }
    drop(all);
    invalidate();
}

/// The slot for a picture `w` x `h` (0 upright, 1 sideways).
fn slot(w: f32, h: f32) -> usize {
    usize::from(w > h)
}

/// The drawn phone's bezel and the soft shadow around it, DIPs. The window
/// is cut to the phone and this ring (`region`): the shadow fades out
/// inside it, and the side buttons stick out into it; the ring resizes.
const BEZEL_DIP: f32 = 9.0;
const SHADOW_DIP: f32 = 8.0;

/// For the see-through window at `dpi`: the room to leave around the
/// picture on each side (bezel and shadow), and the bezel's width, px.
/// Fixed sizes, so the window can be fitted to the picture with it.
pub(super) fn frame_for_dpi(dpi: u32) -> (i32, f32) {
    let s = if dpi == 0 { 1.0 } else { dpi as f32 / 96.0 };
    let bezel = (BEZEL_DIP * s).round();
    let shadow = (SHADOW_DIP * s).round();
    ((bezel + shadow) as i32, bezel)
}

pub(super) fn frame_sizes(hwnd: HWND) -> (i32, f32) {
    frame_for_dpi(unsafe { GetDpiForWindow(hwnd) })
}

/// What to draw for a cut-out `c` (left, top, right, bottom) on a `w` x `h`
/// screen, in its pixels. Android gives a camera hole as the area it
/// blocks, from the screen's edge to below the lens (the S24's: 58 x 103 px
/// from the top): a cut-out at an edge that's about as wide as it's deep is
/// a round hole in its middle, a little smaller. Anything else (a notch) as
/// given.
fn hole(c: &[u16; 4], w: u16, h: u16) -> [f32; 4] {
    let [x0, y0, x1, y1] = c.map(f32::from);
    let (cw, ch) = (x1 - x0, y1 - y0);
    let at_edge = c[0] == 0 || c[1] == 0 || c[2] >= w || c[3] >= h;
    if !at_edge || cw <= 0.0 || ch <= 0.0 || cw.max(ch) > 2.2 * cw.min(ch) {
        return [x0, y0, x1, y1];
    }
    let r = cw.min(ch) * 0.72 / 2.0;
    let (cx, cy) = ((x0 + x1) / 2.0, (y0 + y1) / 2.0);
    [cx - r, cy - r, cx + r, cy + r]
}

/// The phone's side buttons as the picture is turned now (`Input::Buttons`).
/// Per orientation, like `SCREEN`.
static SIDE: std::sync::Mutex<[Vec<nudge_core::input::ButtonPlace>; 2]> = std::sync::Mutex::new([Vec::new(), Vec::new()]);

/// From the session (any thread): for the orientation the phone said last;
/// empty (both) when a session starts.
pub(super) fn set_buttons(places: Vec<nudge_core::input::ButtonPlace>) {
    let mut all = SIDE.lock().unwrap_or_else(|e| e.into_inner());
    if places.is_empty() {
        *all = [Vec::new(), Vec::new()];
    } else {
        all[usize::from(SAID_SIDEWAYS.load(Relaxed))] = places;
    }
    drop(all);
    invalidate();
}

/// The side buttons for the phone as drawn now.
fn side_now() -> Vec<nudge_core::input::ButtonPlace> {
    let Some((body, _)) = BODY_AT.get() else { return Vec::new() };
    SIDE.lock().unwrap_or_else(|e| e.into_inner())[slot(body.right - body.left, body.bottom - body.top)].clone()
}

/// How far a side button sticks out of the frame: at rest, and hovered, DIPs.
const SIDE_REST_DIP: f32 = 2.5;
const SIDE_HOVER_DIP: f32 = 6.0;
/// Volume held: repeats after this, then this often (ms). Power held this
/// long: the power menu, as on the phone.
const SIDE_REPEAT_AFTER_MS: u128 = 400;
const SIDE_REPEAT_MS: u128 = 110;
const SIDE_POWER_MENU_MS: u128 = 600;

thread_local! {
    /// The phone's outline as last drawn (its bezel's outer edge) and the
    /// DPI scale, and its corners' radius (px).
    static BODY_AT: Cell<Option<(D2D_RECT_F, f32)>> = const { Cell::new(None) };
    static BODY_RADIUS: Cell<f32> = const { Cell::new(0.0) };
    static SIDE_HOVER: Cell<Option<usize>> = const { Cell::new(None) };
    /// The button held: which (its index), since when, and how many times
    /// it has acted (volume repeats; power's menu).
    static SIDE_PRESS: Cell<Option<(usize, std::time::Instant, u32)>> = const { Cell::new(None) };
    /// Each button's animation: 0 at rest, 1 hovered (less while pressed).
    static SIDE_OUT: RefCell<Vec<f32>> = const { RefCell::new(Vec::new()) };
    static SIDE_TICK: Cell<Option<std::time::Instant>> = const { Cell::new(None) };
}

/// Each side button's place on the drawn phone, and how far it sticks out
/// now (px), with its edge.
fn side_rects() -> Vec<(nudge_core::input::ButtonPlace, D2D_RECT_F)> {
    let Some((o, s)) = BODY_AT.get() else { return Vec::new() };
    let places = side_now();
    SIDE_OUT.with_borrow_mut(|out| out.resize(places.len(), 0.0));
    places
        .into_iter()
        .enumerate()
        .map(|(i, p)| {
            let ext = SIDE_OUT.with_borrow(|out| out.get(i).copied().unwrap_or(0.0));
            let mut t = (SIDE_REST_DIP + (SIDE_HOVER_DIP - SIDE_REST_DIP) * ext) * s;
            if p.edge == 1 {
                // On the top edge: hovered, only into the gap below the pill.
                t = t.min((SIDE_REST_DIP + PILL_GAP_DIP - 0.5) * s);
            }
            let (a, b) = (p.from as f32 / 65535.0, p.to as f32 / 65535.0);
            // Along the edge, a hair apart from the next; tucked under the frame.
            let gap = 0.6 * s;
            let along = |lo: f32, hi: f32| (lo + (hi - lo) * a + gap, lo + (hi - lo) * b - gap);
            let tuck = 2.0 * s;
            let r = match p.edge {
                0 => {
                    let (y0, y1) = along(o.top, o.bottom);
                    D2D_RECT_F { left: o.left - t, top: y0, right: o.left + tuck, bottom: y1 }
                }
                1 => {
                    let (x0, x1) = along(o.left, o.right);
                    D2D_RECT_F { left: x0, top: o.top - t, right: x1, bottom: o.top + tuck }
                }
                2 => {
                    let (y0, y1) = along(o.top, o.bottom);
                    D2D_RECT_F { left: o.right - tuck, top: y0, right: o.right + t, bottom: y1 }
                }
                _ => {
                    let (x0, x1) = along(o.left, o.right);
                    D2D_RECT_F { left: x0, top: o.bottom - tuck, right: x1, bottom: o.bottom + t }
                }
            };
            (p, r)
        })
        .collect()
}

/// The side button (its index) at a client point: the button and a margin
/// around its outside, so a slim button is easy to hit.
pub(super) fn side_at(x: i32, y: i32) -> Option<usize> {
    let (_, s) = BODY_AT.get()?;
    let (x, y) = (x as f32, y as f32);
    let (out, inn, ends) = (12.0 * s, 4.0 * s, 3.0 * s);
    side_rects().into_iter().position(|(p, r)| {
        let r = match p.edge {
            0 => D2D_RECT_F { left: r.right - inn - out, top: r.top - ends, right: r.right + inn, bottom: r.bottom + ends },
            1 => D2D_RECT_F { left: r.left - ends, top: r.bottom - inn - out, right: r.right + ends, bottom: r.bottom + inn },
            2 => D2D_RECT_F { left: r.left - inn, top: r.top - ends, right: r.left + inn + out, bottom: r.bottom + ends },
            _ => D2D_RECT_F { left: r.left - ends, top: r.top - inn, right: r.right + ends, bottom: r.top + inn + out },
        };
        x >= r.left && x < r.right && y >= r.top && y < r.bottom
    })
}

pub(super) fn set_side_hover(i: Option<usize>) {
    if SIDE_HOVER.replace(i) != i {
        invalidate();
    }
}

fn side_key(i: usize) -> Option<nudge_core::input::Key> {
    use nudge_core::input::{Key, SideButton};
    let b = side_now().get(i)?.button;
    Some(match b {
        SideButton::VolumeUp => Key::VolumeUp,
        SideButton::VolumeDown => Key::VolumeDown,
        SideButton::Power => Key::Power,
    })
}

/// A side button pressed: volume acts at once (and repeats while held);
/// power waits for the release (or the hold: the power menu).
pub(super) fn side_press(i: usize) {
    use nudge_core::input::{Input, Key};
    let Some(key) = side_key(i) else { return };
    let acted = if key == Key::Power {
        0
    } else {
        super::control::send_input(Input::Key(key, 0));
        1
    };
    SIDE_PRESS.set(Some((i, std::time::Instant::now(), acted)));
    invalidate();
}

pub(super) fn side_pressed() -> bool {
    SIDE_PRESS.get().is_some()
}

pub(super) fn side_release() {
    use nudge_core::input::{Input, Key};
    let Some((i, _, acted)) = SIDE_PRESS.take() else { return };
    if side_key(i) == Some(Key::Power) && acted == 0 {
        log::info!("mirror: the phone's power button (locks it)");
        super::control::send_input(Input::Key(Key::Power, 0));
    }
    invalidate();
}

/// From `tick`: held buttons repeat (volume) or open the power menu, and
/// the buttons' animation moves on.
fn side_tick() {
    use nudge_core::input::{Input, Key};
    let now = std::time::Instant::now();
    if let Some((i, since, acted)) = SIDE_PRESS.get() {
        let held = since.elapsed().as_millis();
        match side_key(i) {
            Some(Key::Power) if acted == 0 && held >= SIDE_POWER_MENU_MS => {
                log::info!("mirror: the phone's power button held (power menu)");
                super::control::send_input(Input::Key(Key::PowerMenu, 0));
                SIDE_PRESS.set(Some((i, since, 1)));
            }
            Some(k @ (Key::VolumeUp | Key::VolumeDown))
                if held >= SIDE_REPEAT_AFTER_MS + (acted.saturating_sub(1)) as u128 * SIDE_REPEAT_MS =>
            {
                super::control::send_input(Input::Key(k, 0));
                SIDE_PRESS.set(Some((i, since, acted + 1)));
            }
            _ => {}
        }
    }
    let dt = SIDE_TICK.replace(Some(now)).map_or(0.0, |t| (now - t).as_secs_f32());
    let hover = SIDE_HOVER.get();
    let pressed = SIDE_PRESS.get().map(|(i, _, _)| i);
    let moving = SIDE_OUT.with_borrow_mut(|out| {
        let mut moving = false;
        for (i, v) in out.iter_mut().enumerate() {
            let target = if pressed == Some(i) {
                0.3
            } else if hover == Some(i) {
                1.0
            } else {
                0.0
            };
            if (*v - target).abs() > 0.005 {
                // Eased: most of the way in ~50 ms.
                *v += (target - *v) * (dt / 0.05).min(1.0);
                moving = true;
            } else {
                *v = target;
            }
        }
        moving
    });
    if moving {
        invalidate();
    }
}

/// The side buttons, on the phone's edge (before the bezel, which covers
/// their inner end).
unsafe fn side_buttons(d: &Drawer, s: f32) {
    let dc = &d.dc;
    let hover = SIDE_HOVER.get();
    for (i, (_, r)) in side_rects().into_iter().enumerate() {
        let c = if hover == Some(i) { rgb(0x48, 0x48, 0x50) } else { rgb(0x30, 0x30, 0x36) };
        let shape = D2D1_ROUNDED_RECT { rect: r, radiusX: 1.8 * s, radiusY: 1.8 * s };
        unsafe {
            if let Ok(b) = dc.CreateSolidColorBrush(&c, None) {
                dc.FillRoundedRectangle(&shape, &b);
            }
            if let Ok(b) = dc.CreateSolidColorBrush(&rgb(0x62, 0x62, 0x6C), None) {
                dc.DrawRoundedRectangle(&shape, &b, 0.8 * s, None);
            }
        }
    }
}

/// The phone around the picture `pic`: a soft shadow, the bezel `bezel` px
/// wide with a lighter rim, the screen's rounded corners (the bezel covers
/// the picture's square ones) and its camera cut-outs. Uses the phone's
/// own shape when it has said (`set_screen`), else a typical phone's.
unsafe fn phone(d: &Drawer, pic: RECT, bezel: f32, s: f32) {
    let dc = &d.dc;
    let (l, t, r, b) = (pic.left as f32, pic.top as f32, pic.right as f32, pic.bottom as f32);
    let (pw, ph) = ((r - l).max(1.0), (b - t).max(1.0));
    let shape = SCREEN.lock().unwrap_or_else(|e| e.into_inner())[slot(pw, ph)].clone();
    // The phone's pixels to ours (the shape for the picture's orientation;
    // checked again, it may not have come yet).
    let mut radius = 0.085 * pw.min(ph);
    let mut holes = Vec::new();
    if let Some(sh) = shape.filter(|sh| sh.width > 0 && sh.height > 0) {
        let same_way = (sh.width > sh.height) == (pw > ph);
        let k = if same_way { pw / sh.width as f32 } else { pw.min(ph) / sh.width.min(sh.height) as f32 };
        if sh.radii.iter().any(|&r| r > 0) {
            radius = sh.radii.iter().map(|&r| r as f32).sum::<f32>() / 4.0 * k;
        }
        if same_way {
            holes = sh.cutouts.iter().map(|c| hole(c, sh.width, sh.height)).map(|[x0, y0, x1, y1]| D2D_RECT_F {
                left: l + x0 * k,
                top: t + y0 * k,
                right: l + x1 * k,
                bottom: t + y1 * k,
            })
            .collect();
        }
    }
    let radius = radius.min(pw.min(ph) / 2.0);
    let rounded = |grow: f32, dy: f32, rad: f32| D2D1_ROUNDED_RECT {
        rect: D2D_RECT_F { left: l - grow, top: t - grow + dy, right: r + grow, bottom: b + grow + dy },
        radiusX: rad,
        radiusY: rad,
    };
    let brush = |c: D2D1_COLOR_F| unsafe { dc.CreateSolidColorBrush(&c, None) };
    unsafe {
        let Ok(factory) = dc.GetFactory() else { return };
        // The picture's square corners reach past the phone's rounded
        // outline: made transparent again (copied, not blended).
        let outline = factory.CreateRoundedRectangleGeometry(&rounded(bezel, 0.0, radius + bezel));
        let square = factory.CreateRectangleGeometry(&D2D_RECT_F { left: l, top: t, right: r, bottom: b });
        let corners = factory.CreatePathGeometry();
        if let (Ok(outline), Ok(square), Ok(corners)) = (&outline, square, corners)
            && let Ok(sink) = corners.Open()
            && square.CombineWithGeometry(outline, D2D1_COMBINE_MODE_EXCLUDE, None, 0.25, &sink).is_ok()
            && sink.Close().is_ok()
            && let Ok(br) = brush(alpha(rgb(0, 0, 0), 0.0))
        {
            dc.SetPrimitiveBlend(D2D1_PRIMITIVE_BLEND_COPY);
            dc.FillGeometry(&corners, &br, None);
            dc.SetPrimitiveBlend(D2D1_PRIMITIVE_BLEND_SOURCE_OVER);
        }
        // Shadow: rings outside the bezel, fading to nothing before the
        // window's edge (it's cut there, `region`).
        let rings = ((SHADOW_DIP - 1.5) * s).round().max(1.0) as i32;
        for k in 1..=rings {
            let fade = 1.0 - k as f32 / (rings + 1) as f32;
            if let Ok(br) = brush(alpha(rgb(0, 0, 0), 0.28 * fade * fade)) {
                let grow = bezel + k as f32 - 0.5;
                dc.DrawRoundedRectangle(&rounded(grow, 0.0, radius + grow), &br, 1.0, None);
            }
        }
        // The side buttons, then the bezel over their inner ends.
        BODY_AT.set(Some((rounded(bezel, 0.0, 0.0).rect, s)));
        BODY_RADIUS.set(radius + bezel);
        side_buttons(d, s);
        // The bezel: the outer shape minus the screen's.
        let screen = factory.CreateRoundedRectangleGeometry(&rounded(0.0, 0.0, radius));
        let ring = factory.CreatePathGeometry();
        if let (Ok(outer), Ok(screen), Ok(ring)) = (outline, screen, ring)
            && let Ok(sink) = ring.Open()
            && outer.CombineWithGeometry(&screen, D2D1_COMBINE_MODE_EXCLUDE, None, 0.25, &sink).is_ok()
            && sink.Close().is_ok()
            && let Ok(br) = brush(rgb(0x17, 0x17, 0x1A))
        {
            dc.FillGeometry(&ring, &br, None);
        }
        // A lighter rim on the outside edge, like a phone's frame.
        if let Ok(br) = brush(rgb(0x4A, 0x4A, 0x52)) {
            let w = 1.2 * s;
            dc.DrawRoundedRectangle(&rounded(bezel - w / 2.0, 0.0, radius + bezel - w / 2.0), &br, w, None);
        }
        // Camera holes and notches.
        if let Ok(br) = brush(rgb(0x05, 0x05, 0x07)) {
            for h in holes {
                let rad = (h.right - h.left).min(h.bottom - h.top) / 2.0;
                dc.FillRoundedRectangle(&D2D1_ROUNDED_RECT { rect: h, radiusX: rad, radiusY: rad }, &br);
            }
        }
    }
}

/// Where "..." is (px from the left), for its menu.
pub(super) fn more_at() -> (f32, f32) {
    MORE_AT.get()
}

/// Draws the bar (and any notice) over `surface`, the back buffer the
/// picture was just drawn into.
pub(super) fn draw(
    device: &windows::Win32::Graphics::Dxgi::IDXGIDevice,
    surface: &IDXGISurface,
    hwnd: HWND,
    bar: &Bar<'_>,
) -> Result<()> {
    let s = scale(hwnd);
    DRAWER.with_borrow_mut(|d| {
        if d.as_ref().is_none_or(|d| d.scale != s) {
            *d = Some(Drawer::new(device, s)?);
        }
        let d = d.as_ref().unwrap();
        unsafe {
            let props = D2D1_BITMAP_PROPERTIES1 {
                // Premultiplied: the see-through window (`video::SEE_THROUGH`)
                // shows alpha, so the bar must write it (opaque).
                pixelFormat: D2D1_PIXEL_FORMAT { format: DXGI_FORMAT_B8G8R8A8_UNORM, alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED },
                dpiX: 96.0,
                dpiY: 96.0,
                bitmapOptions: D2D1_BITMAP_OPTIONS_TARGET | D2D1_BITMAP_OPTIONS_CANNOT_DRAW,
                colorContext: std::mem::ManuallyDrop::new(None),
            };
            let target = d.dc.CreateBitmapFromDxgiSurface(surface, Some(&props))?;
            d.dc.SetTarget(&target);
            d.dc.BeginDraw();
            paint(d, hwnd, bar, s);
            let r = d.dc.EndDraw(None, None);
            d.dc.SetTarget(None);
            r
        }
    })
}

unsafe fn paint(d: &Drawer, hwnd: HWND, bar: &Bar<'_>, s: f32) {
    let dc = &d.dc;
    if bar.clear {
        let clear = if bar.see_through { alpha(rgb(0, 0, 0), 0.0) } else { rgb(0, 0, 0) };
        unsafe { dc.Clear(Some(&clear)) };
    }
    if let Some((pic, bezel)) = bar.phone {
        SCREEN_AT.set(Some(pic));
        unsafe { phone(d, pic, bezel, s) };
    } else {
        BODY_AT.set(None);
    }
    let theme = if light_theme() { &LIGHT } else { &DARK };
    let brush = |c: &D2D1_COLOR_F| unsafe { dc.CreateSolidColorBrush(c, None) };
    let mut client = RECT::default();
    let _ = unsafe { windows::Win32::UI::WindowsAndMessaging::GetClientRect(hwnd, &mut client) };
    let w = client.right as f32;
    let h = height(hwnd) as f32;
    let fill = |r: D2D_RECT_F, c: &D2D1_COLOR_F| {
        if let Ok(b) = brush(c) {
            unsafe { dc.FillRectangle(&r, &b) };
        }
    };
    let text = |t: &str, format: &IDWriteTextFormat, r: D2D_RECT_F, c: &D2D1_COLOR_F| {
        let t: Vec<u16> = t.encode_utf16().collect();
        if let Ok(b) = brush(c) {
            unsafe {
                dc.DrawText(&t, format, &r, &b, D2D1_DRAW_TEXT_OPTIONS_CLIP, DWRITE_MEASURING_MODE_NATURAL);
            }
        }
    };

    // Game controls first: the bar goes over any circle reaching up to it.
    if let Some(o) = super::control::overlay() {
        unsafe { controls(d, &o, s, D2D_RECT_F { left: 0.0, top: h, right: w, bottom: client.bottom as f32 }) };
    }

    if h > 0.0 && bar.see_through {
        unsafe { paint_pill(d, hwnd, bar, s) };
    } else if h > 0.0 {
        let fg = if bar.active { &theme.text } else { &theme.dim };
        fill(D2D_RECT_F { left: 0.0, top: 0.0, right: w, bottom: h }, &theme.bar);
        let hover = HOVER.get();
        let pressed = PRESSED.get();
        let button = |part: Part, r: D2D_RECT_F, glyph: &str, format: &IDWriteTextFormat| {
            let close = part == Part::Close;
            let mut color = fg;
            if pressed == Some(part) {
                fill(r, if close { &CLOSE_PRESS } else { &theme.press });
                if close {
                    color = &WHITE;
                }
            } else if hover == Some(part) && pressed.is_none() {
                fill(r, if close { &CLOSE_HOVER } else { &theme.hover });
                if close {
                    color = &WHITE;
                }
            }
            text(glyph, format, r, color);
        };
        // Back, the name, "...".
        let back = BACK_DIP * s;
        button(Part::Back, D2D_RECT_F { left: 0.0, top: 0.0, right: back, bottom: h }, "\u{E72B}", &d.icons);
        let caption = CAPTION_DIP * s;
        let title_x = back + 4.0 * s;
        let room = (w - 3.0 * caption - MORE_DIP * s - title_x - 8.0 * s).max(0.0);
        let title: Vec<u16> = bar.title.encode_utf16().collect();
        let mut title_w = room;
        if let Ok(layout) = unsafe { d.write.CreateTextLayout(&title, &d.title, room, h) } {
            let ellipsis = DWRITE_TRIMMING { granularity: DWRITE_TRIMMING_GRANULARITY_CHARACTER, delimiter: 0, delimiterCount: 0 };
            let sign = unsafe { d.write.CreateEllipsisTrimmingSign(&d.title) }.ok();
            let _ = unsafe { layout.SetTrimming(&ellipsis, sign.as_ref()) };
            let mut m = DWRITE_TEXT_METRICS::default();
            if unsafe { layout.GetMetrics(&mut m) }.is_ok() {
                title_w = m.width.min(room);
            }
            if let Ok(b) = brush(fg) {
                unsafe { dc.DrawTextLayout(D2D_POINT_2F { x: title_x, y: 0.0 }, &layout, &b, D2D1_DRAW_TEXT_OPTIONS_CLIP) };
            }
        }
        let more_from = title_x + title_w + 8.0 * s;
        let more_to = more_from + MORE_DIP * s;
        MORE_AT.set((more_from, more_to));
        let more = D2D_RECT_F { left: more_from, top: 0.0, right: more_to, bottom: h };
        if super::control::game() {
            // Game mode is on: "..." in green, as its rows in the menu.
            if pressed == Some(Part::More) {
                fill(more, &theme.press);
            } else if hover == Some(Part::More) && pressed.is_none() {
                fill(more, &theme.hover);
            }
            text("\u{E712}", &d.icons, more, &GAME_GREEN);
        } else {
            button(Part::More, more, "\u{E712}", &d.icons);
        }
        // Minimize, maximize (restore), close.
        let at = |i: f32| D2D_RECT_F { left: w - (3.0 - i) * caption, top: 0.0, right: w - (2.0 - i) * caption, bottom: h };
        button(Part::Min, at(0.0), "\u{E921}", &d.caption_icons);
        button(Part::Max, at(1.0), if bar.maximized { "\u{E923}" } else { "\u{E922}" }, &d.caption_icons);
        button(Part::Close, at(2.0), "\u{E8BB}", &d.caption_icons);
    }

    let notice = notice();
    if notice != Notice::None {
        // The phone's last picture stays, a little dimmed, with a small
        // badge in its middle: Android stops screen capture while the phone
        // is locked (16+), so the lock screen itself can't be shown.
        // Sharing ends after a minute locked (`LOCKED_LIMIT`).
        let area = match bar.phone {
            Some((p, _)) => D2D_RECT_F { left: p.left as f32, top: p.top as f32, right: p.right as f32, bottom: p.bottom as f32 },
            None => D2D_RECT_F { left: 0.0, top: h, right: w, bottom: client.bottom as f32 },
        };
        fill(area, &alpha(rgb(0, 0, 0), 0.45));
        let (glyph, label) = match notice {
            Notice::AllowAgain => ("\u{E8EA}", "Allow sharing on your phone"),
            _ => ("\u{E72E}", "Locked"),
        };
        // A dark chip: the icon, then the words; never wider than the screen.
        let label_w = label.chars().count() as f32 * 7.0 * s;
        let chip_w = (40.0 * s + label_w + 16.0 * s).min(area.right - area.left - 16.0 * s);
        let chip_h = 38.0 * s;
        let (cx, cy) = ((area.left + area.right) / 2.0, (area.top + area.bottom) / 2.0);
        let chip = D2D_RECT_F { left: cx - chip_w / 2.0, top: cy - chip_h / 2.0, right: cx + chip_w / 2.0, bottom: cy + chip_h / 2.0 };
        if let Ok(b) = brush(&alpha(rgb(0x0E, 0x0E, 0x10), 0.88)) {
            unsafe { dc.FillRoundedRectangle(&D2D1_ROUNDED_RECT { rect: chip, radiusX: chip_h / 2.0, radiusY: chip_h / 2.0 }, &b) };
        }
        let fg = rgb(0xEC, 0xEC, 0xEF);
        text(glyph, &d.icons, D2D_RECT_F { left: chip.left + 6.0 * s, top: chip.top, right: chip.left + 40.0 * s, bottom: chip.bottom }, &fg);
        text(label, &d.menu, D2D_RECT_F { left: chip.left + 40.0 * s, top: chip.top, right: chip.right - 10.0 * s, bottom: chip.bottom }, &fg);
    }

    // The "..." menu, over everything.
    if bar.see_through && h > 0.0 && MENU_OPEN.get() {
        unsafe { paint_menu(d, hwnd, s) };
    }
}

const ACCENT: D2D1_COLOR_F = rgb(0x4C, 0xA3, 0xFF);

const fn alpha(c: D2D1_COLOR_F, a: f32) -> D2D1_COLOR_F {
    D2D1_COLOR_F { r: c.r, g: c.g, b: c.b, a }
}

/// Game mode's controls over the picture. Playing: a faint ring per
/// control with its key on a small chip, brighter while held. Editing: the
/// picture dimmed, the controls filled, the selected one outlined in
/// white, and a banner saying what to do.
unsafe fn controls(d: &Drawer, o: &super::control::Overlay, s: f32, area: D2D_RECT_F) {
    let dc = &d.dc;
    let brush = |c: D2D1_COLOR_F| unsafe { dc.CreateSolidColorBrush(&c, None) }.ok();
    let text_width = |t: &[u16], format: &IDWriteTextFormat| -> f32 {
        let Ok(layout) = (unsafe { d.write.CreateTextLayout(t, format, 1000.0, 100.0) }) else { return 0.0 };
        let mut m = DWRITE_TEXT_METRICS::default();
        if unsafe { layout.GetMetrics(&mut m) }.is_ok() { m.width } else { 0.0 }
    };
    let draw_text = |t: &[u16], format: &IDWriteTextFormat, r: D2D_RECT_F, c: D2D1_COLOR_F| {
        if let Some(b) = brush(c) {
            unsafe { dc.DrawText(t, format, &r, &b, D2D1_DRAW_TEXT_OPTIONS_NONE, DWRITE_MEASURING_MODE_NATURAL) };
        }
    };
    unsafe {
        if o.editing
            && let Some(b) = brush(alpha(rgb(0, 0, 0), 0.4))
        {
            dc.FillRectangle(&area, &b);
        }
        for c in &o.circles {
            let e = D2D1_ELLIPSE { point: D2D_POINT_2F { x: c.x, y: c.y }, radiusX: c.r, radiusY: c.r };
            let color = ACCENT;
            let label: Vec<u16> = c.label.encode_utf16().collect();
            if o.editing {
                if let Some(b) = brush(alpha(color, if c.selected { 0.5 } else { 0.3 })) {
                    dc.FillEllipse(&e, &b);
                }
                let (edge, width) = if c.selected { (WHITE, 3.0 * s) } else { (alpha(color, 0.95), 2.0 * s) };
                if let Some(b) = brush(edge) {
                    dc.DrawEllipse(&e, &b, width, None);
                }
                let r = D2D_RECT_F { left: c.x - 60.0 * s, top: c.y - 12.0 * s, right: c.x + 60.0 * s, bottom: c.y + 12.0 * s };
                draw_text(&label, &d.key, r, WHITE);
                continue;
            }
            // Playing: faint, so the game shows through.
            if c.held
                && let Some(b) = brush(alpha(WHITE, 0.22))
            {
                dc.FillEllipse(&e, &b);
            }
            if let Some(b) = brush(alpha(WHITE, if c.held { 0.7 } else { 0.3 })) {
                dc.DrawEllipse(&e, &b, 1.5 * s, None);
            }
            let chip_w = text_width(&label, &d.key) + 12.0 * s;
            let chip_w = chip_w.max(22.0 * s);
            let chip = D2D_RECT_F { left: c.x - chip_w / 2.0, top: c.y - 10.0 * s, right: c.x + chip_w / 2.0, bottom: c.y + 10.0 * s };
            let rounded = D2D1_ROUNDED_RECT { rect: chip, radiusX: 5.0 * s, radiusY: 5.0 * s };
            let bg = if c.held { alpha(color, 0.9) } else { alpha(rgb(0, 0, 0), 0.55) };
            if let Some(b) = brush(bg) {
                dc.FillRoundedRectangle(&rounded, &b);
            }
            draw_text(&label, &d.key, chip, alpha(WHITE, 0.95));
        }
        // The editor's banner, at the top of the picture's area.
        if let Some((title, line)) = &o.hint {
            let width = (area.right - area.left - 32.0 * s).min(620.0 * s).max(0.0);
            let cx = (area.left + area.right) / 2.0;
            let top = area.top + 12.0 * s;
            let banner = D2D_RECT_F { left: cx - width / 2.0, top, right: cx + width / 2.0, bottom: top + 62.0 * s };
            let rounded = D2D1_ROUNDED_RECT { rect: banner, radiusX: 8.0 * s, radiusY: 8.0 * s };
            if let Some(b) = brush(alpha(rgb(0x1C, 0x1C, 0x1C), 0.88)) {
                dc.FillRoundedRectangle(&rounded, &b);
            }
            let inner = |t: f32, b: f32| D2D_RECT_F { left: banner.left + 12.0 * s, top: top + t * s, right: banner.right - 12.0 * s, bottom: top + b * s };
            let title: Vec<u16> = title.encode_utf16().collect();
            let line: Vec<u16> = line.encode_utf16().collect();
            draw_text(&title, &d.key, inner(6.0, 26.0), WHITE);
            draw_text(&line, &d.hint, inner(24.0, 58.0), rgb(0xC8, 0xC8, 0xC8));
        }
    }
}
