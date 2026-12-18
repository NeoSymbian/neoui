// SPDX-License-Identifier: Apache-2.0
//! The app ↔ UI server protocol (NeoSymbian R6). An app process connects to the Symbian IPC server [`SERVER`],
//! asks for its [`GEOMETRY`] and its drawing [`SURFACE`] (a shared chunk, `width * height` XRGB8888 pixels, stride =
//! width), draws, reports [`DAMAGE`], and keeps one [`NEXT_EVENT`] request outstanding for input and quit.
//!
//! Since 1.1 an app also reads, writes and watches settings ([`SETTING_GET`], [`SETTING_SET`], [`SETTING_WATCH`],
//! [`AppEvent::Settings`]; the model is [`crate::settings`]). From 1.2 to 1.18 the server woke the Clock app for
//! a due alarm (`AppEvent::Alarm`, retired in 1.19: DTSRV opens Clock on its ring page). Since 1.3 the system
//! keyboard has modes ([`KEYBOARD_TEXT`], [`KEYBOARD_TERMINAL`]) and a height that changes with its language and settings ([`AppEvent::Keyboard`]). Since 1.4 an app sets its title
//! ([`TITLE`]) and the toolbar's middle button ([`TOOLBAR`], [`AppEvent::Action`]), and the server opens one of its
//! pages ([`AppEvent::Page`]): the Phone app is one process behind the Phone and Contacts icons. Since 1.5 the
//! keyboard has number and phone pads ([`KEYBOARD_NUMBER`], [`KEYBOARD_PHONE`]), and the user can put it away with
//! the toolbar's keyboard button: the app then gets [`AppEvent::Keyboard`] with `h = 0` (its whole body back) while
//! its mode stays; any [`KEYBOARD`] request with a mode above 0 brings it back. Since 1.6 an app supplies launcher
//! entries ([`ENTRY`], [`AppEvent::Entry`]) and switches between its surface and the shell's screen ([`FRONT`]).
//! Since 1.7 an app describes its page ([`PAGE`], [`crate::page`]) and the shell draws the strip, the Options sheet
//! and dialogs ([`QUERY`]): [`AppEvent::Primary`], [`AppEvent::Cancel`], [`AppEvent::Option`] and
//! [`AppEvent::Answer`] come back. Since 1.8 (Navigation v2, Shell v2) the app draws its own header and footer with
//! the kit (`neoui-kit`), so the page is only its name, Back and full screen; the shell adds toasts ([`NOTE`],
//! [`AppEvent::NoteAction`]), entries in the shade ([`NOTIFY`]), badge counts ([`BADGE`]), a clipboard ([`CLIP_SET`],
//! [`CLIP_GET`]) and tells an app when its area changes height ([`AppEvent::Area`]). 1.7's `TITLE` (11), `TOOLBAR`
//! (12) and the strip's events are gone (`KErrNotSupported`); their numbers stay reserved. [`NAV`] and
//! [`AppEvent::Options`] stay for the legacy bridge (LEGACY.EXE, C++, no kit): the shell draws a header for it. Since
//! 1.9 apps open each other ([`OPEN`], [`ARG`], [`AppEvent::Open`]: Contacts' Call opens Phone on its call page with
//! the number), hand the user back when a task ends ([`DONE`]), and a notification carries actions
//! ([`AppEvent::Notified`]). Since 1.10 an app can ask for a short vibration ([`HAPTIC`]: the old apps' key pads) and is
//! told when the fingers it had were taken away ([`AppEvent::InputReset`]: the screen went off, the app lost the
//! front), and the legacy bridge loses the shell's header once it declares a [`PAGE`]. Since 1.11 a shade entry can
//! carry a progress bar ([`crate::page::Notification::progress`]). Since 1.12 apps pass open files to each other
//! (Files' Open with and its file picker, docs files-app.md FA8): [`OPEN_FILE`] opens an app with a file, which it takes
//! with [`ARG_FILE`]; a picker answers with [`DONE_FILE`] and its opener takes the file with [`RESULT_FILE`]. Files go
//! by handle (`e32::fs::SharedFile`), so a private file or a long path is no problem. The clipboard has a kind
//! ([`CLIP_SET`]'s second argument, [`CLIP_KIND`]): copied files are their paths, one per line, so plain-text readers
//! still paste something. Which apps open which file types is [`crate::open`].
//! Since 1.13 Settings is an app (`NEOSET.EXE`, docs neoui-shell/settings.md SE0): it reads what only the shell
//! knows ([`SETTINGS_INFO`]: battery history, the Wi-Fi link's IP and captive portal, the clock's sync) and asks the
//! shell to act ([`SETTINGS_ACTION`]); its writes to shell-owned settings are allowed by its secure ID.
//! Since 1.14 (SE1d) it also lists the old apps the legacy bridge registered ([`INFO_APPS`]) and opens one
//! ([`ACTION_OPEN_ENTRY`]). Since 1.15 (SE2a) it changes the sound profiles through the shell's reducer
//! ([`ACTION_PROFILE`]). Since 1.16 (SE3a) it reads Battery usage ([`INFO_BATTERY_USAGE`]). Since 1.17 (SE4a) it lists
//! the running apps ([`INFO_RUNNING`]), stops one ([`ACTION_STOP`]), has an app clear its own data ([`ACTION_CLEAR`],
//! [`AppEvent::ClearData`]) and resets the network settings or the settings ([`ACTION_RESET`]).
//! Since 1.18 (top-panel TP2a) a card carries flags, a style, a group, its time and action kinds
//! ([`crate::page::Notification`]), an app clears all of its cards ([`NOTIFY_CLEAR`]) and hears when the user swipes
//! or clears one ([`AppEvent::NotifyGone`]); NOTIFY, NOTIFY_CLEAR and BADGE come only from the app's own EXE.
//! Since 1.19 (datetime DT1) an app can be a service (`crate::apps::App::service`: DTSRV, no screen): the shell starts
//! it at boot and keeps it alive, its cards' taps and actions all arrive in place, and its [`OPEN`] carries flags
//! ([`OPEN_WAKE`]: the screen comes on for a ringing alarm).
//! Since 1.20 (Settings contracts) `SETTINGS_INFO` kinds from 7 up are paged and revisioned
//! ([`crate::settings_app::wire`]: [`INFO_APP_DETAIL`], [`INFO_BATTERY_CYCLE`], [`INFO_JOBS`], [`INFO_FEATURES`]),
//! Settings learns of a change with [`AppEvent::SettingsInfo`], asks an app to measure itself
//! ([`ACTION_MEASURE_APP`]) or to clear exactly what it confirmed ([`ACTION_CLEAR`]'s confirmed form), and the app
//! does it as a registered owner ([`OWNER_REPORT`], [`AppEvent::OwnerWork`], [`AppEvent::ClearTicket`];
//! [`crate::settings_app::jobs`]). Settings reads an old app's small icon with [`ENTRY_THUMB`]. These events go only
//! to 1.20 clients ([`AppEvent::needs_minor`]).
//! Since 1.21 (top-panel TP4) an app declares its notification channels ([`CHANNEL`],
//! [`crate::notification_policy::Channel`]) and a card names one; the shell applies the user's policy (`n.<app>`,
//! `notify.*`: [`crate::notification_policy::effective`]) to the badge, the shade, a banner and its sound, refuses a
//! card of an app or channel turned off (`KErrPermissionDenied`), and Settings reads the channels and the policy
//! ([`INFO_CHANNELS`], paged).
//! Since 1.22 (the contract for top-panel TP3–TP9 and home Part 4; the shell's producers and consumers land in the
//! W1–W3 streams, until then it checks the caller and the record and answers `KErrNotSupported`): a player owns the
//! media session ([`MEDIA`], [`crate::media`], [`AppEvent::Media`]), an app shows live activities ([`ACTIVITY`],
//! [`crate::activity`], [`AppEvent::ActivityTap`]), offers control-centre tiles ([`TILE`], [`crate::tiles`],
//! [`AppEvent::Tile`], INFO 12 [`INFO_TILES`], [`ACTION_EDIT_TILES`]), fills its home widgets ([`WIDGET`],
//! [`crate::widget`]; home's layout v2) and reads an inline reply ([`REPLY_TEXT`], [`AppEvent::NotifyReply`]). A
//! card can be sticky (`page::NOTIFY_STICKY`) and a Call card reports the shell's Answer and Reject
//! (`page::CALL_ANSWER`, `page::CALL_REJECT`). Settings installs a wallpaper ([`ACTION_INSTALL_WALLPAPER`]) and
//! opens the lock PIN dialog ([`ACTION_LOCK_DIALOG`]). The four new events go only to 1.22 clients.
//! Since 1.23 (top-panel TP10) the shell keeps a 24-hour history of the cards the user dismissed
//! ([`crate::history`], across restarts) and shows it in the shade's History sheet; Settings opens it
//! ([`ACTION_OPEN_HISTORY`]). [`SHELL_HISTORY`] says so; no new opcodes.
//! Since 1.24 (D13, C10) Settings reads mobile data from the shell ([`INFO_MOBILE_DATA`]: NEONET's bearer, the
//! cellular addresses and the monthly usage); no new opcodes.
//! Since 1.25 (store ST13) NEOINST holds an app while it swaps the app's files ([`ACTION_UPDATE_HOLD`],
//! [`ACTION_UPDATE_RELEASE`]); no new opcodes.
//! Since 1.26 (display DP4) an app may draw into 2–3 buffers of its own ([`SURFACE_BUFFERS`]) and hand each over with
//! [`PRESENT`], which doesn't wait: the shell scans the buffer out (a display plane, no copy) or copies it, and gives
//! it back with [`AppEvent::Released`] (only to 1.26 clients). Old clients keep [`SURFACE`] + [`DAMAGE`].
//! [`VIDEO_PLANE`] (display DP5, same version: an older shell answers `KErrNotSupported`) puts a video frame on a
//! display plane of its own over the app: NV12 the display converts and scales, or XRGB.

