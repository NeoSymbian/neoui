// SPDX-License-Identifier: GPL-3.0-only
//! The shell's phone service, NeoModem's client in the UI server (C7). Commands use one session; a separately owned
//! notification future keeps status updates outstanding without blocking input or holding self-referential
//! descriptor pointers in `Phone`.
//! The Phone app (NEOPHONE, NeoSymbian/phone) draws the dialer, Recents, Contacts and the calls, and talks to MODEMD
//! itself. The shell keeps what is the system's: the status bar's network, the SIM prompt, the "Modem unavailable"
//! banner, Phone's and Messages' badges while they post none (their shade cards are their own, TP2b), bringing the
//! app up on its call page when a call comes,
//! the screen (wake on ring, on during a call), the volume keys in a call, the radio and ring settings, the network
//! time, and (C10, D13) mobile data: `radio.data`, `data.roaming`, `data.network_mode` and `data.apn` go to MODEMD
//! (NeoModem 2.11) at every connect and change, and Reset network settings removes the APNs the user added.

use crate::settings::Settings;
use alloc::format;
use alloc::vec::Vec;
use e32::dprintln;
use e32::ipc::{Session, TIpcArgs, TVersion};
use e32::process::Process;
use e32::sys::{TPtr8, TPtrC8};
use modem_ipc::{LogEntry, Status, call, log, modem, op, rat, reg, sim};
use neoui_proto::i18n::t;
use neoui_proto::settings::keys;
use neoui_render::Renderer;
use phone_rules::dial::{self, Flags, Kind};

fn connect() -> Result<Session, i32> {
    let (major, minor, build) = modem_ipc::VERSION;
    Session::connect(
        modem_ipc::NAME,
        TVersion {
            major: major as u8,
            minor: minor as u8,
            build: build as u16,
        },
    )
}

/// Owns its session so `next` can move into the launcher's select future without borrowing `Phone`.
pub struct Watch {
    session: Option<Session>,
    revision: u32,
    /// MODEMD was started (else there is nothing to watch: QEMU/CI, and the loop must not wake for it)
    present: bool,
    /// the wait before the next connect after a failure: 0.5 s doubling to 10 s, back to 0.5 s after a status
    backoff_ms: u32,
}

const BACKOFF_MS: u32 = 500;
const BACKOFF_MAX_MS: u32 = 10_000;

/// Cancels the held request before its future and descriptor storage are dropped, unless it completed.
struct Cancel<'a>(&'a Session, bool);
impl Drop for Cancel<'_> {
    fn drop(&mut self) {
        if !self.1 {
            let _ = self.0.send_receive(op::CANCEL_NOTIFY, &TIpcArgs::new());
        }
    }
}

impl Watch {
    pub fn new(present: bool) -> Self {
        Self {
            session: None,
            revision: u32::MAX,
            present,
            backoff_ms: BACKOFF_MS,
        }
    }

    async fn back_off(&mut self) {
        e32::time::delay(i32::try_from(self.backoff_ms * 1000).unwrap_or(i32::MAX)).await;
        self.backoff_ms = self.backoff_ms.saturating_mul(2).min(BACKOFF_MAX_MS);
    }

