// SPDX-License-Identifier: Apache-2.0
//! (D8) The clipboard notice (`privacy.clip_notice`, set2-privacy): after an app's nonempty `ipc::CLIP_GET` the shell
//! shows a toast naming the app, "Browser read the clipboard". The reader is named by its process's secure ID, never
//! by what the app says it is, and the toast never holds the clipboard's text. Repeated reads by one app within
//! [`COOLDOWN_MS`] get one toast (later reads don't extend it); readers waiting behind another toast queue.

use crate::i18n::{Lang, tr};
use alloc::string::String;
use alloc::vec::Vec;

/// One toast per reader in this long.
pub const COOLDOWN_MS: u64 = 3_000;
/// At most this many readers are remembered (cooling down) or waiting.
pub const READERS: usize = 8;

#[derive(Debug, Default)]
pub struct ClipNotices {
    /// Readers that had a toast: their SID and when their cooldown ends.
    recent: Vec<(u32, u64)>,
    /// Toasts waiting for the toast slot, oldest first.
    pending: Vec<String>,
}

impl ClipNotices {
    /// App `sid` read the clipboard at `now_ms`: true when it gets a toast (queued in `lang`, see
    /// [`Self::take_next`]).
    pub fn read(&mut self, lang: Lang, sid: u32, now_ms: u64) -> bool {
        self.recent.retain(|&(_, until)| until > now_ms);
        if self.recent.iter().any(|&(s, _)| s == sid) {
            return false;
        }
        if self.recent.len() == READERS {
            self.recent.remove(0);
        }
        self.recent.push((sid, now_ms + COOLDOWN_MS));
        if self.pending.len() == READERS {
            self.pending.remove(0);
        }
        self.pending.push(reader_text(lang, sid));
        true
    }

    /// The next toast's text, once the toast slot is free.
    pub fn take_next(&mut self) -> Option<String> {
        (!self.pending.is_empty()).then(|| self.pending.remove(0))
    }

    /// A toast taken but never seen (another toast replaced it before a frame showed it): first in line again.
    pub fn requeue(&mut self, text: String) {
        if self.pending.len() == READERS {
            self.pending.pop();
        }
        self.pending.insert(0, text);
    }

    /// The notice was turned off: waiting toasts go.
    pub fn clear(&mut self) {
        self.pending.clear();
    }
}

/// Secure IDs more than one EXE has: no one app can be named. LEGACY.EXE (NeoSymbian/legacy `host/legacy.mmp`, the
/// old apps' bridge) shares 0xE0002006 with NEOKIT.EXE.
const SHARED_SIDS: &[u32] = &[0xE000_2006];

/// "Files read the clipboard" for a ROM app's SID; any other process, or a shared SID, is "An app".
#[must_use]
pub fn reader_text(lang: Lang, sid: u32) -> String {
    let anyone = || tr(lang, "An app read the clipboard").into();
    if SHARED_SIDS.contains(&sid) {
        return anyone();
    }
    match crate::apps::APPS
        .iter()
        .find(|a| crate::apps::sid(a.key) == Some(sid))
    {
        Some(a) => tr(lang, "{app} read the clipboard").replace("{app}", tr(lang, a.name)),
        None => anyone(),
    }
}

/// The deadline of a toast not shown yet: none. Its time starts when a frame with it reaches the screen.
pub const UNSEEN: u64 = u64::MAX;

/// How long the main loop may sleep for a toast that ends at `until_ms` (`e32::time::millis`), in microseconds: 0 once
/// it is due, `None` while it waits to be shown ([`UNSEEN`]: a covered toast never asks for a busy wake).
#[must_use]
pub fn toast_wake_us(until_ms: u64, now_ms: u64) -> Option<u64> {
    (until_ms != UNSEEN).then(|| until_ms.saturating_sub(now_ms).saturating_mul(1000))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_unseen_toast_asks_for_no_wake() {
        assert_eq!(toast_wake_us(UNSEEN, 0), None);
        assert_eq!(
            toast_wake_us(UNSEEN, u64::MAX - 1),
            None,
            "not even long after"
        );
        assert_eq!(toast_wake_us(5_000, 2_000), Some(3_000_000));
        assert_eq!(toast_wake_us(5_000, 9_000), Some(0), "due");
        assert_eq!(
            toast_wake_us(u64::MAX - 1, 0),
            Some(u64::MAX),
            "no overflow"
        );
    }

    const BROWSER: u32 = 0xE000_7001;
    const FILES: u32 = 0xE000_6001;

    #[test]
    fn one_toast_per_reader_per_cooldown() {
        let mut n = ClipNotices::default();
        assert!(n.read(Lang::En, BROWSER, 1000));
        assert!(!n.read(Lang::En, BROWSER, 2000)); // within 3 s, and it doesn't extend the cooldown
        assert!(n.read(Lang::En, FILES, 2500)); // another reader queues
        assert!(n.read(Lang::En, BROWSER, 4000)); // A/B/A: the first cooldown ended at 4000
        assert_eq!(n.take_next().as_deref(), Some("Browser read the clipboard"));
        assert_eq!(n.take_next().as_deref(), Some("Files read the clipboard"));
        assert_eq!(n.take_next().as_deref(), Some("Browser read the clipboard"));
        assert_eq!(n.take_next(), None);
        // replaced before it showed: it comes back first
        assert!(n.read(Lang::En, FILES, 9000));
        n.requeue("Browser read the clipboard".into());
        assert_eq!(n.take_next().as_deref(), Some("Browser read the clipboard"));
        assert_eq!(n.take_next().as_deref(), Some("Files read the clipboard"));
    }

    #[test]
    fn unknown_readers_and_bounds() {
        assert_eq!(
            reader_text(Lang::En, 0x1234_5678),
            "An app read the clipboard"
        );
        // the kit gallery and the old apps' bridge share a SID
        assert_eq!(
            reader_text(Lang::En, 0xE000_2006),
            "An app read the clipboard"
        );
        let mut n = ClipNotices::default();
        for sid in 0..20 {
            assert!(n.read(Lang::En, sid, 0));
        }
        assert!(n.recent.len() <= READERS && n.pending.len() <= READERS);
        n.clear();
        assert_eq!(n.take_next(), None);
        // a reader that fell out of the table is a new reader again
        assert!(n.read(Lang::En, 0, 1));
    }
}
