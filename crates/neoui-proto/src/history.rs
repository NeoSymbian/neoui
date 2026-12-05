// SPDX-License-Identifier: Apache-2.0
//! (TP10) The notification history: the cards the user swiped away, cleared, or turned off with their app or
//! channel in the last 24 hours, newest first, at most [`CAP`]. The shell keeps it in `C:\private\e0002001\history.dat`
//! ([`History::encode`]) so it outlives a restart, and the shade's History sheet lists it ([`History::rows`]).
//!
//! A card marked `NOTIFY_PRIVATE` is kept without its content: only its app, id, page, channel and time (the sheet
//! writes "Content hidden" as the lock screen does).
//!
//! File: `1:b` (the version), then per entry `len:h, Notification[len], app:s16, name:s48, gone_at:q, why:b`.

use alloc::string::String;
use alloc::vec::Vec;

use crate::i18n::{Lang, tr};
use crate::ipc::KEY_MAX;
use crate::page::{NOTIFICATION_MAX, NOTIFY_PRIVATE, Notification};

/// Why a card left the shade ([`Entry::why`]).
pub mod why {
    /// Swiped away.
    pub const SWIPED: u8 = 0;
    /// Clear all.
    pub const CLEARED: u8 = 1;
    /// Its app or channel was turned off (TP4's policy).
    pub const OFF: u8 = 2;
    pub(crate) const LAST: u8 = OFF;
}

/// How long an entry is kept.
pub const KEEP_MS: u64 = 24 * 3_600_000;
/// The most entries; the oldest goes first.
pub const CAP: usize = 100;
/// The longest app name kept, in bytes.
pub const NAME_MAX: usize = 48;
const VERSION: u8 = 1;
/// The largest file [`History::encode`] writes.
pub const FILE_MAX: usize = 1 + CAP * (2 + NOTIFICATION_MAX + 1 + KEY_MAX + 1 + NAME_MAX + 8 + 1);

/// One card that went.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Entry {
    /// The app's key (`apps::App::key`) and its name (English; the sheet translates it).
    pub app: String,
    pub name: String,
    /// The card as it was (a private one without its content).
    pub card: Notification,
    /// When it went, unix ms.
    pub gone_at: u64,
    /// One of [`why`].
    pub why: u8,
}

/// The entries, newest first.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct History {
    pub entries: Vec<Entry>,
}

/// One row of the History sheet.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Row {
    /// The card's title (the app's name when it has none or is private).
    pub title: String,
    /// "App · the newest line of its text", or "Content hidden" for a private card.
    pub subtitle: String,
    /// Its time as the shade writes it.
    pub time: String,
    /// It went today (local time): the Today section, else Earlier.
    pub today: bool,
}

impl History {
    /// App `app` (`name`)'s card `card` went at `gone_at` (unix ms) for `why`.
    pub fn record(&mut self, app: &str, name: &str, card: &Notification, gone_at: u64, why: u8) {
        let card = if card.flags & NOTIFY_PRIVATE != 0 {
            Notification {
                id: card.id,
                page: card.page,
                flags: NOTIFY_PRIVATE,
                channel: card.channel,
                when: card.when,
                ..Notification::default()
            }
        } else {
            card.clone()
        };
        self.entries.insert(
            0,
            Entry {
                app: clip(app, KEY_MAX).into(),
                name: clip(name, NAME_MAX).into(),
                card,
                gone_at,
                why,
            },
        );
        self.entries.truncate(CAP);
    }

    /// Drops what is older than [`KEEP_MS`] at `now_ms`; whether any went.
    pub fn prune(&mut self, now_ms: u64) -> bool {
        let n = self.entries.len();
        self.entries
            .retain(|e| now_ms.saturating_sub(e.gone_at) <= KEEP_MS);
        n != self.entries.len()
    }

    /// Drops app `app`'s entries (its data was cleared); whether any went.
    pub fn forget(&mut self, app: &str) -> bool {
        let n = self.entries.len();
        self.entries.retain(|e| e.app != app);
        n != self.entries.len()
    }

    /// The saved form (an entry whose card can't be encoded is left out).
    #[must_use]
    pub fn encode(&self) -> Vec<u8> {
        let mut w = alloc::vec![VERSION];
        for e in &self.entries {
            let Ok(card) = e.card.encode() else { continue };
            w.extend_from_slice(&(card.len() as u16).to_le_bytes());
            w.extend_from_slice(&card);
            put_s(&mut w, &e.app);
            put_s(&mut w, &e.name);
            w.extend_from_slice(&e.gone_at.to_le_bytes());
            w.push(e.why);
        }
        w
    }