use crate::{InputEvent, TouchPhase};

/// The server's name (no leading `!`: that needs ProtServ).
pub const SERVER: &str = "NeoUi";
/// Protocol version (major, minor); a connect with another major is refused.
pub const VERSION: (u8, u8) = (1, 27);

/// `[Des8 out: GEOMETRY_LEN bytes = width, height, dp × 256 (u32 LE)]` → 0. `dp` is the shell's design unit in
/// pixels (`min(screen w, h) / 360`), so apps size things like the shell does.
pub const GEOMETRY: i32 = 1;
pub const GEOMETRY_LEN: usize = 12;
/// `[]` → completes with a handle (in the app's thread) to the surface chunk.
pub const SURFACE: i32 = 2;
/// `[x, y, w, h]` (surface pixels) → 0 once the server has shown them.
pub const DAMAGE: i32 = 3;
/// `[Des8 out: EVENT_LEN bytes]` → asynchronous: completes when there is an [`AppEvent`] for the app.
pub const NEXT_EVENT: i32 = 4;
/// `[mode: KEYBOARD_HIDDEN | KEYBOARD_TEXT | KEYBOARD_TERMINAL | KEYBOARD_NUMBER | KEYBOARD_PHONE]` → the height in pixels of the system keyboard now
/// covering the bottom of the surface (0 when hidden). Its keys arrive as [`InputEvent::Key`] like hardware keys
/// (NeoSymbian R6c). The height can change later (language, settings): [`AppEvent::Keyboard`] tells the app.
pub const KEYBOARD: i32 = 5;
pub const KEYBOARD_HIDDEN: i32 = 0;
/// Letters, the symbols layer and the languages on (1.2's `show = 1`).
pub const KEYBOARD_TEXT: i32 = 1;
/// [`KEYBOARD_TEXT`] with a row of Escape (27), Tab (9) and the arrows (Symbian's `EKeyLeftArrow` 0xF807,
/// `EKeyRightArrow` 0xF808, `EKeyUpArrow` 0xF809, `EKeyDownArrow` 0xF80A) on top.
pub const KEYBOARD_TERMINAL: i32 = 2;
/// A PIN or amount pad: 0-9, Backspace (8) and Done (Enter, 13).
pub const KEYBOARD_NUMBER: i32 = 3;
/// A phone pad: 0-9, `*`, `#`, `+`, `p` and `w` (pause and wait), Backspace (8) and Done (Enter, 13).
pub const KEYBOARD_PHONE: i32 = 4;
/// How many keyboard modes there are (hidden included): the length of the server's height table.
pub const KEYBOARD_MODES: usize = 5;
/// `[claims: NAV_BACK | NAV_OPTIONS]` → 0, for the legacy bridge (an app that draws no kit header): Back and the
/// Options key come to the app ([`AppEvent::Back`], [`AppEvent::Options`]); the shell draws ← and ⋮ in a header over
/// it. Claims end with the app.
pub const NAV: i32 = 6;
pub const NAV_BACK: i32 = 1;
pub const NAV_OPTIONS: i32 = 2;
/// `[action: POWER_RESTART | POWER_FASTBOOT | POWER_OFF]` → 0: the server saves the clock, finalises the drives
/// and asks the kernel (NeoSymbian H3a), as the Power menu does. Nothing comes back when that works.
pub const POWER: i32 = 7;
pub const POWER_RESTART: i32 = 0;
pub const POWER_FASTBOOT: i32 = 1;
pub const POWER_OFF: i32 = 2;
/// `[Des8 key, Des8 out value]` → the value's encoded length, the value written into argument 1
/// ([`crate::settings::Value`] encoding, at most [`crate::settings::value::ENCODED_MAX`] bytes). Fails with the
/// [`crate::settings::Error`] mapping: `KErrNotFound` for a key with no value and no default, `KErrArgument` for an
/// invalid key, `KErrOverflow` when the buffer is too short.
pub const SETTING_GET: i32 = 8;
/// `[Des8 key, Des8 value]` → 0. Fails with `KErrPermissionDenied` for a key the app may not write
/// ([`crate::settings::access`]), `KErrArgument`/`KErrTooBig` for an invalid key or value.
pub const SETTING_SET: i32 = 9;
/// `[Des8 prefix]` → 0: send [`AppEvent::Settings`] when a key starting with `prefix` changes (empty: any key). At
/// most [`crate::settings::service::WATCHES_MAX`] prefixes per session (`KErrOverflow`).
pub const SETTING_WATCH: i32 = 10;
/// The longest launcher caption, page title or notification title, in bytes.
pub const TITLE_MAX: usize = 48;

