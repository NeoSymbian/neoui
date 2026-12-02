// SPDX-License-Identifier: Apache-2.0
//! (O2) The UI language for strings built in Rust: [`Lang`] from `ui.language`, [`tr`] keyed by the English text and
//! [`plural`] with each language's plural rule. Slint's own strings (`@tr`) come from `po/<lang>/neoui.po`; these
//! tables are the Rust side's, one file per language (`i18n/hy.rs`, `i18n/ru.rs`) so the translators never collide.

mod hy;
mod ru;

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

/// `en` in `lang`; `en` itself when the language has no translation for it.
#[must_use]
pub fn tr(lang: Lang, en: &'static str) -> &'static str {
    let table = lang.table();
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
/// forms joined by `|` (Armenian one|other, Russian one|few|many).
#[must_use]
pub fn plural(lang: Lang, n: u64, en: [&'static str; 2]) -> &'static str {
    let i = plural_index(lang, n);
    let forms = tr(lang, en[1]);
    if lang == Lang::En || core::ptr::eq(forms, en[1]) {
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
                assert_eq!(h.split('|').count(), 2, "{k}: hy one|other");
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
