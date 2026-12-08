// SPDX-License-Identifier: Apache-2.0
//! The Settings app's questions before a step that can't be undone (SE4a), and what an app's Clear data deletes. They
//! are here so a test can check each one fits the shell's dialog (`page::Query`, at most `page::QUERY_MAX` bytes).
//! The questions come in the UI language; `clear_what`/`scope_what` are English, for the caller to put in it.

use crate::i18n::{Lang, tr};
use crate::ipc;
use alloc::string::String;

/// What an app's Clear data deletes, `""` when it has no such row: the app clears its own
/// ([`crate::apps::clears_data`]), or MODEMD clears Phone's call history and Messages' texts, which it owns.
#[must_use]
pub fn clear_what(key: &str) -> &'static str {
    match key {
        "clock" => "Alarms, timers, stopwatch, world clocks, its settings",
        "phone" => "The call history (contacts stay)",
        "messages" => "Every message but blocked senders'",
        k if crate::apps::clears_data(k) => "Its data and its own settings",
        _ => "",
    }
}

/// Stop: the row says what may be lost.
#[must_use]
pub fn stop(lang: Lang, name: &str) -> String {
    tr(lang, "Stop {name}?").replace("{name}", name)
}

/// Clear data for the app called `name` with screen key `key`.
#[must_use]
pub fn clear(lang: Lang, name: &str, key: &str) -> String {
    delete(lang, name, clear_what(key))
}

/// "Delete {name} data? {what}. This can't be undone."
fn delete(lang: Lang, name: &str, what: &str) -> String {
    tr(lang, "Delete {name} data? {what}. This can't be undone.")
        .replace("{what}", tr(lang, what))
        .replace("{name}", name)
}

/// D4: what a confirmed clear of `scope` (INFO 8's `clear_scope`, `wire::scope` bits) deletes; `""` for a scope no
/// owner here offers (no row).
#[must_use]
pub fn scope_what(scope: u32) -> &'static str {
    use super::wire::scope;
    match scope {
        scope::LOGS => "The kernel logs it saved (other files in Logs stay)",
        scope::CALL_LOG => "The call history (contacts stay)",
        x if x == scope::CACHE | scope::FILES_INDEX => {
            "Recent files, favourites and the search index (your files stay)"
        }
        x if x == scope::CLOCK | scope::PREFERENCES => {
            "Alarms, timers, stopwatch, world clocks, its settings"
        }
        x if x == scope::CALENDAR | scope::PREFERENCES => "Events, to-dos and its settings",
        scope::BROWSER => "History, cookies, site data and cache (bookmarks and downloads stay)",
        _ => "",
    }
}

/// D4: the question before a confirmed clear of `scope` for the app called `name`.
#[must_use]
pub fn clear_scope(lang: Lang, name: &str, scope: u32) -> String {
    delete(lang, name, scope_what(scope))
}

/// Reset ([`ipc::RESET_NETWORK`] or [`ipc::RESET_SETTINGS`]): set2-reset-query's question first ("Reset settings?"), then
/// what goes and what stays.
#[must_use]
pub fn reset(lang: Lang, what: u8) -> &'static str {
    tr(lang, reset_en(what))
}

fn reset_en(what: u8) -> &'static str {
    if what == ipc::RESET_NETWORK {
        "Reset network settings? Saved Wi-Fi networks and the APNs you added are forgotten. Contacts, messages, alarms and files stay. The phone restarts."
    } else {
        "Reset settings? Display, sounds, navigation and the rest go back to defaults. Sound profiles, networks, contacts, messages and files stay. The phone restarts."
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::page::Query;
    use alloc::string::ToString;
    use alloc::vec;

    fn fits(text: &str) {
        let q = Query {
            text: text.to_string(),
            buttons: vec!["Reset".to_string(), "Cancel".to_string()],
            destructive: true,
        };
        assert!(q.encode().is_ok(), "{} bytes: {text}", text.len());
    }

    #[test]
    fn every_question_fits_the_dialog() {
        for lang in [Lang::En, Lang::Hy, Lang::Ru] {
            fits(reset(lang, ipc::RESET_NETWORK));
            fits(reset(lang, ipc::RESET_SETTINGS));
            for a in crate::apps::listed() {
                fits(&stop(lang, tr(lang, a.name)));
                if !clear_what(a.key).is_empty() {
                    fits(&clear(lang, tr(lang, a.name), a.key));
                }
            }
        }
        assert_eq!(clear_what("files"), "");
        let mut owners = 0;
        for a in crate::apps::listed() {
            let scope = crate::apps::owner_scope(a.key).unwrap_or(0);
            if scope != 0 {
                owners += 1;
                assert!(!scope_what(scope).is_empty(), "{}", a.key);
                for lang in [Lang::En, Lang::Hy, Lang::Ru] {
                    fits(&clear_scope(lang, tr(lang, a.name), scope));
                }
            }
        }
        // devtools, phone, files, clock, calendar, browser
        assert_eq!(owners, 6);
    }
}