    /// The saved form back; `None` when damaged (or another version).
    #[must_use]
    pub fn decode(b: &[u8]) -> Option<Self> {
        let mut r = Reader(b);
        if b.len() > FILE_MAX || r.b()? != VERSION {
            return None;
        }
        let mut entries = Vec::new();
        while !r.0.is_empty() {
            let n = u16::from_le_bytes([r.b()?, r.b()?]);
            let card = Notification::decode(r.take(usize::from(n))?).ok()?;
            let app = r.s(KEY_MAX)?;
            let name = r.s(NAME_MAX)?;
            let t = r.take(8)?;
            let gone_at = u64::from_le_bytes([t[0], t[1], t[2], t[3], t[4], t[5], t[6], t[7]]);
            let why = r.b()?;
            if app.is_empty() || why > why::LAST || entries.len() == CAP {
                return None;
            }
            entries.push(Entry {
                app,
                name,
                card,
                gone_at,
                why,
            });
        }
        Some(Self { entries })
    }

    /// The sheet's rows at `now_ms` (the zone's `offset_s`, 24-hour or not), in the entries' order.
    #[must_use]
    pub fn rows(&self, lang: Lang, now_ms: u64, offset_s: i32, h24: bool) -> Vec<Row> {
        let day = |ms: u64| ((ms / 1000) as i64 + i64::from(offset_s)).div_euclid(86_400);
        self.entries
            .iter()
            .map(|e| {
                let name = tr(lang, &e.name);
                let c = &e.card;
                let (title, subtitle) = if c.flags & NOTIFY_PRIVATE != 0 {
                    (name.into(), tr(lang, "Content hidden").into())
                } else {
                    let newest = c.text.rsplit('\n').next().unwrap_or("");
                    let title = if c.title.is_empty() { name } else { &c.title };
                    let subtitle = if newest.is_empty() {
                        name.into()
                    } else {
                        alloc::format!("{name} · {newest}")
                    };
                    (title.into(), subtitle)
                };
                let when = if c.when == 0 { e.gone_at } else { c.when };
                Row {
                    title,
                    subtitle,
                    time: crate::shade::when_text(when, now_ms, offset_s, h24),
                    today: day(e.gone_at) == day(now_ms),
                }
            })
            .collect()
    }
}

/// `s` cut to at most `max` bytes on a character boundary.
fn clip(s: &str, max: usize) -> &str {
    let mut end = s.len().min(max);
    while !s.is_char_boundary(end) {
        end -= 1;
    }
    &s[..end]
}

fn put_s(w: &mut Vec<u8>, s: &str) {
    w.push(s.len() as u8);
    w.extend_from_slice(s.as_bytes());
}

struct Reader<'a>(&'a [u8]);

