// SPDX-License-Identifier: GPL-3.0-only
//! (O2, L2) Settings' root in Armenian, as NEOSET shows it (Slint's `@tr` from `po/hy`, the root's values projected in
//! the UI language), for a look at clipped text: `snapshots/set2-root-list-hy.png` (the whole list), `set2-root-grid-hy.png`. Own
//! test binary: Slint's platform and its selected translation are per process.
mod common;

use common::{model, strings};
use neoui_proto::i18n::{self, Lang, tr};
use neoui_proto::settings_app::row_model::{Epochs, Sample, project_all};
use settings_ui::row_model as rm;
use settings_ui::{ProfileRow, SetState};
use slint::ComponentHandle;

#[test]
fn the_root_in_armenian() {
    let sh = common::app();
    slint::select_bundled_translation("hy").expect("hy is bundled");
    i18n::set_current(Lang::Hy);
    let s = sh.ui.global::<SetState>();
    let hy = |en: &'static str| tr(Lang::Hy, en);
    s.set_wifi(true);
    s.set_mobile_data(true);
    s.set_dark(true);
    s.set_timeout(30);
    s.set_timeout_text(hy("30 seconds").into());
    s.set_nav_mode(1);
    s.set_nav_modes(strings(&[hy("Buttons"), hy("Gestures"), hy("N9 gestures")]));
    s.set_time_auto(true);
    s.set_operator("Ucom AM".into());
    s.set_sim(hy("SIM ready").into());
    s.set_rat("LTE".into());
    s.set_radio_online(true);
    s.set_battery_text("72%".into());
    // the longest values the root can show here: Western Armenian's keyboard, the Offline profile (as NEOSET names it)
    s.set_keyboard_names(strings(&[
        hy("English"),
        hy("Armenian"),
        hy("Russian"),
        hy("Western Armenian"),
    ]));
    s.set_keyboard(3);
    s.set_profiles(model(vec![ProfileRow {
        id: 5,
        name: hy("Offline").into(),
        ..ProfileRow::default()
    }]));
    s.set_active_profile(5);
    s.set_notify_root(
        i18n::plural(
            Lang::Hy,
            6,
            ["{n} of {total} app allowed", "{n} of {total} apps allowed"],
        )
        .replace("{n}", "5")
        .replace("{total}", "6")
        .into(),
    );

    // NEOSET's projection: the facts in the UI language
    let mut f = rm::facts(&s, Sample::default(), Epochs::default());
    f.lang = Lang::Hy;
    let snap = project_all(&f);
    rm::publish(&s, &snap);
    assert!(
        snap.rows.iter().any(|r| r.title == "Էկրան"),
        "the rows' titles in Armenian"
    );

    let list = sh.shoot_at("set2-root-list-hy", 1500);
    s.set_root_grid(true);
    let grid = sh.shoot_at("set2-root-grid-hy", common::GESTURES);
    assert_ne!(list, grid);
}