/// `[id: u32, Des8 caption, Des8 icon]` → 0: add or replace the calling app's launcher entry `id`. The caption is
/// UTF-8, at most [`TITLE_MAX`] bytes; empty removes the entry. The icon is empty (a generic tile), or `w: u16 LE,
/// h: u16 LE` followed by `w * h` u32 LE `0xAARRGGBB` pixels with straight, not premultiplied, alpha. Both dimensions
/// must be in `1..=ENTRY_ICON_MAX`. Malformed captions/icons give `KErrArgument`; adding beyond [`ENTRIES_MAX`]
/// entries per app gives `KErrOverflow`.
pub const ENTRY: i32 = 13;
pub const ENTRY_ICON_MAX: u16 = 128;
pub const ENTRIES_MAX: usize = 64;
/// `[front: 0 | 1]` → 0: 1 shows the calling app's surface on its screen and sends [`AppEvent::Visible`] with `true`;
/// 0 shows the shell's screen for its key again and sends `Visible(false)`. The app keeps running.
/// `KErrNotSupported` from a service (1.19).
pub const FRONT: i32 = 14;
/// `[Des8 page]` ([`crate::page::Page`], at most [`crate::page::PAGE_MAX`] bytes) → the height in pixels of the
/// app's area: the body, or the whole screen for a full-screen page. A malformed page gives `KErrArgument`.
pub const PAGE: i32 = 15;
/// `[Des8 query]` ([`crate::page::Query`], at most [`crate::page::QUERY_MAX`] bytes) → 0: show a dialog over the
/// app; the answer comes as [`AppEvent::Answer`]. An empty descriptor takes the open dialog away unanswered.
pub const QUERY: i32 = 16;
/// `[Des8 note]` ([`crate::page::Note`], at most [`crate::page::NOTE_MAX`] bytes) → 0: a toast above the key row or
/// band for [`NOTE_MS`]; a tap on its action sends [`AppEvent::NoteAction`]. Empty text takes it away.
pub const NOTE: i32 = 17;
pub const NOTE_MS: u64 = 3000;
/// `[Des8 notification]` ([`crate::page::Notification`], at most [`crate::page::NOTIFICATION_MAX`] bytes) → 0: add or
/// replace the app's entry `id` in the shade, in place (an empty title removes it). At most [`NOTIFICATIONS_MAX`] per
/// app: a newer one pushes the app's oldest out (1.18; before, `KErrOverflow`). A tap brings the app to the front
/// with [`AppEvent::Page`]. Since 1.18 `KErrPermissionDenied` when the caller isn't the app's own EXE.
pub const NOTIFY: i32 = 18;
pub const NOTIFICATIONS_MAX: usize = 24;
/// `[id: u32, count: u32]` → 0: a red count on the app's launcher icon (missed calls, unread messages); `id` names
/// the counter (the app sums them), 0 removes it. Shown as 99+ past 99.
pub const BADGE: i32 = 19;
/// `[Des8 text, kind]` (UTF-8, at most [`CLIP_MAX`] bytes) → 0: the clipboard's text, shared by every app and the
/// shell. `kind` (since 1.12; older apps send 0) says what the text is: [`CLIP_TEXT`], or files to copy or move
/// ([`CLIP_PATHS_COPY`], [`CLIP_PATHS_MOVE`]: full paths, one per line). Another kind gives `KErrArgument`.
pub const CLIP_SET: i32 = 20;
pub const CLIP_TEXT: i32 = 0;
pub const CLIP_PATHS_COPY: i32 = 1;
pub const CLIP_PATHS_MOVE: i32 = 2;
/// `[Des8 out text]` → the text's length (0: empty), written into argument 0; `KErrOverflow` when it doesn't fit.
pub const CLIP_GET: i32 = 21;
pub const CLIP_MAX: usize = 2048;
/// `[Des8 key, page: u16, Des8 arg]` → 0: open app `key` (its launcher key: `"phone"`, `"contacts"`) on page `page`
/// (the target's own numbering) with `arg` (UTF-8, at most [`ARG_MAX`] bytes; a number, an id). The server starts
/// the app or brings it to the front, keeps `arg` for [`ARG`], sends [`AppEvent::Open`] and remembers the caller:
/// Back at the target's root ([`crate::page::Page::can_back`] false) or [`DONE`] returns there. `KErrNotFound` for
/// an unknown key, `KErrArgument` for a malformed one or an arg over the limit. An app may open itself (a footer tab
/// for the app already in front is a no-op on the user's side).
///
/// 1.19: slot 3 holds flags ([`OPEN_WAKE`]; 0 when an older client leaves it out). They count only from a service,
/// whose opened app's Back at its root goes home (a service has no screen to return to). A service can't be opened
/// (`KErrNotSupported`).
pub const OPEN: i32 = 22;
/// [`OPEN`] flag (1.19, services only): turn the screen on, as an incoming call does, and close the shade (a ringing
/// alarm).
pub const OPEN_WAKE: i32 = 1;
pub const ARG_MAX: usize = 256;
/// `[Des8 out arg]` → the length of the arg the last [`OPEN`] of this app carried (0: none), written into argument
/// 0; reading takes it. `KErrOverflow` when it doesn't fit.
pub const ARG: i32 = 23;
/// `[]` → 0: the app finished the task it was opened for (a call ended): the server shows the app that opened it, or
/// the previous running app, or home. The app keeps running.
pub const DONE: i32 = 24;
/// `[ms, amplitude]` → 0: a short vibration (a key pad's tick), at most [`HAPTIC_MS_MAX`] ms and amplitude 0..=127.
/// `KErrNotSupported` on a device without a vibration motor.
pub const HAPTIC: i32 = 25;
pub const HAPTIC_MS_MAX: i32 = 50;
/// `[Des8 key, page: u16, handle fs, file]` → 0: [`OPEN`] with an open file instead of an arg: the opener puts the
/// file in slots 2 and 3 (`File::transfer_to_server`; its session shared with `Fs::share_protected`). The target
/// takes it with [`ARG_FILE`]. Same errors as `OPEN`, or the file's (`KErrBadHandle`, `KErrPermissionDenied`).
pub const OPEN_FILE: i32 = 26;
/// `[Des8 out file: 4 bytes]` → a file-server session handle, with the file's handle written into argument 0
/// (`SharedFile::adopt_from_server`): the file the last [`OPEN_FILE`] of this app carried; taking it removes it.
/// `KErrNotFound` when there is none.
pub const ARG_FILE: i32 = 27;
/// `[handle fs, file]` → 0: [`DONE`] with a result: a file picked or saved for the app that opened this one (the
/// file in slots 0 and 1, as for [`OPEN_FILE`]). That app takes it with [`RESULT_FILE`] when it is shown again.
pub const DONE_FILE: i32 = 28;
/// `[Des8 out file: 4 bytes]` → as [`ARG_FILE`], for the file the app this one opened answered with ([`DONE_FILE`]).
pub const RESULT_FILE: i32 = 29;
/// `[]` → the clipboard's kind ([`CLIP_TEXT`] when empty or set by a 1.11 app).
pub const CLIP_KIND: i32 = 30;
/// `[kind, cursor: unused (0), Des8 out]` → the snapshot's length: something only the shell knows, encoded by
/// [`crate::settings_app::info`] ([`INFO_BATTERY`], [`INFO_NET`], [`INFO_CLOCK`], [`INFO_APPS`],
/// [`INFO_BATTERY_USAGE`]). `KErrOverflow` when `out` is
/// too short, `KErrArgument` for an unknown kind. Opcodes 31 and 38–39 are reserved (docs neoui-shell/protocol.md).
///
/// 1.20: kinds 7 and up are paged, Settings only: `[kind, first_record, Des8 out, expected_rev]` → the page's length
/// ([`crate::settings_app::wire::page`]: a 16-byte header and whole records, at most 4096 bytes). A first read sends
/// `0, 0` and subscribes the session to [`AppEvent::SettingsInfo`] for the kind; a continuation sends the page's
/// `next` and `rev`. `KErrNotReady` (-18) when the revision changed (start again at 0), `KErrOverflow` when not even
/// one record fits, `KErrNotSupported` for a kind this shell doesn't build. Kinds 1–6 are unchanged.
pub const SETTINGS_INFO: i32 = 40;
/// `[kind, Des8 request]` → 0: ask the shell to act. [`ACTION_SIGN_IN`]: open the browser on the current Wi-Fi
/// network's sign-in page (`KErrNotReady` when there is no captive portal now). [`ACTION_OPEN_ENTRY`] (1.14,
/// Settings and Classic apps only, by their SIDs, else `KErrPermissionDenied`): request = an id (u32 LE, exactly 4
/// bytes) of [`INFO_APPS`]; the shell starts the legacy bridge if needed and passes it the choice (`KErrNotFound` for
/// an id it hasn't registered, `KErrNotReady` if the bridge didn't start). The bridge decides what shows (an old app
/// already running stays in front); Back leaves it for Classic apps (CLASSIC.EXE), not Settings.
pub const SETTINGS_ACTION: i32 = 41;
/// [`SETTINGS_INFO`] kinds.
pub const INFO_BATTERY: i32 = 1;
pub const INFO_NET: i32 = 2;
pub const INFO_CLOCK: i32 = 3;
/// 1.14: the old apps the legacy bridge registered with [`ENTRY`] ([`crate::settings_app::info::OldApps`]).
pub const INFO_APPS: i32 = 4;
/// 1.16 (SE3a): Battery usage from the shell's history ([`crate::settings_app::info::encode_usage`]).
pub const INFO_BATTERY_USAGE: i32 = 5;
/// 1.17 (SE4a): the running apps ([`crate::settings_app::info::encode_running`]): each app's key and whether it is
/// resident (started at boot and restarted, so it can't be stopped).
pub const INFO_RUNNING: i32 = 6;
/// 1.21 (TP4), paged, Settings only: per policy owner an app record, then its channels
/// ([`crate::notification_policy::Record`]; a General row for an app that declared none).
pub const INFO_CHANNELS: i32 = 7;
/// 1.20 (D4/D8), paged: one [`crate::settings_app::wire::AppDetail`] per listed app (`apps::listed`), from the
/// catalogue, the EXE SYSSTART finds and the latest measurement (D4); capabilities wait for D8.
pub const INFO_APP_DETAIL: i32 = 8;
/// 1.20 (D5), paged singleton: [`crate::settings_app::wire::BatteryCycle`], from SYSSTART's recorder
/// ([`crate::battery::cycle`]); an empty collection before the first valid battery reading.
pub const INFO_BATTERY_CYCLE: i32 = 9;
/// Reserved (D17): E:'s volume state.
pub const INFO_VOLUME_STATE: i32 = 10;
/// Reserved (D18): the update check's status.
pub const INFO_UPDATE_STATUS: i32 = 11;
/// 1.22 (TP7), paged, Settings only: every tile, placed and offered ([`crate::tiles::Record`]).
pub const INFO_TILES: i32 = 12;
/// 1.20, paged: the acknowledged jobs and their receipts ([`crate::settings_app::wire::Job`]).
pub const INFO_JOBS: i32 = 13;
/// 1.20, paged singleton: what this shell implements ([`crate::settings_app::wire::Features`]).
pub const INFO_FEATURES: i32 = 14;
/// Reserved (D16): the battery's energy shares, once calibrated.
pub const INFO_ENERGY_SHARES: i32 = 15;
/// 1.24 (D13), paged singleton, Settings only: mobile data as NEONET reports it
/// ([`crate::settings_app::wire::MobileData`]: the active bearer, the cellular IPv4/IPv6 addresses, the months'
/// usage), read by the shell over NeoNet 1.2 (`STATUS`, `STATUS6`, `USAGE`).
pub const INFO_MOBILE_DATA: i32 = 16;
/// [`SETTINGS_ACTION`] kinds.
pub const ACTION_SIGN_IN: i32 = 1;
pub const ACTION_OPEN_ENTRY: i32 = 2;
/// 1.15 (SE2a): a sound profile command ([`crate::sound_profile::Command`]: choose, set, add, rename, delete; tones
/// (tag 5, SE2b); keypad tones and vibrate on touch (tag 6, D6: `[6, id, keypad 1 | touch 2, 0]`)), Settings
/// only (`KErrPermissionDenied`); `KErrNotFound` for a profile that isn't there (or can't be changed that way),
/// `KErrOverflow` when there is no room for another, `KErrArgument` for a malformed request.
pub const ACTION_PROFILE: i32 = 3;
/// 1.17 (SE4a), Settings only (`KErrPermissionDenied`): request = an app's key. The shell closes it as Open apps'
/// × does (Quit, then a kill after the grace). `KErrPermissionDenied` for a resident app or Settings itself,
/// `KErrNotFound` when it isn't running.
pub const ACTION_STOP: i32 = 4;
/// 1.17 (SE4a), Settings only: request = one byte, [`RESET_NETWORK`] or [`RESET_SETTINGS`]. The shell runs the job,
/// then restarts the phone; it answers before the restart (an error leaves everything as it was).
pub const ACTION_RESET: i32 = 5;
/// [`ACTION_RESET`]: forget every Wi-Fi network (WIFID's NeoWifi `RESET`).
pub const RESET_NETWORK: u8 = 0;
/// [`ACTION_RESET`]: every shell setting back to its default but the kept ones
/// ([`crate::settings::registry::RESET_KEEPS`]); apps' own settings stay.
pub const RESET_SETTINGS: u8 = 1;
/// 1.17 (SE4a), Settings only: request = an app's key. The shell sends that app [`AppEvent::ClearData`], starting it
/// hidden if it isn't running. `KErrNotSupported` for an app that doesn't clear its own data
/// ([`crate::apps::clears_data`]).
///
/// 1.20: the confirmed form ([`crate::settings_app::wire::ClearRequest`], first byte 0xff) → a ticket (> 0): the app's
/// registered owner clears exactly `scope`, which its INFO 8 offers (`KErrNotSupported` otherwise); INFO 13 has the
/// outcome. The same nonce and request again gives the same ticket; the nonce with another request
/// `KErrAlreadyExists`.
pub const ACTION_CLEAR: i32 = 6;
/// 1.20, Settings only: [`crate::settings_app::wire::MeasureRequest`] → a ticket: the app's owner measures its storage
/// (started hidden if needed); measurements of an app already pending share the ticket.
pub const ACTION_MEASURE_APP: i32 = 7;
/// 1.22 (D7), Settings only: [`crate::settings_app::wire::WallpaperRequest`] in slot 1, the RFs/RFile of the tightly
/// packed RGB888 picture in slots 2 and 3 → a ticket; the shell checks, stages and installs it, then publishes
/// `display.wallpaper`.
pub const ACTION_INSTALL_WALLPAPER: i32 = 8;
/// 1.20 (D10), Settings only: an empty request ([`crate::settings_app::wire::edit_home_request`]) → 0: home comes to
/// the front in its editor (again: the draft stays); the editor's own Done or Back saves `home.layout`. Another caller
/// `KErrPermissionDenied`, a nonempty request `KErrArgument`.
pub const ACTION_EDIT_HOME: i32 = 9;
/// Reserved (D17): dismount, remount or export E:.
pub const ACTION_VOLUME: i32 = 10;
/// Reserved (D18): check for an update.
pub const ACTION_CHECK_UPDATE: i32 = 11;
/// 1.22 (TP7), Settings only: an empty request ([`crate::tiles::edit_tiles_request`]) → 0 once the control centre's
/// editor is up; its Done commits `shell.tiles`.
pub const ACTION_EDIT_TILES: i32 = 12;
/// 1.23 (TP10), Settings only: an empty request → 0 once the shade's History sheet is up (the cards dismissed in the
/// last 24 hours, [`crate::history`]). Another caller `KErrPermissionDenied`, a nonempty request `KErrArgument`.
pub const ACTION_OPEN_HISTORY: i32 = 13;
/// 1.22 (TP9), Settings only: [`crate::settings_app::wire::lock_dialog_request`] (`[1, mode]`: 0 enrol, 1 change,
/// 2 remove) → 0 once SYSSTART's own PIN dialog is up; the digits, the verifier and the back-off stay there, and only
/// the shell writes `lock.pin_set`.
pub const ACTION_LOCK_DIALOG: i32 = 14;
/// 1.25 (store ST13), NEOINST only (by its secure ID 0xE0009002, else `KErrPermissionDenied`): request = an app's
/// secure ID (u32 LE). The shell stops starting that app and quits it, a resident too (a kill after the grace);
/// `KErrInUse` while its process is still running (NEOINST asks again), 0 once none is: then NEOINST swaps the files.
/// `KErrNotFound` for a secure ID that is no app's.
pub const ACTION_UPDATE_HOLD: i32 = 15;
/// 1.25, NEOINST only: request = the secure ID of [`ACTION_UPDATE_HOLD`] → 0; the app may start again (a resident
/// at once, from the new files).
pub const ACTION_UPDATE_RELEASE: i32 = 16;
/// Reserved (D19): [`ACTION_RESET`]'s recovery-mediated erase of C: (unsupported until its gates pass).
pub const RESET_ERASE_C: u8 = 2;
/// 1.18 (TP2a): no arguments → 0: every card of the calling app goes, ongoing ones too (as an empty NOTIFY each).
pub const NOTIFY_CLEAR: i32 = 32;
/// 1.21 (TP4): `[Des8 declaration]` ([`crate::notification_policy::Channel`]) → 0: declare (or update) one of the
/// caller's notification channels. The same declaration again changes nothing; a new one keeps the user's choices.
/// Only from the app's own EXE and an app with a policy key ([`crate::notification_policy::OWNERS`]):
/// `KErrPermissionDenied`; `KErrArgument` for a malformed one, `KErrOverflow` past
/// [`crate::notification_policy::CHANNELS_MAX`]. Its cards name it in `Notification::channel`.
pub const CHANNEL: i32 = 34;
/// 1.22 (TP3): `[Des8 session]` ([`crate::media::Session`], at most [`crate::media::MEDIA_MAX`] bytes; empty ends the
/// caller's session) → 0. Commands come back as [`AppEvent::Media`]. Only from the app's own EXE
/// (`KErrPermissionDenied`), `KErrArgument` for a malformed record.
pub const MEDIA: i32 = 33;
/// 1.22 (TP4): `[card_id, Des8 out]` → the length of the inline reply to the caller's card `card_id` (UTF-8, 1 to
/// [`crate::page::REPLY_MAX`] bytes) after [`AppEvent::NotifyReply`]; taking it ends the pending reply. `KErrNotFound`
/// with none pending, `KErrOverflow` for a short buffer (the text stays). Only from the app's own EXE.
pub const REPLY_TEXT: i32 = 35;
/// 1.22 (TP6): `[Des8 activity]` ([`crate::activity::Activity`], at most [`crate::activity::ACTIVITY_MAX`] bytes; an
/// empty title ends it) → 0. Taps come back as [`AppEvent::ActivityTap`]. Only from the app's own EXE;
/// `KErrPermissionDenied` too when the user turned the app off for the island (`island.deny`).
pub const ACTIVITY: i32 = 36;
/// 1.22 (TP7): `[Des8 offer]` ([`crate::tiles::Offer`], at most [`crate::tiles::OFFER_MAX`] bytes) → 0: offer (kind 0:
/// withdraw) one of the caller's four tiles; the user places it. Taps come back as [`AppEvent::Tile`]. Only from the
/// app's own EXE.
pub const TILE: i32 = 37;
/// 1.22 (home.md Part 4): `[Des8 content]` ([`crate::widget::Content`], at most [`crate::widget::WIDGET_MAX`] bytes) →
/// 0: the content of one of the caller's home widgets, kept under `widget.<app>.<name>`. `KErrNotFound` for a name
/// not in the app's [`crate::widget::CATALOGUE`], `KErrArgument` for a malformed record or another template. Only
/// from the app's own EXE. (Not 11 or 12, home.md's first numbers: they are 1.4's retired `TITLE` and `TOOLBAR`.)
pub const WIDGET: i32 = 46;
/// 1.22: no arguments → [`ShellVersion::encode`] (`features << 16 | major << 8 | minor`), for any app: a publisher
/// learns whether the shell reads 1.22's records (`page::NOTIFY_STICKY`) and what it draws ([`SHELL_CALL_KEYS`]). An
/// older shell answers `KErrNotSupported`: treat it as before 1.22, with no features.
pub const SHELL_VERSION: i32 = 47;
/// 1.26 (display DP4): `[count, format, index]` → the handle (in the app's thread) of buffer `index` of the app's set
/// of `count` (2 or 3) [`BUFFER_XRGB8888`] buffers, each laid out as the [`SURFACE`] chunk (`GEOMETRY` width ×
/// the screen's height, stride = width). Index 0 makes the set (it replaces an earlier one); then ask for 1, 2. An app
/// that sends [`DAMAGE`] again is back on its surface. `KErrArgument` for a bad count, format or index,
/// `KErrNotSupported` from a service or an older shell (keep `SURFACE`).
pub const SURFACE_BUFFERS: i32 = 48;
/// [`SURFACE_BUFFERS`]' format: XRGB8888 (`0x00RRGGBB`), the only one.
pub const BUFFER_XRGB8888: i32 = 1;
/// 1.26: `[index, x | y << 16, w | h << 16]` (the damage, in surface pixels: what changed since the app's last
/// `PRESENT`) → 0 at once: buffer `index` is what the app shows now. The shell owns it until
/// [`AppEvent::Released`]: the app draws only into the buffers it holds. A buffer stays out while it is on screen.
pub const PRESENT: i32 = 49;
/// 1.26 (display DP5): a video plane over the app, by sub-op in arg 0's low byte. `KErrNotSupported` from a service,
/// an older shell or a display without planes (NV12 or scaling: without a video plane); the app draws its video
/// itself then.
/// - [`VIDEO_BUFFERS`] `| format << 8 | index << 16, w | h << 16` → the handle of video buffer `index` (0..
///   [`VIDEO_COUNT`]): index 0 makes the set (it replaces an earlier one), then ask for 1, 2. Each buffer is a
///   physically contiguous chunk mapped write-combined (write it in order, never read it), `w` × `h` (`h` even) in
///   `format` ([`VIDEO_XRGB8888`] or [`VIDEO_NV12`]) with [`video_stride`] bytes per line: NV12's `h` lines of Y,
///   then `h / 2` lines of interleaved Cb Cr. `KErrArgument` for a bad format, size or index; `KErrNoMemory`.
/// - [`VIDEO_SHOW`] `| flags << 8 | index << 16, x | y << 16, w | h << 16` → 0: buffer `index` (the whole frame)
///   shows at `x, y`, `w` × `h` in surface pixels from the next frame on, scaled to it (NV12, or XRGB at another
///   size: the display's limits, bonito 1/4 to 20 times); `flags` [`VIDEO_BT709`], (1.27) [`VIDEO_APP_OVER`]. The
///   shell owns the buffer until
///   [`AppEvent::Released`] `{ index: `[`VIDEO_RELEASED`]` | index }`. `KErrNotReady`: the shell can't show it now
///   (something over the app, a transition, the app not in front; it went off): draw the frame yourself, try
///   again later. `KErrArgument`: outside the surface, or no such buffer.
/// - [`VIDEO_OFF`] → 0: no video plane (its buffer comes back with `Released`).
/// - [`VIDEO_SHARE`] `| index << 16`, a chunk handle (a handle argument), des8 of a [`VideoShare`] → 0: an NV12 picture
///   of the app's own (a hardware decoder's buffer: physically contiguous, written by a device, so nothing to clean)
///   becomes video buffer `index` (0..[`VIDEO_COUNT`]) with no copy; [`VIDEO_SHOW`] shows it and it comes back with
///   `Released` as a set's buffer does. The first one replaces a [`VIDEO_BUFFERS`] set (and a set replaces the shared
///   ones). The shell keeps the chunk open until then: the app keeps the picture unchanged until `Released`.
///   `KErrInUse`: the shell still holds `index`; `KErrArgument`: a bad [`VideoShare`] or index; `KErrNotSupported`: no
///   NV12 plane here; the display's own errors (not contiguous: `KErrNotSupported`, no buffer free: `KErrOverflow`).
pub const VIDEO_PLANE: i32 = 50;
/// [`VIDEO_PLANE`] sub-ops.
pub const VIDEO_BUFFERS: i32 = 1;
pub const VIDEO_SHOW: i32 = 2;
pub const VIDEO_OFF: i32 = 3;
pub const VIDEO_SHARE: i32 = 4;
/// [`VIDEO_BUFFERS`]' formats: XRGB8888 (`0x00RRGGBB`) and NV12 (8-bit 4:2:0, Y then Cb Cr).
pub const VIDEO_XRGB8888: i32 = 1;
pub const VIDEO_NV12: i32 = 2;
/// [`VIDEO_SHOW`]'s flag: NV12 in BT.709 limited range (else BT.601 limited range).
pub const VIDEO_BT709: i32 = 1;
/// 1.27 [`VIDEO_SHOW`]'s flag: the app's buffer has alpha: the shell stacks it over the video as premultiplied
/// ARGB8888 (a player's controls over the picture, the rest see-through), as Android's SurfaceView under its window.
/// Only while its buffer is a display plane ([`PRESENT`] scanned out): else `KErrNotReady`. A shell before 1.27
/// ignores it (the video then covers that part of the app).
pub const VIDEO_APP_OVER: i32 = 2;
/// How many buffers a [`VIDEO_BUFFERS`] set has.
pub const VIDEO_COUNT: usize = 3;
/// [`AppEvent::Released`]'s index bit for a video buffer.
pub const VIDEO_RELEASED: u8 = 0x80;

