// SPDX-License-Identifier: GPL-3.0-only
//! D13 (docs neoui-shell/settings-data.md, set2-mobile): Mobile network's data rows, Access point names, an APN's
//! editor, Data usage and the connection's details sheet.
//! - The switches and choices are shell keys (`radio.data`, `data.roaming`, `data.network_mode`, `data.apn`): this app
//!   writes them, the shell hands them to MODEMD (NeoModem 2.11 `SET_DATA`, `SET_MODE`, `APN_SELECT`).
//! - What happened is MODEMD's (`DataStatus` in its status, read by `Modem::poll`) and NEONET's (INFO 16 through the
//!   shell: the active bearer, the cellular addresses, the months' usage).
//! - The profiles are MODEMD's: this app lists, saves and deletes them itself (`APN_LIST`, `APN_SAVE`, `APN_DELETE`,
//!   allowed to NEOSET's SID), so an APN password goes from the editor to MODEMD only. It is never read back (MODEMD
//!   lists none), logged or searched, and the field is emptied when the editor closes or the app hides (shortcut: the
//!   typed text still lives in a Slint string, freed unwiped, until Slint has a secret text field).
use crate::{Asked, Ctx, coded};
use alloc::string::String;
use alloc::vec::Vec;
use core::cell::RefCell;
use e32::dprintln;
use e32::ipc::TIpcArgs;
use e32::sys::{TPtr8, TPtrC8};
use modem_ipc::{Apn, data, op};
use neoui_proto::i18n::{current, t};
use neoui_proto::ipc as proto;
use neoui_proto::settings::registry::keys;
use neoui_proto::settings_app::mobile::{self as m, IP_TYPES};
use neoui_proto::settings_app::page::Page;
use neoui_proto::settings_app::wire::{self, MobileData};
use settings_ui::{ApnRow, SetState, SettingsApp, UsageRow, WifiDetail};
use slint::{ComponentHandle, Model, ModelRc, SharedString, VecModel};

/// A listed profile, as this app keeps it (never with a password).
#[derive(Clone, Default)]
struct Profile {
    id: u8,
    is_default: bool,
    selected: bool,
    has_password: bool,
    auth: u8,
    ip: u8,
    name: String,
    apn: String,
    user: String,
}

#[derive(Default)]
pub struct Mobile {
    /// INFO 16 as last read (`None`: the shell couldn't say yet)
    info: RefCell<Option<MobileData>>,
    /// MODEMD's profiles as last listed (`None`: not listed, or MODEMD can't)
    apns: RefCell<Option<Vec<Profile>>>,
}

/// The modes, the APN editor's choices: at start and when the language changes.
pub fn fill_fixed(ui: &SettingsApp) {
    let s = ui.global::<SetState>();
    let strings = |v: &[&str]| {
        ModelRc::new(VecModel::from(
            v.iter()
                .map(|x| SharedString::from(t(x)))
                .collect::<Vec<_>>(),
        ))
    };
    s.set_network_modes(strings(&m::MODES));
    s.set_network_mode_hints(strings(&m::MODE_HINTS));
    s.set_auths(strings(&m::AUTHS));
    s.set_ip_types(strings(&IP_TYPES.map(|(_, n)| n)));
}

/// The months and addresses NEONET reported (through the shell's INFO 16); a shell that can't say keeps what is shown.
fn read_info(ctx: &Ctx) {
    // a shell before 1.24, or NEONET not up yet: keep what is shown
    if let Ok((_, records)) = ctx.app.settings_records(proto::INFO_MOBILE_DATA)
        && let Some(d) = wire::decode_singleton(&records, MobileData::decode)
    {
        *ctx.mobile.info.borrow_mut() = d;
    }
}

/// MODEMD's profiles (`APN_LIST`); the reason there are none otherwise.
fn list(ctx: &Ctx) -> Result<Vec<Profile>, i32> {
    let mut b = alloc::vec![0u8; data::APN_LIST_ROOM];
    let mut des = TPtr8::new(&mut b);
    let mut args = TIpcArgs::new();
    args.des8(0, &mut des);
    let n = ctx.modem.borrow_mut().request(op::APN_LIST, &args)?;
    let len = des.len();
    let mut out = Vec::new();
    let mut at = 0;
    while out.len() < usize::try_from(n).unwrap_or(0) && at < len {
        let Some((a, used)) = Apn::read(&b[at..len]) else {
            break;
        };
        out.push(Profile {
            id: a.id,
            is_default: a.is_default,
            selected: a.selected,
            has_password: a.has_password,
            auth: a.auth,
            ip: a.ip,
            name: a.name.into(),
            apn: a.apn.into(),
            user: a.user.into(),
        });
        at += used;
    }
    Ok(out)
}

