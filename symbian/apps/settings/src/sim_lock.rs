// SPDX-License-Identifier: GPL-3.0-only
//! D11, SIM card lock (set2-sim-lock): MODEMD's SIM PIN protection (NeoModem 2.9's extended `STATUS`) on the
//! Mobile row and the page, and Use SIM PIN / Change SIM PIN on a worker thread with its own NeoModem session, so
//! the card's answer (up to MODEMD's 15 s) never holds the UI.
//!
//! The PINs never live in Slint: each key of a PIN field comes here (`SetState.pin-key`) into a [`PinBuf`] (zeroed on
//! clear and drop), and the field only draws dots (shortcut: each key still passes through Slint as a one-character
//! event string, freed unwiped, until Slint has a secret key event). The buffers are wiped at submit, Back, hide and
//! another page; the request's one copy is boxed (only its pointer moves) and wiped after the request. They never reach a log, the settings store, the row model's facts or search.
//! The sheet freezes the card it opened on (epoch = card slot + application, generation, tries); the worker and MODEMD
//! both refuse the request if any of them moved. MODEMD is authenticated by its SID before anything is sent. Nothing
//! here retries: a lost answer is "Result unknown".
use alloc::boxed::Box;
use alloc::string::String;
use core::cell::{Cell, RefCell};
use e32::dprintln;
use e32::ipc::{Session, TIpcArgs, TVersion};
use e32::sync::Mutex;
use e32::sys::{TPtr8, TPtrC8};
use modem_ipc::{Protection, Status, op, pin, sim};
use neoui_proto::i18n::{current, t};
use neoui_proto::settings_app::sim_lock::{
    self as sl, Gate, Lock, Opened, PinBuf, wipe as wipe_bytes,
};
use settings_ui::{SetState, SettingsApp};
use slint::{ComponentHandle, SharedString};

/// What MODEMD said last: the lock, the card's tries, the epoch and generation a request must name.
#[derive(Clone, Copy)]
struct Seen {
    lock: Lock,
    tries: Option<u8>,
    epoch: u32,
    generation: u32,
}

/// One request for the worker; its PINs are wiped as soon as the worker has copied them.
#[derive(Default)]
struct Job {
    /// None: a new PIN (CHANGE_PIN); Some(on): SET_PIN_PROTECTION
    on: Option<bool>,
    old: [u8; 8],
    old_n: usize,
    new: [u8; 8],
    new_n: usize,
    epoch: u32,
    generation: u32,
    tries: u8,
}

#[derive(Default)]
struct Shared {
    busy: bool,
    /// boxed: a moved `Job` would leave its PINs behind in the slot it left
    job: Option<Box<Job>>,
    /// the finished request: (result, protection asked for, the card's tries read after it)
    done: Option<(i32, Option<bool>, Option<u8>)>,
}

/// The sheet's three PIN fields.
#[derive(Default)]
struct Pins {
    old: PinBuf,
    new: PinBuf,
    again: PinBuf,
}

pub struct SimLock {
    shared: Option<&'static Mutex<Shared>>,
    seen: Cell<Option<Seen>>,
    /// what MODEMD said when the sheet opened (re-read after a refusal): the request is for that card only
    opened: Cell<Opened<Seen>>,
    /// the one-try warning was shown: the next press sends
    confirmed: Cell<bool>,
    pins: RefCell<Pins>,
}

impl Default for SimLock {
    fn default() -> Self {
        SimLock {
            shared: Mutex::new(Shared::default())
                .ok()
                .map(|m| &*Box::leak(Box::new(m))),
            seen: Cell::new(None),
            opened: Cell::default(),
            confirmed: Cell::new(false),
            pins: RefCell::default(),
        }
    }
}

/// MODEMD's answer as the page's lock: `None` when it doesn't answer; a 2.8 MODEMD's 533 bytes have no protection.
fn lock_of(st: Option<&(Status, Option<Protection>)>) -> Lock {
    let Some((st, prot)) = st else {
        return Lock::NoModem;
    };
    match (st.sim, prot) {
        (sim::ABSENT, _) => Lock::NoSim,
        (sim::UNKNOWN | sim::ERROR, _) => Lock::NotReady,
        (_, None) => Lock::OldModem,
        (_, Some(p)) => match p.state {
            pin::REQUIRED => Lock::Required,
            pin::VERIFIED => Lock::On,
            pin::DISABLED => Lock::Off,
            pin::BLOCKED => Lock::Blocked,
            pin::PERM_BLOCKED => Lock::PermBlocked,
            _ => Lock::Unknown,
        },
    }
}

/// The extended STATUS on `session`, decoded by the length MODEMD wrote.
pub fn read(session: &Session) -> Option<(Status, Option<Protection>)> {
    // (D13) the 2.11 reply: the protection, then the data bearer (`Status::data`)
    let mut b = [0u8; Status::FULL_SIZE];
    let mut des = TPtr8::new(&mut b);
    let mut args = TIpcArgs::new();
    args.des8(0, &mut des).int(2, modem_ipc::data::STATUS);
    session.send_receive(op::STATUS, &args).ok()?;
    let n = des.len();
    Status::decode(b.get(..n)?)
}