/// Bytes per line of a [`VIDEO_BUFFERS`] buffer `w` pixels wide in `format`: a multiple of 64.
pub const fn video_stride(format: i32, w: usize) -> usize {
    let line = if format == VIDEO_NV12 { w } else { w * 4 };
    line.next_multiple_of(64)
}

/// Bytes of a [`VIDEO_BUFFERS`] buffer.
pub const fn video_bytes(format: i32, w: usize, h: usize) -> usize {
    let lines = if format == VIDEO_NV12 { h * 3 / 2 } else { h };
    video_stride(format, w) * lines
}

/// [`VIDEO_SHARE`]'s picture: NV12 from the chunk's first byte, `lines` rows of Y (`stride` bytes each), then
/// `lines / 2` rows of interleaved Cb Cr; it shows the crop `w` × `h` at (`x`, `y`). The display's rules: `stride` a
/// multiple of 64 (at most 0xffff), every other number even, the crop inside the rows.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct VideoShare {
    pub stride: u32,
    pub lines: u32,
    pub x: u32,
    pub y: u32,
    pub w: u32,
    pub h: u32,
}

impl VideoShare {
    pub const SIZE: usize = 24;

    pub fn to_bytes(&self) -> [u8; Self::SIZE] {
        let mut b = [0u8; Self::SIZE];
        for (i, v) in [self.stride, self.lines, self.x, self.y, self.w, self.h]
            .into_iter()
            .enumerate()
        {
            b[i * 4..i * 4 + 4].copy_from_slice(&v.to_le_bytes());
        }
        b
    }