/// A profile's name as shown (its APN when it has none).
fn title(p: &Profile) -> &str {
    if p.name.is_empty() { &p.apn } else { &p.name }
}

/// Read what the open page shows (`now`: at once, else every 5 s for the profiles) and show it. Search reads it too.
pub fn refresh(ctx: &Ctx, ui: &SettingsApp, now: bool) {
    read_info(ctx);
    if now || ctx.ticks.get() % 5 == 0 {
        let listed = list(ctx);
        if let Err(e) = &listed {
            dprintln!("settings: APN list ({})", e);
        }
        *ctx.mobile.apns.borrow_mut() = listed.ok();
    }
    show(ctx, ui);
}

/// The rows, the pages and the sheet from what MODEMD and NEONET said last.
fn show(ctx: &Ctx, ui: &SettingsApp) {
    let s = ui.global::<SetState>();
    let lang = current();
    let data = ctx.modem.borrow().data;
    let info = ctx.mobile.info.borrow();
    let months = info.as_ref().map_or(&[][..], |i| i.months.as_slice());
    let usage = m::usage_row(lang, months);
    // the Mobile data row: the technology, then the bearer or this month's usage
    let rat = s.get_rat();
    let mut line = String::from(rat.as_str());
    if rat.is_empty() {
        line = t("No service").into();
    } else if s.get_roaming() {
        line = t("{} · roaming").replace("{}", &line);
    }
    let state = data.filter(|_| s.get_mobile_data() && !rat.is_empty());
    let extra = match state.map(|d| d.bearer) {
        Some(m::bearer::CONNECTING) => String::from(t("Connecting…")),
        Some(m::bearer::FAILED) => String::from(t("Not connected")),
        Some(m::bearer::OFF) if s.get_roaming() && !s.get_data_roaming() => {
            String::from(t("Off while roaming"))
        }
        Some(m::bearer::UP) => m::this_month(lang, months),
        _ => String::new(),
    };
    if !extra.is_empty() {
        line = alloc::format!("{line} · {extra}");
    }
    s.set_data_text(line.into());
    // Network mode: the one chosen, and the modem's when it applied another (or refused)
    let chosen = usize::try_from(s.get_network_mode()).unwrap_or(0).min(3);
    let mut mode = String::from(t(m::MODES[chosen]));
    if let Some(d) = data
        && usize::from(d.mode) != chosen
    {
        let applied = t(m::MODES[usize::from(d.mode).min(3)]);
        mode = alloc::format!("{mode} · {}", t("modem: {mode}").replace("{mode}", applied));
    }
    s.set_mode_text(mode.into());
    // the selected APN: MODEMD's flag, or its default when none is
    let apns = ctx.mobile.apns.borrow();
    let apn_text = match apns.as_ref() {
        Some(list) => match list.iter().find(|p| p.selected) {
            Some(p) => String::from(title(p)),
            None => String::from(t("Operator default")),
        },
        None => String::new(),
    };
    s.set_apn_text(apn_text.into());
    let rows: Vec<ApnRow> = apns
        .iter()
        .flatten()
        .map(|p| ApnRow {
            id: i32::from(p.id),
            name: title(p).into(),
            apn: p.apn.as_str().into(),
            note: if p.is_default {
                t("Operator default")
            } else {
                ""
            }
            .into(),
            selected: p.selected || (p.is_default && !apns.iter().flatten().any(|q| q.selected)),
            default: p.is_default,
        })
        .collect();
    let same = s.get_apns().row_count() == rows.len()
        && rows
            .iter()
            .enumerate()
            .all(|(i, r)| s.get_apns().row_data(i).as_ref() == Some(r));
    if !same {
        s.set_apns(ModelRc::new(VecModel::from(rows)));
    }
    s.set_apn_note(
        match apns.as_ref() {
            None => t("No modem: the profiles can't be read now"),
            Some(_) => "",
        }
        .into(),
    );
    // Data usage
    s.set_data_usage_text(usage.into());
    let first = months.first();
    s.set_data_month(first.map(|x| m::used(lang, x)).unwrap_or_default().into());
    s.set_data_since(first.map(|x| m::since(lang, x)).unwrap_or_default().into());
    s.set_data_ways(
        first
            .map(|x| m::both_ways(lang, x))
            .unwrap_or_default()
            .into(),
    );
    let earlier: Vec<UsageRow> = months
        .iter()
        .skip(1)
        .map(|x| UsageRow {
            title: m::start_day(lang, x).into(),
            value: m::used(lang, x).into(),
            detail: if x.partial {
                alloc::format!("{} {}", m::both_ways(lang, x), t("(partial)"))
            } else {
                m::both_ways(lang, x)
            }
            .into(),
        })
        .collect();
    if s.get_data_months().row_count() != earlier.len()
        || earlier
            .iter()
            .enumerate()
            .any(|(i, r)| s.get_data_months().row_data(i).as_ref() != Some(r))
    {
        s.set_data_months(ModelRc::new(VecModel::from(earlier)));
    }
    // the details sheet
    let row = |label: &str, value: String| WifiDetail {
        label: label.into(),
        value: value.into(),
    };
    let mut details = Vec::new();
    details.push(row(
        t("Status"),
        match data {
            _ if !s.get_mobile_data() => String::from(t("Off")),
            Some(d) => m::bearer_text(lang, d.bearer, d.v4, d.v6, d.reason),
            None => String::from(t("The modem can't say")),
        },
    ));
    details.push(row(
        t("Network"),
        if rat.is_empty() {
            String::from(t("No service"))
        } else {
            alloc::format!("{} · {}", s.get_operator(), rat)
        },
    ));
    if let Some(i) = info.as_ref() {
        if let Some((a, p)) = i.v4 {
            details.push(row(t("IPv4 address"), m::v4_text(a, p)));
        }
        if let Some((a, p)) = i.v6 {
            details.push(row(t("IPv6 address"), m::v6_text(a, p)));
        }
        details.push(row(
            t("Internet over"),
            String::from(t(match i.bearer {
                wire::bearer::WIFI => "Wi-Fi",
                wire::bearer::CELLULAR => "Mobile data",
                _ => "Nothing",
            })),
        ));
    }
    s.set_mobile_details(ModelRc::new(VecModel::from(details)));
}

