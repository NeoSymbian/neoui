// SPDX-License-Identifier: Apache-2.0
//! (O2) The UI language for strings built in Rust: [`Lang`] from `ui.language`, [`tr`] keyed by the English text and
//! [`plural`] with each language's plural rule. Slint's own strings (`@tr`) come from `po/<lang>/neoui.po`; these
//! tables are the Rust side's, one file per language (`i18n/hy.rs`, `i18n/ru.rs`) so the translators never collide.
//!
//! - A text with a value (`"{name}"`, `"{n}"`) is keyed by its English template; the caller fills it in with
//!   `str::replace` after [`tr`].
//! - An entry whose value is its key is not translated yet (L1 adds every key that way, L2 fills them): [`tr`] gives the
//!   English either way.
//! - `tile:<English>` is a built-in tile's own shorter form, where the label wouldn't fit the tile (the renderer's
//!   `tiles::builtin_label`); its untranslated value is the English label.
//! - Pure code takes the language as an argument (testable); a process (SYSSTART, an app) also keeps the one it
//!   selected in [`current`], set where it selects Slint's translation, for code far from it ([`t`]).
//! - An app outside neoui keeps its own tables the same way (sorted, keyed by the English) and looks a text up with
//!   [`tr_in`], the table picked by [`current`] (which `neoapp`'s `App::language` sets):
//!   `tr_in(match current() { Lang::Hy => HY, Lang::Ru => RU, Lang::En => &[] }, "Alarm set")`. Its Slint strings go
//!   in its own po files (`neoui_kit::compile_po`).

mod hy;
mod ru;

use core::sync::atomic::{AtomicU8, Ordering};

/// A UI language (`ui.language`): English, Armenian or Russian.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Lang {
    #[default]
    En,
    Hy,
    Ru,
}

impl Lang {
    /// `ui.language`'s value; anything but `hy` and `ru` is English (the registry's rule).
    #[must_use]
    pub fn from_code(code: &str) -> Self {
        match code {
            "hy" => Self::Hy,
            "ru" => Self::Ru,
            _ => Self::En,
        }
    }

    /// The code `ui.language` stores, and the `po/<code>` folder Slint's bundled translation is selected by.
    #[must_use]
    pub const fn code(self) -> &'static str {
        match self {
            Self::En => "en",
            Self::Hy => "hy",
            Self::Ru => "ru",
        }
    }

    fn table(self) -> &'static [(&'static str, &'static str)] {
        match self {
            Self::En => &[],
            Self::Hy => hy::TABLE,
            Self::Ru => ru::TABLE,
        }
    }
}

/// The process's UI language: what [`set_current`] last stored (the renderer's and `neoapp`'s selection), English
/// before.
#[must_use]
pub fn current() -> Lang {
    match CURRENT.load(Ordering::Relaxed) {
        1 => Lang::Hy,
        2 => Lang::Ru,
        _ => Lang::En,
    }
}

/// Keep `lang` as the process's UI language ([`current`]).
pub fn set_current(lang: Lang) {
    CURRENT.store(lang as u8, Ordering::Relaxed);
}

static CURRENT: AtomicU8 = AtomicU8::new(0);

/// [`tr`] in the process's language ([`current`]).
#[must_use]
pub fn t(en: &str) -> &str {
    tr(current(), en)
}

/// `en` in `lang`; `en` itself when the language has no translation for it. Any text may be looked up (a value read
/// back from the UI, a name that may be a default's): only a key is ever translated.
#[must_use]
pub fn tr(lang: Lang, en: &str) -> &str {
    tr_in(lang.table(), en)
}

/// `en` in `table` (an app's own, sorted by key like `i18n/hy.rs`); `en` itself when it has no entry. The app picks
/// the table with [`current`].
#[must_use]
pub fn tr_in<'a>(table: &'a [(&'a str, &'a str)], en: &'a str) -> &'a str {
    table
        .binary_search_by(|(k, _)| k.cmp(&en))
        .map_or(en, |i| table[i].1)
}

/// Which of `lang`'s plural forms `n` takes (CLDR, integers): English and Armenian one/other (Armenian's one is 0 and
/// 1), Russian one/few/many.
#[must_use]
pub fn plural_index(lang: Lang, n: u64) -> usize {
    match lang {
        Lang::En => usize::from(n != 1),
        Lang::Hy => usize::from(n > 1),
        Lang::Ru => match (n % 10, n % 100) {
            (1, r) if r != 11 => 0,
            (2..=4, r) if !(12..=14).contains(&r) => 1,
            _ => 2,
        },
    }
}

