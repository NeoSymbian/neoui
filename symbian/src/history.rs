// SPDX-License-Identifier: GPL-3.0-only
//! (TP10) The notification history in SYSSTART (the model is [`neoui_proto::history`]): the cards the user swiped
//! away, cleared, or turned off with their app or channel, kept 24 hours in [`PATH`] so they outlive a restart; the
//! shade's History sheet and Settings' `ACTION_OPEN_HISTORY`. A child of `host`: it records where the host removes
//! cards. Cards an app takes back itself (an empty NOTIFY, NOTIFY_CLEAR, its process ending) and the per-app cap's
//! eviction aren't the user's doing and aren't kept.

use super::{Host, unix_ms};
use alloc::vec::Vec;
use e32::dprintln;
use e32::fs::{File, Fs, mode};
use e32::server::Message;
use e32::sys::err;
use neoui_proto::apps;
use neoui_proto::history::{FILE_MAX, History};
use neoui_proto::page::Notification;
use neoui_proto::settings::{Caller, access, kerr};

/// The history across restarts.
const PATH: &str = "C:\\private\\e0002001\\history.dat";
/// The file a save writes first, then puts in [`PATH`]'s place.
const STAGING: &str = "C:\\private\\e0002001\\history.tmp";
/// A damaged history, kept as it was (the last one only).
const DAMAGED: &str = "C:\\private\\e0002001\\history.bad";
/// Saves at most this often (a Clear all of many cards is one save).
const SAVE_EVERY_MS: u64 = 1000;
/// A failed save or read is tried again after this long.
const RETRY_MS: u64 = 30_000;
/// Entries past 24 hours go this often.
const PRUNE_EVERY_MS: u64 = 60_000;

/// The host's TP10 state.
pub struct Saved {
    pub list: History,
    /// The saved history was read (or there is none, or a damaged one was kept aside): until then nothing is saved,
    /// so a failed read never costs what was kept.
    loaded: bool,
    /// Changed since the last save.
    dirty: bool,
    /// Changed since the sheet was last given it.
    pub changed: bool,
    /// Settings asked for the sheet (`ACTION_OPEN_HISTORY`).
    pub open: bool,
    /// The sheet was up at the last frame (for the log).
    pub shown: bool,
    /// When (ms) the next save or read may run, and the next prune.
    next_io: u64,
    next_prune: u64,
}

impl Saved {
    /// The saved history; read again later if that failed.
    pub fn boot() -> Self {
        let mut s = Self {
            list: History::default(),
            loaded: false,
            dirty: false,
            changed: true,
            open: false,
            shown: false,
            next_io: 0,
            next_prune: 0,
        };
        s.load();
        s
    }

    /// Read the saved history, if it isn't yet; what was recorded meanwhile stays in front of it. A damaged one is kept
    /// aside (`history.bad`) and the history starts empty; an unreadable one is tried again later.
    fn load(&mut self) {
        if self.loaded {
            return;
        }
        // `Ok(None)`: over the cap, damaged
        let read = || -> Result<Option<Vec<u8>>, i32> {
            let fs = Fs::connect()?;
            let f = File::open(&fs, PATH, mode::READ | mode::SHARE_READERS_ONLY)?;
            let Some(size) = usize::try_from(f.size()?).ok().filter(|n| *n <= FILE_MAX) else {
                return Ok(None);
            };
            let mut b = alloc::vec![0; size];
            // a short read is a failed one, never taken as the history
            if f.read_at(0, &mut b)? != size {
                return Err(kerr::CORRUPT);
            }
            Ok(Some(b))
        };
        let decoded = match read() {
            Ok(b) => b.and_then(|b| History::decode(&b)),
            Err(err::KERR_NOT_FOUND | err::KERR_PATH_NOT_FOUND) => Some(History::default()),
            Err(e) => {
                dprintln!("neoui: history file unreadable ({}), trying again", e);
                return;
            }
        };
        // never saved over: a damaged file is kept aside first, and until it is nothing is saved
        let saved = match decoded {
            Some(h) => h,
            None => match Fs::connect().and_then(|fs| fs.replace_file(PATH, DAMAGED)) {
                Ok(()) => {
                    dprintln!("neoui: history file damaged, kept as history.bad");
                    History::default()
                }
                Err(e) => {
                    dprintln!(
                        "neoui: history file damaged and can't be kept aside ({})",
                        e
                    );
                    return;
                }
            },
        };
        let n = saved.entries.len();
        self.list.entries.extend(saved.entries);
        self.list.entries.truncate(neoui_proto::history::CAP);
        self.loaded = true;
        self.changed = true;
        dprintln!("neoui: history read ({} entries)", n);
    }

