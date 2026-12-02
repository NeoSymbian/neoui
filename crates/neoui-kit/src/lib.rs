// SPDX-License-Identifier: Apache-2.0
//! The neoui kit for apps in any repo: one theme, one set of components, one look (docs `neoui-shell/kit.md`).
//!
//! The kit is the Slint library in neoui's `ui/` folder, imported as `@neoui`:
//! `import { Theme, Header, Footer, NeoList, ListRow } from "@neoui/kit.slint";`. Use this crate as a
//! build-dependency and compile the app's UI with it:
//!
//! ```no_run
//! // build.rs
//! neoui_kit::compile("ui/app.slint");
//! ```
//!
//! The app side of the protocol (connect, draw, events, pages, dialogs, toasts) is `neoapp`.
use std::path::PathBuf;

/// neoui's `ui/` folder: the `@neoui` library (theme, fonts, glyphs, components). It sits beside this crate in a
/// neoui checkout, so it works from a path or a git dependency alike.
pub fn ui_dir() -> PathBuf {
    let ui = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../ui");
    ui.canonicalize().unwrap_or(ui)
}

/// (O2) neoui's translations, `po/<lang>/neoui.po` (gettext; a msgctxt only for an explicit `@tr("ctx" => …)`),
/// copied for the crate being built as slint-build expects them: `$OUT_DIR/po/<lang>/LC_MESSAGES/$CARGO_PKG_NAME.po` (its domain is the crate's name).
/// One source for every crate, so the kit's strings are translated in every app. Call from a build script.
pub fn translations_dir() -> PathBuf {
    let src = ui_dir().join("../po");
    let out =
        PathBuf::from(std::env::var_os("OUT_DIR").expect("OUT_DIR: call from a build script"))
            .join("po");
    let domain = std::env::var("CARGO_PKG_NAME").expect("CARGO_PKG_NAME");
    let langs = std::fs::read_dir(&src).unwrap_or_else(|e| panic!("{}: {e}", src.display()));
    for lang in langs.flatten() {
        let po = lang.path().join("neoui.po");
        if !po.is_file() {
            continue;
        }
        let dir = out.join(lang.file_name()).join("LC_MESSAGES");
        let to = dir.join(format!("{domain}.po"));
        let text = std::fs::read(&po).unwrap_or_else(|e| panic!("{}: {e}", po.display()));
        // only when it changed: slint-build watches the copy, and a fresh write would run the build script again
        if std::fs::read(&to).ok().as_deref() != Some(text.as_slice()) {
            std::fs::create_dir_all(&dir).expect("create the po folder");
            std::fs::write(&to, text).unwrap_or_else(|e| panic!("{}: {e}", to.display()));
        }
    }
    println!("cargo:rerun-if-changed={}", src.display());
    out
}

/// The compiler setup every neoui app uses: images and glyphs baked in for the software renderer (no files on the
/// target), SDF text (font sizes scale with the screen), `@neoui` mapped to [`ui_dir`] and the translations of
/// [`translations_dir`] bundled (`@tr` without a context, so one msgid serves the kit in every crate; the app picks
/// the language with `slint::select_bundled_translation`).
pub fn config() -> slint_build::CompilerConfiguration {
    config_with(&[])
}

/// [`config`] plus the app's own libraries (`("phone-shared", dir)` → `@phone-shared/...`): parts several apps of one
/// repo share.
pub fn config_with(libs: &[(&str, PathBuf)]) -> slint_build::CompilerConfiguration {
    let mut map = std::collections::HashMap::from([(String::from("neoui"), ui_dir())]);
    for (name, dir) in libs {
        map.insert(
            String::from(*name),
            dir.canonicalize().unwrap_or(dir.clone()),
        );
    }
    let libs = map;
    slint_build::CompilerConfiguration::new()
        .embed_resources(slint_build::EmbedResourcesKind::EmbedForSoftwareRenderer)
        .with_sdf_fonts(true)
        .with_library_paths(libs)
        .with_bundled_translations(translations_dir())
        .with_default_translation_context(slint_build::DefaultTranslationContext::None)
}