/// The form of `en` (English `[one, other]`, e.g. `["{n} notification", "{n} notifications"]`) that `n` takes in
/// `lang`; the caller fills in `{n}`. A translation is keyed by the English `other` form and holds the language's
/// forms joined by `|` (Russian one|few|many); Armenian has one form for both (the singular after a number).
#[must_use]
pub fn plural(lang: Lang, n: u64, en: [&'static str; 2]) -> &'static str {
    let i = plural_index(lang, n);
    let forms = tr(lang, en[1]);
    if lang == Lang::En || forms == en[1] {
        return en[usize::from(n != 1)];
    }
    let mut last = forms;
    for (k, form) in forms.split('|').enumerate() {
        if k == i {
            return form;
        }
        last = form;
    }
    last
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn codes_round_trip_and_others_are_english() {
        for l in [Lang::En, Lang::Hy, Lang::Ru] {
            assert_eq!(Lang::from_code(l.code()), l);
        }
        assert_eq!(Lang::from_code("de"), Lang::En);
        assert_eq!(Lang::from_code(""), Lang::En);
    }

    #[test]
    fn tables_are_sorted_and_have_the_same_keys() {
        for t in [hy::TABLE, ru::TABLE] {
            assert!(t.windows(2).all(|w| w[0].0 < w[1].0), "sorted, no repeats");
            assert!(t.iter().all(|(_, v)| !v.is_empty()));
        }
        assert!(
            hy::TABLE
                .iter()
                .map(|e| e.0)
                .eq(ru::TABLE.iter().map(|e| e.0)),
            "hy and ru translate the same keys"
        );
        // a plural entry has each language's number of forms
        for ((k, h), (_, r)) in hy::TABLE.iter().zip(ru::TABLE) {
            if h.contains('|') || r.contains('|') {
                // Armenian's one and other are the same form, so one form may stand for both
                assert!(h.split('|').count() <= 2, "{k}: hy one|other");
                assert_eq!(r.split('|').count(), 3, "{k}: ru one|few|many");
            }
        }
    }

    #[test]
    fn tr_finds_a_translation_or_keeps_english() {
        assert_eq!(tr(Lang::En, "Monday"), "Monday");
        assert_eq!(tr(Lang::Hy, "Monday"), "Երկուշաբթի");
        assert_eq!(tr(Lang::Ru, "Sunday"), "Воскресенье");
        assert_eq!(tr(Lang::Ru, "No such string"), "No such string");
    }

    #[test]
    fn tr_in_looks_up_an_apps_table() {
        const HY: &[(&str, &str)] = &[("Alarm set", "Զարթուցիչը դրված է"), ("Snooze", "Հետաձգել")];
        assert_eq!(tr_in(HY, "Snooze"), "Հետաձգել");
        assert_eq!(tr_in(HY, "Alarm set"), "Զարթուցիչը դրված է");
        assert_eq!(tr_in(HY, "Monday"), "Monday");
        assert_eq!(tr_in(&[], "Snooze"), "Snooze");
    }

    /// (L1c) Every English text the Rust side puts in the UI language through a table (the catalogue's titles, the
    /// choices, the providers' words) has an entry in both tables, so a translator sees it.
    #[test]
    fn every_listed_text_has_an_entry() {
        use crate::clock::{alarm, face};
        use crate::settings_app::{asks, choices, page, rows, sim_lock, storage, wire};
        let profiles = crate::sound_profile::builtins().leak(); // the list below is of `&'static str`s
        let mut en: alloc::vec::Vec<&str> = alloc::vec::Vec::new();
        en.extend(page::ALL.iter().map(|p| p.title()));
        en.extend(rows::ROWS.iter().map(|r| r.title).filter(|t| !t.is_empty()));
        en.extend(choices::TIMEOUTS.iter().map(|(_, t)| *t));
        en.extend(choices::NAV_MODES.iter().flat_map(|(n, h)| [*n, *h]));
        en.extend(choices::MEDIA_ROUTES);
        en.extend(choices::MICS);
        en.extend(choices::PAD_DEFAULTS);
        en.extend(choices::PAD_DIRS);
        en.extend(
            choices::PAD_A
                .iter()
                .chain(&choices::PAD_B)
                .filter(|s| s.len() > 1),
        );
        en.extend(choices::KEYBOARDS.iter().flat_map(|(_, n, h)| [*n, *h]));
        en.extend(choices::WALLPAPERS.iter().map(|(_, n)| *n));
        en.push(choices::wallpaper_name("picture"));
        en.extend(choices::FONT_SIZES.iter().map(|(n, _)| *n));
        en.extend(choices::HOME_STYLES.iter().flat_map(|(n, h)| [*n, *h]));
        for t in crate::sound_profile::tone::ALL {
            en.extend([
                crate::sound_profile::tone::ring_name(t),
                crate::sound_profile::tone::message_name(t),
            ]);
        }
        en.push(crate::sound_profile::tone::ring_name(9));
        en.extend((0..=5).map(crate::notification_policy::importance_name));
        en.extend(storage::KINDS.iter().map(|k| k.name()));
        for l in ['C', 'D', 'E', 'Z', 'Q'] {
            let (n, h) = storage::drive_names(l);
            en.extend([n, h].into_iter().filter(|s| !s.is_empty()));
        }
        en.extend(storage::drive_kinds(0, &storage::Tally::default()).map(|(n, _)| n));
        en.extend(crate::apps::APPS.iter().map(|a| asks::clear_what(a.key)));
        for s in [
            wire::scope::LOGS,
            wire::scope::CALL_LOG,
            wire::scope::CACHE | wire::scope::FILES_INDEX,
            wire::scope::CLOCK | wire::scope::PREFERENCES,
            wire::scope::CALENDAR | wire::scope::PREFERENCES,
            wire::scope::BROWSER,
        ] {
            en.push(asks::scope_what(s));
        }
        en.extend(
            [crate::ipc::RESET_NETWORK, crate::ipc::RESET_SETTINGS]
                .map(|w| asks::reset(Lang::En, w)),
        );
        {
            use sim_lock::Lock::*;
            for l in [
                NoModem,
                NoSim,
                NotReady,
                OldModem,
                Unknown,
                Off,
                On,
                Required,
                Blocked,
                PermBlocked,
            ] {
                en.extend([l.summary(), l.note()]);
            }
            en.push(sim_lock::LAST_TRY);
            for pin in [&b"12"[..], b"12a4"] {
                en.extend(sim_lock::check(pin).err());
            }
            if let sim_lock::Gate::Refuse(why) = sim_lock::gate(On, None, false, true) {
                en.push(why);
            }
        }
        en.extend(alarm::DAY_NAMES);
        en.extend(face::DAYS);
        en.extend(face::DATE_DAYS);
        en.extend(face::DATE_MONTHS);
        en.extend(crate::clock::next::SHORT_DATES);
        en.push(crate::settings_app::row_model::NO_UPDATE_SERVICE);
        // (D13) the network modes, the APN editor's choices
        {
            use crate::settings_app::mobile;
            en.extend(
                mobile::MODES
                    .iter()
                    .chain(&mobile::MODE_HINTS)
                    .chain(&mobile::AUTHS),
            );
            en.extend(mobile::IP_TYPES.iter().map(|(_, n)| *n));
        }
        // (L2-ru review) the names the shell and NEOSET show: built-in tiles, apps, the built-in sound profiles
        en.extend((0..=64).map(crate::tile_table::builtin_label));
        en.extend(crate::apps::APPS.iter().map(|a| a.name));
        en.push(crate::notification_policy::caption("phone"));
        en.extend(profiles.iter().map(|p| p.name.as_str()));
        let en = en.into_iter().filter(|s| {
            !s.is_empty()
                && !s
                    .chars()
                    .all(|c| c.is_ascii_digit() || c == '%' || c == '.' || c == ' ')
        });
        let missing: alloc::collections::BTreeSet<&str> = en
            .filter(|e| hy::TABLE.binary_search_by(|(k, _)| (*k).cmp(e)).is_err())
            .collect();
        assert!(missing.is_empty(), "no entry: {missing:#?}");
    }

    /// (L1c review) Every literal the Rust side hands to the catalogue (`t("…")`, `tr(lang, "…")`, a plural's English
    /// forms, and the local wrappers `plain`, `fixed`, `coded`, `note(ui, "…")`) has an entry, so L2 sees it. Reads the
    /// O2 sources (the shell, its renderer, NEOSET, the proto) from this checkout.
    #[test]
    fn every_literal_looked_up_has_an_entry() {
        extern crate std;
        use alloc::string::String;
        use alloc::vec::Vec;
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let mut files = Vec::new();
        let mut dirs: Vec<_> = [
            "crates/neoui-proto/src",
            "crates/neoui-render/src",
            "crates/settings-ui/src",
            "symbian/src",
            "symbian/apps/settings/src",
            "symbian/neoapp/src",
        ]
        .iter()
        .map(|d| root.join(d))
        .collect();
        while let Some(d) = dirs.pop() {
            for e in std::fs::read_dir(&d)
                .expect("an O2 source folder")
                .flatten()
            {
                let p = e.path();
                if p.is_dir() {
                    dirs.push(p);
                } else if p.extension().is_some_and(|x| x == "rs") && !p.ends_with("i18n.rs") {
                    files.push(p);
                }
            }
        }
        /// The string literal at the start of `s` (after blanks), unescaped only as far as `\"`, and what follows it.
        fn literal(s: &str) -> Option<(String, &str)> {
            let s = s.trim_start().strip_prefix('"')?;
            let end = s
                .match_indices('"')
                .find(|(i, _)| !s[..*i].ends_with('\\'))?
                .0;
            Some((s[..end].replace("\\\"", "\""), &s[end + 1..]))
        }
        let ident = |c: char| c.is_alphanumeric() || c == '_';
        let mut looked_up = Vec::new();
        for f in &files {
            let text = std::fs::read_to_string(f).unwrap();
            // the tests call with any text
            let code = text.split("#[cfg(test)]").next().unwrap_or("");
            for (call, skip_first) in [
                ("t(", false),
                ("tr(", true),
                ("plain(", false),
                ("fixed(", false),
                ("coded(", false),
                ("note(", true),
                ("plural(", false),
            ] {
                for (at, _) in code.match_indices(call) {
                    if code[..at].ends_with(ident) {
                        continue;
                    }
                    let mut args = &code[at + call.len()..];
                    if call == "plural(" {
                        // the English other form: the second literal in the brackets
                        let Some(open) = args.find('[') else { continue };
                        let other = literal(&args[open + 1..])
                            .and_then(|(_, rest)| literal(rest.trim_start().strip_prefix(',')?));
                        looked_up.extend(other.map(|(l, _)| (f.clone(), l)));
                        continue;
                    }
                    if skip_first && literal(args).is_none() {
                        // `tr(lang, "…")`, `tr(f.lang, "…")`, `note(ui, "…")`: a plain name, then the text
                        let first = args.trim_start();
                        let name =
                            first.trim_start_matches(|c: char| ident(c) || c == ':' || c == '.');
                        match name.trim_start().strip_prefix(',') {
                            Some(rest) if name.len() < first.len() => args = rest,
                            _ => continue,
                        }
                    }
                    looked_up.extend(literal(args).map(|(l, _)| (f.clone(), l)));
                }
            }
        }
        assert!(
            looked_up.len() > 200,
            "the scan finds the calls ({})",
            looked_up.len()
        );
        let missing: Vec<_> = looked_up
            .iter()
            .filter(|(_, l)| {
                !l.is_empty() && hy::TABLE.binary_search_by(|(k, _)| (*k).cmp(l)).is_err()
            })
            .collect();
        assert!(missing.is_empty(), "no entry: {missing:#?}");
    }

    #[test]
    fn plural_rules() {
        let en: alloc::vec::Vec<usize> = [0, 1, 2, 5].map(|n| plural_index(Lang::En, n)).into();
        assert_eq!(en, [1, 0, 1, 1]);
        let hy: alloc::vec::Vec<usize> = [0, 1, 2, 11].map(|n| plural_index(Lang::Hy, n)).into();
        assert_eq!(hy, [0, 0, 1, 1]);
        for (n, want) in [
            (0, 2),
            (1, 0),
            (2, 1),
            (4, 1),
            (5, 2),
            (11, 2),
            (12, 2),
            (14, 2),
            (21, 0),
            (22, 1),
            (111, 2),
            (101, 0),
        ] {
            assert_eq!(plural_index(Lang::Ru, n), want, "ru {n}");
        }
        let en = ["{n} notification", "{n} notifications"];
        assert_eq!(plural(Lang::En, 1, en), "{n} notification");
        assert_eq!(plural(Lang::En, 3, en), "{n} notifications");
        assert_eq!(plural(Lang::Ru, 3, en), "{n} уведомления");
        assert_eq!(plural(Lang::Ru, 5, en), "{n} уведомлений");
        assert_eq!(plural(Lang::Ru, 21, en), "{n} уведомление");
        assert_eq!(plural(Lang::Hy, 0, en), "{n} ծանուցում");
        let missing = ["{n} thing", "{n} things"];
        assert_eq!(
            plural(Lang::Ru, 5, missing),
            "{n} things",
            "English when untranslated"
        );
    }
}
