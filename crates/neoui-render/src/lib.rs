// SPDX-License-Identifier: Apache-2.0
//! Renders the neoui launcher with Slint's software renderer into a raw
//! XRGB8888 buffer. Platform-agnostic: the caller owns the buffer, the clock
//! and the input source.
#![no_std]

extern crate alloc;

mod history;
mod home;
mod island;
pub mod keyboard;
pub mod layer;
pub mod lock;
mod media;
pub mod peek;
mod reply;
mod settings;
mod suggest;
mod tiles;
mod wallpaper;

use alloc::boxed::Box;
use alloc::rc::Rc;
use alloc::string::String;
use alloc::vec::Vec;
use core::cell::{Cell, RefCell};
use core::time::Duration;

use neoui_proto::clock::face::Face;
use neoui_proto::i18n::Lang;
use neoui_proto::ipc::KEYBOARD_MODES;
pub use neoui_proto::page::{Note, Notification, Page, Query};
use neoui_proto::settings::Value;
use neoui_proto::settings::keys::UI_LANGUAGE;
use neoui_proto::{Damage, InputEvent, Rect, ScrollPlan, Scrolling, TouchPhase};
use slint::platform::software_renderer::{
    LineBufferProvider, MinimalSoftwareWindow, PremultipliedRgbaColor, RepaintBufferType,
    TargetPixel,
};
use slint::platform::{Platform, PointerEventButton, WindowAdapter, WindowEvent};
use slint::{ComponentHandle, LogicalPosition, Model, PhysicalSize, PlatformError};

/// The most pages home has (`neoui_proto::home::MAX_PAGES`); [`Renderer::home_pages`] has how many it has now.
pub const HOME_PAGES: i32 = neoui_proto::home::MAX_PAGES as i32;

slint::include_modules!();

/// One installed app advertised by a launcher process. `icon` is the protocol's encoded ARGB icon (or empty).
#[derive(Clone, Debug)]
pub struct LauncherEntry {
    pub id: u32,
    pub caption: String,
    pub icon: Vec<u8>,
}

/// One XRGB8888 pixel, `0xFFRRGGBB` (alpha byte always 0xFF).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(transparent)]
pub struct Xrgb8888(pub u32);

impl TargetPixel for Xrgb8888 {
    fn blend(&mut self, c: PremultipliedRgbaColor) {
        let inv = 255 - c.alpha as u32;
        let ch = |shift: u32, src: u8| ((self.0 >> shift & 0xFF) * inv / 255 + src as u32).min(255);
        self.0 = 0xFF00_0000 | ch(16, c.red) << 16 | ch(8, c.green) << 8 | ch(0, c.blue);
    }

    fn from_rgb(r: u8, g: u8, b: u8) -> Self {
        Self(0xFF00_0000 | (r as u32) << 16 | (g as u32) << 8 | b as u32)
    }
}

struct NeoPlatform {
    window: Rc<MinimalSoftwareWindow>,
    now_ms: fn() -> u64,
    /// the shell's own text fields' clipboard (the edit bar's Copy and Paste), kept equal to the apps' by the server
    clipboard: Rc<keyboard::Clipboard>,
}

impl Platform for NeoPlatform {
    fn create_window_adapter(&self) -> Result<Rc<dyn WindowAdapter>, PlatformError> {
        Ok(self.window.clone())
    }

    fn duration_since_start(&self) -> Duration {
        Duration::from_millis((self.now_ms)())
    }

    fn set_clipboard_text(&self, text: &str, clipboard: slint::platform::Clipboard) {
        if clipboard == slint::platform::Clipboard::DefaultClipboard {
            *self.clipboard.text.borrow_mut() = text.into();
            self.clipboard.copied.set(true);
        }
    }

    fn clipboard_text(&self, clipboard: slint::platform::Clipboard) -> Option<String> {
        (clipboard == slint::platform::Clipboard::DefaultClipboard)
            .then(|| self.clipboard.text.borrow().clone())
            .filter(|t| !t.is_empty())
    }
}

/// What the user did to the foreground app through the shell, for the app (`neoui_proto::ipc::AppEvent`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Nav {
    /// Back stays inside the app (its page said `can_back`).
    Back,
    /// ⋮ in the header the shell draws for the legacy bridge (it claimed `NAV_OPTIONS`).
    Options,
    /// A dialog button.
    Answer(u16),
    /// The toast's action ("Undo").
    NoteAction,
}

/// The live Back arrow (Navigation v2 rule 09): a `d` px bubble with a chevron, grey before the commit point and
/// accent past it. The pixel at (`x`, `y`) inside the bubble's square, or `None` outside the circle. The UI server
/// draws it over the frame (the app's surface is under it), so it is plain pixels, not Slint.
pub fn back_bubble_pixel(
    x: i32,
    y: i32,
    d: i32,
    committed: bool,
    pointing_left: bool,
) -> Option<u32> {
    let r = d / 2;
    let (dx, dy) = (2 * x + 1 - d, 2 * y + 1 - d); // twice the offset from the centre
    if dx * dx + dy * dy > d * d {
        return None;
    }
    // the chevron: two strokes meeting at the tip, a quarter of the bubble high each way
    let s = r / 2;
    let t = (d / 12).max(1); // the stroke's half width, x2
    let ax = if pointing_left { dx } else { -dx };
    // the strokes run from the tip (-s/2, 0) to (s/2, ±s), in doubled units
    let (tx, ex) = (-s, s);
    let on = |sign: i32| {
        let (vx, vy) = (ex - tx, 2 * s * sign);
        let (px, py) = (ax - tx, dy);
        let len2 = vx * vx + vy * vy;
        let k = (px * vx + py * vy).clamp(0, len2);
        let (cx, cy) = (px * len2 - k * vx, py * len2 - k * vy);
        // distance from the segment, compared without square roots
        cx as i64 * cx as i64 + cy as i64 * cy as i64 <= (t as i64 * 2 * len2 as i64).pow(2) / 4
    };
    Some(if on(1) || on(-1) {
        0xFFFF_FFFF
    } else if committed {
        0xFF3D_8BFD // Theme.accent
    } else {
        0xFF2A_2E35 // Theme.dialog-button
    })
}

/// Show touches (Settings SE3a): the pixel at (`x`, `y`) of a `d` px square around a finger, over `under` (what the
/// screen shows there): a white ring an eighth of `d` wide over a lightly whitened disc, or `None` outside the circle.
/// The UI server draws it straight to the screen, like the Back bubble.
#[must_use]
pub fn touch_ring_pixel(x: i32, y: i32, d: i32, under: u32) -> Option<u32> {
    let (dx, dy) = (2 * x + 1 - d, 2 * y + 1 - d); // twice the offset from the centre
    let r2 = dx * dx + dy * dy;
    if r2 > d * d {
        return None;
    }
    let inner = d - d / 4; // doubled: the ring is d/8 wide
    // white over `under` at `a`/256 per channel
    let mix = |a: u32| {
        let ch = |shift: u32| {
            let c = (under >> shift) & 0xFF;
            (c * (256 - a) + 0xFF * a) / 256
        };
        0xFF00_0000 | ch(16) << 16 | ch(8) << 8 | ch(0)
    };
    Some(if r2 >= inner * inner {
        mix(208)
    } else {
        mix(64)
    })
}

/// At most this many app glyphs in the status bar; more apps show as "+n" (tp-statusbar).
pub const STATUS_APPS_MAX: usize = 3;

/// The status bar's app glyphs (tp-statusbar, TP1): one per app with cards in the shade, `keys` newest first (Phone
/// and Messages post their own cards since TP2b). Gives at most [`STATUS_APPS_MAX`] glyph ids (0 bell, 1 message,
/// 2 missed call, 3 folder, 4 alarm; `StatusBar` draws them) and how many more apps there are.
#[must_use]
pub fn status_apps(keys: &[&str]) -> (Vec<i32>, i32) {
    let mut apps: Vec<&str> = Vec::new();
    for k in keys.iter().copied() {
        if !apps.contains(&k) {
            apps.push(k);
        }
    }
    let glyph = |k: &str| match k {
        "messages" => 1,
        "phone" => 2,
        "files" => 3,
        "clock" | "dtsrv" => 4,
        _ => 0,
    };
    let shown = apps
        .iter()
        .take(STATUS_APPS_MAX)
        .map(|k| glyph(k))
        .collect();
    let more = apps.len().saturating_sub(STATUS_APPS_MAX);
    (shown, i32::try_from(more).unwrap_or(i32::MAX))
}

/// App `key`'s launcher badge: its own count, else for Phone and Messages MODEMD's (missed, unread); none when the
/// user turned its badge off (applied after the counts are combined, so the fallback can't bring it back).
fn badge_count(key: &str, own: i32, (missed, unread): (i32, i32), off: bool) -> i32 {
    if off {
        return 0;
    }
    match (key, own) {
        ("phone", 0) => missed,
        ("messages", 0) => unread,
        (_, n) => n,
    }
}

#[cfg(test)]
mod badge_tests {
    use super::badge_count;

    #[test]
    fn a_badge_turned_off_stays_off_with_the_fallback() {
        assert_eq!(badge_count("messages", 0, (2, 3), false), 3);
        assert_eq!(badge_count("messages", 0, (2, 3), true), 0);
        assert_eq!(badge_count("phone", 0, (2, 3), true), 0);
        assert_eq!(badge_count("phone", 4, (2, 3), false), 4);
        assert_eq!(badge_count("files", 1, (2, 3), true), 0);
    }
}