    /// `None` unless it follows the display's rules (above), 16 to 4096 pixels each way.
    pub fn from_bytes(b: &[u8]) -> Option<Self> {
        let w = |i: usize| {
            Some(u32::from_le_bytes(
                b.get(i * 4..i * 4 + 4)?.try_into().ok()?,
            ))
        };
        let s = VideoShare {
            stride: w(0)?,
            lines: w(1)?,
            x: w(2)?,
            y: w(3)?,
            w: w(4)?,
            h: w(5)?,
        };
        let even = (s.lines | s.x | s.y | s.w | s.h) & 1 == 0;
        let fits = |at: u32, len: u32, max: u32| at <= max && len <= max - at;
        (b.len() == Self::SIZE
            && even
            && s.stride.is_multiple_of(64)
            && s.stride <= 0xffff
            && s.lines <= 0x4000
            && (16..=4096).contains(&s.w)
            && (16..=4096).contains(&s.h)
            && fits(s.x, s.w, s.stride)
            && fits(s.y, s.h, s.lines))
        .then_some(s)
    }
}

/// [`ShellVersion::features`] bit: the shell draws Answer and Reject on a Call-style card and reports them as
/// `page::CALL_ANSWER`/`CALL_REJECT`. Without it the publisher puts Answer and Reject among its own actions.
pub const SHELL_CALL_KEYS: u16 = 1;
/// [`ShellVersion::features`] bit (1.23, TP10): the shell keeps the notification history and shows it (the shade's
/// History, [`ACTION_OPEN_HISTORY`]).
pub const SHELL_HISTORY: u16 = 2;

/// What [`SHELL_VERSION`] answers.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ShellVersion {
    pub major: u8,
    pub minor: u8,
    /// [`SHELL_CALL_KEYS`], [`SHELL_HISTORY`]…; 15 bits, so the completion stays positive.
    pub features: u16,
}

impl ShellVersion {
    /// This shell: [`VERSION`]; it draws a Call card's Answer and Reject ([`SHELL_CALL_KEYS`], TP5) and keeps the
    /// notification history ([`SHELL_HISTORY`], TP10).
    pub const THIS: ShellVersion = ShellVersion {
        major: VERSION.0,
        minor: VERSION.1,
        features: SHELL_CALL_KEYS | SHELL_HISTORY,
    };

    /// The completion: `features << 16 | major << 8 | minor`, the feature bits cut to 15.
    #[must_use]
    pub fn encode(&self) -> i32 {
        i32::from(self.features & 0x7fff) << 16 | i32::from(self.major) << 8 | i32::from(self.minor)
    }

    /// A completion back; `None` for an error (negative: a shell before 1.22).
    #[must_use]
    pub fn decode(v: i32) -> Option<Self> {
        (v >= 0).then_some(Self {
            major: (v >> 8) as u8,
            minor: v as u8,
            features: (v >> 16) as u16,
        })
    }

