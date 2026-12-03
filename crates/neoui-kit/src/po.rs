// SPDX-License-Identifier: Apache-2.0
//! (O2) An app's translations next to the kit's: `po/<lang>/*.po` files (gettext) that [`crate::compile_po`] appends to
//! neoui's `po/<lang>/neoui.po`, and [`check`], the test that keeps them in step with the app's `@tr` strings.
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

/// A translation's key: (msgctxt, msgid), "" for no context.
type Key = (String, String);

/// Panics unless the translations in `root` (`root/<lang>/*.po`) fit the `.slint` files under `slint_dirs`: every
/// language has the same keys, each key is an `@tr` there (a msgid that drifted from its string is never looked up),
/// each `@tr` there has a key in `root` or in neoui's `neoui.po` (the kit's), and no key repeats one of `neoui.po`'s
/// (neoui.po comes first in the bundled file, so the kit's translation would win). For neoui's own `po/` the last
/// two rules have no `neoui.po` beside it. Call from an app's test:
///
/// ```no_run
/// let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
/// neoui_kit::po::check(&dir.join("po"), &[&dir.join("ui")]);
/// ```
pub fn check(root: &Path, slint_dirs: &[&Path]) {
    let neoui = crate::ui_dir().join("../po");
    let own = root.canonicalize().ok() == neoui.canonicalize().ok();
    // hy stands for every language: neoui's own check keeps them the same
    let kit = if own {
        BTreeSet::new()
    } else {
        keys(&neoui.join("hy"))
    };
    let langs = dirs(root);
    assert!(!langs.is_empty(), "{}: no language folders", root.display());
    let first = keys(&langs[0]);
    for lang in &langs[1..] {
        assert_eq!(
            first,
            keys(lang),
            "{} and {} have the same msgids",
            langs[0].display(),
            lang.display()
        );
    }
    let mut slint = String::new();
    for dir in slint_dirs {
        slint_text(dir, &mut slint);
    }
    let tr = tr_keys(&slint);
    let stale: Vec<_> = first.difference(&tr).collect();
    assert!(stale.is_empty(), "msgids with no @tr: {stale:?}");
    let kits: Vec<_> = first.intersection(&kit).collect();
    assert!(kits.is_empty(), "msgids neoui.po has already: {kits:?}");
    let missing: Vec<_> = tr
        .iter()
        .filter(|k| !first.contains(*k) && !kit.contains(*k))
        .collect();
    assert!(missing.is_empty(), "@tr with no msgid: {missing:?}");
}

/// The folders in `dir`, sorted; panics when it can't be read.
pub(crate) fn dirs(dir: &Path) -> Vec<PathBuf> {
    let rd = std::fs::read_dir(dir).unwrap_or_else(|e| panic!("{}: {e}", dir.display()));
    let mut v: Vec<_> = rd
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.is_dir())
        .collect();
    v.sort();
    v
}

/// The `.po` files in `dir`, sorted; none when there is no such folder.
pub(crate) fn files(dir: &Path) -> Vec<PathBuf> {
    let Ok(rd) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut v: Vec<_> = rd
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.is_file() && p.extension().is_some_and(|x| x == "po"))
        .collect();
    v.sort();
    v
}

/// `po` without its header entry (a leading `msgid ""`, comments before it included), so that the file it is appended
/// to keeps its own (Plural-Forms); the whole text when it starts with any other entry.
pub(crate) fn drop_header(po: &str) -> &str {
    let mut lines = po.split_inclusive('\n');
    let mut at = 0;
    for l in lines.by_ref() {
        at += l.len();
        let t = l.trim();
        if t.starts_with("msgctxt") || (t.starts_with("msgid ") && t != r#"msgid """#) {
            return po;
        }
        if t.starts_with("msgid ") {
            break;
        }
    }
    let mut first = true;
    for l in lines {
        let t = l.trim();
        if first && t.starts_with('"') {
            return po; // `msgid ""` continued on the next lines: a long msgid, not the header
        }
        first = false;
        // the header ends where its msgstr does: a blank line, or the next entry with none between
        if !(t.starts_with("msgstr") || t.starts_with('"')) {
            break;
        }
        at += l.len();
    }
    &po[at..]
}

/// The keys of the `.po` files in `dir` (continuation lines joined, the header's empty msgid left out); panics on a
/// repeated one, since Slint looks up the first and an untranslated copy would hide the translated one.
fn keys(dir: &Path) -> BTreeSet<Key> {
    let mut ids = BTreeSet::new();
    for po in files(dir) {
        msgids(&po, &mut ids);
    }
    ids
}

