// SPDX-License-Identifier: Apache-2.0
//! ST10 (docs apps/store.md NS17, "inst-ipc 1.0"): Settings → Apps' installed packages, read from NEOINST's `LIST`,
//! and what their rows and questions say.

use super::app_detail::size_text;
use crate::i18n::{Lang, tr};
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

/// One package NEOINST installed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Package {
    pub uid: u32,
    pub name: String,
    pub version: String,
    pub drive: char,
    pub size: u64,
    /// Installed with the store's approval; else side-loaded.
    pub store: bool,
    /// A built-in app's update (NS18, `system=1`): Remove updates, not Uninstall.
    pub system: bool,
}

/// `LIST`'s reply: one `uid=… name=… version=… drive=… size=… source=…` line per package (the name may hold spaces),
/// then fields Settings may not know (inst-ipc 1.1: `code=`, `system=1`). A line that doesn't read is left out, and so
/// is a built-in app's ROM copy (`source=rom`): Apps lists it with the ROM apps.
#[must_use]
pub fn parse_list(text: &str) -> Vec<Package> {
    text.lines()
        .filter(|l| !l.contains(" source=rom"))
        .filter_map(parse_line)
        .collect()
}

fn parse_line(line: &str) -> Option<Package> {
    let (uid, rest) = line.strip_prefix("uid=")?.split_once(" name=")?;
    let (name, rest) = rest.rsplit_once(" version=")?;
    let mut words = rest.split(' ');
    let mut p = Package {
        uid: u32::from_str_radix(uid, 16).ok()?,
        name: name.into(),
        version: words.next()?.into(),
        drive: '?',
        size: 0,
        store: false,
        system: false,
    };
    for (k, v) in words.filter_map(|w| w.split_once('=')) {
        match k {
            "drive" => p.drive = v.chars().next()?,
            "size" => p.size = v.parse().ok()?,
            "source" => p.store = v == "store",
            "system" => p.system = v == "1",
            _ => {}
        }
    }
    Some(p)
}

/// Its row's subtitle and its page's identity line: "1.58.7 · E: · 1.2 MB · From NeoStore".
#[must_use]
pub fn summary(lang: Lang, p: &Package) -> String {
    format!(
        "{} · {}: · {} · {}",
        p.version,
        p.drive,
        size_text(lang, p.size),
        tr(
            lang,
            if p.system {
                "Built-in app update"
            } else if p.store {
                "From NeoStore"
            } else {
                "Side-loaded"
            }
        )
    )
}

/// NEOSTORE's `APP` arg for package `uid` (`open::store::APP`).
#[must_use]
pub fn store_arg(uid: u32) -> String {
    format!("uid:{uid:08x}")
}

/// The Uninstall question.
#[must_use]
pub fn ask_uninstall(lang: Lang, name: &str) -> String {
    tr(lang, "Uninstall {name}? Its files and data are removed.").replace("{name}", name)
}

/// The Remove updates question (a built-in app's update).
#[must_use]
pub fn ask_remove_update(lang: Lang, name: &str) -> String {
    tr(
        lang,
        "Remove updates? {name} goes back to the version that came with the phone. Its data stays.",
    )
    .replace("{name}", name)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn list_lines_read_names_with_spaces() {
        let l = parse_list(
            "uid=e1000001 name=X-plore Pro version=1.58.7 drive=E size=1234 source=store\n\
             garbage\n\
             uid=2000a1b2 name=Frozen Bubble version=1.0.0 drive=C size=3145728 source=sideload\n",
        );
        assert_eq!(l.len(), 2);
        assert_eq!(
            l[0],
            Package {
                uid: 0xe100_0001,
                name: "X-plore Pro".into(),
                version: "1.58.7".into(),
                drive: 'E',
                size: 1234,
                store: true,
                system: false,
            }
        );
        assert_eq!(l[1].name, "Frozen Bubble");
        assert!(!l[1].store);
        assert_eq!(
            summary(Lang::En, &l[0]),
            "1.58.7 · E: · 1 KB · From NeoStore"
        );
        assert_eq!(summary(Lang::En, &l[1]), "1.0.0 · C: · 3 MB · Side-loaded");
        assert_eq!(store_arg(l[1].uid), "uid:2000a1b2");
        assert!(parse_list("").is_empty());
        // inst-ipc 1.1: a built-in app's update is listed, its ROM copy isn't; unknown fields are skipped
        let l = parse_list(
            "uid=e0008001 name=clock version=0.2.412 drive=Z size=0 source=rom code=2612161530 system=1\n\
             uid=e0006001 name=Files version=0.3.9 drive=C size=2048 source=store code=2612180900 system=1 new=x\n",
        );
        assert_eq!(l.len(), 1);
        assert!(l[0].system && l[0].store && l[0].size == 2048);
        assert_eq!(
            summary(Lang::En, &l[0]),
            "0.3.9 · C: · 2 KB · Built-in app update"
        );
        assert!(parse_list("uid=zz name=a version=1 drive=C size=1 source=store").is_empty());
    }
}