/// The editor for profile `id` (0: a new one): its fields from the list, never a password.
fn edit(ctx: &Ctx, ui: &SettingsApp, id: u8) {
    let s = ui.global::<SetState>();
    let p = match id {
        0 => Some(Profile {
            ip: data::IP_V4V6,
            ..Profile::default()
        }),
        _ => ctx
            .mobile
            .apns
            .borrow()
            .iter()
            .flatten()
            .find(|p| p.id == id)
            .cloned(),
    };
    let Some(p) = p else { return };
    s.set_apn_id(i32::from(p.id));
    s.set_apn_default(p.is_default);
    s.set_apn_has_password(p.has_password);
    s.set_apn_name(p.name.as_str().into());
    s.set_apn_apn(p.apn.as_str().into());
    s.set_apn_user(p.user.as_str().into());
    s.set_apn_password(SharedString::new());
    s.set_apn_auth(i32::from(p.auth.min(data::AUTH_PAP_CHAP)));
    s.set_apn_ip(m::ip_index(p.ip) as i32);
    s.set_apn_message(SharedString::new());
    ctx.go(Page::ApnEdit);
    s.set_title(
        t(if id == 0 {
            "Add access point"
        } else {
            "Access point"
        })
        .into(),
    );
}

/// The editor's Save: one `APN_SAVE` with the typed password, if any (none typed keeps the stored one).
fn save(ctx: &Ctx, ui: &SettingsApp) {
    let s = ui.global::<SetState>();
    let auth = u8::try_from(s.get_apn_auth())
        .unwrap_or(0)
        .min(data::AUTH_PAP_CHAP);
    let typed = s.get_apn_password();
    // no authentication: no user name, and a stored password goes
    let (user, password) = if auth == data::AUTH_NONE {
        (SharedString::new(), s.get_apn_has_password().then_some(""))
    } else {
        (
            s.get_apn_user(),
            (!typed.is_empty()).then_some(typed.as_str()),
        )
    };
    let name = s.get_apn_name();
    let apn = s.get_apn_apn();
    let record = Apn {
        id: u8::try_from(s.get_apn_id()).unwrap_or(0),
        auth,
        ip: IP_TYPES[usize::try_from(s.get_apn_ip()).unwrap_or(2).min(2)].0,
        name: name.trim(),
        apn: apn.trim(),
        user: user.trim(),
        password,
        ..Apn::default()
    };
    let mut b = [0u8; Apn::MAX_LEN];
    let r = match record.write_save(&mut b) {
        Some(n) => {
            let des = TPtrC8::new(&b[..n]);
            let mut args = TIpcArgs::new();
            args.desc8(0, &des);
            ctx.modem.borrow_mut().request(op::APN_SAVE, &args)
        }
        None => Err(-6), // KErrArgument: a text over 100 bytes
    };
    b.fill(0); // the record held the password
    // the profile's id only: never its fields
    dprintln!("settings: APN save {} ({:?})", record.id, r);
    match r {
        Ok(id) if id > 0 => {
            s.set_apn_password(SharedString::new());
            refresh(ctx, ui, true);
            ctx.back();
        }
        Ok(_) | Err(-6) => s.set_apn_message(t("Each field takes at most 100 characters").into()),
        Err(-1) => s.set_apn_message(t("This access point is gone").into()),
        Err(-18) => s.set_apn_message(t("No modem: try again in a moment").into()),
        Err(e) => s.set_apn_message(coded("Couldn't save ({code})", e).into()),
    }
}