impl<'a> Reader<'a> {
    fn take(&mut self, n: usize) -> Option<&'a [u8]> {
        if n > self.0.len() {
            return None;
        }
        let (head, rest) = self.0.split_at(n);
        self.0 = rest;
        Some(head)
    }
    fn b(&mut self) -> Option<u8> {
        Some(self.take(1)?[0])
    }
    fn s(&mut self, max: usize) -> Option<String> {
        let n = usize::from(self.b()?);
        if n > max {
            return None;
        }
        core::str::from_utf8(self.take(n)?).ok().map(String::from)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec;

    const NOW: u64 = 1_795_691_635_000;

    fn card(id: u32, title: &str, text: &str) -> Notification {
        Notification {
            id,
            title: title.into(),
            text: text.into(),
            page: 2,
            when: NOW - 60_000,
            ..Notification::default()
        }
    }

    #[test]
    fn round_trip_newest_first() {
        let mut h = History::default();
        h.record(
            "messages",
            "Messages",
            &card(1, "Ava", "Hi\nSee you at 7"),
            NOW - 5_000,
            why::SWIPED,
        );
        let mut full = card(2, "Copying", "768 MB of 1.2 GB");
        full.actions = vec!["Cancel".into()];
        full.progress = Some(64);
        full.group = "copy".into();
        h.record("files", "Files", &full, NOW, why::CLEARED);
        assert_eq!(h.entries[0].card.id, 2, "newest first");
        let b = h.encode();
        assert!(b.len() <= FILE_MAX);
        assert_eq!(History::decode(&b), Some(h.clone()));
        assert_eq!(History::decode(&[VERSION]), Some(History::default()));
    }

    #[test]
    fn prune_after_a_day_and_forget_an_app() {
        let mut h = History::default();
        h.record(
            "clock",
            "Clock",
            &card(1, "Alarm", ""),
            NOW - KEEP_MS - 1,
            why::OFF,
        );
        h.record(
            "files",
            "Files",
            &card(2, "Done", ""),
            NOW - KEEP_MS,
            why::SWIPED,
        );
        h.record("clock", "Clock", &card(3, "Timer", ""), NOW, why::SWIPED);
        assert!(h.prune(NOW));
        assert_eq!(h.entries.len(), 2);
        assert!(!h.prune(NOW));
        assert!(h.forget("clock"));
        assert_eq!(h.entries.len(), 1);
        assert_eq!(h.entries[0].app, "files");
    }

    #[test]
    fn capped_at_100_oldest_dropped() {
        let mut h = History::default();
        for i in 0..CAP as u32 + 5 {
            h.record("kit", "UI kit", &card(i, "x", "y"), NOW, why::CLEARED);
        }
        assert_eq!(h.entries.len(), CAP);
        assert_eq!(h.entries[0].card.id, CAP as u32 + 4);
        assert_eq!(h.entries[CAP - 1].card.id, 5);
        // a full history still fits the file and comes back
        assert_eq!(History::decode(&h.encode()), Some(h));
    }

    #[test]
    fn a_private_card_is_kept_without_its_content() {
        let mut h = History::default();
        let mut secret = card(7, "Ava Lindqvist", "The code is 4417");
        secret.flags = NOTIFY_PRIVATE;
        secret.initials = "AL".into();
        secret.group = "+37491000000".into();
        secret.actions = vec!["Reply".into()];
        h.record("messages", "Messages", &secret, NOW, why::SWIPED);
        let b = h.encode();
        for leak in ["Ava", "4417", "AL", "+374", "Reply"] {
            assert!(
                !b.windows(leak.len()).any(|w| w == leak.as_bytes()),
                "{leak} saved"
            );
        }
        let e = &History::decode(&b).unwrap().entries[0];
        assert_eq!((e.card.id, e.card.page), (7, 2), "still opens its page");
        let row = &h.rows(Lang::En, NOW, 0, true)[0];
        assert_eq!(
            (row.title.as_str(), row.subtitle.as_str()),
            ("Messages", "Content hidden")
        );
        let row = &h.rows(Lang::Ru, NOW, 0, true)[0];
        assert_eq!(row.subtitle, "Содержимое скрыто");
    }

    #[test]
    fn damaged_files_are_refused() {
        let mut h = History::default();
        h.record(
            "phone",
            "Phone",
            &card(1, "Missed call", "Ben"),
            NOW,
            why::SWIPED,
        );
        let b = h.encode();
        // every cut short (but the bare version byte: an empty history)
        for n in (0..b.len()).filter(|&n| n != 1) {
            assert_eq!(History::decode(&b[..n]), None, "cut at {n}");
        }
        let mut bad = b.clone();
        bad[0] = 9;
        assert_eq!(History::decode(&bad), None, "another version");
        let mut bad = b.clone();
        *bad.last_mut().unwrap() = 3;
        assert_eq!(History::decode(&bad), None, "an unknown why");
        let mut bad = b.clone();
        bad.push(0);
        assert_eq!(History::decode(&bad), None, "trailing bytes");
        let mut big = alloc::vec![VERSION];
        for _ in 0..=CAP {
            big.extend_from_slice(&b[1..]);
        }
        assert_eq!(History::decode(&big), None, "more than CAP");
    }

    #[test]
    fn rows_split_today_and_earlier() {
        let mut h = History::default();
        // 1_795_691_635 is 11:13:55 UTC: at +4 h, 15:13 local; 16 h ago was yesterday
        h.record(
            "clock",
            "Clock",
            &card(1, "", "Alarm"),
            NOW - 16 * 3_600_000,
            why::SWIPED,
        );
        h.record(
            "messages",
            "Messages",
            &card(2, "Ava", "Hi\nLate"),
            NOW - 3_600_000,
            why::SWIPED,
        );
        let rows = h.rows(Lang::En, NOW, 14_400, true);
        assert_eq!(rows[0].title, "Ava");
        assert_eq!(rows[0].subtitle, "Messages · Late");
        assert!(rows[0].today);
        assert_eq!(rows[1].title, "Clock", "no title: the app's name");
        assert!(!rows[1].today);
    }
}
