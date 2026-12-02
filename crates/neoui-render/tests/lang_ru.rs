// SPDX-License-Identifier: Apache-2.0
// Own test binary (process): Slint's platform and its selected translation are per process.
#[allow(dead_code)]
mod common;

use neoui_proto::clock::datetime;
use neoui_proto::clock::face::{Face, LocalTime};
use neoui_proto::i18n::Lang;
use neoui_proto::lock::{CardIn, card_rows};
use neoui_proto::media::{Session, caps, state};
use neoui_proto::notification_policy::lock as level;
use neoui_proto::settings::Value;
use neoui_proto::wifi::LinkView;
use neoui_proto::{InputEvent, TouchPhase};
use neoui_render::Renderer;

const NOW: u64 = 1_795_691_635_000;

/// A drag from (x0, y0) to (x1, y1) in 10 moves, px.
fn drag(r: &mut Renderer, (x0, y0): (i32, i32), (x1, y1): (i32, i32)) {
    let touch =
        |r: &mut Renderer, x, y, phase| r.dispatch(InputEvent::Touch { id: 0, x, y, phase });
    touch(r, x0, y0, TouchPhase::Down);
    for k in 1..=10 {
        common::advance(17);
        touch(
            r,
            x0 + (x1 - x0) * k / 10,
            y0 + (y1 - y0) * k / 10,
            TouchPhase::Move,
        );
    }
    touch(r, x1, y1, TouchPhase::Up);
}

/// (O2, L2) The shell in Russian on the Pixel's screen, for a look at the lengths (Russian runs longer than English):
/// home, the apps menu, the shade's first stop, the control centre, the power menu and the lock screen with cards.
/// Snapshots `ru-home.png`, `ru-menu.png`, `ru-shade.png`, `ru-control.png`, `ru-power.png`, `ru-lock.png`.
#[test]
fn the_shell_in_russian() {
    let (w, h) = (1080, 2160);
    let d = common::dp(w, h);
    let px = |v: f32| (v * d) as i32;
    let mut r = common::renderer(w, h);
    let mut buf = vec![0; (w * h) as usize];
    r.show("home", "");
    assert!(r.apply_setting("ui.language", &Value::Str("ru".into())));
    assert_eq!(r.lang(), Lang::Ru);
    r.set_network(4, "Ucom", "LTE");
    r.set_wifi_link(&LinkView {
        shown: true,
        connected: true,
        name: "Home-5G".into(),
        bars: 4,
        band: "5 GHz".into(),
        ..LinkView::default()
    });
    let mon = LocalTime {
        year: 2026,
        month: 11,
        day: 16,
        weekday: 0,
        hour: 3,
        minute: 12,
    };
    r.set_now(&Face::new_in(Lang::Ru, &mon, true, ""));
    // the shade's date, as SYSSTART's clockwork formats it
    r.set_date_text(&datetime::date_text(Lang::Ru, &mon, 0));
    let song = Session {
        state: state::PLAYING,
        caps: caps::ALL,
        modes: 0,
        title: "Northern Lights".into(),
        artist: "The Harbour".into(),
        album: String::new(),
        art: 0,
        duration_ms: 200_000,
        position_ms: 10_000,
        at: NOW,
    };
    r.set_media(Some(("files", &song, true)), true, NOW);

    common::frame(&mut r, &mut buf, w, "home");
    common::write_png("ru-home.png", &buf, w, h);

    r.show("menu", "");
    common::frame(&mut r, &mut buf, w, "menu");
    common::write_png("ru-menu.png", &buf, w, h);
    r.show("home", "");

    // the shade's first stop (a tap on the status bar), then a pull on to the control centre
    common::tap(&mut r, px(180.0), px(12.0));
    common::frame(&mut r, &mut buf, w, "shade");
    assert!(r.overlay_open());
    common::write_png("ru-shade.png", &buf, w, h);
    let first_y = px(25.0 + 12.0 + 36.0 + 12.0 + 37.0);
    drag(&mut r, (px(60.0), first_y), (px(60.0), first_y + px(120.0)));
    common::frame(&mut r, &mut buf, w, "control");
    assert!(r.control_open());
    common::write_png("ru-control.png", &buf, w, h);
    r.close_shade();
    common::frame(&mut r, &mut buf, w, "closed");

    r.set_power_profiles(&[(1, "Без звука"), (0, "Обычный")], 1);
    r.set_power_menu(true);
    common::frame(&mut r, &mut buf, w, "power");
    common::write_png("ru-power.png", &buf, w, h);
    r.set_power_menu(false);

    let card = |key, app, lv, title, text, time| CardIn {
        key,
        app,
        level: lv,
        private: false,
        title,
        text,
        time,
    };
    let cards = [
        card(
            "messages",
            "Сообщения",
            level::HIDE_CONTENT,
            "Анна",
            "Уже еду",
            "сейчас",
        ),
        card(
            "calendar",
            "Календарь",
            level::SHOW,
            "Обед с Борисом",
            "13:00",
            "12:45",
        ),
        card(
            "phone",
            "Телефон",
            level::COUNTS,
            "Пропущенный вызов",
            "Борис",
            "12:01",
        ),
        card(
            "files",
            "Файлы",
            level::SHOW,
            "Скопировано",
            "a.pdf",
            "11:40",
        ),
        card(
            "files",
            "Файлы",
            level::SHOW,
            "Скопировано",
            "b.pdf",
            "11:39",
        ),
    ];
    let (rows, more) = card_rows(Lang::Ru, &cards, 2);
    r.set_lock_cards(&rows, more);
    r.set_lock(true, false);
    common::frame(&mut r, &mut buf, w, "lock");
    common::write_png("ru-lock.png", &buf, w, h);
}