/// A confirmed Delete (`Asked::ApnDelete`).
pub fn delete(ctx: &Ctx, id: u8) {
    let mut args = TIpcArgs::new();
    args.int(0, i32::from(id));
    let r = ctx.modem.borrow_mut().request(op::APN_DELETE, &args);
    dprintln!("settings: APN delete {} ({:?})", id, r);
    // MODEMD fell back to its default: so does `data.apn`, or the shell's replay would pick a later profile that
    // reuses the id
    if r.is_ok()
        && crate::store::get(&ctx.app, keys::DATA_APN) == i32::from(id)
        && let Some(ui) = ctx.ui()
    {
        crate::store::write(&ctx.app, &ui, "data.apn", "0");
    }
    if let Err(e) = r {
        let text = match e {
            -21 => String::from(t("The operator's default profile can't be deleted")),
            _ => coded("Couldn't delete ({code})", e),
        };
        let _ = ctx.app.note(&text, "");
    }
    if let Some(ui) = ctx.ui() {
        refresh(ctx, &ui, true);
        if ctx.page.get() == Page::ApnEdit {
            ctx.back();
        }
    }
}

/// The pages' asks (`SetState.act`: "apn-select", "apn-edit", "apn-save", "apn-delete").
pub fn act(ctx: &Ctx, ui: &SettingsApp, action: &str, value: &str) {
    match action {
        // the shell sends the selection to MODEMD (APN_SELECT) and replays it at every start
        "apn-select" => {
            crate::store::write(&ctx.app, ui, "data.apn", value);
            // shown at once: MODEMD's list says so only after the shell sent it on (the next list)
            if let Ok(id) = value.parse::<u8>()
                && let Some(list) = ctx.mobile.apns.borrow_mut().as_mut()
            {
                list.iter_mut().for_each(|p| p.selected = p.id == id);
            }
            show(ctx, ui);
        }
        "apn-edit" => edit(ctx, ui, value.parse().unwrap_or(0)),
        "apn-save" => save(ctx, ui),
        "apn-delete" => {
            let s = ui.global::<SetState>();
            if let Ok(id) = u8::try_from(s.get_apn_id()) {
                let name: String = s.get_apn_name().chars().take(32).collect();
                ctx.ask(
                    t("Delete the access point {name}?").replace("{name}", &name),
                    "Delete",
                    Asked::ApnDelete(id),
                );
            }
        }
        _ => {}
    }
}

/// The editor closed or the app hid: the typed password goes.
pub fn forget_password(ui: &SettingsApp) {
    ui.global::<SetState>()
        .set_apn_password(SharedString::new());
}