fn msgids(po: &Path, ids: &mut BTreeSet<Key>) {
    let text = std::fs::read_to_string(po).unwrap_or_else(|e| panic!("{}: {e}", po.display()));
    let unq = |s: &str| {
        s.strip_prefix('"')
            .and_then(|s| s.strip_suffix('"'))
            .unwrap_or(s)
            .to_owned()
    };
    let (mut ctxt, mut cur) = (String::new(), None::<String>);
    let mut done = |ctxt: &mut String, id: Option<String>| {
        if let Some(id) = id.filter(|id| !id.is_empty()) {
            let key = (std::mem::take(ctxt), id);
            assert!(ids.insert(key.clone()), "{}: {key:?} twice", po.display());
        }
    };
    for line in text.lines().map(str::trim) {
        if let Some(s) = line.strip_prefix("msgctxt ") {
            ctxt = unq(s);
        } else if let Some(s) = line.strip_prefix("msgid ") {
            cur = Some(unq(s));
        } else if let (Some(c), true) = (cur.as_mut(), line.starts_with('"')) {
            c.push_str(&unq(line));
        } else if cur.is_some() {
            done(&mut ctxt, cur.take());
        }
    }
    done(&mut ctxt, cur);
}

/// The .slint files under `dir`, as one text.
fn slint_text(dir: &Path, out: &mut String) {
    let rd = std::fs::read_dir(dir).unwrap_or_else(|e| panic!("{}: {e}", dir.display()));
    for e in rd.flatten() {
        let p = e.path();
        if p.is_dir() {
            slint_text(&p, out);
        } else if p.extension().is_some_and(|x| x == "slint") {
            out.push_str(&std::fs::read_to_string(&p).unwrap());
        }
    }
}

/// The keys of `text`'s `@tr("id"` and `@tr("ctxt" => "id"` (as written, escapes kept, like the po's).
fn tr_keys(text: &str) -> BTreeSet<Key> {
    // a string literal at the start of `s` (after blanks): its text and what follows it
    fn lit(s: &str) -> Option<(&str, &str)> {
        let s = s.trim_start().strip_prefix('"')?;
        let mut esc = false;
        let end = s.char_indices().find_map(|(i, c)| {
            let quote = c == '"' && !esc;
            esc = c == '\\' && !esc;
            quote.then_some(i)
        })?;
        Some((&s[..end], &s[end + 1..]))
    }
    let mut keys = BTreeSet::new();
    for part in text.split("@tr(").skip(1) {
        let (first, rest) = lit(part).expect("@tr starts with a string");
        keys.insert(match rest.trim_start().strip_prefix("=>").and_then(lit) {
            Some((id, _)) => (first.to_owned(), id.to_owned()),
            None => (String::new(), first.to_owned()),
        });
    }
    keys
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture() -> PathBuf {
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixture")
    }

    /// An app's po beside the kit's: its own keys, a kit string (`Cancel`) left to neoui.po.
    #[test]
    fn an_app_po_passes() {
        let app = fixture();
        check(&app.join("po"), &[&app.join("ui")]);
    }

    #[test]
    #[should_panic(expected = "msgids with no @tr")]
    fn a_msgid_with_no_tr_fails() {
        check(&fixture().join("po"), &[]);
    }

    #[test]
    fn tr_keys_reads_contexts_and_escapes() {
        let keys = tr_keys(r#"a: @tr("Monday" => "M"); b: @tr( "say \"hi\" {}", x); c: @tr("ok")"#);
        let k = |c: &str, i: &str| (c.to_owned(), i.to_owned());
        assert_eq!(
            keys,
            [k("Monday", "M"), k("", r#"say \"hi\" {}"#), k("", "ok")].into()
        );
    }

    #[test]
    fn drop_header_keeps_the_entries() {
        let head =
            "# c\nmsgid \"\"\nmsgstr \"\"\n\"Language: hy\\n\"\n\nmsgid \"A\"\nmsgstr \"Ա\"\n";
        assert_eq!(drop_header(head), "\nmsgid \"A\"\nmsgstr \"Ա\"\n");
        let long = "msgid \"\"\n\"A long one\"\nmsgstr \"\"\n";
        assert_eq!(drop_header(long), long);
        let none = "msgid \"A\"\nmsgstr \"Ա\"\n";
        assert_eq!(drop_header(none), none);
        assert_eq!(drop_header("msgid \"\"\nmsgstr \"\"\n"), "");
        let tight = "msgid \"\"\nmsgstr \"\"\n\"Language: hy\\n\"\nmsgid \"A\"\nmsgstr \"Ա\"\n";
        assert_eq!(drop_header(tight), "msgid \"A\"\nmsgstr \"Ա\"\n");
    }
}
