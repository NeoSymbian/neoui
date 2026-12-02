// SPDX-License-Identifier: Apache-2.0
// Own test binary (process): Slint's platform and its selected translation are per process.
#[allow(dead_code)]
mod common;

use neoui_proto::clock::face::{Face, LocalTime};
use neoui_proto::i18n::Lang;
use neoui_proto::settings::Value;

/// (O2, L0) The UI language: `ui.language` selects the bundled `po/<lang>/neoui.po` for the shell's `@tr` strings
/// and gives the Rust-built ones their language (the lock screen's "Swipe up to unlock" and the date's day). Snapshots
/// `nt-lock-hy.png`, `nt-lock-ru.png`.
#[test]
fn the_lock_screen_in_each_language() {
    let (w, h) = (539, 1079);
    let mut r = common::renderer(w, h);
    let mut buf = vec![0; (w * h) as usize];
    r.show("home", "");
    let mon = LocalTime {
        year: 2026,
        month: 11,
        day: 16,
        weekday: 0,
        hour: 3,
        minute: 12,
    };
    r.set_lock(true, false);
    let mut shot = |r: &mut neoui_render::Renderer, code: &str| {
        assert!(r.apply_setting("ui.language", &Value::Str(code.into())));
        let shown = Lang::from_code(code).code();
        assert_eq!(r.setting("ui.language"), Some(Value::Str(shown.into())));
        r.set_now(&Face::new_in(r.lang(), &mon, true, ""));
        common::frame(r, &mut buf, w, code);
        buf.clone()
    };
    let en = shot(&mut r, "en");
    let hy = shot(&mut r, "hy");
    assert_eq!(r.lang(), Lang::Hy);
    common::write_png("nt-lock-hy.png", &hy, w, h);
    let ru = shot(&mut r, "ru");
    common::write_png("nt-lock-ru.png", &ru, w, h);
    assert!(
        hy != en && ru != en && hy != ru,
        "each language draws its own text"
    );
    // both are bundled; another code is English, as the registry says
    assert!(slint::select_bundled_translation("hy").is_ok());
    assert!(slint::select_bundled_translation("ru").is_ok());
    assert_eq!(shot(&mut r, "de"), en, "an unknown language shows English");
    assert_eq!(r.lang(), Lang::En);
}