/// Card `n` of app `key` as the shade draws it (one on its own; the shade's rows set their section and group), its
/// time against `clock` (now unix ms, the UTC offset in s, 24-hour).
fn shade_note(key: &str, n: &Notification, clock: (u64, i32, bool)) -> ShadeNote {
    let (now, offset, h24) = clock;
    // two lines: the earlier one dim over the newest
    let (earlier, text) = n.text.rsplit_once('\n').unwrap_or(("", n.text.as_str()));
    let strings = |v: &[String]| {
        slint::ModelRc::from(Rc::new(slint::VecModel::from(
            v.iter()
                .map(|s| s.as_str().into())
                .collect::<Vec<slint::SharedString>>(),
        )))
    };
    ShadeNote {
        app_key: key.into(),
        app: neoui_proto::apps::find(key)
            .map_or(key, |a| neoui_proto::i18n::t(a.name))
            .into(),
        group: n.group.as_str().into(),
        title: n.title.as_str().into(),
        earlier: earlier.into(),
        text: text.into(),
        actions: strings(&n.actions),
        kinds: slint::ModelRc::from(Rc::new(slint::VecModel::from(
            n.action_kinds
                .iter()
                .map(|k| i32::from(*k))
                .collect::<Vec<i32>>(),
        ))),
        initials: n.initials.as_str().into(),
        tint: slint::Color::from_argb_encoded(0xff00_0000 | n.tint),
        // an old record's own text; a 1.18 one's time as the shade writes it; (TP6) a Chrono card's ticking time
        time: if n.when == 0 || !n.time.is_empty() {
            n.time.as_str().into()
        } else if n.style == neoui_proto::page::style::CHRONO {
            neoui_proto::shade::chrono_text(n.when, now).into()
        } else {
            neoui_proto::shade::when_text(n.when, now, offset, h24).into()
        },
        expanded: true,
        progress: n.progress.map_or(-1.0, |p| f32::from(p) / 100.0),
        style: i32::from(n.style),
        sticky: n.flags & neoui_proto::page::NOTIFY_STICKY != 0,
        inline_reply: false,
        section: "".into(),
        count: 1,
        open: false,
        member: false,
        ongoing: n.ongoing(),
    }
}

#[cfg(test)]
mod status_apps_tests {
    use super::status_apps;
    use alloc::vec;

    #[test]
    fn one_glyph_per_app_newest_first_then_plus_n() {
        assert_eq!(status_apps(&[]), (vec![], 0));
        // Messages twice (two conversations) is one app
        assert_eq!(
            status_apps(&["messages", "files", "messages"]),
            (vec![1, 3], 0)
        );
        assert_eq!(status_apps(&["browser", "phone"]), (vec![0, 2], 0));
        assert_eq!(
            status_apps(&["clock", "files", "store", "kit"]),
            (vec![4, 3, 0], 1)
        );
    }
}

#[cfg(test)]
mod touch_ring_tests {
    use super::touch_ring_pixel;

    #[test]
    fn a_ring_over_a_lighter_disc() {
        let d = 48;
        // the corner is outside, the edge is the ring, the centre is the disc
        assert_eq!(touch_ring_pixel(0, 0, d, 0), None);
        let edge = touch_ring_pixel(0, d / 2, d, 0).unwrap();
        let centre = touch_ring_pixel(d / 2, d / 2, d, 0).unwrap();
        assert!(edge & 0xFF > centre & 0xFF && centre & 0xFF > 0);
        // white stays white, opaque
        assert_eq!(
            touch_ring_pixel(d / 2, d / 2, d, 0xFFFF_FFFF),
            Some(0xFFFF_FFFF)
        );
    }
}

/// Owns the Slint platform and the launcher UI.
///
/// Slint's platform is a process-wide singleton (and with
/// `unsafe-single-threaded` it must only be used from one thread), so only one
/// `Renderer` can exist per process; a second `new` returns an error.
pub struct Renderer {
    window: Rc<MinimalSoftwareWindow>,
    ui: Shell,
    typed: Rc<RefCell<Vec<u32>>>,
    /// the keyboard's log and the shell fields' clipboard and chords (keyboard.rs)
    kb: keyboard::State,
    /// Presses of the system keyboard's keys since the last [`Renderer::take_key_presses`] (one per key, whatever it
    /// types and wherever it goes: Keypress vibration, SE3a).
    presses: Rc<core::cell::Cell<u32>>,
    nav: Rc<RefCell<Vec<Nav>>>,
    notes_opened: Rc<RefCell<Vec<(String, u32, u16)>>>,
    /// TP2a: the shade's rows → their cards (app key, id: a place in the shell's list can shift before the shell
    /// acts); the cards and the clock they were laid out with; the group shown open (app key, group); the cards
    /// swiped away; Clear all; a ▾ to lay out again.
    shade_rows: Rc<RefCell<Vec<(String, u32)>>>,
    shade_cards: Vec<(String, Notification)>,
    shade_clock: (u64, i32, bool),
    open_group: Rc<RefCell<Option<(String, String)>>>,
    notes_gone: Rc<RefCell<Vec<(String, u32)>>>,
    notes_cleared: Rc<Cell<bool>>,
    /// (TP4) the cards under Silent (a Min channel) and the card on the heads-up banner (app key, id)
    silent_cards: Vec<(String, u32)>,
    banner: Rc<RefCell<Option<(String, u32)>>>,
    relayout: Rc<Cell<bool>>,
    closed: Rc<RefCell<Vec<alloc::string::String>>>,
    power: Rc<RefCell<Vec<i32>>>,
    power_asked: Rc<Cell<bool>>,
    phone: Rc<RefCell<Vec<(String, String)>>>,
    /// keys of settings edited in the UI since the last `take_setting_edits` (`SystemSettings.edited`)
    edited: Rc<RefCell<Vec<String>>>,
    /// the apps' badge counts (BADGE) as last given, merged with what the shell knows itself
    app_badges: Vec<(String, u32)>,
    /// (TP4) apps whose badge the user turned off (their Badge or Allow switch): no count, the shell's fallback either
    badges_off: Vec<String>,
    /// The apps with cards in the shade, newest first (the status bar's glyphs, TP1).
    status_keys: Vec<String>,
    /// lists scrolled by shifting pixels (smooth-ui S2d), and how many frames did so
    scrolling: Scrolling,
    shifts: u32,
    /// (GX8) the last render's shift: the list (on screen) and how far it moved
    shift: Option<(Rect, i32)>,
    /// (GX8) the lists shifted since the scrolling began (on screen), and once it stopped, the repair of them under
    /// way: the list and its next row ([`REPAIR_ROWS`] a frame), and (round 6) that it waits one more still frame
    scrolled: Option<Rect>,
    repair: Option<(Rect, i32)>,
    repair_hold: bool,
    /// (u-shell) The caller put a cached picture of the screen in the buffer ([`Renderer::render_cached`]): Slint
    /// draws it again a band of [`REPAIR_ROWS`] a frame from this row (-1: the frame the picture went in, nothing
    /// drawn), the screen it was for, and whether the rest goes in one frame ([`Renderer::finish_bands`])
    bands: Option<(i32, alloc::string::String, bool)>,
    /// (D10) home's saved layout and the editor's draft
    home: Rc<RefCell<home::State>>,
    /// (G3) the switcher's thumbnails, by app key
    thumbs: Vec<(String, slint::Image)>,
    /// (TP7) the control centre's order, the apps' offers and the editor's draft
    tiles: Rc<RefCell<tiles::State>>,
    /// (TP3) the media buttons' commands
    media: media::Commands,
    /// the clock `new` was given
    now_ms: fn() -> u64,
    /// when the last [`Renderer::cancel_touch`] ran, while its second exit is due, and the touches held until then
    cancelled_at: Option<u64>,
    held: Vec<InputEvent>,
    /// (TP8, TP9) the lock screen's, PIN pad's and PIN dialog's events
    lock: lock::Events,
    /// (TP6) the island's rows and taps; (TP4) the inline reply's apps and sent replies
    island: island::State,
    reply: reply::State,
    /// (TP10) the History sheet's rows and taps
    history: history::Wire,
    /// (O2) `ui.language`: Slint's bundled translation selected, and the Rust-built strings' language
    lang: Lang,
    /// the next frame draws the whole screen (a language change)
    repaint_all: bool,
}

/// (O2) The display language's key: the renderer selects the translation itself.
const LANGUAGE: &str = UI_LANGUAGE.name();

/// Slint's lines for a scrolled list's frame (smooth-ui S2d): the rows of `list` outside `draw` were moved into place
/// already ([`neoui_proto::shift_rows`]), so Slint skips them; everything else it draws as usual. (GX8) With `band`,
/// a repair's: only the rows `draw`.
struct ScrollLines<'a> {
    px: &'a mut [Xrgb8888],
    stride: usize,
    list: Rect,
    draw: core::ops::Range<i32>,
    band: bool,
}

/// (GX8) The rows of a scrolled list one frame draws again once the scrolling stopped (what the shifted rows missed:
/// a highlight, a sub-pixel position). The whole window at once took 23–31 ms on the Pixel; a band of these rows
/// costs Slint's scene of the window plus a quarter of its pixels.
const REPAIR_ROWS: i32 = 512;