    pub async fn next(mut self) -> (Self, Option<Status>) {
        if !self.present {
            core::future::pending::<()>().await;
        }
        if self.session.is_none() {
            self.session = connect().ok();
            self.revision = u32::MAX;
        }
        if self.session.is_none() {
            self.back_off().await;
            return (self, None);
        }
        let session = self.session.as_ref().unwrap();
        // (D13) the 2.11 reply, with the data bearer (`Status::data`); a 2.10 MODEMD writes the 533 bytes of before
        let mut bytes = [0u8; Status::FULL_SIZE];
        let mut descriptor = TPtr8::new(&mut bytes);
        let result = {
            let mut args = TIpcArgs::new();
            args.des8(0, &mut descriptor);
            args.int(1, self.revision as i32);
            args.int(2, modem_ipc::data::STATUS);
            let future = session.send(op::NOTIFY, &args);
            let future = core::pin::pin!(future);
            // Declared after the pinned future: cancellation runs first on every exit path where it is still held.
            let mut cancel = Cancel(session, false);
            let r = future.await;
            cancel.1 = true; // completed: nothing to cancel
            r
        };
        let n = descriptor.len();
        let status = result
            .ok()
            .and_then(|_| Status::decode(bytes.get(..n)?))
            .map(|(s, _)| s);
        if let Some(s) = status {
            self.revision = s.revision;
            self.backoff_ms = BACKOFF_MS;
        } else {
            self.session = None;
            self.back_off().await;
        }
        (self, status)
    }
}

pub struct Phone {
    session: Option<Session>,
    present: bool,
    shown: Option<Status>,
    update: Option<Status>,
    disconnected: bool,
    volume: Option<u8>,
    preferences: Option<(u32, bool, modem_ipc::Ring, (u8, u8))>,
    preferences_retry_at: u64,
    /// a call started ringing since `take_ring` (the screen wakes for it)
    rang: bool,
    /// (TP5) a call started ringing since `take_ring_pull` (the banner or the full-screen call)
    ring_pull: bool,
    /// the SIM state whose PIN/blocked prompt the user put away ("Not now", or an emergency call)
    sim_dismissed: Option<u8>,
    /// the call log as MODEMD last sent it (for Phone's badge of missed calls) and its revision
    log: Vec<LogEntry>,
    log_revision: Option<u32>,
    /// (modem failed, new missed calls) as last shown
    availability: Option<(bool, u32)>,
    /// (D13) the data settings MODEMD took, with its generation, and when a refused send is tried again
    data_sent: Option<(u32, DataWish)>,
    data_retry_at: u64,
    /// the SMS revision the unread count was shown at (C9)
    sms_revision: Option<u32>,
}

impl Phone {
    pub fn start() -> Self {
        let present = match Process::spawn("MODEMD.EXE", "") {
            Ok(p) => {
                p.resume();
                dprintln!("neoui: modem daemon started");
                true
            }
            Err(e) => {
                dprintln!("neoui: no modem daemon ({})", e);
                false
            }
        };
        Self {
            session: None,
            present,
            shown: None,
            update: None,
            disconnected: false,
            volume: None,
            preferences: None,
            preferences_retry_at: 0,
            rang: false,
            ring_pull: false,
            sim_dismissed: None,
            log: Vec::new(),
            log_revision: None,
            availability: None,
            sms_revision: None,
            data_sent: None,
            data_retry_at: 0,
        }
    }

    /// Did a call start ringing since the last call? (Once per call: main's screen wakes for it.)
    pub fn take_ring(&mut self) -> bool {
        core::mem::take(&mut self.rang)
    }

    /// (TP5) Did a call start ringing since the last call? The main loop shows it as the banner or full screen.
    pub fn take_ring_pull(&mut self) -> bool {
        core::mem::take(&mut self.ring_pull)
    }

    /// A call is up (ringing, dialling or connected): the screen stays on.
    pub fn in_call(&self) -> bool {
        self.shown.as_ref().is_some_and(live)
    }

    /// The network's time (NITZ), once the modem has one.
    pub fn nitz(&self) -> Option<modem_ipc::Nitz> {
        self.shown.map(|s| s.nitz).filter(|n| n.utc != 0)
    }

    /// MODEMD was started (the watcher has something to watch).
    pub fn present(&self) -> bool {
        self.present
    }

    pub fn observe(&mut self, status: Option<Status>) {
        self.update = status;
        // only a session that had delivered status can be lost: MODEMD not up yet at boot is not "connection lost"
        self.disconnected = status.is_none() && self.shown.is_some();
        if status.is_none() {
            self.session = None;
            self.preferences = None;
            self.data_sent = None; // MODEMD keeps data off until the next connect sends them again
        }
    }