impl SimLock {
    /// MODEMD's latest status (from Modem::poll) onto the Mobile row and the page; a finished request's outcome.
    pub fn show(&self, ui: &SettingsApp, st: Option<&(Status, Option<Protection>)>) {
        let s = ui.global::<SetState>();
        let lock = lock_of(st);
        let tries = st.and_then(|(st, _)| sl::attempts(st.pin_attempts));
        let seen = st.map(|(st, p)| Seen {
            lock,
            tries,
            epoch: p.map_or(0, |p| p.epoch),
            generation: st.generation,
        });
        self.seen.set(seen);
        let mut opened = self.opened.get();
        opened.poll(seen); // before this poll's outcome: a refusal waits for the next status
        self.opened.set(opened);
        s.set_sim_lock_text(t(lock.summary()).into());
        s.set_sim_pin_on(matches!(lock, Lock::On | Lock::Required));
        s.set_sim_can_toggle(lock.can_toggle());
        s.set_sim_can_change(lock.can_change());
        s.set_sim_attempts(
            tries
                .map_or_else(String::new, |n| alloc::format!("{n}"))
                .into(),
        );
        s.set_sim_note(t(lock.note()).into());
        let Some(shared) = self.shared else { return };
        let mut g = shared.lock();
        s.set_sim_busy(g.busy);
        if let Some((r, on, after)) = g.done.take() {
            dprintln!("settings: SIM PIN request finished ({})", r);
            // the tries the worker read after the answer: this poll's status may predate it
            s.set_sim_outcome(sl::outcome(current(), r, on, after.or(tries)).into());
            if r != 0 {
                // the card may have changed (a try used): a retry is for the card as MODEMD reads it next
                let mut opened = self.opened.get();
                opened.refused();
                self.opened.set(opened);
            }
            // done: the sheet closes; refused: it stays with the outcome (its fields are empty already)
            if r == 0 && s.get_sheet().starts_with("sim-") {
                s.set_sheet(SharedString::new());
            }
            s.set_sim_warning(SharedString::new());
        }
    }

    /// The page's and the sheets' actions: "sim-toggle" + "1"/"0" (the switch's wish: its sheet), "sim-change" (its
    /// sheet), "sim-submit" (the sheet's fields), "sim-cancel".
    pub fn act(&self, ui: &SettingsApp, action: &str, value: &str) {
        let s = ui.global::<SetState>();
        let seen = self.seen.get();
        let lock = seen.map_or(Lock::NoModem, |v| v.lock);
        match action {
            "sim-toggle" | "sim-change" => {
                self.clear(ui);
                self.confirmed.set(false);
                s.set_sim_warning(SharedString::new());
                s.set_sim_outcome(SharedString::new());
                let change = action == "sim-change";
                let ok = if change {
                    lock.can_change()
                } else {
                    lock.can_toggle()
                };
                if !ok {
                    dprintln!("settings: SIM PIN sheet refused ({:?})", lock);
                    s.set_sim_outcome(t(lock.note()).into());
                    return;
                }
                dprintln!("settings: SIM PIN sheet opened");
                s.set_sim_want_on(value == "1");
                let mut opened = Opened::default();
                opened.open(seen); // D11: the sheet is for this card as it is now
                self.opened.set(opened);
                s.set_sheet(if change { "sim-change" } else { "sim-pin" }.into());
            }
            "sim-submit" => self.submit(ui),
            _ => {
                self.clear(ui);
                self.confirmed.set(false);
            }
        }
    }