/// (GX8) A repair's band of `list` from row `y`, and where the next frame goes on (`None`: the list is done).
fn repair_band(list: Rect, y: i32) -> (core::ops::Range<i32>, Option<i32>) {
    let bottom = list.y + list.h as i32;
    let end = (y + REPAIR_ROWS).min(bottom);
    (y..end, (end < bottom).then_some(end))
}

impl LineBufferProvider for ScrollLines<'_> {
    type TargetPixel = Xrgb8888;

    fn process_line(
        &mut self,
        line: usize,
        range: core::ops::Range<usize>,
        render_fn: impl FnOnce(&mut [Xrgb8888]),
    ) {
        let (l, y) = (&self.list, line as i32);
        let moved = y >= l.y
            && y < l.y + l.h as i32
            && !self.draw.contains(&y)
            && range.start >= l.x as usize
            && range.end <= l.x as usize + l.w as usize;
        if if self.band {
            self.draw.contains(&y)
        } else {
            !moved
        } {
            render_fn(&mut self.px[line * self.stride..][range]);
        }
    }
}

impl Renderer {
    /// `now_ms` is a monotonic millisecond clock used for animations and timers.
    pub fn new(width: u32, height: u32, now_ms: fn() -> u64) -> Result<Self, PlatformError> {
        // The caller keeps one buffer and we redraw only what changed in it.
        let window = MinimalSoftwareWindow::new(RepaintBufferType::ReusedBuffer);
        let clipboard: Rc<keyboard::Clipboard> = Rc::default();
        slint::platform::set_platform(Box::new(NeoPlatform {
            window: window.clone(),
            now_ms,
            clipboard: clipboard.clone(),
        }))
        .map_err(PlatformError::SetPlatformError)?;
        let ui = Shell::new()?;
        // English until `ui.language` says otherwise: on a host Slint picks the bundled language from the system locale
        let _ = slint::select_bundled_translation("en");
        // before anything draws: bindings that call these keep what they first returned
        let kb = keyboard::wire(&ui, clipboard);
        window.set_size(PhysicalSize::new(width, height));
        ui.show()?;
        let typed: Rc<RefCell<Vec<u32>>> = Rc::default();
        let sink = typed.clone();
        let presses: Rc<core::cell::Cell<u32>> = Rc::default();
        let pressed = presses.clone();
        ui.on_typed(move |s| {
            pressed.set(pressed.get().saturating_add(1));
            sink.borrow_mut().extend(s.chars().map(u32::from));
        });
        let nav: Rc<RefCell<Vec<Nav>>> = Rc::default();
        let sink = nav.clone();
        ui.on_app_nav(move |kind, i| {
            let i = u16::try_from(i).unwrap_or(0);
            sink.borrow_mut().push(match kind.as_str() {
                "back" => Nav::Back,
                "options" => Nav::Options,
                "note" => Nav::NoteAction,
                _ => Nav::Answer(i),
            })
        });
        let notes_opened: Rc<RefCell<Vec<(String, u32, u16)>>> = Rc::default();
        let shade_rows: Rc<RefCell<Vec<(String, u32)>>> = Rc::default();
        let card = |rows: &Rc<RefCell<Vec<(String, u32)>>>, i: i32| {
            usize::try_from(i)
                .ok()
                .and_then(|i| rows.borrow().get(i).cloned())
        };
        let (sink, rows) = (notes_opened.clone(), shade_rows.clone());
        ui.on_note_opened(move |i, a| {
            if let Some((key, id)) = card(&rows, i) {
                sink.borrow_mut().push((key, id, a as u16));
            }
        });
        let notes_gone: Rc<RefCell<Vec<(String, u32)>>> = Rc::default();
        let (sink, rows) = (notes_gone.clone(), shade_rows.clone());
        ui.on_note_dismissed(move |i| {
            if let Some(c) = card(&rows, i) {
                sink.borrow_mut().push(c);
            }
        });
        let notes_cleared: Rc<Cell<bool>> = Rc::default();
        let sink = notes_cleared.clone();
        ui.on_notes_cleared(move || sink.set(true));
        // the banner's card acts as the shade's does
        let banner: Rc<RefCell<Option<(String, u32)>>> = Rc::default();
        let (sink, shown) = (notes_opened.clone(), banner.clone());
        ui.on_banner_opened(move |a| {
            if let Some((key, id)) = shown.borrow_mut().take() {
                sink.borrow_mut().push((key, id, a as u16));
            }
        });
        let open_group: Rc<RefCell<Option<(String, String)>>> = Rc::default();
        let relayout: Rc<Cell<bool>> = Rc::default();
        let (open, again, weak) = (open_group.clone(), relayout.clone(), ui.as_weak());
        ui.on_group_toggled(move |i| {
            let Some(ui) = weak.upgrade() else { return };
            let Some(n) = usize::try_from(i)
                .ok()
                .and_then(|i| ui.get_notes().row_data(i))
            else {
                return;
            };
            let mut open = open.borrow_mut();
            let this = (
                String::from(n.app_key.as_str()),
                String::from(n.group.as_str()),
            );
            *open = if open.as_ref() == Some(&this) {
                None
            } else {
                Some(this)
            };
            again.set(true);
        });
        let closed: Rc<RefCell<Vec<alloc::string::String>>> = Rc::default();
        let sink = closed.clone();
        ui.on_close_app(move |k| sink.borrow_mut().push(k.as_str().into()));
        let sink = closed.clone();
        let shell = ui.as_weak();
        ui.on_close_all(move || {
            if let Some(ui) = shell.upgrade() {
                sink.borrow_mut()
                    .extend(ui.get_running().iter().map(|k| k.as_str().into()));
            }
        });
        let power: Rc<RefCell<Vec<i32>>> = Rc::default();
        let sink = power.clone();
        ui.on_power(move |a| sink.borrow_mut().push(a));
        let power_asked: Rc<Cell<bool>> = Rc::default();
        let sink = power_asked.clone();
        ui.on_power_asked(move || sink.set(true));
        let phone: Rc<RefCell<Vec<(String, String)>>> = Rc::default();
        let sink = phone.clone();
        ui.on_phone_action(move |a, n| {
            sink.borrow_mut()
                .push((a.as_str().into(), n.as_str().into()))
        });
        let edited: Rc<RefCell<Vec<String>>> = Rc::default();
        let sink = edited.clone();
        ui.global::<SystemSettings>()
            .on_edited(move |k| sink.borrow_mut().push(k.as_str().into()));
        let home = home::wire(&ui, edited.clone());
        let tiles = tiles::wire(&ui, edited.clone());
        let media = media::wire(&ui);
        let lock = lock::wire(&ui);
        let island = island::wire(&ui);
        let reply = reply::wire(&ui, banner.clone(), shade_rows.clone());
        let history = history::wire(&ui);
        Ok(Self {
            window,
            ui,
            typed,
            kb,
            presses,
            nav,
            notes_opened,
            shade_rows,
            shade_cards: Vec::new(),
            shade_clock: (0, 0, true),
            open_group,
            notes_gone,
            notes_cleared,
            silent_cards: Vec::new(),
            banner,
            relayout,
            closed,
            power,
            power_asked,
            phone,
            edited,
            app_badges: Vec::new(),
            badges_off: Vec::new(),
            status_keys: Vec::new(),
            scrolling: Scrolling::default(),
            shifts: 0,
            shift: None,
            scrolled: None,
            repair: None,
            repair_hold: false,
            bands: None,
            home,
            thumbs: Vec::new(),
            tiles,
            media,
            now_ms,
            cancelled_at: None,
            held: Vec::new(),
            lock,
            island,
            reply,
            history,
            lang: Lang::En,
            repaint_all: false,
        })
    }

    /// Renders what changed since the last call into `buf` (XRGB8888, `stride_px`
    /// pixels per row, at least `stride_px * height` long) and returns the dirty region.
    /// `buf` must hold the previous frame (`RepaintBufferType::ReusedBuffer`).
    /// Jump straight to `screen` (an app key, "home" or "menu") and its sub-`view` ("" = the main view), closing
    /// any overlay. For snapshots and the host's `--screen`.
    pub fn show(&mut self, screen: &str, view: &str) {
        self.ui.set_screen(screen.into());
        self.ui.set_view(view.into());
        self.ui.set_shade_open(false);
    }

    /// Opens `app` as home's dock does (Phone on its dial pad): Back returns home.
    pub fn open_app(&mut self, app: &str) {
        self.ui.invoke_open(app.into());
        if app == "phone" {
            self.ui.set_view("dial".into());
        }
    }

    /// Opens the shade (a swipe down on home, `shell.swipehome`).
    pub fn open_shade(&mut self) {
        self.ui.set_shade_open(true);
    }

    /// Closes the shade, its sheet and editor with it (the screen went off: transient UI doesn't outlive it).
    pub fn close_shade(&mut self) {
        self.ui.set_shade_open(false);
    }

    /// The shade (either stop, or a sheet over it) is open.
    #[must_use]
    pub fn shade_open(&self) -> bool {
        self.ui.get_shade_open()
    }

    /// Shows app `screen` opened by app `from` (ipc `OPEN`): Back at its root returns to `from`.
    pub fn show_from(&mut self, screen: &str, from: &str) {
        if from != screen {
            self.ui.set_origin(from.into());
        }
        self.show(screen, "");
    }