/// Compile `path` (relative to the calling crate) with [`config`]; panics with the compiler's message on an error,
/// as a build script should.
pub fn compile(path: &str) {
    compile_with(path, &[]);
}

/// [`compile`] with the app's own libraries (see [`config_with`]); paths relative to the calling crate.
pub fn compile_with(path: &str, libs: &[(&str, PathBuf)]) {
    if let Err(e) = slint_build::compile_with_config(path, config_with(libs)) {
        panic!("compile {path}: {e}");
    }
    println!("cargo:rerun-if-changed={}", ui_dir().display());
    for (_, dir) in libs {
        println!("cargo:rerun-if-changed={}", dir.display());
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn the_library_has_the_kit() {
        assert!(super::ui_dir().join("kit.slint").is_file());
        assert!(super::ui_dir().join("theme.slint").is_file());
        for lang in ["hy", "ru"] {
            assert!(
                super::ui_dir()
                    .join("../po")
                    .join(lang)
                    .join("neoui.po")
                    .is_file()
            );
        }
    }

    /// A translation's key: (msgctxt, msgid), "" for no context.
    type Key = (String, String);

    /// A po file's keys (continuation lines joined, the header's empty msgid left out); panics on a repeated one,
    /// since Slint looks up the first and an untranslated copy would hide the translated one.
    fn msgids(po: &std::path::Path) -> std::collections::BTreeSet<Key> {
        let text = std::fs::read_to_string(po).unwrap();
        let unq = |s: &str| {
            s.strip_prefix('"')
                .and_then(|s| s.strip_suffix('"'))
                .unwrap_or(s)
                .to_owned()
        };
        let mut ids = std::collections::BTreeSet::new();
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
        ids
    }

    /// The .slint files under `dir` (not the English-only gallery), as one text.
    fn slint_text(dir: &std::path::Path, out: &mut String) {
        for e in std::fs::read_dir(dir).unwrap().flatten() {
            let p = e.path();
            if p.is_dir() && !p.ends_with("gallery") {
                slint_text(&p, out);
            } else if p.extension().is_some_and(|x| x == "slint") {
                out.push_str(&std::fs::read_to_string(&p).unwrap());
            }
        }
    }

    /// The keys of `text`'s `@tr("id"` and `@tr("ctxt" => "id"` (as written, escapes kept, like the po's).
    fn tr_keys(text: &str) -> std::collections::BTreeSet<Key> {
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
        let mut keys = std::collections::BTreeSet::new();
        for part in text.split("@tr(").skip(1) {
            let (first, rest) = lit(part).expect("@tr starts with a string");
            keys.insert(match rest.trim_start().strip_prefix("=>").and_then(lit) {
                Some((id, _)) => (first.to_owned(), id.to_owned()),
                None => (String::new(), first.to_owned()),
            });
        }
        keys
    }

    /// (O2) hy and ru translate the same keys, each po key is an `@tr` of the shell, the kit or Settings (a msgid
    /// that drifted from its .slint string is never looked up), and every such `@tr` has its po entry.
    #[test]
    fn every_msgid_is_a_tr_string() {
        let ui = super::ui_dir();
        let po = ui.join("../po");
        let (hy, ru) = (
            msgids(&po.join("hy/neoui.po")),
            msgids(&po.join("ru/neoui.po")),
        );
        assert_eq!(hy, ru, "hy and ru have the same msgids");
        let mut slint = String::new();
        slint_text(&ui, &mut slint);
        slint_text(&ui.join("../crates/settings-ui/ui"), &mut slint);
        let tr = tr_keys(&slint);
        let stale: Vec<_> = hy.difference(&tr).collect();
        assert!(stale.is_empty(), "msgids with no @tr: {stale:?}");
        let missing: Vec<_> = tr.difference(&hy).collect();
        assert!(missing.is_empty(), "@tr with no msgid: {missing:?}");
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
}