    #[must_use]
    pub fn has(&self, feature: u16) -> bool {
        self.features & feature != 0
    }
}
/// 1.20: `[mode, ticket, descriptor, 0]`, an app as the owner of its data ([`crate::settings_app::jobs`]). Mode 0
/// `OWNER_REGISTER` `[0, 0, Des8 payload]` (`[1, capabilities]`) → 0; mode 1 `OWNER_CLAIM` `[1, ticket, Des8 out]` →
/// the [`crate::settings_app::wire::OwnerWork`]'s length; mode 2 `OWNER_FINISH` `[2, ticket, Des8 report]` → 0 once
/// the receipt is saved. Only from the app's own EXE (its SID), on its current session, from 1.20 clients
/// (`KErrPermissionDenied`).
pub const OWNER_REPORT: i32 = 42;
/// 1.20, Settings, Classic apps and NeoStore only (`apps::old_apps_client`): `[entry_id, Des8 out, expected_rev, 0]` → the length
/// of an old app's launcher icon cut to at most 32 × 32 ([`crate::settings_app::wire::thumb`]; 0 bytes: the generic
/// icon). `KErrNotFound` for an entry the bridge doesn't have, `KErrNotReady` when `expected_rev` isn't 0 and isn't
/// INFO 8's revision now.
pub const ENTRY_THUMB: i32 = 43;
/// 1.20 (D6): `[kind, key]` → 0: a control of the app in front accepted a
/// touch (the kit's controls say so through `neoapp::kit_feedback!`). The shell answers at most once per press it
/// delivered (finger 0 going down): a short pulse with `sound.touch_vibrate` on, and for [`FEEDBACK_DIAL_KEY`] (key =
/// the ASCII digit, `*` or `#`) the key's tone with `sound.keypad_tones` on, out of a call, in an audible profile.
/// `KErrNotReady` when the caller isn't in front or has no press left to answer, `KErrArgument` for an unknown kind,
/// `KErrNotSupported` from a client older than 1.20 (and from an older shell).
pub const CONTROL_FEEDBACK: i32 = 44;
/// [`CONTROL_FEEDBACK`] kinds: a control (button, row, switch…), a dial pad key.
pub const FEEDBACK_CONTROL: i32 = 0;
pub const FEEDBACK_DIAL_KEY: i32 = 1;
/// Settings D2: no arguments → 0: something drew straight onto the screen (the kernel console overlay, just turned
/// off), so at the next frame the shell copies its whole frame and the front app's whole surface again. Any app may
/// ask; a shell without it answers `KErrNotSupported` and the stale pixels stay until they are drawn over.
pub const REPAINT: i32 = 45;
/// [`AppEvent::NotifyGone`]'s `why`: the user swiped the card away.
pub const GONE_SWIPED: u8 = 0;
/// [`AppEvent::NotifyGone`]'s `why`: the user cleared the shade (Clear all).
pub const GONE_CLEARED: u8 = 1;
/// [`AppEvent::NotifyGone`]'s `why`: the user turned the app's notifications off (TP4).
pub const GONE_OFF: u8 = 2;
/// The longest launcher key, in bytes.
pub const KEY_MAX: usize = 16;

/// A malformed [`ENTRY`] icon (`KErrArgument`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct EntryIconError;

/// Decode an [`ENTRY`] icon without allocating. The returned bytes are the unchanged little-endian ARGB pixels.
/// An empty icon returns `(0, 0, &[])`, asking the shell for a generic tile.
///
/// # Errors
/// Returns [`EntryIconError`] for an incomplete header, invalid dimensions, or a pixel length other than `w * h * 4`.
pub fn decode_entry_icon(bytes: &[u8]) -> Result<(u16, u16, &[u8]), EntryIconError> {
    if bytes.is_empty() {
        return Ok((0, 0, bytes));
    }
    let header = bytes.get(..4).ok_or(EntryIconError)?;
    let w = u16::from_le_bytes([header[0], header[1]]);
    let h = u16::from_le_bytes([header[2], header[3]]);
    if !(1..=ENTRY_ICON_MAX).contains(&w) || !(1..=ENTRY_ICON_MAX).contains(&h) {
        return Err(EntryIconError);
    }
    let pixels = &bytes[4..];
    if pixels.len() != usize::from(w) * usize::from(h) * 4 {
        return Err(EntryIconError);
    }
    Ok((w, h, pixels))
}

/// Encoded size of an [`AppEvent`].
pub const EVENT_LEN: usize = 16;

/// What the server tells an app.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AppEvent {
    /// Input, positions relative to the surface.
    Input(InputEvent),
    /// Leave now (closed in Open apps, or more than `MAX_RUNNING` apps run); the app should exit.
    Quit,
    /// Back (the key row's ←, an edge gesture), while the page has `can_back` (or [`NAV_BACK`] is claimed).
    Back,
    /// The legacy bridge's Options key: ⋮ in the header the shell draws for it ([`NAV_OPTIONS`]).
    Options,
    /// The app went to the background (false) or came back (true); it keeps running either way (R10).
    Visible(bool),
    /// A watched setting changed ([`SETTING_WATCH`]); the app reads the keys it cares about again. `seq` is the
    /// store's change counter, for logs.
    Settings { seq: u32 },
    /// The open system keyboard now covers `h` pixels of the surface's bottom (its language or settings changed).
    Keyboard { h: u32 },
    /// Show page `page` (the app's own numbering): the user opened it from an icon, a notification or Settings.
    Page { page: u16 },
    /// The user tapped launcher entry `id` ([`ENTRY`]).
    Entry { id: u32 },
    /// Button `i` of the dialog ([`QUERY`]); Back answers the last button.
    Answer { i: u16 },
    /// The user tapped the toast's action ([`NOTE`]).
    NoteAction,
    /// The app's area is now `h` pixels tall (the navigation mode changed: Buttons 639 dp, Gestures 679 dp); the
    /// app resizes its window and redraws. A full-screen page keeps the whole screen.
    Area { h: u32 },
    /// Another app (or this one) opened it on `page` ([`OPEN`]); [`ARG`] gives the argument.
    Open { page: u16 },
    /// The user tapped the app's notification `id` ([`NOTIFY`]): `action` 0 is the entry itself, `i + 1` its
    /// action `i`.
    Notified { id: u32, action: u16 },
    /// The fingers the app had are gone without their lifts (the screen went off, the app lost the front): whatever
    /// it holds for them (an on-screen key down) is released now.
    InputReset,
    /// 1.17: Settings → Apps → Clear data: the app deletes its own data (its settings keys, its files) and quits.
    ClearData,
    /// 1.18: the user removed the app's card `id` ([`GONE_SWIPED`], [`GONE_CLEARED`], [`GONE_OFF`]). Only a running
    /// app hears it: the shell doesn't start one for this.
    NotifyGone { id: u32, why: u8 },
    /// 1.20, to Settings: `SETTINGS_INFO` kind `kind`, which it read, is at revision `rev` now (read it again).
    SettingsInfo { kind: u8, rev: u32 },
    /// 1.20, to a registered owner: claim the work `ticket` ([`OWNER_REPORT`] mode 1). The wake alone allows nothing.
    OwnerWork { ticket: u32 },
    /// 1.20, to a registered owner: a confirmed clear `ticket` (`[28, ticket]`, nonzero; [`AppEvent::ClearData`] is
    /// `[28, 0]`). Claim it before deleting anything.
    ClearTicket { ticket: u32 },
    /// 1.22, to the media session's owner: a command from the shade, the island, the lock screen or home
    /// ([`crate::media::cmd`]; `arg` the position in ms for SEEK, 0/1 for SHUFFLE and REPEAT).
    Media { cmd: u8, arg: u32 },
    /// 1.22: the user sent an inline reply on the app's card `id`; read it with [`REPLY_TEXT`].
    NotifyReply { id: u32 },
    /// 1.22: a tap on the app's activity `id`: `i` 0 the activity itself, 1–2 its button `i - 1`, or a key the shell
    /// draws for a call ([`crate::activity::key`]).
    ActivityTap { id: u8, i: u8 },
    /// 1.22: a tap (`hold` false) or a hold (true: its settings page) on the app's tile `id` (its local id).
    Tile { id: u8, hold: bool },
    /// 1.26: buffer `index` of the app's [`SURFACE_BUFFERS`] is the app's again (the shell no longer reads it).
    /// DP5: `VIDEO_RELEASED | index`: video buffer `index` of its [`VIDEO_PLANE`] set.
    Released { index: u8 },
}

const KIND_TOUCH: u32 = 1;
const KIND_KEY: u32 = 2;
const KIND_QUIT: u32 = 3;
const KIND_BACK: u32 = 4;
const KIND_OPTIONS: u32 = 5;
// 11 (1.7's Action), 13 (Primary), 14 (Cancel) and 15 (Option) are retired
const KIND_VISIBLE: u32 = 6;
const KIND_SETTINGS: u32 = 7;
// 8 (1.2's Alarm) is retired in 1.19: DTSRV opens Clock on its ring page instead
const KIND_KEYBOARD: u32 = 9;
const KIND_PAGE: u32 = 10;
const KIND_ENTRY: u32 = 12;
const KIND_ANSWER: u32 = 16;
const KIND_NOTE_ACTION: u32 = 17;
const KIND_AREA: u32 = 18;
const KIND_OPEN: u32 = 19;
const KIND_NOTIFIED: u32 = 20;
const KIND_INPUT_RESET: u32 = 21;
const KIND_NOTIFY_GONE: u32 = 22;
const KIND_MEDIA: u32 = 23;
const KIND_NOTIFY_REPLY: u32 = 24;
const KIND_ACTIVITY_TAP: u32 = 25;
const KIND_TILE: u32 = 26;
const KIND_SETTINGS_INFO: u32 = 27;
const KIND_CLEAR_DATA: u32 = 28;
const KIND_OWNER_WORK: u32 = 29;
const KIND_RELEASED: u32 = 30;

impl AppEvent {
    /// The protocol minor a client must have connected with to get this event (an older decoder refuses it and its
    /// app ends): 18 for `NotifyGone`, 20 for 1.20's events, 22 for 1.22's, 0 for the rest (sent as before 1.18).
    #[must_use]
    pub fn needs_minor(&self) -> u8 {
        match self {
            AppEvent::NotifyGone { .. } => 18,
            AppEvent::SettingsInfo { .. }
            | AppEvent::OwnerWork { .. }
            | AppEvent::ClearTicket { .. } => 20,
            AppEvent::Media { .. }
            | AppEvent::NotifyReply { .. }
            | AppEvent::ActivityTap { .. }
            | AppEvent::Tile { .. } => 22,
            AppEvent::Released { .. } => 26,
            // a Call card's Answer and Reject (O1): an older Phone would take them for actions it doesn't have
            AppEvent::Notified { action, .. }
                if *action == crate::page::CALL_ANSWER || *action == crate::page::CALL_REJECT =>
            {
                22
            }
            _ => 0,
        }
    }