    /// The shell's Back past the app (ipc `DONE`: the app's task ended): to where it was opened from, or home.
    pub fn leave_app(&mut self) {
        self.ui.invoke_back();
    }

    /// The current screen key: "home", "menu" or an app key such as "clock".
    pub fn screen(&self) -> alloc::string::String {
        self.ui.get_screen().as_str().into()
    }

    /// The current sub-page of the screen ("" = its root; Settings: "connectivity", "display", ...).
    pub fn view(&self) -> alloc::string::String {
        self.ui.get_view().as_str().into()
    }

    /// Where an app's content goes: the full-width band between the status bar and the toolbar (physical pixels).
    pub fn body(&self) -> Rect {
        let size = self.window.size();
        Rect::new(
            0,
            self.ui.get_body_y() as i32,
            size.width,
            self.ui.get_body_h() as u32,
        )
    }

    /// Where an app's surface shows: the body of an app screen (status bar above, toolbar below), whatever shows now.
    pub fn app_body(&self) -> Rect {
        let size = self.window.size();
        Rect::new(
            0,
            self.ui.get_body_y() as i32,
            size.width,
            self.ui.get_app_body_h() as u32,
        )
    }

    /// The toast (`NOTE`) while one shows, in physical pixels: it lies over the app's body, so the UI server copies it
    /// from the frame again after composing the app's surface.
    pub fn toast_rect(&self) -> Option<Rect> {
        (!self.ui.get_note_text().is_empty()).then(|| {
            Rect::new(
                self.ui.get_toast_x() as i32,
                self.ui.get_toast_y() as i32,
                // a pixel more each way: its edges may fall between pixels (it sits 12 dp clear of the screen's sides)
                self.ui.get_toast_w() as u32 + 1,
                self.ui.get_toast_h() as u32 + 1,
            )
        })
    }

    /// (TP4) The heads-up banner while it shows, in physical pixels: it lies over the app's body, so the UI server
    /// copies it from the frame again after composing the app's surface, and keeps touches in it from the app.
    pub fn banner_rect(&self) -> Option<Rect> {
        self.ui.get_banner_on().then(|| {
            Rect::new(
                self.ui.get_banner_x() as i32,
                self.ui.get_banner_y() as i32,
                // a pixel more each way: its edges may fall between pixels
                self.ui.get_banner_w() as u32 + 1,
                self.ui.get_banner_h() as u32 + 1,
            )
        })
    }

    /// The home screen's pages band, where its swipe works (physical pixels; smooth-ui S2c).
    pub fn home_strip(&self) -> Rect {
        Rect::new(
            0,
            self.ui.get_body_y() as i32,
            self.window.size().width,
            self.ui.get_home_strip_h() as u32,
        )
    }

    /// The home page on show (0..[`Renderer::home_pages`]).
    pub fn home_page(&self) -> i32 {
        self.ui.get_home_page()
    }

    /// Show home page `n` (at once with server transitions on).
    pub fn set_home_page(&mut self, n: i32) {
        self.ui.set_home_page(n.clamp(0, self.home_pages() - 1));
    }

    /// (D10) How many pages home has now (1..=5), or Lanes' three lanes.
    pub fn home_pages(&self) -> i32 {
        self.ui.get_home_page_count().max(1)
    }

    /// (D10) Home comes up in its editor (Settings' Edit home, `ipc::ACTION_EDIT_HOME`); asked again while editing,
    /// the draft stays.
    pub fn edit_home(&mut self) {
        self.show("home", "");
        self.ui
            .global::<HomeModel>()
            .invoke_op("enter".into(), 0, 0, 0, 0, "".into());
    }

    /// (home.md Part 4) The content the shell keeps for app `app`'s widget `name` (`widget.<app>.<name>`, from its
    /// `ipc::WIDGET`), or `None` (never sent: the widget shows its label greyed).
    pub fn set_app_widget(
        &mut self,
        app: &str,
        name: &str,
        c: Option<neoui_proto::widget::Content>,
    ) {
        home::set_content(&self.ui, &mut self.home.borrow_mut(), app, name, c);
    }

    /// (D10) Is home's editor on? The UI server's page slide and pull to the shade stay off meanwhile.
    pub fn home_editing(&self) -> bool {
        self.home.borrow().editing()
    }

    /// (G3) The thumbnail of app `key` for Open apps: `w` × `h` XRGB8888 pixels (`layer::downsample`'s).
    pub fn set_thumb(&mut self, key: &str, w: usize, h: usize, px: &[u32]) {
        let (Ok(w32), Ok(h32)) = (u32::try_from(w), u32::try_from(h)) else {
            return;
        };
        if w == 0 || h == 0 || px.len() < w * h {
            return;
        }
        let mut buf = slint::SharedPixelBuffer::<slint::Rgb8Pixel>::new(w32, h32);
        for (d, &p) in buf.make_mut_slice().iter_mut().zip(px) {
            *d = slint::Rgb8Pixel::new((p >> 16) as u8, (p >> 8) as u8, p as u8);
        }
        self.thumbs.retain(|(k, _)| k != key);
        self.thumbs.push((key.into(), slint::Image::from_rgb8(buf)));
        self.show_thumbs();
    }

    /// The thumbnails in the order of the running apps; those of apps no longer running go.
    fn show_thumbs(&mut self) {
        let running: Vec<String> = self
            .ui
            .get_running()
            .iter()
            .map(|k| k.as_str().into())
            .collect();
        self.thumbs.retain(|(k, _)| running.contains(k));
        let model: Vec<slint::Image> = running
            .iter()
            .map(|k| {
                self.thumbs
                    .iter()
                    .find(|(t, _)| t == k)
                    .map(|(_, i)| i.clone())
                    .unwrap_or_default()
            })
            .collect();
        self.ui
            .set_thumbs(slint::ModelRc::from(Rc::new(slint::VecModel::from(model))));
    }

    /// The UI server animates screen changes itself, from snapshots (smooth-ui S2): Slint switches screens at once.
    pub fn set_server_transitions(&mut self, on: bool) {
        self.ui.set_server_transitions(on);
    }

    /// Show the system keyboard over the bottom of the body in `mode` (`proto::KEYBOARD`: 1 text, 2 terminal,
    /// 3 number, 4 phone), or hide it (0).
    pub fn set_keyboard(&mut self, mode: u8) {
        self.ui.set_keyboard_mode(i32::from(mode));
    }

    /// The keyboard's height (physical pixels) in each `proto::KEYBOARD` mode: [0, text, terminal, number, phone].
    /// It changes with the language and the keyboard settings.
    pub fn keyboard_heights(&self) -> [u32; KEYBOARD_MODES] {
        [
            0,
            self.ui.get_keyboard_text_h() as u32,
            self.ui.get_keyboard_term_h() as u32,
            self.ui.get_keyboard_number_h() as u32,
            self.ui.get_keyboard_phone_h() as u32,
        ]
    }

    /// The keyboard's height (physical pixels) as shown: in the mode an app asked for, else in the one the focused
    /// shell field wants, else 0; 0 too while the user put it away ([`Self::keyboard_dismissed`]).
    pub fn keyboard_h(&self) -> u32 {
        let focus = self.ui.global::<KeyboardFocus>();
        if focus.get_dismissed() {
            return 0;
        }
        let mode = match self.ui.get_keyboard_mode() {
            0 if focus.get_open() => focus.get_mode(),
            m => m,
        };
        // an unknown mode is the text keyboard (as keyboard.slint draws it)
        let mode = if (0..KEYBOARD_MODES as i32).contains(&mode) {
            mode
        } else {
            1
        };
        self.keyboard_heights()[mode as usize]
    }

    /// (D11) The number pad is up (an app's or a shell field's): its taps may be PIN digits, so the shell logs no
    /// tap coordinates and draws no Show touches rings meanwhile.
    pub fn number_pad_up(&self) -> bool {
        let focus = self.ui.global::<KeyboardFocus>();
        let mode = match self.ui.get_keyboard_mode() {
            0 if focus.get_open() => focus.get_mode(),
            m => m,
        };
        (mode == 3 && self.keyboard_h() > 0) || self.lock_pin_up() // (TP9)
    }

    /// The user put the keyboard away with the toolbar's keyboard button: the app in front gets its body back.
    pub fn keyboard_dismissed(&self) -> bool {
        self.ui.global::<KeyboardFocus>().get_dismissed()
    }

    /// Bring the keyboard back after the user put it away (an app asked for it again).
    pub fn clear_keyboard_dismissed(&mut self) {
        self.ui.global::<KeyboardFocus>().set_dismissed(false);
    }

    /// What the keyboard typed for an app since the last call, as Unicode code points (Backspace 8, Enter 13);
    /// what it types into a shell field goes there instead.
    pub fn take_typed(&mut self) -> Vec<u32> {
        core::mem::take(&mut *self.typed.borrow_mut())
    }

    /// How many keys of the system keyboard were pressed since the last call (for its vibration).
    pub fn take_key_presses(&mut self) -> u32 {
        self.presses.replace(0)
    }

    /// How many times a status-bar (or island) pull opened the shade since the last call (for its pulse; the home
    /// pull is the shell's own, [`Self::open_shade`]).
    pub fn take_shade_pulls(&mut self) -> i32 {
        let n = self.ui.get_shade_pulls();
        self.ui.set_shade_pulls(0);
        n
    }

