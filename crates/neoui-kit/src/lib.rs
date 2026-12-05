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
//!
//! # Languages (O2)
//!
//! The kit's strings come translated (neoui's `po/<lang>/neoui.po`). An app with strings of its own:
//!
//! 1. writes them as `@tr("…")` in its `.slint` files and translates them in `po/<lang>/<app>.po` (gettext, one
//!    folder per language: `hy`, `ru`), never repeating a msgid the kit has;
//! 2. builds with [`compile_po`]: `neoui_kit::compile_po("ui/app.slint", &[], &["po".into()]);`
//! 3. keeps them in step with a test: `neoui_kit::po::check(&dir.join("po"), &[&dir.join("ui")])` ([`po::check`],
//!    `neoui-kit` as a dev-dependency);
//! 4. selects the language: `app.watch_language()` once its first component exists, `app.language()` again on each
//!    `AppEvent::Settings` (`neoapp`);
//! 5. translates the strings it builds in Rust from its own sorted tables with
//!    `neoui_proto::i18n::tr_in(table, en)`, the table picked by `neoui_proto::i18n::current()`.
use std::path::PathBuf;

pub mod po;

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
    translations_dir_with(&[])
}

/// [`translations_dir`] plus an app's own: for each language folder in neoui's `po/` or in any of `roots`, the bundled
/// file is neoui.po followed by each `root/<lang>/*.po` (sorted) without its header entry, so neoui.po's
/// Plural-Forms serves and a kit msgid wins (a language neoui lacks keeps the app's header). Check the app's files
/// with [`po::check`].
pub fn translations_dir_with(roots: &[PathBuf]) -> PathBuf {
    let src = ui_dir().join("../po");
    let out =
        PathBuf::from(std::env::var_os("OUT_DIR").expect("OUT_DIR: call from a build script"))
            .join("po");
    let domain = std::env::var("CARGO_PKG_NAME").expect("CARGO_PKG_NAME");
    let mut langs = std::collections::BTreeSet::new();
    for dir in std::iter::once(&src).chain(roots) {
        langs.extend(
            po::dirs(dir)
                .into_iter()
                .filter_map(|d| d.file_name().map(ToOwned::to_owned)),
        );
        println!("cargo:rerun-if-changed={}", dir.display());
    }
    for lang in langs {
        let kit = src.join(&lang).join("neoui.po");
        let read = |p: &std::path::Path| {
            std::fs::read_to_string(p).unwrap_or_else(|e| panic!("{}: {e}", p.display()))
        };
        let mut text = if kit.is_file() {
            read(&kit)
        } else {
            String::new()
        };
        for root in roots {
            for po in po::files(&root.join(&lang)) {
                println!("cargo:rerun-if-changed={}", po.display());
                if !text.is_empty() && !text.ends_with('\n') {
                    text.push('\n');
                }
                let app = read(&po);
                // one header per file: the first file's (neoui.po's, or the app's when neoui lacks the language)
                text.push_str(if text.is_empty() {
                    &app
                } else {
                    po::drop_header(&app)
                });
            }
        }
        if text.is_empty() {
            continue;
        }
        let dir = out.join(&lang).join("LC_MESSAGES");
        let to = dir.join(format!("{domain}.po"));
        // only when it changed: slint-build watches the copy, and a fresh write would run the build script again
        if std::fs::read(&to).ok().as_deref() != Some(text.as_bytes()) {
            std::fs::create_dir_all(&dir).expect("create the po folder");
            std::fs::write(&to, text).unwrap_or_else(|e| panic!("{}: {e}", to.display()));
        }
    }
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
    config_po(libs, &[])
}

fn config_po(libs: &[(&str, PathBuf)], po_roots: &[PathBuf]) -> slint_build::CompilerConfiguration {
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
        .with_bundled_translations(translations_dir_with(po_roots))
        .with_default_translation_context(slint_build::DefaultTranslationContext::None)
}

/// Compile `path` (relative to the calling crate) with [`config`]; panics with the compiler's message on an error,
/// as a build script should.
pub fn compile(path: &str) {
    compile_with(path, &[]);
}

/// [`compile`] with the app's own libraries (see [`config_with`]); paths relative to the calling crate.
pub fn compile_with(path: &str, libs: &[(&str, PathBuf)]) {
    compile_po(path, libs, &[]);
}

/// [`compile_with`] with the app's own translations: `po_roots` (relative to the calling crate) hold
/// `<lang>/<app>.po` files bundled after the kit's (see [`translations_dir_with`]).
pub fn compile_po(path: &str, libs: &[(&str, PathBuf)], po_roots: &[PathBuf]) {
    if let Err(e) = slint_build::compile_with_config(path, config_po(libs, po_roots)) {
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

    /// (O2) neoui's own po: hy and ru translate the same keys, each is an `@tr` of the shell, the kit or Settings
    /// (the gallery has none: it is English only), and every such `@tr` has its entry.
    #[test]
    fn every_msgid_is_a_tr_string() {
        let ui = super::ui_dir();
        super::po::check(
            &ui.join("../po"),
            &[&ui, &ui.join("../crates/settings-ui/ui")],
        );
    }
}