    /// `[kind, a, b, c]` as little-endian u32s: touch = (phase | id << 8, x, y), key = (down, code, 0).
    pub fn encode(&self) -> [u8; EVENT_LEN] {
        let w: [u32; 4] = match *self {
            AppEvent::Input(InputEvent::Touch { id, x, y, phase }) => {
                let p = match phase {
                    TouchPhase::Down => 0,
                    TouchPhase::Move => 1,
                    TouchPhase::Up => 2,
                };
                [KIND_TOUCH, p | u32::from(id) << 8, x as u32, y as u32]
            }
            AppEvent::Input(InputEvent::Key { code, down }) => [KIND_KEY, down as u32, code, 0],
            AppEvent::Quit => [KIND_QUIT, 0, 0, 0],
            AppEvent::Back => [KIND_BACK, 0, 0, 0],
            AppEvent::Options => [KIND_OPTIONS, 0, 0, 0],
            AppEvent::Visible(v) => [KIND_VISIBLE, v as u32, 0, 0],
            AppEvent::Settings { seq } => [KIND_SETTINGS, seq, 0, 0],
            AppEvent::Keyboard { h } => [KIND_KEYBOARD, h, 0, 0],
            AppEvent::Page { page } => [KIND_PAGE, u32::from(page), 0, 0],
            AppEvent::Entry { id } => [KIND_ENTRY, id, 0, 0],
            AppEvent::Answer { i } => [KIND_ANSWER, u32::from(i), 0, 0],
            AppEvent::NoteAction => [KIND_NOTE_ACTION, 0, 0, 0],
            AppEvent::Area { h } => [KIND_AREA, h, 0, 0],
            AppEvent::Open { page } => [KIND_OPEN, u32::from(page), 0, 0],
            AppEvent::Notified { id, action } => [KIND_NOTIFIED, id, u32::from(action), 0],
            AppEvent::InputReset => [KIND_INPUT_RESET, 0, 0, 0],
            AppEvent::ClearData => [KIND_CLEAR_DATA, 0, 0, 0],
            AppEvent::NotifyGone { id, why } => [KIND_NOTIFY_GONE, id, u32::from(why), 0],
            AppEvent::SettingsInfo { kind, rev } => [KIND_SETTINGS_INFO, u32::from(kind), rev, 0],
            AppEvent::OwnerWork { ticket } => [KIND_OWNER_WORK, ticket, 0, 0],
            AppEvent::ClearTicket { ticket } => [KIND_CLEAR_DATA, ticket, 0, 0],
            AppEvent::Media { cmd, arg } => [KIND_MEDIA, u32::from(cmd), arg, 0],
            AppEvent::NotifyReply { id } => [KIND_NOTIFY_REPLY, id, 0, 0],
            AppEvent::ActivityTap { id, i } => [KIND_ACTIVITY_TAP, u32::from(id), u32::from(i), 0],
            AppEvent::Tile { id, hold } => [KIND_TILE, u32::from(id), u32::from(hold), 0],
            AppEvent::Released { index } => [KIND_RELEASED, u32::from(index), 0, 0],
        };
        let mut out = [0u8; EVENT_LEN];
        for (i, v) in w.iter().enumerate() {
            out[i * 4..i * 4 + 4].copy_from_slice(&v.to_le_bytes());
        }
        out
    }

    pub fn decode(b: &[u8; EVENT_LEN]) -> Option<Self> {
        let w = |i: usize| u32::from_le_bytes([b[i * 4], b[i * 4 + 1], b[i * 4 + 2], b[i * 4 + 3]]);
        Some(match w(0) {
            KIND_TOUCH => AppEvent::Input(InputEvent::Touch {
                id: (w(1) >> 8) as u8,
                x: w(2) as i32,
                y: w(3) as i32,
                phase: match w(1) & 0xFF {
                    0 => TouchPhase::Down,
                    1 => TouchPhase::Move,
                    2 => TouchPhase::Up,
                    _ => return None,
                },
            }),
            KIND_KEY => AppEvent::Input(InputEvent::Key {
                code: w(2),
                down: w(1) != 0,
            }),
            KIND_QUIT => AppEvent::Quit,
            KIND_BACK => AppEvent::Back,
            KIND_OPTIONS => AppEvent::Options,
            KIND_VISIBLE => AppEvent::Visible(w(1) != 0),
            KIND_SETTINGS => AppEvent::Settings { seq: w(1) },
            KIND_KEYBOARD => AppEvent::Keyboard { h: w(1) },
            KIND_PAGE => AppEvent::Page {
                page: u16::try_from(w(1)).ok()?,
            },
            KIND_ENTRY => AppEvent::Entry { id: w(1) },
            KIND_ANSWER => AppEvent::Answer {
                i: u16::try_from(w(1)).ok()?,
            },
            KIND_NOTE_ACTION => AppEvent::NoteAction,
            KIND_AREA => AppEvent::Area { h: w(1) },
            KIND_OPEN => AppEvent::Open {
                page: u16::try_from(w(1)).ok()?,
            },
            KIND_NOTIFIED => AppEvent::Notified {
                id: w(1),
                action: u16::try_from(w(2)).ok()?,
            },
            KIND_INPUT_RESET => AppEvent::InputReset,
            // 1.20's words are exact: a reserved word that isn't 0, a zero revision or a ticket outside
            // 1..=i32::MAX is no event; [28, 0, 0, 0] is the only 1.17 clear
            KIND_CLEAR_DATA if w(2) != 0 || w(3) != 0 => return None,
            KIND_CLEAR_DATA => match w(1) {
                0 => AppEvent::ClearData,
                ticket => AppEvent::ClearTicket {
                    ticket: valid_ticket(ticket)?,
                },
            },
            KIND_SETTINGS_INFO if w(2) == 0 || w(3) != 0 => return None,
            KIND_SETTINGS_INFO => AppEvent::SettingsInfo {
                kind: u8::try_from(w(1)).ok()?,
                rev: w(2),
            },
            KIND_OWNER_WORK if w(2) != 0 || w(3) != 0 => return None,
            KIND_OWNER_WORK => AppEvent::OwnerWork {
                ticket: valid_ticket(w(1))?,
            },
            KIND_RELEASED if w(1) & !u32::from(VIDEO_RELEASED) > 2 || w(2) != 0 || w(3) != 0 => {
                return None;
            }
            KIND_RELEASED => AppEvent::Released { index: w(1) as u8 },
            KIND_NOTIFY_GONE => AppEvent::NotifyGone {
                id: w(1),
                why: u8::try_from(w(2)).ok()?,
            },
            // 1.22's words are exact too: reserved words 0, the fields in range
            KIND_MEDIA | KIND_NOTIFY_REPLY | KIND_ACTIVITY_TAP | KIND_TILE if w(3) != 0 => {
                return None;
            }
            KIND_MEDIA => {
                let cmd = u8::try_from(w(1)).ok()?;
                crate::media::valid_command(cmd, w(2))
                    .then_some(AppEvent::Media { cmd, arg: w(2) })?
            }
            KIND_NOTIFY_REPLY if w(2) != 0 => return None,
            KIND_NOTIFY_REPLY => AppEvent::NotifyReply { id: w(1) },
            KIND_ACTIVITY_TAP => {
                let (id, i) = (u8::try_from(w(1)).ok()?, u8::try_from(w(2)).ok()?);
                let key = (crate::activity::key::MUTE..=crate::activity::key::END).contains(&i);
                (id < crate::activity::IDS && (i <= 2 || key))
                    .then_some(AppEvent::ActivityTap { id, i })?
            }
            KIND_TILE => {
                let id = u8::try_from(w(1))
                    .ok()
                    .filter(|&l| l < crate::tiles::LOCAL_IDS)?;
                let hold = match w(2) {
                    0 => false,
                    1 => true,
                    _ => return None,
                };
                AppEvent::Tile { id, hold }
            }
            _ => return None,
        })
    }
}