    /// The persisted shell store owns requested radio/sound preferences. MODEMD owns confirmation and recovery;
    /// replay the stored request once per generation and after reconnect, without overwriting it with old status.
    /// (The call settings, caller ID and the log's days, are the Phone app's: it sends them itself.)
    pub fn sync_settings(&mut self, settings: &Settings, now_ms: u64) {
        let Some(status) = self.shown else {
            return;
        };
        if status.modem == modem::FAILED || now_ms < self.preferences_retry_at {
            return;
        }
        let airplane = settings.get(keys::RADIO_AIRPLANE).unwrap_or(false);
        let ring = modem_ipc::Ring {
            volume: settings
                .get(keys::SOUND_RING_VOLUME)
                .unwrap_or(8)
                .clamp(0, 10) as u8,
            silent: settings.get(keys::SOUND_SILENT).unwrap_or(false),
            vibrate: settings.get(keys::SOUND_VIBRATE).unwrap_or(true),
        };
        // (SE2b) the profile's tones, sent with modem_ipc::tone::PRESENT so MODEMD takes them
        let tones = (
            settings.get(keys::SOUND_RINGTONE).unwrap_or(0).clamp(0, 15) as u8,
            settings
                .get(keys::SOUND_MESSAGE_TONE)
                .unwrap_or(0)
                .clamp(0, 15) as u8,
        );
        let desired = (status.generation, airplane, ring, tones);
        if self.preferences == Some(desired) {
            return;
        }
        // the ring first: entering or leaving Offline (a sound profile) changes both, and MODEMD must never have the
        // radio back with the old profile's ring (SE2a)
        let send = |tones: (u8, u8)| {
            self.session.as_ref().map_or(-18, |session| {
                let mut args = TIpcArgs::new();
                args.int(0, i32::from(ring.volume));
                args.int(1, i32::from(ring.silent));
                args.int(2, i32::from(ring.vibrate));
                args.int(3, modem_ipc::tone::pack(tones.0, tones.1));
                session
                    .send_receive(op::RING_SETTINGS, &args)
                    .unwrap_or_else(|e| e)
            })
        };
        let mut ring_result = send(tones);
        // (D6) a 2.7 MODEMD refuses the user's own sounds (ids 4..=15): the built-in tone in their place until it
        // restarts (a new generation sends the real ones again)
        let built_in = |t: u8| if t > 3 { 0 } else { t };
        if ring_result == -6 && (built_in(tones.0), built_in(tones.1)) != tones {
            ring_result = send((built_in(tones.0), built_in(tones.1)));
            dprintln!(
                "neoui: MODEMD refused your sounds: the built-in tone ({})",
                ring_result
            );
        }
        let radio_result = self.request("airplane", if airplane { "1" } else { "0" });
        dprintln!(
            "neoui: modem ring volume {} silent {} vibrate {} tones {:#04x}, airplane {} ({}, {})",
            ring.volume,
            ring.silent,
            ring.vibrate,
            tones.0 | tones.1 << 4,
            airplane,
            ring_result,
            radio_result
        );
        if radio_result == 0 && ring_result == 0 {
            self.preferences = Some(desired);
        } else {
            self.preferences_retry_at = now_ms.saturating_add(1_000);
        }
    }

