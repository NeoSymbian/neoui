// SPDX-License-Identifier: GPL-3.0-only
//! (O2, L2) Settings' main page in Russian, for a look at the lengths (Russian runs longer than English): the list and
//! the Nokia grid, `snapshots/ru-set2-root-list.png` and `ru-set2-root-grid.png`. Its own test binary: Slint's
//! platform and its selected translation are per process.
mod common;

use common::{model, strings};
use neoui_proto::i18n::{Lang, plural, tr};
use neoui_proto::settings_app::row_model::{Epochs, Sample, project_all};
use neoui_proto::settings_app::storage::size_text;
use settings_ui::row_model as rm;
use settings_ui::{SetState, WifiLink};
use slint::ComponentHandle;

#[test]
fn the_root_in_russian() {
    let sh = common::app();
    slint::select_bundled_translation("ru").expect("ru is bundled");
    let ru = Lang::Ru;
    let s = sh.ui.global::<SetState>();
    // what NEOSET fills in, as it would in Russian (the device formats these in the UI language)
    s.set_wifi(true);
    s.set_wifi_link(WifiLink {
        shown: true,
        connected: true,
        name: "Home-5G".into(),
        bars: 4,
        band: "5".into(),
        ..WifiLink::default()
    });
    s.set_mobile_data(true);
    s.set_rat("LTE".into());
    s.set_operator("Ucom AM".into());
    s.set_sim(tr(ru, "SIM ready").into());
    s.set_radio_online(true);
    s.set_dark(true);
    s.set_vibrate(true);
    s.set_ring_volume(7);
    s.set_nav_mode(1);
    s.set_nav_modes(strings(
        &["Buttons", "Gestures", "N9 gestures"].map(|n| tr(ru, n)),
    ));
    s.set_battery_text("72%".into());
    s.set_storage_free(
        tr(ru, "C: {size} free")
            .replace("{size}", &size_text(ru, 3_328_599_655))
            .into(),
    );
    s.set_notify_root(
        plural(
            ru,
            5,
            ["{n} of {total} app allowed", "{n} of {total} apps allowed"],
        )
        .replace("{n}", "5")
        .replace("{total}", "6")
        .into(),
    );
    s.set_date_text("вторник, 17 ноября".into());
    s.set_language(2);
    s.set_keyboards(model(vec![true, true, true, false]));
    s.set_keyboard_names(strings(
        &["English", "Armenian", "Russian", "Western Armenian"].map(|n| tr(ru, n)),
    ));

    let mut f = rm::facts(&s, Sample::default(), Epochs::default());
    f.lang = ru;
    let snap = project_all(&f);
    rm::publish(&s, &snap);
    sh.shoot_at("ru-set2-root-list", 1180);
    s.set_root_grid(true);
    sh.shoot("ru-set2-root-grid");
}