/// A 1.20 ticket: `1..=i32::MAX` (it travels as a positive completion).
fn valid_ticket(t: u32) -> Option<u32> {
    (1..=i32::MAX as u32).contains(&t).then_some(t)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn events_round_trip() {
        let all = [
            AppEvent::Input(InputEvent::Touch {
                id: 2,
                x: -5,
                y: 470,
                phase: TouchPhase::Move,
            }),
            AppEvent::Input(InputEvent::Key {
                code: 'é' as u32,
                down: true,
            }),
            AppEvent::Quit,
            AppEvent::Back,
            AppEvent::Options,
            AppEvent::Visible(true),
            AppEvent::Visible(false),
            AppEvent::Settings { seq: 0 },
            AppEvent::Settings { seq: u32::MAX },
            AppEvent::Keyboard { h: 0 },
            AppEvent::Keyboard { h: 369 },
            AppEvent::Page { page: 1 },
            AppEvent::Page { page: u16::MAX },
            AppEvent::Entry { id: 0 },
            AppEvent::Entry { id: u32::MAX },
            AppEvent::Answer { i: 2 },
            AppEvent::NoteAction,
            AppEvent::Area { h: 0 },
            AppEvent::Area { h: 2037 },
            AppEvent::Open { page: 0 },
            AppEvent::Open { page: 3 },
            AppEvent::Notified { id: 7, action: 0 },
            AppEvent::InputReset,
            AppEvent::ClearData,
            AppEvent::NotifyGone {
                id: 3,
                why: GONE_SWIPED,
            },
            AppEvent::NotifyGone {
                id: u32::MAX,
                why: GONE_OFF,
            },
            AppEvent::Notified {
                id: u32::MAX,
                action: 2,
            },
            AppEvent::SettingsInfo { kind: 13, rev: 7 },
            AppEvent::OwnerWork { ticket: 1 },
            AppEvent::ClearTicket {
                ticket: 0x7fff_ffff,
            },
            AppEvent::Media {
                cmd: crate::media::cmd::SEEK,
                arg: 90_000,
            },
            AppEvent::Media {
                cmd: crate::media::cmd::REPEAT,
                arg: 1,
            },
            AppEvent::NotifyReply { id: u32::MAX },
            AppEvent::Released { index: 0 },
            AppEvent::Released { index: 2 },
            AppEvent::Released {
                index: VIDEO_RELEASED | 2,
            },
            AppEvent::ActivityTap { id: 3, i: 2 },
            AppEvent::ActivityTap {
                id: 0,
                i: crate::activity::key::END,
            },
            AppEvent::Tile { id: 0, hold: true },
            AppEvent::Tile { id: 3, hold: false },
        ];
        for e in all {
            assert_eq!(AppEvent::decode(&e.encode()), Some(e));
        }
        assert_eq!(AppEvent::decode(&[0; EVENT_LEN]), None);
        let mut big_page = AppEvent::Page { page: 0 }.encode();
        big_page[6] = 1; // page 65536
        assert_eq!(AppEvent::decode(&big_page), None);
        let mut big_answer = AppEvent::Answer { i: 0 }.encode();
        big_answer[6] = 1;
        assert_eq!(AppEvent::decode(&big_answer), None);
        // 1.7's retired kinds and 1.19's Alarm (8) are not events any more
        for kind in [8u8, 11, 13, 14, 15] {
            let mut b = [0; EVENT_LEN];
            b[0] = kind;
            assert_eq!(AppEvent::decode(&b), None, "kind {kind}");
        }
    }

    #[test]
    fn the_shell_version_word() {
        let this = ShellVersion::THIS;
        assert_eq!(
            this.encode(),
            0x3_011b,
            "1.27 with SHELL_CALL_KEYS and SHELL_HISTORY"
        );
        assert!(
            this.has(SHELL_CALL_KEYS),
            "this build draws the call keys (TP5)"
        );
        assert!(this.has(SHELL_HISTORY), "and keeps the history (TP10)");
        assert_eq!(ShellVersion::decode(this.encode()), Some(this));
        let keys = ShellVersion {
            features: SHELL_CALL_KEYS,
            ..this
        };
        assert_eq!(keys.encode(), 0x1_011b);
        assert!(
            ShellVersion::decode(keys.encode())
                .unwrap()
                .has(SHELL_CALL_KEYS)
        );
        // the top feature bit is cut: the completion never reads as an error
        let all = ShellVersion {
            features: u16::MAX,
            ..this
        };
        assert!(all.encode() > 0);
        assert_eq!(ShellVersion::decode(all.encode()).unwrap().features, 0x7fff);
        assert_eq!(ShellVersion::decode(-5), None);
    }

    #[test]
    fn events_of_1_22_are_exact_and_only_for_1_22_clients() {
        let ev = |w: [u32; 4]| {
            let mut b = [0u8; EVENT_LEN];
            for (i, v) in w.iter().enumerate() {
                b[i * 4..i * 4 + 4].copy_from_slice(&v.to_le_bytes());
            }
            AppEvent::decode(&b)
        };
        assert_eq!(ev([23, 2, 0, 0]), Some(AppEvent::Media { cmd: 2, arg: 0 }));
        assert_eq!(ev([24, 9, 0, 0]), Some(AppEvent::NotifyReply { id: 9 }));
        for bad in [
            [23, 0, 0, 0], // no command
            [23, 8, 0, 0], // past REPEAT
            [23, 1, 5, 0], // PLAY with an arg
            [23, 6, 2, 0], // SHUFFLE 2
            [23, 5, 1, 1], // a reserved word
            [24, 1, 1, 0],
            [25, 4, 0, 0],    // activity id past 3
            [25, 0, 3, 0],    // a third button
            [25, 0, 0x14, 0], // past End
            [25, 0x100, 0, 0],
            [26, 4, 0, 0], // local id past 3
            [26, 0, 2, 0], // hold 2
            [26, 0, 0, 1],
        ] {
            assert_eq!(ev(bad), None, "{bad:?}");
        }
        assert_eq!(AppEvent::Tile { id: 1, hold: false }.needs_minor(), 22);
        assert_eq!(AppEvent::Released { index: 1 }.needs_minor(), 26);
        // DP5: NV12 1080p: 1920 is a multiple of 64; XRGB 540 lines round up to 64 bytes
        assert_eq!(video_stride(VIDEO_NV12, 1920), 1920);
        assert_eq!(video_bytes(VIDEO_NV12, 1920, 1080), 1920 * 1620);
        assert_eq!(video_stride(VIDEO_NV12, 1278), 1280);
        assert_eq!(video_stride(VIDEO_XRGB8888, 1078), 4352);
        assert_eq!(video_bytes(VIDEO_XRGB8888, 1078, 4), 4352 * 4);
        // DP5: Venus's 1080p picture (1088 rows of Y), and what the display refuses
        let v = VideoShare {
            stride: 1920,
            lines: 1088,
            x: 0,
            y: 0,
            w: 1920,
            h: 1080,
        };
        assert_eq!(VideoShare::from_bytes(&v.to_bytes()), Some(v));
        for bad in [
            VideoShare { stride: 1900, ..v },
            VideoShare { lines: 1079, ..v },
            VideoShare { x: 2, ..v },
            VideoShare { y: 10, ..v },
            VideoShare { w: 1919, ..v },
            VideoShare { h: 8, ..v },
            VideoShare {
                x: u32::MAX - 1,
                ..v
            },
        ] {
            assert_eq!(VideoShare::from_bytes(&bad.to_bytes()), None, "{bad:?}");
        }
        assert_eq!(VideoShare::from_bytes(&v.to_bytes()[..20]), None);
        assert_eq!(AppEvent::NotifyReply { id: 1 }.needs_minor(), 22);
        assert_eq!(AppEvent::Media { cmd: 1, arg: 0 }.needs_minor(), 22);
        assert_eq!(AppEvent::ActivityTap { id: 0, i: 0 }.needs_minor(), 22);
        let call = |action| AppEvent::Notified { id: 1, action }.needs_minor();
        assert_eq!(
            (
                call(crate::page::CALL_ANSWER),
                call(crate::page::CALL_REJECT),
                call(1),
                call(0)
            ),
            (22, 22, 0, 0)
        );
        assert!(VERSION.1 >= 22);
    }

    #[test]
    fn entry_event_wire_format() {
        let bytes = [12, 0, 0, 0, 0x78, 0x56, 0x34, 0xe2, 0, 0, 0, 0, 0, 0, 0, 0];
        let event = AppEvent::Entry { id: 0xe2345678 };
        assert_eq!(event.encode(), bytes);
        assert_eq!(AppEvent::decode(&bytes), Some(event));
    }

    #[test]
    fn entry_icons_decode() {
        assert_eq!(decode_entry_icon(&[]), Ok((0, 0, &[][..])));
        // A 2 x 1 icon: preserve straight alpha and little-endian channel bytes, including transparent pixels.
        let bytes = [2, 0, 1, 0, 0x33, 0x22, 0x11, 0x80, 0xff, 0xff, 0xff, 0];
        assert_eq!(decode_entry_icon(&bytes), Ok((2, 1, &bytes[4..])));
        let mut largest = [0u8; 4 + 128 * 128 * 4];
        largest[..4].copy_from_slice(&[128, 0, 128, 0]);
        assert_eq!(decode_entry_icon(&largest), Ok((128, 128, &largest[4..])));
    }

    #[test]
    fn malformed_entry_icons_are_rejected() {
        for bytes in [&[1][..], &[1, 0], &[1, 0, 1]] {
            assert_eq!(decode_entry_icon(bytes), Err(EntryIconError));
        }
        for (w, h) in [
            (0u16, 1u16),
            (1, 0),
            (129, 1),
            (1, 129),
            (u16::MAX, u16::MAX),
        ] {
            let mut bytes = [0; 8];
            bytes[..2].copy_from_slice(&w.to_le_bytes());
            bytes[2..4].copy_from_slice(&h.to_le_bytes());
            assert_eq!(decode_entry_icon(&bytes), Err(EntryIconError));
        }
        let bytes = [1, 0, 1, 0, 0, 0, 0, 0, 0];
        for len in [4, 5, 6, 7, 9] {
            assert_eq!(decode_entry_icon(&bytes[..len]), Err(EntryIconError));
        }
    }
}
