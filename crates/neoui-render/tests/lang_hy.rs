// SPDX-License-Identifier: Apache-2.0
// Own test binary (process): Slint's platform and its selected translation are per process.
#[allow(dead_code)]
mod common;

use neoui_proto::clock::datetime::date_text;
use neoui_proto::clock::face::{Face, LocalTime};
use neoui_proto::i18n::Lang;
use neoui_proto::settings::Value;
use neoui_proto::wifi::LinkView;

/// (O2, L2) The shell in Armenian at the Pixel's size, for a look at clipped text: home, the shade's first stop, the
/// control centre, the lock screen and its PIN pad, and the apps menu. Snapshots `hy-home.png`, `hy-menu.png`,
/// `hy-shade.png`, `hy-control.png`, `hy-lock.png`, `hy-lock-pin.png`.
#[test]
fn the_shell_in_armenian() {
    let (w, h) = (1080, 2160);
    let d = common::dp(w, h);
    let mut r = common::renderer(w, h);
    let mut buf = vec![0; (w * h) as usize];
    r.show("home", "");
    assert!(r.apply_setting("ui.language", &Value::Str("hy".into())));
    assert_eq!(r.lang(), Lang::Hy);
    let mon = LocalTime {
        year: 2026,
        month: 11,
        day: 16,
        weekday: 0,
        hour: 9,
        minute: 41,
    };
    r.set_now(&Face::new_in(r.lang(), &mon, true, ""));
    // the shade's date, as the UI server's clock makes it (the default format); the tiles were made in English
    // before the switch, so the shade and control snapshots show their relabelling
    r.set_date_text(&date_text(r.lang(), &mon, 0));
    r.set_network(4, "Ucom", "LTE");
    r.set_wifi_link(&LinkView {
        shown: true,
        connected: true,
        name: "Home-5G".into(),
        bars: 4,
        band: "5 GHz".into(),
        ..LinkView::default()
    });

    common::frame(&mut r, &mut buf, w, "home");
    common::write_png("hy-home.png", &buf, w, h);
    r.show("menu", "");
    common::frame(&mut r, &mut buf, w, "menu");
    common::write_png("hy-menu.png", &buf, w, h);
    r.show("home", "");

    // a tap on the status bar: the shade's first stop
    common::tap(&mut r, (180.0 * d) as i32, (12.0 * d) as i32);
    common::frame(&mut r, &mut buf, w, "shade");
    assert!(r.overlay_open() && !r.control_open());
    common::write_png("hy-shade.png", &buf, w, h);

    r.show("home", "");
    r.open_control();
    common::frame(&mut r, &mut buf, w, "control");
    assert!(r.control_open());
    common::write_png("hy-control.png", &buf, w, h);

    r.show("home", "");
    r.set_lock(true, false);
    common::frame(&mut r, &mut buf, w, "lock");
    common::write_png("hy-lock.png", &buf, w, h);
    r.set_lock(true, true);
    common::frame(&mut r, &mut buf, w, "lock pin");
    common::write_png("hy-lock-pin.png", &buf, w, h);
}