    /// (D6) Whether one of the shell's own kit controls (a shade tile, a button, a row) acted since the last call: one
    /// pulse with vibrate on touch. The system keyboard isn't one (`keyboard.vibrate` is its own).
    pub fn take_accepted(&mut self) -> bool {
        let kit = self.ui.global::<Kit>();
        let (now, sent) = (kit.get_accepted(), kit.get_accepted_sent());
        kit.set_accepted_sent(now);
        now != sent
    }

    /// An app process is in front (the shell hides its own mock of the screen; the strip shows the app's page).
    pub fn set_app_front(&mut self, front: bool) {
        self.ui.set_app_front(front);
    }

    /// The foreground app's page (`neoui_proto::ipc::PAGE`): its name, whether Back stays inside it, full screen.
    pub fn set_app_page(&mut self, page: &Page) {
        let ui = &self.ui;
        ui.set_app_title(page.title.as_str().into());
        ui.set_app_back(page.can_back);
        ui.set_app_full(page.full);
    }

    /// The front app is the legacy bridge (no kit header): the shell draws a header over its surface, with ← while it
    /// keeps Back and ⋮ (`Nav::Options`) when it claimed `NAV_OPTIONS`.
    pub fn set_app_legacy(&mut self, legacy: bool, options: bool) {
        self.ui.set_app_legacy(legacy);
        self.ui.set_app_legacy_options(options);
    }

    /// The toast (`neoui_proto::ipc::NOTE`) to show above the bottom, or none.
    pub fn set_note(&mut self, note: Option<&neoui_proto::page::Note>) {
        let (text, action) = note.map_or(("", ""), |n| (n.text.as_str(), n.action.as_str()));
        self.ui.set_note_text(text.into());
        self.ui.set_note_action(action.into());
    }

    /// The apps' cards in the shade (`neoui_proto::ipc::NOTIFY`): (app key, card), newest first, as the shell keeps
    /// them; `now_ms` (unix), the zone's `offset_s` and `h24` write their times ("now", "2 min", "10:24"). The shade
    /// draws them by section and group (`neoui_proto::shade::layout`).
    pub fn set_notes(
        &mut self,
        notes: &[(&str, &Notification)],
        now_ms: u64,
        offset_s: i32,
        h24: bool,
    ) {
        self.shade_cards = notes
            .iter()
            .map(|(k, n)| ((*k).into(), (*n).clone()))
            .collect();
        self.shade_clock = (now_ms, offset_s, h24);
        // a group that went away isn't open any more
        let gone = self
            .open_group
            .borrow()
            .as_ref()
            .is_some_and(|(k, g)| !notes.iter().any(|(key, n)| key == k && n.group == *g));
        if gone {
            *self.open_group.borrow_mut() = None;
        }
        self.lay_out_notes();
    }

    fn lay_out_notes(&mut self) {
        let list: Vec<(&str, &Notification)> = self
            .shade_cards
            .iter()
            .map(|(k, n)| (k.as_str(), n))
            .collect();
        let open = self.open_group.borrow().clone();
        let silent = |i: usize| {
            let (k, n) = list[i];
            self.silent_cards
                .iter()
                .any(|(sk, id)| sk == k && *id == n.id)
        };
        let rows = neoui_proto::shade::layout_with(
            &list,
            open.as_ref().map(|(k, g)| (k.as_str(), g.as_str())),
            silent,
        );
        let clock = self.shade_clock;
        let model: Vec<ShadeNote> = rows
            .iter()
            .map(|r| {
                let (key, n) = list[r.index];
                ShadeNote {
                    section: if r.first { r.section.label() } else { "" }.into(),
                    count: i32::try_from(r.count).unwrap_or(i32::MAX),
                    open: open
                        .as_ref()
                        .is_some_and(|(k, g)| k == key && *g == n.group)
                        && r.count > 1,
                    member: r.member,
                    inline_reply: self.inline_reply(key),
                    ..shade_note(key, n, clock)
                }
            })
            .collect();
        // the banner's card as it is now (gone from the shade: the banner goes too)
        let shown = self.banner.borrow().clone();
        match shown.and_then(|(k, id)| list.iter().find(|(lk, n)| *lk == k && n.id == id)) {
            Some((k, n)) => self.ui.set_banner(ShadeNote {
                inline_reply: self.inline_reply(k),
                ..shade_note(k, n, clock)
            }),
            None => {
                *self.banner.borrow_mut() = None;
                self.ui.set_banner_shown(false);
                self.close_reply();
            }
        }
        *self.shade_rows.borrow_mut() = rows
            .iter()
            .map(|r| (String::from(list[r.index].0), list[r.index].1.id))
            .collect();
        self.ui
            .set_cards(i32::try_from(list.len()).unwrap_or(i32::MAX));
        self.ui
            .set_notes(slint::ModelRc::from(Rc::new(slint::VecModel::from(model))));
    }

    /// (TP4) The cards of a Min channel, (app key, id): the shade folds them under Silent. Before [`Self::set_notes`].
    pub fn set_silent_notes(&mut self, cards: &[(&str, u32)]) {
        self.silent_cards = cards.iter().map(|(k, id)| ((*k).into(), *id)).collect();
    }

    /// (TP4) The heads-up banner shows card (app key, id) of the shade's cards, or nothing; a tap or an action on it
    /// comes back with [`Self::take_notes_opened`], a swipe only hides it.
    pub fn set_banner(&mut self, card: Option<(&str, u32)>) {
        *self.banner.borrow_mut() = card.map(|(k, id)| (k.into(), id));
        self.ui.set_banner_shown(card.is_some());
        self.close_reply();
        self.lay_out_notes();
    }

    /// The banner is on screen (the user didn't put it away).
    #[must_use]
    pub fn banner_shown(&self) -> bool {
        self.ui.get_banner_shown()
    }

    /// (TP5) The banner shows app `key`'s card `id`.
    #[must_use]
    pub fn banner_shows(&self, key: &str, id: u32) -> bool {
        self.banner_shown()
            && self
                .banner
                .borrow()
                .as_ref()
                .is_some_and(|(k, i)| k == key && *i == id)
    }

    /// (TP4) Do not disturb's moon in the status bar.
    pub fn set_dnd(&mut self, on: bool) {
        self.ui.set_dnd(on);
    }

    /// The cards swiped away since the last call: (app key, id).
    pub fn take_notes_dismissed(&mut self) -> Vec<(String, u32)> {
        core::mem::take(&mut *self.notes_gone.borrow_mut())
    }

    /// Clear all was tapped since the last call.
    pub fn take_notes_cleared(&mut self) -> bool {
        self.notes_cleared.replace(false)
    }

    /// (home.md Part 4) The app widgets tapped on home since the last call: (app key, the page its content names). The
    /// tap already showed the app's screen; the server tells the app the page (`AppEvent::Page`).
    pub fn take_widget_pages(&mut self) -> Vec<(String, u16)> {
        self.home.borrow_mut().take_opened()
    }

    /// The shade's cards tapped since the last call: (app key, id, 0 for the card itself or `i + 1` for its action
    /// `i`).
    pub fn take_notes_opened(&mut self) -> Vec<(String, u32, u16)> {
        core::mem::take(&mut *self.notes_opened.borrow_mut())
    }

    /// The apps with cards in the shade, newest first (app keys, repeats allowed): the status bar's app glyphs.
    pub fn set_status_apps(&mut self, keys: &[&str]) {
        self.status_keys = keys.iter().map(|k| (*k).into()).collect();
        self.update_status_apps();
    }

    fn update_status_apps(&mut self) {
        let keys: Vec<&str> = self.status_keys.iter().map(String::as_str).collect();
        let (glyphs, more) = status_apps(&keys);
        self.ui
            .set_status_glyphs(slint::ModelRc::from(Rc::new(slint::VecModel::from(glyphs))));
        self.ui.set_status_more(more);
    }

    /// The launcher's badge counts (`neoui_proto::ipc::BADGE`) by app key; apps not named have none. Phone and
    /// Messages fall back to the missed calls and unread messages the shell knows from MODEMD while their app posts
    /// no count of its own.
    pub fn set_badges(&mut self, counts: &[(&str, u32)]) {
        self.app_badges = counts.iter().map(|(k, n)| ((*k).into(), *n)).collect();
        self.update_badges();
    }

    fn update_badges(&mut self) {
        let apps = self.ui.global::<Apps>();
        let own = |key: &str| {
            self.app_badges
                .iter()
                .filter(|(k, _)| k == key)
                .map(|(_, n)| *n as i32)
                .sum::<i32>()
        };
        let (missed, unread) = (self.ui.get_missed_calls(), self.ui.get_unread_messages());
        let model: Vec<i32> = apps
            .get_all()
            .iter()
            .map(|a| {
                let key = a.key.as_str();
                let off = self.badges_off.iter().any(|k| k == key);
                badge_count(key, own(key), (missed, unread), off)
            })
            .collect();
        apps.set_badges(slint::ModelRc::from(Rc::new(slint::VecModel::from(model))));
    }

    /// (TP4) The apps whose badge the user turned off: they show none, MODEMD's counts included.
    pub fn set_badges_off(&mut self, keys: &[&str]) {
        let keys: Vec<String> = keys.iter().map(|k| (*k).into()).collect();
        if keys != self.badges_off {
            self.badges_off = keys;
            self.update_badges();
        }
    }