    /// (D13) Mobile data as stored, to MODEMD: `SET_DATA` (data on, roaming allowed), `SET_MODE`, `APN_SELECT`, once
    /// per MODEMD generation and connection and after each change. MODEMD gates the bearer itself (registration,
    /// roaming, airplane mode). A 2.10 MODEMD (`KErrNotSupported`) or the modem's refusal of a mode or a gone profile
    /// isn't sent again until something changes; MODEMD's status shows what it applied.
    pub fn sync_data(&mut self, settings: &Settings, now_ms: u64) {
        let Some(status) = self.shown else {
            return;
        };
        if RESYNC_DATA.swap(false, core::sync::atomic::Ordering::Relaxed) {
            self.data_sent = None; // a Reset network settings that failed after turning data off
        }
        if status.modem == modem::FAILED || now_ms < self.data_retry_at {
            return;
        }
        let want = DataWish {
            on: settings.get(keys::RADIO_DATA).unwrap_or(true),
            roaming: settings.get(keys::DATA_ROAMING).unwrap_or(false),
            mode: settings
                .get(keys::DATA_NETWORK_MODE)
                .unwrap_or(0)
                .clamp(0, 3),
            apn: settings.get(keys::DATA_APN).unwrap_or(0).clamp(0, 255),
        };
        let sent = self
            .data_sent
            .filter(|(g, _)| *g == status.generation)
            .map(|(_, w)| w);
        if sent == Some(want) {
            return;
        }
        if self.session.is_none() {
            self.session = connect().ok();
        }
        let Some(session) = self.session.as_ref() else {
            self.data_retry_at = now_ms.saturating_add(1_000);
            return;
        };
        let call = |function: i32, a0: i32, a1: i32| {
            let mut args = TIpcArgs::new();
            args.int(0, a0).int(1, a1);
            session.send_receive(function, &args).unwrap_or_else(|e| e)
        };
        // shortcut: SET_MODE waits here for the modem's answer (MODEMD times it out at 15 s), freezing the shell that
        // long if the modem is stuck; send it asynchronously if that shows on the phone
        let data = call(op::SET_DATA, i32::from(want.on), i32::from(want.roaming));
        // the mode and the APN only when they changed (each can restart the radio or the bearer)
        let mode = match sent {
            Some(s) if s.mode == want.mode => 0,
            _ => call(op::SET_MODE, want.mode, 0),
        };
        let apn = match sent {
            Some(s) if s.apn == want.apn => 0,
            _ => call(op::APN_SELECT, want.apn, 0),
        };
        dprintln!(
            "neoui: modem data {} roaming {} mode {} apn {} ({}, {}, {})",
            want.on,
            want.roaming,
            want.mode,
            want.apn,
            data,
            mode,
            apn
        );
        // final: done, an older MODEMD (-5), the modem refused the mode (-1000 - QMI error), an unknown profile (-1)
        let settled = |r: i32| r >= 0 || r == -5 || r <= -1000 || r == -1;
        if settled(data) && settled(mode) && settled(apn) {
            self.data_sent = Some((status.generation, want));
        } else {
            self.data_retry_at = now_ms.saturating_add(1_000);
        }
    }

    /// The SIM prompt covers the shell (until it is put away for this SIM state).
    pub fn modal(&self) -> bool {
        self.shown.is_some_and(|s| {
            matches!(s.sim, sim::PIN_REQUIRED | sim::BLOCKED) && self.sim_dismissed != Some(s.sim)
        })
    }

    pub fn poll(&mut self, ui: &mut Renderer, settings: &Settings) {
        for (action, value) in ui.take_phone() {
            self.act(ui, &action, &value);
        }
        if !self.present {
            return;
        }
        if self.disconnected {
            self.disconnected = false;
            self.shown = None;
            ui.set_network(0, t("No service"), "");
            ui.set_network_state(t("No service"), false);
            ui.set_phone_feedback(false, t("Modem connection lost"));
        }
        if let Some(s) = self.update.take() {
            self.show(ui, s);
        }
        // phone.missed_seen moves on when the Phone app shows Recents' missed calls
        let failed = self.shown.is_some_and(|s| s.modem == modem::FAILED);
        let availability = (failed, self.new_missed(settings));
        if self.availability != Some(availability) {
            self.availability = Some(availability);
            ui.set_phone_availability(availability.0, availability.1);
        }
    }