    /// Write the history to [`STAGING`], flushed and closed, which then replaces [`PATH`] in one file-server
    /// operation: a failed save leaves the last history whole.
    fn save(&self) -> Result<(), i32> {
        let bytes = self.list.encode();
        let fs = Fs::connect()?;
        for dir in ["C:\\private\\", "C:\\private\\e0002001\\"] {
            match fs.mkdir(dir) {
                Ok(()) | Err(err::KERR_ALREADY_EXISTS) => {}
                Err(e) => return Err(e),
            }
        }
        {
            let f = File::replace(&fs, STAGING, mode::SHARE_EXCLUSIVE)?;
            f.write(&bytes)?;
            f.flush()?;
        }
        fs.replace_file(STAGING, PATH)
    }

    /// The history changed: the sheet's rows, and a save.
    pub fn touch(&mut self) {
        self.dirty = true;
        self.changed = true;
    }

    /// Every frame (`now_ms` monotonic): entries past 24 hours go, a pending save runs (at most once a second),
    /// a failed read is tried again.
    pub fn frame(&mut self, now_ms: u64) {
        if now_ms >= self.next_prune {
            self.next_prune = now_ms + PRUNE_EVERY_MS;
            if self.list.prune(unix_ms()) {
                self.touch();
            }
        }
        if now_ms < self.next_io || !(self.dirty || !self.loaded) {
            return;
        }
        self.load();
        if !self.loaded {
            self.next_io = now_ms + RETRY_MS;
            return;
        }
        if self.dirty {
            self.flush_at(now_ms);
        }
    }

    fn flush_at(&mut self, now_ms: u64) {
        match self.save() {
            Ok(()) => {
                self.dirty = false;
                self.next_io = now_ms + SAVE_EVERY_MS;
            }
            Err(e) => {
                dprintln!("neoui: history save failed ({})", e);
                self.next_io = now_ms + RETRY_MS;
            }
        }
    }

    /// Before a restart or power-off: a pending save now.
    pub fn flush(&mut self) {
        if self.dirty && self.loaded {
            self.flush_at(e32::time::millis());
        }
    }
}

impl Host {
    /// App `key`'s card `n` left the shade by the user's hand (`neoui_proto::history::why`).
    pub(super) fn remember(&mut self, key: &str, n: &Notification, why: u8) {
        let name = apps::find(key).map_or(key, |a| a.name);
        self.history.list.record(key, name, n, unix_ms(), why);
        self.history.touch();
    }

    /// App `key`'s data was cleared (Settings → Apps → Clear data): its entries go too.
    pub(super) fn forget_history(&mut self, key: &str) {
        if self.history.list.forget(key) {
            dprintln!("neoui: history of {} cleared", key);
            self.history.touch();
        }
    }

    /// The sheet's Clear all.
    pub fn clear_history(&mut self) {
        let n = self.history.list.entries.len();
        self.history.list.entries.clear();
        self.history.touch();
        dprintln!("neoui: history cleared ({} entries)", n);
    }

    /// A tap on the entry of app `key`'s card `id` that went at `gone_at`: the card's own tap (its app on its page,
    /// told `Notified { id, action: 0 }`), as if it were still in the shade.
    pub fn open_history_entry(&mut self, key: &str, id: u32, gone_at: u64, now_ms: u64) {
        let Some(e) = self
            .history
            .list
            .entries
            .iter()
            .find(|e| e.app == key && e.card.id == id && e.gone_at == gone_at)
        else {
            return;
        };
        let Some(key) = apps::find(&e.app).map(|a| a.key) else {
            return;
        };
        let card = e.card.clone();
        dprintln!("neoui: history opens {} card {}", key, id);
        self.open_card(key, card, 0, now_ms);
    }

    /// `SETTINGS_ACTION` `ACTION_OPEN_HISTORY`: Settings only, an empty request; the sheet comes up at the next frame.
    pub(super) fn open_history_action(&mut self, key: &str, m: &Message) -> i32 {
        if access::caller(key, m.client_sid()) != Caller::Settings {
            return kerr::PERMISSION_DENIED;
        }
        match m.des_len(1) {
            Ok(0) => {}
            Ok(_) | Err(_) => return kerr::ARGUMENT,
        }
        dprintln!("neoui: settings opens the history");
        self.history.open = true;
        0
    }
}