    /// How long until a Slint timer is due (a long press, a toast's end), so the server wakes for it.
    pub fn next_timer(&self) -> Option<Duration> {
        slint::platform::duration_until_next_timer_update()
    }

    /// The foreground app's dialog (`neoui_proto::ipc::QUERY`), or none.
    pub fn set_app_query(&mut self, query: Option<&Query>) {
        let ui = &self.ui;
        ui.set_query_open(query.is_some());
        if let Some(q) = query {
            let (title, body) = q.title_body();
            ui.set_query_title(title.into());
            ui.set_query_text(body.into());
            let buttons: Vec<slint::SharedString> =
                q.buttons.iter().map(|b| b.as_str().into()).collect();
            ui.set_query_buttons(Rc::new(slint::VecModel::from(buttons)).into());
            ui.set_query_destructive(q.destructive);
        }
    }

    /// Show Buttons' key row over a full-screen page for a moment (a tap asked for it; rule 13), or hide it again.
    pub fn set_key_row_peek(&mut self, on: bool) {
        self.ui.set_key_row_peek(on);
    }

    /// Do what a finished edge gesture asks (docs `neoui-shell/navigation.md`, Navigation v2). Back runs the shell's Back, so an app
    /// whose page goes back inside it hears of it through [`Renderer::take_nav`]. Home from home opens the Apps menu.
    /// The last, previous and next apps come from the running apps (most recent first, [`Renderer::set_running`]).
    pub fn gesture(&mut self, g: neoui_proto::gesture::Gesture) {
        use neoui_proto::gesture::Gesture;
        let screen = self.screen();
        let switch_to = self.app_for(g);
        // Home over the shade only closes it, as for an app's transient UI (Back goes through nav-back's own steps)
        if g == Gesture::Home && self.shade_open() {
            self.close_shade();
            return;
        }
        // the home editor: going home or to the apps is its Done (D10)
        if screen == "home" && self.home_editing() && g != Gesture::Back {
            self.ui
                .global::<HomeModel>()
                .invoke_op("done".into(), 0, 0, 0, 0, "".into());
            return;
        }
        let lanes = self.ui.global::<SystemSettings>().get_home_style() == 1;
        match g {
            // Lanes (G5): Open apps is home's third lane
            Gesture::OpenApps if lanes => {
                self.show("home", "");
                self.ui.set_home_page(2);
            }
            // the UI server closes the app (G4); home comes up
            Gesture::Close => self.show("home", ""),
            Gesture::Back => self.ui.invoke_nav_back(),
            Gesture::OpenApps if screen != "switcher" => self.ui.invoke_open("switcher".into()),
            Gesture::Home if screen != "home" => self.show("home", ""),
            Gesture::OpenApps => {}
            Gesture::Home | Gesture::AppsMenu => self.show("menu", ""),
            Gesture::LastApp | Gesture::PrevApp | Gesture::NextApp => {
                if let Some(key) = switch_to {
                    self.ui.invoke_open(key.as_str().into());
                }
            }
        }
    }

    /// What the user did to the foreground app's page since the last call (the strip, the sheet, the dialog, Back).
    pub fn take_nav(&mut self) -> Vec<Nav> {
        core::mem::take(&mut *self.nav.borrow_mut())
    }

    /// The running apps' keys, most recent first, for the switcher (screen `switcher`).
    pub fn set_running(&mut self, keys: &[&str]) {
        let model: Vec<slint::SharedString> = keys.iter().map(|k| (*k).into()).collect();
        self.ui
            .set_running(slint::ModelRc::from(Rc::new(slint::VecModel::from(model))));
        self.show_thumbs();
    }

    /// Apps the switcher's × asked to close since the last call.
    pub fn take_closed(&mut self) -> Vec<alloc::string::String> {
        core::mem::take(&mut *self.closed.borrow_mut())
    }

    /// Is the shade or a dialog open over the app area? The UI server neither composes the app's surface over it nor
    /// gives it the touches meanwhile.
    pub fn overlay_open(&self) -> bool {
        // (TP4) the banner's reply field and its keyboard cover the app like the shade
        self.ui.get_shade_open()
            || (self.ui.get_app_front() && self.ui.get_query_open())
            || self.replying()
            || self.lock_shown() // (TP8)
            || self.ui.global::<Lock>().get_dialog() // (TP9)
    }

    /// Show or hide the Power menu (the UI server opens it when Power is held).
    pub fn set_power_menu(&mut self, open: bool) {
        self.ui.set_power_open(open);
        if open {
            self.ui.set_shade_open(false); // from the shade's ⏻: one change, nothing under them in between
        } else {
            self.ui.set_power_backdrop(slint::Image::default()); // its memory goes with the sheet
        }
    }

    /// (POWER) What the v2 sheet lies over: the screen (`row(y, out)` fills screen row `y`), small and blurred.
    pub fn set_power_backdrop(&mut self, w: usize, h: usize, row: impl FnMut(usize, &mut [u32])) {
        // 2 dp blocks, blurred over about 7 dp (the board's 14 px blur)
        let step = w.min(h) * 2 / 360;
        let (mut rgb, bw, bh) = neoui_proto::power_menu::backdrop(w, h, step, row);
        for _ in 0..2 {
            neoui_proto::power_menu::blur(&mut rgb, bw, bh, 2);
        }
        let buf = slint::SharedPixelBuffer::<slint::Rgb8Pixel>::clone_from_slice(
            &rgb, bw as u32, bh as u32,
        );
        self.ui.set_power_backdrop(slint::Image::from_rgb8(buf));
    }

    /// The sound profiles the Power menu offers (id, name) and the active one.
    pub fn set_power_profiles(&mut self, profiles: &[(u8, &str)], active: u8) {
        let model: Vec<PowerProfile> = profiles
            .iter()
            .map(|(id, name)| PowerProfile {
                id: i32::from(*id),
                name: (*name).into(),
            })
            .collect();
        self.ui
            .set_power_profiles(slint::ModelRc::new(slint::VecModel::from(model)));
        self.ui.set_power_profile(i32::from(active));
    }

    /// The shade's ⏻ was tapped since the last call (tp-shade): open the Power menu as for a held Power key.
    pub fn take_power_asked(&mut self) -> bool {
        self.power_asked.replace(false)
    }

    /// What the Power menu chose since the last call: 2 = power off, 0 = restart, -1 = dismissed, 100 + id = that
    /// sound profile.
    pub fn take_power(&mut self) -> Vec<i32> {
        core::mem::take(&mut *self.power.borrow_mut())
    }