    /// A new status from MODEMD.
    fn show(&mut self, ui: &mut Renderer, s: Status) {
        let old = self.shown;
        let ringing = |x: &Status| {
            x.calls
                .as_slice()
                .iter()
                .any(|c| matches!(c.state, call::INCOMING | call::WAITING))
        };
        let rings = ringing(&s) && !old.as_ref().is_some_and(ringing);
        let starts = live(&s) && !old.as_ref().is_some_and(live);
        let app_in_front = ui.screen() == "phone";
        if rings {
            self.rang = true;
        }
        // (TP5) a call ringing: the main loop picks the banner or the full-screen call (host `calls::ringing`); one
        // started elsewhere brings the Phone app up on its call page (host::PAGES)
        if rings {
            self.ring_pull = true;
        } else if starts && !app_in_front && !incoming_setup(&s) {
            // (an incoming call's first status is SETUP, before INCOMING: it is still going to ring, so it's the
            // banner's or the full-screen call's to show, not a started call's)
            ui.show("phone", "call");
        }
        self.volume = None;
        // Registration and RAT survive a failed stop/recovery in MODEMD's cached protocol status. They describe
        // the previous radio session until the currently available modem confirms that it is online again.
        // a SIM known to be gone isn't registered, whatever the cached registration still says
        let registered = s.modem == modem::ONLINE
            && s.radio_online
            && s.sim != sim::ABSENT
            && matches!(s.reg, reg::HOME | reg::ROAMING);
        let technology = if registered {
            match s.rat {
                rat::LTE => "LTE",
                rat::UMTS => "3G",
                rat::GSM => "2G",
                _ => "",
            }
        } else {
            ""
        };
        let network = match s.modem {
            modem::FAILED => t("No service"),
            modem::RECOVERING => t("Recovering…"),
            modem::BOOTING => t("Starting modem…"),
            _ if s.airplane && !s.radio_online => t("Airplane mode"),
            _ if registered => s.operator.as_str(),
            _ => t("No service"),
        };
        ui.set_network(
            if registered { s.bars as i32 } else { 0 },
            network,
            technology,
        );
        // the status bar names only what's wrong (tp-statusbar): airplane mode shows its plane instead
        let note = match s.modem {
            modem::FAILED => t("No service"),
            modem::RECOVERING => t("Recovering…"),
            modem::BOOTING => "",
            _ if s.airplane && !s.radio_online => "",
            _ if registered => "",
            // no "SOS": emergency calls aren't placed yet, so the bar mustn't promise them
            _ if s.sim == sim::ABSENT => t("No SIM"),
            _ => t("No service"),
        };
        ui.set_network_state(note, registered && s.reg == reg::ROAMING);
        let feedback = if s.result < 0 {
            t("Action failed ({code})").replace("{code}", &format!("{}", s.result))
        } else {
            alloc::string::String::new()
        };
        ui.set_phone_feedback(s.pending, &feedback);
        if self.sim_dismissed.is_some_and(|d| d != s.sim) {
            self.sim_dismissed = None; // a new SIM state asks again
        }
        let prompt = self.sim_dismissed.is_none();
        ui.set_sim(
            prompt && s.sim == sim::PIN_REQUIRED,
            prompt && s.sim == sim::BLOCKED,
            (s.pin_attempts != u8::MAX).then_some(s.pin_attempts),
        );
        if self.log_revision != Some(s.log_revision) && self.fetch_log() {
            self.log_revision = Some(s.log_revision);
        }
        // (no earpiece blanking until there is a proximity sensor: the screen is main's screen.rs alone)
        // unread messages (C9): Messages' badge while it posts none (its cards are its own since TP2b)
        if self.sms_revision != Some(s.sms_revision) {
            self.sms_revision = Some(s.sms_revision);
            ui.set_unread_messages(u32::from(s.sms_unread));
        }
        self.shown = Some(s);
    }