    fn submit(&self, ui: &SettingsApp) {
        let s = ui.global::<SetState>();
        let change = s.get_sheet() == "sim-change";
        let mut job = Box::new(Job {
            on: (!change).then(|| s.get_sim_want_on()),
            ..Job::default()
        });
        // copy the digits out, then empty the fields whatever happens next
        let copy = |p: &PinBuf, buf: &mut [u8; 8]| -> Result<usize, &'static str> {
            sl::check(p.as_bytes())?;
            buf[..p.len()].copy_from_slice(p.as_bytes());
            Ok(p.len())
        };
        let checked = (|| {
            let pins = self.pins.borrow();
            job.old_n = copy(&pins.old, &mut job.old)?;
            if change {
                job.new_n = copy(&pins.new, &mut job.new)?;
                if pins.new.as_bytes() != pins.again.as_bytes() {
                    return Err("The new PINs don't match");
                }
            }
            Ok(())
        })();
        let warned = self.confirmed.replace(false);
        self.clear(ui);
        if let Err(why) = checked {
            wipe(&mut job);
            s.set_sim_warning(t(why).into());
            return;
        }
        // the card the sheet opened on; the worker checks MODEMD still says the same
        let opened = self.opened.get();
        let Some(seen) = opened.get() else {
            wipe(&mut job);
            s.set_sim_warning(if opened.rereading() {
                t("Reading the SIM again; try again in a moment.").into()
            } else {
                t(Lock::NoModem.note()).into()
            });
            return;
        };
        match sl::gate(seen.lock, seen.tries, change, warned) {
            Gate::Send => {}
            Gate::ConfirmLast => {
                // the fields are empty again: the second press needs the PIN typed again, knowingly
                wipe(&mut job);
                self.confirmed.set(true);
                s.set_sim_warning(t(sl::LAST_TRY).into());
                return;
            }
            Gate::Refuse(why) => {
                wipe(&mut job);
                s.set_sim_warning(t(why).into());
                return;
            }
        }
        (job.epoch, job.generation, job.tries) =
            (seen.epoch, seen.generation, seen.tries.unwrap_or(0));
        let Some(shared) = self.shared else {
            wipe(&mut job);
            return;
        };
        {
            let mut g = shared.lock();
            if g.busy {
                drop(g);
                wipe(&mut job);
                s.set_sim_warning(t("Still waiting for the SIM's answer").into());
                return;
            }
            g.busy = true;
            g.job = Some(job);
        }
        s.set_sim_busy(true);
        s.set_sim_warning(SharedString::new());
        s.set_sim_outcome(SharedString::new());
        // shortcut: the JoinHandle is dropped (as storage.rs's scan), a few bytes per request until e32 frees it
        let spawned = e32::thread::spawn(move || {
            let done = work(shared);
            let mut g = shared.lock();
            g.busy = false;
            g.done = Some(done);
            0
        });
        if let Err(e) = spawned {
            dprintln!("settings: SIM PIN worker didn't start ({})", e);
            let mut g = shared.lock();
            if let Some(mut j) = g.job.take() {
                wipe(&mut j);
            }
            g.busy = false;
            s.set_sim_busy(false);
            s.set_sim_warning(t("Couldn't start; nothing was sent").into());
        }
    }
}

/// The worker: its own session, the status on it (MODEMD checks the session saw the epoch and generation it
/// names), the same card and tries the user saw, then the one request, then the card's tries after it. Its PINs are
/// wiped before it returns.
fn work(shared: &'static Mutex<Shared>) -> (i32, Option<bool>, Option<u8>) {
    let Some(mut job) = shared.lock().job.take() else {
        return (-18, None, None);
    };
    let on = job.on;
    let (r, after) = send(&job);
    wipe(&mut job);
    (r, on, after)
}

fn send(job: &Job) -> (i32, Option<u8>) {
    let (major, minor, build) = modem_ipc::VERSION;
    let v = TVersion {
        major: major as u8,
        minor: minor as u8,
        build: build as u16,
    };
    let Ok(session) = Session::connect_checked(modem_ipc::NAME, v, modem_ipc::SERVER_SID) else {
        return (-18, None);
    };
    match read(&session) {
        Some((st, Some(p)))
            if p.epoch == job.epoch
                && st.generation == job.generation
                && st.pin_attempts == job.tries => {}
        Some((_, None)) => return (-5, None), // a 2.8 MODEMD: no PIN changes
        _ => return (pin::STALE, None),
    }
    let old = TPtrC8::new(&job.old[..job.old_n]);
    let new = TPtrC8::new(&job.new[..job.new_n]);
    let mut args = TIpcArgs::new();
    args.desc8(0, &old)
        .int(2, job.epoch as i32)
        .int(3, job.generation as i32);
    let function = match job.on {
        Some(on) => {
            args.int(1, i32::from(on));
            op::SET_PIN_PROTECTION
        }
        None => {
            args.desc8(1, &new);
            op::CHANGE_PIN
        }
    };
    let r = session
        .send_receive(function, &args)
        .map_or_else(|e| e, |_| 0);
    // MODEMD finishes a request only after reading the card again, so this is the count after the answer
    let after = read(&session).and_then(|(st, _)| sl::attempts(st.pin_attempts));
    (r, after)
}

fn wipe(job: &mut Job) {
    wipe_bytes(&mut job.old);
    wipe_bytes(&mut job.new);
    job.old_n = 0;
    job.new_n = 0;
}

impl Drop for Job {
    fn drop(&mut self) {
        wipe(self);
    }
}

impl SimLock {
    /// A key in PIN field `field` ("old", "new", "again"): into its buffer; the field shows the new count as dots.
    pub fn key(&self, ui: &SettingsApp, field: &str, key: &str) -> bool {
        let mut pins = self.pins.borrow_mut();
        let s = ui.global::<SetState>();
        let buf = match field {
            "old" => &mut pins.old,
            "new" => &mut pins.new,
            "again" => &mut pins.again,
            _ => return false,
        };
        let took = buf.key(key);
        let n = buf.len() as i32;
        match field {
            "old" => s.set_sim_old_n(n),
            "new" => s.set_sim_new_n(n),
            _ => s.set_sim_again_n(n),
        }
        took
    }

    /// Empty the sheet's PIN fields, buffers wiped (submit, Back, hide, another page).
    pub fn clear(&self, ui: &SettingsApp) {
        let mut pins = self.pins.borrow_mut();
        pins.old.clear();
        pins.new.clear();
        pins.again.clear();
        let s = ui.global::<SetState>();
        for set in [
            SetState::set_sim_old_n,
            SetState::set_sim_new_n,
            SetState::set_sim_again_n,
        ] {
            set(&s, 0);
        }
    }
}