    /// The registry keys of the settings the shell shows, for the UI server to fill at boot with
    /// [`Renderer::apply_setting`].
    pub fn shown_settings() -> impl Iterator<Item = &'static str> {
        settings::BINDINGS
            .iter()
            .map(|b| b.key)
            .chain([home::KEY, tiles::KEY, LANGUAGE])
    }

    /// (O2) The UI language: Slint's `@tr` strings switch at once (the next frame draws the whole screen), and
    /// [`Renderer::lang`] gives it to the strings built in Rust.
    pub fn set_lang(&mut self, lang: Lang) {
        // build.rs bundles po/hy and po/ru (tests/lang.rs checks), so this can't fail
        let _ = slint::select_bundled_translation(lang.code());
        neoui_proto::i18n::set_current(lang);
        if lang != self.lang {
            self.lang = lang;
            home::relabel(&self.ui);
            tiles::project(&self.ui, &self.tiles.borrow());
            self.repaint_all = true;
        }
    }

    /// The UI language (`ui.language`), for the strings built in Rust (`neoui_proto::i18n::tr`).
    pub fn lang(&self) -> Lang {
        self.lang
    }

    /// Shows a setting's value (from the UI server's store). False when the shell doesn't show `key` or `value` has
    /// another type than the key's.
    pub fn apply_setting(&mut self, key: &str, value: &Value) -> bool {
        if key == LANGUAGE {
            let Value::Str(code) = value else {
                return false;
            };
            self.set_lang(Lang::from_code(code));
            return true;
        }
        if key == home::KEY {
            let Value::Bytes(b) = value else { return false };
            home::stored(&self.ui, &mut self.home.borrow_mut(), b);
            return true;
        }
        if key == tiles::KEY {
            let Value::Bytes(b) = value else { return false };
            tiles::stored(&self.ui, &mut self.tiles.borrow_mut(), b);
            return true;
        }
        let global = self.ui.global::<SystemSettings>();
        settings::binding(key).is_some_and(|b| (b.write)(&global, value))
    }

    /// The UI's current value of a shown setting.
    pub fn setting(&self, key: &str) -> Option<Value> {
        if key == LANGUAGE {
            return Some(Value::Str(self.lang.code().into()));
        }
        if key == home::KEY {
            return Some(Value::Bytes(self.home.borrow().saved_bytes()));
        }
        if key == tiles::KEY {
            return Some(Value::Bytes(self.tiles.borrow().saved_bytes()));
        }
        let global = self.ui.global::<SystemSettings>();
        settings::binding(key).map(|b| (b.read)(&global))
    }

    /// The settings edited in the UI since the last call, each once, with their current values. Applying a value
    /// with [`Renderer::apply_setting`] reports it here too; storing it again changes nothing.
    pub fn take_setting_edits(&mut self) -> Vec<(&'static str, Value)> {
        let mut keys = core::mem::take(&mut *self.edited.borrow_mut());
        keys.sort_unstable();
        keys.dedup();
        let global = self.ui.global::<SystemSettings>();
        let mut edits: Vec<(&'static str, Value)> = keys
            .iter()
            .filter_map(|k| settings::binding(k))
            .map(|b| (b.key, (b.read)(&global)))
            .collect();
        // the home editor's Done (D10)
        if let Some(bytes) = self.home.borrow_mut().take_save() {
            edits.push((home::KEY, Value::Bytes(bytes)));
        }
        // the tile editor's Done (TP7)
        if let Some(bytes) = self.tiles.borrow_mut().take_save() {
            edits.push((tiles::KEY, Value::Bytes(bytes)));
        }
        edits
    }

    /// The clock face the shell shows (the home clock widget): the time, the date and the next alarm.
    pub fn set_now(&mut self, face: &Face) {
        let now = self.ui.global::<Now>();
        // both are at most 59 / 23
        now.set_hours(face.hours as i32);
        now.set_minutes(face.minutes as i32);
        now.set_h24(face.h24);
        now.set_am_pm(face.am_pm.into());
        now.set_date(face.date.as_str().into());
        now.set_next_alarm(face.next_alarm.as_str().into());
    }

    /// The home agenda card's next event (`dtsrv.next`, DT7): when ("Today 13:00"), its title and its calendar's
    /// colour (0xRRGGBB). An empty title shows "No events".
    pub fn set_next_event(&mut self, when: &str, title: &str, rgb: u32) {
        let now = self.ui.global::<Now>();
        now.set_next_event_time(when.into());
        now.set_next_event_title(title.into());
        now.set_next_event_colour(slint::Color::from_argb_encoded(0xFF00_0000 | rgb));
    }

    /// The shade's date, in its format (`time.date_format`).
    pub fn set_date_text(&mut self, date: &str) {
        self.ui.global::<Now>().set_date_text(date.into());
    }

    /// The status bar's time text, e.g. "09:41".
    pub fn set_clock(&mut self, text: &str) {
        self.ui.set_clock(text.into());
    }

    /// The current link: Settings' "Current network" and its details, the status bar's Wi-Fi icon.
    pub fn set_wifi_link(&mut self, v: &neoui_proto::wifi::LinkView) {
        let details: alloc::vec::Vec<WifiDetail> = v
            .details
            .iter()
            .map(|(l, d)| WifiDetail {
                label: l.as_str().into(),
                value: d.as_str().into(),
            })
            .collect();
        self.ui.set_wifi_link(WifiLink {
            shown: v.shown,
            connected: v.connected,
            name: v.name.as_str().into(),
            subtitle: v.subtitle.as_str().into(),
            bars: i32::from(v.bars),
            band: v.band.as_str().into(),
            details: slint::ModelRc::new(slint::VecModel::from(details)),
            sign_in: v.sign_in,
        });
        tiles::wifi_sub(&self.ui, if v.connected { &v.name } else { "" });
    }

    /// Shares the latest observation with the status bar (the Settings app reads the rest itself).
    pub fn set_battery(&mut self, sample: &neoui_proto::battery::Snapshot) {
        self.ui
            .set_battery_percent(sample.percent().map_or(-1, |p| p as i32));
        self.ui.set_battery_charging(sample.charging());
        self.ui.set_battery_connected(sample.usb_connected());
        self.ui.set_battery_full(sample.full_on_usb());
    }

    /// The status bar's network (telephony C5): `bars` 0..=4, or -1 without a modem; the operator's name; the
    /// technology ("LTE", "3G", "2G" or "").
    pub fn set_network(&mut self, bars: i32, operator: &str, rat: &str) {
        self.ui.set_bars(bars);
        self.ui.set_operator(operator.into());
        self.ui.set_rat(rat.into());
        tiles::mobile_sub(&self.ui, bars, operator, rat);
    }

    /// What the status bar says about the network instead of the operator's name (tp-statusbar): "" while
    /// registered, else "No SIM", "No service", "Recovering…"; `roaming` adds the R.
    pub fn set_network_state(&mut self, note: &str, roaming: bool) {
        self.ui.set_network_note(note.into());
        self.ui.set_roaming(roaming);
    }

    pub fn set_phone_feedback(&mut self, pending: bool, feedback: &str) {
        self.ui.set_phone_pending(pending);
        self.ui.set_phone_feedback(feedback.into());
    }

    pub fn set_sim(&mut self, pin: bool, blocked: bool, attempts: Option<u8>) {
        self.ui.set_sim_pin_required(pin);
        self.ui.set_sim_blocked(blocked);
        self.ui.set_pin_attempts(attempts.map_or(-1, i32::from));
    }

    /// The modem failed; `missed` new missed calls: Phone's badge while it posts no count of its own.
    pub fn set_phone_availability(&mut self, failed: bool, missed: u32) {
        self.ui.set_modem_failed(failed);
        self.ui.set_missed_calls(missed.min(i32::MAX as u32) as i32);
        self.update_badges();
    }

    /// Unread messages (C9): Messages' badge while it posts no count of its own.
    pub fn set_unread_messages(&mut self, count: u32) {
        self.ui
            .set_unread_messages(count.min(i32::MAX as u32) as i32);
        self.update_badges();
    }

    /// What the SIM prompt and the modem banner asked since the last call: "pin" + PIN, "sim-dismiss", "dial" +
    /// number (the prompt's emergency call), "retry".
    pub fn take_phone(&mut self) -> Vec<(String, String)> {
        core::mem::take(&mut *self.phone.borrow_mut())
    }

    pub fn render(&mut self, buf: &mut [u32], stride_px: usize) -> Damage {
        self.render_with(buf, stride_px, || {})
    }

    /// (u-shell) The buffer holds a picture of the screen Slint shows now, kept from an earlier render (a peek's
    /// first frame onto home: Slint's whole home took 13–24 ms on the Pixel). The next render draws nothing; the ones
    /// after draw the window again a band a frame, so the picture's stale parts are put right within a few frames.
    /// Another screen before that ends it with a whole redraw.
    pub fn render_cached(&mut self) {
        self.bands = Some((-1, self.screen(), false));
    }

    /// (u-shell) The bands of [`Self::render_cached`] not drawn yet go in the next render (the peek ended).
    pub fn finish_bands(&mut self) {
        if let Some(b) = self.bands.as_mut() {
            b.2 = true;
        }
    }

    /// (u-shell) One frame of [`Self::render_cached`]: `None` once over (or the screen changed: a whole redraw).
    fn render_band(&mut self, buf: &mut [u32], stride_px: usize) -> Option<Damage> {
        let (y, screen, rest) = self.bands.take()?;
        if self.repaint_all || self.screen() != screen {
            self.repaint_all = true; // what Slint thinks it drew is the picture's: all of it again
            return None;
        }
        let mut damage = Damage::new();
        if y < 0 {
            self.bands = Some((0, screen, rest));
            return Some(damage);
        }
        let size = self.window.size();
        let end = if rest {
            size.height as i32
        } else {
            (y + REPAIR_ROWS).min(size.height as i32)
        };
        // SAFETY: Xrgb8888 is repr(transparent) over u32, same size/alignment.
        let px = unsafe {
            core::slice::from_raw_parts_mut(buf.as_mut_ptr().cast::<Xrgb8888>(), buf.len())
        };
        self.window.request_redraw();
        self.window.draw_if_needed(|r| {
            r.set_repaint_buffer_type(RepaintBufferType::NewBuffer);
            r.set_repaint_buffer_type(RepaintBufferType::ReusedBuffer);
            r.render_by_line(ScrollLines {
                px,
                stride: stride_px,
                list: Rect::new(0, 0, size.width, size.height),
                draw: y..end,
                band: true,
            });
        });
        damage.add(Rect::new(0, y, size.width, (end - y) as u32));
        if end < size.height as i32 {
            self.bands = Some((end, screen, rest));
        }
        Some(damage)
    }

    /// [`Self::render`], calling `planned` once the frame's scroll plan is made (a list's pixels shifted in `buf`)
    /// and before Slint draws: (GX8) the UI server times the two apart.
    pub fn render_with(
        &mut self,
        buf: &mut [u32],
        stride_px: usize,
        planned: impl FnOnce(),
    ) -> Damage {
        slint::platform::update_timers_and_animations();
        self.finish_cancel();
        self.type_into_shell();
        if let Some(damage) = self.render_band(buf, stride_px) {
            planned();
            return damage;
        }
        // a group's ▾ (the callback can't reach the renderer): lay the cards out again
        if self.relayout.replace(false) {
            self.lay_out_notes();
        }
        // smooth-ui S2d: one list scrolled (`ui/components/scroll.slint`, its change handler ran above): move what it
        // showed, and Slint draws only the rows that came into view. Once the scrolling stops, the list is drawn again
        // (GX8: a band of it a frame, see `REPAIR_ROWS`) to put right whatever the skipped rows missed.
        let sc = self.ui.global::<Scroll>();
        let (dy, lists) = (sc.get_dy(), sc.get_lists());
        sc.set_dy(0);
        sc.set_lists(0);
        let size = self.window.size();
        let list = Rect::new(
            sc.get_x() as i32,
            sc.get_y() as i32,
            sc.get_width() as u32,
            sc.get_height() as u32,
        );
        let screen = Rect::new(0, 0, size.width, size.height);
        let plan = self
            .scrolling
            .plan(buf, stride_px, screen, (dy, lists), list);
        match &plan {
            ScrollPlan::Shift { list, .. } => {
                // a repair not finished (or not begun) is done again once this scrolling stops
                let pending = self.repair.take().map(|(l, _)| l);
                let all = [self.scrolled, pending].into_iter().flatten();
                self.scrolled = Some(all.fold(*list, |a, b| a.union(&b)));
            }
            ScrollPlan::Full => {
                self.repair = self.scrolled.take().map(|l| (l, l.y));
                // (round 6) a frame with no move in the middle of a drag (the finger's events and the frames don't
                // line up) would start it: it begins only on the second still frame
                self.repair_hold = true;
            }
            ScrollPlan::Normal => {}
        }
        let band = match plan {
            ScrollPlan::Shift { .. } => None,
            _ if core::mem::take(&mut self.repair_hold) => None,
            _ => self.repair.take().map(|(l, y)| {
                let (draw, next) = repair_band(l, y);
                self.repair = next.map(|y| (l, y));
                (l, draw)
            }),
        };
        // taken first: it must not stay set for the next frame
        let full = core::mem::take(&mut self.repaint_all);
        if full {
            self.window.request_redraw();
        } else if matches!(plan, ScrollPlan::Shift { .. }) {
            self.shifts += 1;
        }
        self.shift = match &plan {
            ScrollPlan::Shift { list, .. } => Some((*list, dy)),
            _ => None,
        };
        planned();
        // SAFETY: Xrgb8888 is repr(transparent) over u32, same size/alignment.
        let px = unsafe {
            core::slice::from_raw_parts_mut(buf.as_mut_ptr().cast::<Xrgb8888>(), buf.len())
        };
        let mut damage = Damage::new();
        self.window.draw_if_needed(|r| {
            if full {
                // a change of buffer type drops Slint's cache, so this render draws the whole window
                r.set_repaint_buffer_type(RepaintBufferType::NewBuffer);
                r.set_repaint_buffer_type(RepaintBufferType::ReusedBuffer);
            }
            let region = match plan {
                ScrollPlan::Shift { list, draw } => r.render_by_line(ScrollLines {
                    px: &mut *px,
                    stride: stride_px,
                    list,
                    draw,
                    band: false,
                }),
                _ => r.render(&mut *px, stride_px),
            };
            for (o, s) in region.iter() {
                damage.add(Rect::new(o.x, o.y, s.width, s.height));
            }
        });
        // the repair's band, after what Slint had to draw anyway (so a change during the repair is drawn too): the
        // whole window for Slint again, of which only these rows are written
        if let Some((list, draw)) = band {
            self.window.request_redraw();
            self.window.draw_if_needed(|r| {
                r.set_repaint_buffer_type(RepaintBufferType::NewBuffer);
                r.set_repaint_buffer_type(RepaintBufferType::ReusedBuffer);
                r.render_by_line(ScrollLines {
                    px,
                    stride: stride_px,
                    list,
                    draw: draw.clone(),
                    band: true,
                });
            });
            damage.add(Rect::new(list.x, draw.start, list.w, draw.len() as u32));
        }
        damage
    }

    /// Feeds one input event to the UI. Touch positions are physical pixels
    /// (scale factor 1, so equal to Slint logical pixels).
    pub fn dispatch(&mut self, ev: InputEvent) {
        // shortcut: single pointer, all touch ids drive it; real multi-touch when Slint grows it.
        let event = match ev {
            InputEvent::Touch { x, y, phase, .. } => {
                if self.cancelled_at.is_some() {
                    self.held.push(ev); // after the second exit ([`Renderer::cancel_touch`])
                    return;
                }
                let position = LogicalPosition::new(x as f32, y as f32);
                let button = PointerEventButton::Left;
                match phase {
                    TouchPhase::Down => {
                        self.ui.invoke_touch_down();
                        WindowEvent::PointerPressed { position, button }
                    }
                    TouchPhase::Move => WindowEvent::PointerMoved { position },
                    TouchPhase::Up => {
                        self.window
                            .dispatch_event(WindowEvent::PointerReleased { position, button });
                        // A lifted finger does not hover.
                        WindowEvent::PointerExited
                    }
                }
            }
            InputEvent::Key { code, down } => {
                let Some(text) = keyboard::key_text(code) else {
                    return;
                };
                if down {
                    WindowEvent::KeyPressed { text }
                } else {
                    WindowEvent::KeyReleased { text }
                }
            }
        };
        if let InputEvent::Touch {
            y,
            phase: TouchPhase::Down,
            ..
        } = ev
        {
            self.touch_outside_keyboard(y);
        }
        self.window.dispatch_event(event);
        self.type_into_shell();
    }

    /// Cancels the touch in progress: whatever it pressed lets go without a click (the UI server took the gesture
    /// over, e.g. its own home page slide).
    pub fn cancel_touch(&mut self) {
        self.window.dispatch_event(WindowEvent::PointerExited);
        self.stop_home_hold();
        // A press a Flickable or SwipeGestureHandler still holds back (Slint forwards it to their children 100 ms
        // later) survives the exit: Slint drops other events while it waits. It reached the widget later and grabbed
        // the pointer, so the next touches went there, even on another screen (W1: the Apps menu's taps went to
        // home's widgets). A second exit once it has arrived lets go of it; touches until then wait for it.
        self.cancelled_at = Some((self.now_ms)());
        // the touch being taken over may be one of those: only the finished ones stay
        let done = self.held.iter().rposition(|e| {
            matches!(
                e,
                InputEvent::Touch {
                    phase: TouchPhase::Up,
                    ..
                }
            )
        });
        self.held.truncate(done.map_or(0, |i| i + 1));
    }

    /// The second exit of [`Renderer::cancel_touch`], once Slint has forwarded any press it held back, then the
    /// touches held meanwhile.
    fn finish_cancel(&mut self) {
        // Slint's forward delay (`i_slint_core::items::flickable::FORWARD_DELAY`) and 1 ms
        const FORWARD_DELAY_MS: u64 = 101;
        if self
            .cancelled_at
            .is_some_and(|t| (self.now_ms)() >= t + FORWARD_DELAY_MS)
        {
            self.cancelled_at = None;
            self.window.dispatch_event(WindowEvent::PointerExited);
            for ev in core::mem::take(&mut self.held) {
                self.dispatch(ev);
            }
        }
    }

    /// The touch in progress won't be a long press on home (Edit home · Wallpaper): the UI server takes it, or will
    /// (the pull down to the shade).
    pub fn stop_home_hold(&mut self) {
        self.ui.invoke_stop_home_hold();
    }

    /// Frames that scrolled a list by shifting its pixels since the last call (smooth-ui S2d).
    pub fn take_shifts(&mut self) -> u32 {
        core::mem::take(&mut self.shifts)
    }

    /// (GX8) Whether the last [`Renderer::render`] shifted a list in the buffer: the list's rectangle (on screen) and
    /// by how much (> 0: its content moved down), as [`neoui_proto::shift_rows`] did it.
    pub fn take_shift(&mut self) -> Option<(Rect, i32)> {
        self.shift.take()
    }

    /// True while an animation runs, so the caller should keep rendering.
    pub fn has_active_animations(&self) -> bool {
        self.window.has_active_animations() || self.cancelled_at.is_some()
            || self.repair.is_some()
            || self.bands.is_some()
            // (GX8 round 7) a scrolling that just stopped (a flick's end): the still frame that starts its repair
            || self.scrolling.shifted()
    }

    /// The next render draws the whole window (a reference for tests).
    pub fn repaint_all(&mut self) {
        self.repaint_all = true;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pixel_blend() {
        assert_eq!(Xrgb8888::from_rgb(0x12, 0x34, 0x56).0, 0xFF12_3456);
        let mut p = Xrgb8888(0xFF00_00FF);
        // 50% premultiplied red over blue.
        p.blend(PremultipliedRgbaColor {
            red: 128,
            green: 0,
            blue: 0,
            alpha: 128,
        });
        assert_eq!(p.0, 0xFF80_007F);
        let mut q = Xrgb8888(0xFF00_00FF);
        q.blend(PremultipliedRgbaColor {
            red: 1,
            green: 2,
            blue: 3,
            alpha: 255,
        });
        assert_eq!(q.0, 0xFF01_0203);
    }
}

#[cfg(test)]
mod bubble_tests {
    use super::back_bubble_pixel;

    #[test]
    fn the_bubble_is_a_circle_with_a_chevron() {
        let d = 108; // 36 dp on the Pixel
        assert_eq!(
            back_bubble_pixel(0, 0, d, false, true),
            None,
            "a corner is outside"
        );
        assert_eq!(
            back_bubble_pixel(d / 2, 2, d, false, true),
            Some(0xFF2A_2E35)
        );
        assert_eq!(
            back_bubble_pixel(d / 2, 2, d, true, true),
            Some(0xFF3D_8BFD),
            "accent past the commit point"
        );
        // the tip of a left-pointing chevron is left of the centre, a right-pointing one's right of it
        let white = |x, left| back_bubble_pixel(x, d / 2, d, false, left) == Some(0xFFFF_FFFF);
        assert!(white(d / 2 - d / 8, true) && !white(d / 2 + d / 8, true));
        assert!(white(d / 2 + d / 8, false) && !white(d / 2 - d / 8, false));
    }
}