    /// One action of the SIM prompt or the modem banner (Renderer::take_phone).
    fn act(&mut self, ui: &mut Renderer, action: &str, value: &str) {
        match action {
            "sim-dismiss" => {
                self.sim_dismissed = self.shown.map(|s| s.sim);
                ui.set_sim(false, false, None);
            }
            "dial" => self.dial(ui, value),
            _ => {
                let r = self.request(action, value);
                // The action name and completion are safe; the descriptor (PIN) is never logged.
                dprintln!("neoui: phone {} -> {}", action, r);
                if r < 0 {
                    ui.set_phone_feedback(
                        false,
                        &t("Could not complete action ({code})").replace("{code}", &format!("{r}")),
                    );
                }
            }
        }
    }

    /// (TP9) The lock screen's emergency dialer: an emergency number only (false for anything else, not dialled).
    pub fn emergency(&mut self, ui: &mut Renderer, typed: &str) -> bool {
        let flags = Flags {
            send: true,
            in_call: self.in_call(),
        };
        if !matches!(dial::classify(typed, flags), Kind::Emergency(_)) {
            return false;
        }
        self.dial(ui, typed);
        true
    }

    /// The SIM prompt's emergency call, as the Symbian^3 parser reads the number (docs/symbian-phone-sources.md §5).
    fn dial(&mut self, ui: &mut Renderer, typed: &str) {
        let flags = Flags {
            send: true,
            in_call: self.in_call(),
        };
        match dial::classify(typed, flags) {
            Kind::Number { clir, number, .. } => {
                let wire = format!("{}{}", clir.map_or("", |c| c.prefix()), number);
                let r = self.request("dial", &wire);
                dprintln!("neoui: phone dial -> {}", r);
                if r < 0 {
                    ui.set_phone_feedback(
                        false,
                        &t("Call failed ({code})").replace("{code}", &format!("{r}")),
                    );
                }
            }
            Kind::Emergency(_) => ui.set_phone_feedback(
                false,
                t("Emergency calls are not supported on this phone yet"),
            ),
            _ => {}
        }
    }

    /// MODEMD's call log (C8); false when it couldn't be read.
    fn fetch_log(&mut self) -> bool {
        if self.session.is_none() {
            self.session = connect().ok();
        }
        let Some(session) = self.session.as_ref() else {
            return false;
        };
        let mut bytes = alloc::vec![0u8; modem_ipc::MAX_LOG * LogEntry::SIZE];
        let mut d = TPtr8::new(&mut bytes);
        let mut args = TIpcArgs::new();
        args.des8(0, &mut d);
        if session
            .send_receive(op::CALL_LOG, &args)
            .unwrap_or_else(|e| e)
            < 0
        {
            return false;
        }
        let n = d.len();
        self.log = bytes[..n]
            .as_chunks::<{ LogEntry::SIZE }>()
            .0
            .iter()
            .filter_map(|c| LogEntry::from_bytes(c))
            .collect();
        true
    }

    /// Missed calls the Phone app hasn't shown yet (newer than `phone.missed_seen`).
    fn new_missed(&self, settings: &Settings) -> u32 {
        let seen = settings.get(keys::PHONE_MISSED_SEEN).unwrap_or(0) as u32;
        self.log
            .iter()
            .filter(|e| e.kind == log::MISSED && e.id > seen)
            .count() as u32
    }

    /// (TP3) The call's volume while a call has the audio, for the volume HUD.
    pub fn call_volume(&self) -> Option<u8> {
        let s = self.shown.as_ref().filter(|s| s.audio.on)?;
        Some(self.volume.unwrap_or(s.audio.volume))
    }

    pub fn volume_key(&mut self, up: bool) -> bool {
        let Some(s) = self.shown else {
            return false;
        };
        if !s.audio.on {
            return false;
        }
        let now = self.volume.unwrap_or(s.audio.volume);
        let volume = if up {
            (now + 1).min(10)
        } else {
            now.saturating_sub(1)
        };
        if self.request("volume", &format!("{volume}")) == 0 {
            self.volume = Some(volume);
        }
        true
    }

    fn request(&mut self, action: &str, value: &str) -> i32 {
        if self.session.is_none() {
            self.session = connect().ok();
        }
        let Some(session) = self.session.as_ref() else {
            return -18;
        };
        let descriptor = TPtrC8::new(value.as_bytes());
        let mut args = TIpcArgs::new();
        let function = match action {
            "dial" | "pin" => {
                args.desc8(0, &descriptor);
                if action == "dial" {
                    op::DIAL
                } else {
                    op::VERIFY_PIN
                }
            }
            "airplane" => {
                args.int(0, i32::from(value == "1"));
                op::AIRPLANE
            }
            "volume" => {
                args.int(0, value.parse().unwrap_or(8));
                op::VOLUME
            }
            "retry" => op::RETRY,
            _ => return -5,
        };
        session.send_receive(function, &args).unwrap_or_else(|e| e)
    }
}

/// (D13) The mobile data settings the shell sends MODEMD.
#[derive(Clone, Copy, PartialEq, Eq)]
struct DataWish {
    on: bool,
    roaming: bool,
    mode: i32,
    apn: i32,
}

/// Set by [`reset_data`]: [`Phone::sync_data`] sends everything again (data was turned off behind its back).
static RESYNC_DATA: core::sync::atomic::AtomicBool = core::sync::atomic::AtomicBool::new(false);

/// Settings → Reset network settings, MODEMD's part (D19, D13): the bearer down, the modem's default profile selected
/// and every profile the user added deleted, on a session of its own. The restart after the reset brings data back
/// with the stored switches. No MODEMD (QEMU) or a 2.10 one (no profiles): nothing to do.
pub fn reset_data() -> Result<(), i32> {
    let Ok(s) = connect() else {
        return Ok(());
    };
    // a failure below leaves no restart: the shell sends the stored switches again
    RESYNC_DATA.store(true, core::sync::atomic::Ordering::Relaxed);
    let call = |function: i32, a0: i32| {
        let mut args = TIpcArgs::new();
        args.int(0, a0).int(1, 0);
        s.send_receive(function, &args)
    };
    match call(op::SET_DATA, 0) {
        Err(-5) => return Ok(()), // KErrNotSupported: a MODEMD before 2.11
        r => r?,
    };
    call(op::APN_SELECT, 0)?;
    let mut b = alloc::vec![0u8; modem_ipc::data::APN_LIST_ROOM];
    let mut ids = Vec::new();
    {
        let mut des = TPtr8::new(&mut b);
        let mut args = TIpcArgs::new();
        args.des8(0, &mut des);
        let count = s.send_receive(op::APN_LIST, &args)?;
        let n = des.len();
        let mut at = 0;
        for _ in 0..count {
            let Some((a, used)) = b.get(at..n).and_then(modem_ipc::Apn::read) else {
                break;
            };
            if !a.is_default {
                ids.push(a.id);
            }
            at += used;
        }
    }
    for id in &ids {
        match call(op::APN_DELETE, i32::from(*id)) {
            Ok(_) | Err(-21) | Err(-1) => {} // the default, or already gone
            Err(e) => return Err(e),
        }
    }
    dprintln!("neoui: reset network settings: {} APNs removed", ids.len());
    Ok(())
}

/// An incoming call MODEMD reports in SETUP: the status before it rings (TP5).
fn incoming_setup(status: &Status) -> bool {
    status
        .calls
        .as_slice()
        .iter()
        .any(|c| c.incoming && c.state == call::SETUP)
}

fn live(status: &Status) -> bool {
    status
        .calls
        .as_slice()
        .iter()
        .any(|c| !matches!(c.state, call::NONE | call::END))
}
