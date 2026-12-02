// SPDX-License-Identifier: Apache-2.0
//! D11, SIM card lock (set2-sim-lock): what the page, the Mobile row and search say about the SIM PIN, when a
//! change may be sent, and what its answer means. Pure: NEOSET's `sim_lock.rs` maps MODEMD's status (NeoModem 2.9,
//! `STATUS` with the protection) to a [`Lock`] and the card's tries; only the card supplies a try count.
//!
//! Settings never enters a PUK: a blocked SIM says so and points to the carrier. A request at one try left needs a
//! second confirmation ([`gate`]); with no known count nothing is sent.

use crate::i18n::{Lang, plural, tr};

/// The SIM PIN as far as MODEMD can say.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Lock {
    /// MODEMD doesn't answer
    NoModem,
    NoSim,
    /// a SIM, not ready or in error
    NotReady,
    /// a MODEMD older than NeoModem 2.9: no protection state, so no change offered
    OldModem,
    /// the card doesn't say
    Unknown,
    Off,
    /// on, and entered since the phone started
    On,
    /// on, not entered yet: the start-up prompt asks for it
    Required,
    /// the PUK is needed
    Blocked,
    PermBlocked,
}

impl Lock {
    /// The number Slint's `sim-lock` takes (the page's states).
    #[must_use]
    pub fn id(self) -> i32 {
        self as i32
    }

    /// The Mobile row's and search's value, and the page's line under Use SIM PIN when it can't be used.
    #[must_use]
    pub fn summary(self) -> &'static str {
        match self {
            Lock::NoModem => "Modem unavailable",
            Lock::NoSim => "No SIM",
            Lock::NotReady => "SIM not ready",
            Lock::OldModem => "This modem service can't say",
            Lock::Unknown => "The SIM doesn't say",
            Lock::Off => "SIM PIN off",
            Lock::On => "SIM PIN on",
            Lock::Required => "SIM PIN on, not entered yet",
            Lock::Blocked => "SIM blocked: PUK needed",
            Lock::PermBlocked => "SIM blocked for good",
        }
    }

    /// The Use SIM PIN switch can be flipped (it then asks for the PIN).
    #[must_use]
    pub fn can_toggle(self) -> bool {
        matches!(self, Lock::Off | Lock::On)
    }

    /// Change SIM PIN works only with the PIN on and entered.
    #[must_use]
    pub fn can_change(self) -> bool {
        self == Lock::On
    }

    /// What the page says beneath its rows when the PIN can't be changed here.
    #[must_use]
    pub fn note(self) -> &'static str {
        match self {
            Lock::NoModem => {
                "The modem service isn't answering, so the SIM PIN can't be read or changed now."
            }
            Lock::NoSim => "Insert a SIM to see or change its PIN.",
            Lock::NotReady => "The SIM isn't ready yet; its PIN can't be changed now.",
            Lock::OldModem => {
                "This modem service doesn't report the SIM PIN, so Settings can't change it."
            }
            Lock::Unknown => {
                "The SIM doesn't say whether its PIN is on, so Settings can't change it."
            }
            Lock::Required => "Enter the PIN at the start-up prompt first.",
            Lock::Blocked => {
                "Unlock the SIM with your carrier's PUK procedure. Settings can't enter a PUK."
            }
            Lock::PermBlocked => {
                "This SIM can't be unlocked any more. Ask your carrier for a new one."
            }
            Lock::Off | Lock::On => {
                "A wrong PIN uses an attempt. With none left the SIM is blocked and needs your carrier's PUK, which Settings can't enter."
            }
        }
    }
}

/// "PIN attempts left": the card's count; `None` (255 from MODEMD) when it doesn't say.
#[must_use]
pub fn attempts(raw: u8) -> Option<u8> {
    (raw != 255).then_some(raw)
}

/// What a press of the sheet's button does.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Gate {
    Send,
    /// one try left: say so, and send only on a second press
    ConfirmLast,
    /// nothing is sent: why
    Refuse(&'static str),
}

/// May a request go to the card now? `change`: Change SIM PIN (else Use SIM PIN); `confirmed`: the one-try warning
/// was shown and pressed through.
#[must_use]
pub fn gate(lock: Lock, tries: Option<u8>, change: bool, confirmed: bool) -> Gate {
    let ok = if change {
        lock.can_change()
    } else {
        lock.can_toggle()
    };
    if !ok {
        return Gate::Refuse(lock.note());
    }
    match tries {
        None => Gate::Refuse("The SIM doesn't say how many attempts are left; nothing was sent."),
        Some(0) => Gate::Refuse(Lock::Blocked.note()),
        Some(1) if !confirmed => Gate::ConfirmLast,
        Some(_) => Gate::Send,
    }
}

/// The one-try warning the sheet shows before the second press.
pub const LAST_TRY: &str = "Only 1 attempt left. If this PIN is wrong the SIM is blocked and needs your carrier's PUK. Press again to continue.";

/// What MODEMD said when the sheet opened (D11): a request is for that card, slot, application and try count only.
/// A refusal leaves the sheet open on a card that changed (a wrong PIN used a try, MODEMD restarted), so it is
/// re-read: nothing is sent until the next poll's status, which MODEMD published after the refusal, freezes it again.
#[derive(Clone, Copy)]
pub struct Opened<T: Copy> {
    at: Option<T>,
    reread: bool,
}

impl<T: Copy> Default for Opened<T> {
    fn default() -> Self {
        Opened {
            at: None,
            reread: false,
        }
    }
}

impl<T: Copy> Opened<T> {
    /// The sheet opens on `now`.
    pub fn open(&mut self, now: Option<T>) {
        (self.at, self.reread) = (now, false);
    }
    /// A request was refused and the sheet stays.
    pub fn refused(&mut self) {
        (self.at, self.reread) = (None, true);
    }
    /// MODEMD's latest status, each poll (before that poll's outcome is taken).
    pub fn poll(&mut self, now: Option<T>) {
        if self.reread {
            (self.at, self.reread) = (now, false);
        }
    }
    /// The status a request is for; `None`: nothing may be sent.
    #[must_use]
    pub fn get(&self) -> Option<T> {
        self.at
    }
    /// Waiting for the status after a refusal.
    #[must_use]
    pub fn rereading(&self) -> bool {
        self.reread
    }
}

/// A PIN as typed: 4 to 8 digits, leading zeroes kept.
pub fn check(pin: &[u8]) -> Result<(), &'static str> {
    if !(4..=8).contains(&pin.len()) {
        Err("A SIM PIN has 4 to 8 digits")
    } else if !pin.iter().all(u8::is_ascii_digit) {
        Err("Digits only")
    } else {
        Ok(())
    }
}

/// What a finished request means (NeoModem 2.9 results; `on`: the protection asked for, `None` for a new PIN),
/// with the card's count after it, in `lang` (the other texts here are English, for the caller to put in it).
#[must_use]
pub fn outcome(
    lang: Lang,
    result: i32,
    on: Option<bool>,
    tries: Option<u8>,
) -> alloc::string::String {
    use alloc::format;
    use alloc::string::String;
    let left = |n: Option<u8>| match n {
        Some(n) => plural(
            lang,
            u64::from(n),
            ["{n} attempt left.", "{n} attempts left."],
        )
        .replace("{n}", &format!("{n}")),
        None => String::from(tr(lang, "The SIM doesn't say how many attempts are left.")),
    };
    let fixed = |en: &str| String::from(tr(lang, en));
    match result {
        0 => fixed(match on {
            Some(true) => "SIM PIN on. The phone asks for it when it starts.",
            Some(false) => "SIM PIN off.",
            None => "SIM PIN changed.",
        }),
        -1012 => format!("{} {}", tr(lang, "Wrong PIN."), left(tries)),
        -1035 => {
            fixed("Wrong PIN. The SIM is blocked: unlock it with your carrier's PUK procedure.")
        }
        -1036 => fixed("The SIM is blocked for good."),
        -33 => fixed("Result unknown; check the SIM status. Nothing was sent again."),
        -39 => fixed("The SIM or the modem changed; nothing was sent. Check and try again."),
        -14 => fixed("The modem is busy; nothing was sent. Try again in a moment."),
        -18 => fixed("The SIM isn't ready; nothing was sent."),
        -46 => fixed("Only Settings may change the SIM PIN."),
        -5 => fixed("This modem service can't change the SIM PIN."),
        e => format!(
            "{} {}",
            tr(lang, "The SIM refused ({code}).").replace("{code}", &format!("{e}")),
            left(tries)
        ),
    }
}

/// A PIN field's digits, held here and not in the UI (D11): the sheet sends each key ([`PinBuf::key`]) and shows
/// only [`PinBuf::len`] dots, so no UI string ever holds the PIN. Zeroed by [`PinBuf::clear`] and on drop.
#[derive(Default)]
pub struct PinBuf {
    b: [u8; 8],
    n: usize,
}

impl PinBuf {
    /// A key from the field: a digit is added (up to 8), Backspace (U+0008) takes the last one away. False for
    /// any other key, which the field leaves to others.
    pub fn key(&mut self, key: &str) -> bool {
        match key.as_bytes() {
            [d] if d.is_ascii_digit() => {
                if self.n < self.b.len() {
                    self.b[self.n] = *d;
                    self.n += 1;
                }
                true
            }
            [8] => {
                if self.n > 0 {
                    self.n -= 1;
                    wipe(&mut self.b[self.n..]);
                }
                true
            }
            _ => false,
        }
    }
    #[must_use]
    pub fn len(&self) -> usize {
        self.n
    }
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.n == 0
    }
    #[must_use]
    pub fn as_bytes(&self) -> &[u8] {
        &self.b[..self.n]
    }
    pub fn clear(&mut self) {
        wipe(&mut self.b);
        self.n = 0;
    }
}

impl Drop for PinBuf {
    fn drop(&mut self) {
        self.clear();
    }
}

/// Zero `b` so the compiler can't drop the writes as dead (the buffer is freed or reused next).
pub fn wipe(b: &mut [u8]) {
    for x in b.iter_mut() {
        // SAFETY: a valid, aligned, exclusive reference.
        unsafe { core::ptr::write_volatile(x, 0) };
    }
    core::sync::atomic::compiler_fence(core::sync::atomic::Ordering::SeqCst);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_known_on_or_off_pin_with_known_tries_is_sent() {
        assert_eq!(gate(Lock::Off, Some(3), false, false), Gate::Send);
        assert_eq!(gate(Lock::On, Some(2), true, false), Gate::Send);
        // change needs it on; nothing is sent for the other states
        assert!(matches!(
            gate(Lock::Off, Some(3), true, false),
            Gate::Refuse(_)
        ));
        for l in [
            Lock::NoModem,
            Lock::NoSim,
            Lock::NotReady,
            Lock::OldModem,
            Lock::Unknown,
            Lock::Required,
            Lock::Blocked,
            Lock::PermBlocked,
        ] {
            assert!(
                matches!(gate(l, Some(3), false, true), Gate::Refuse(_)),
                "{l:?}"
            );
            assert!(
                matches!(gate(l, Some(3), true, true), Gate::Refuse(_)),
                "{l:?}"
            );
        }
        assert!(matches!(gate(Lock::On, None, false, true), Gate::Refuse(_)));
        assert!(matches!(
            gate(Lock::On, Some(0), false, true),
            Gate::Refuse(_)
        ));
        assert_eq!(attempts(255), None);
        assert_eq!(attempts(3), Some(3));
    }

    #[test]
    fn one_try_left_needs_a_second_press() {
        assert_eq!(gate(Lock::On, Some(1), false, false), Gate::ConfirmLast);
        assert_eq!(gate(Lock::On, Some(1), true, false), Gate::ConfirmLast);
        assert_eq!(gate(Lock::On, Some(1), false, true), Gate::Send);
    }

    #[test]
    fn pins_and_outcomes() {
        assert!(check(b"0000").is_ok() && check(b"01234567").is_ok());
        assert!(check(b"123").is_err() && check(b"123456789").is_err() && check(b"12 4").is_err());
        assert_eq!(
            outcome(Lang::En, -1012, Some(true), Some(2)),
            "Wrong PIN. 2 attempts left."
        );
        assert_eq!(
            outcome(Lang::En, -1012, None, Some(1)),
            "Wrong PIN. 1 attempt left."
        );
        assert!(outcome(Lang::En, -33, Some(false), None).starts_with("Result unknown"));
        assert!(outcome(Lang::En, -1035, None, Some(0)).contains("PUK"));
        assert_eq!(outcome(Lang::En, 0, None, Some(3)), "SIM PIN changed.");
        assert!(Lock::Blocked.note().contains("can't enter a PUK"));
    }

    #[test]
    fn the_sheet_is_for_the_card_it_opened_on() {
        let mut o = Opened::default();
        o.poll(Some(3));
        assert_eq!(o.get(), None, "nothing before the sheet opens");
        o.open(Some(3));
        o.poll(Some(2));
        assert_eq!(
            o.get(),
            Some(3),
            "a status while the sheet is open doesn't move it"
        );
        o.open(None);
        assert_eq!(o.get(), None, "opened with MODEMD silent: nothing is sent");
    }

    #[test]
    fn a_refused_request_refreezes_the_sheet_from_the_next_status() {
        let mut o = Opened::default();
        assert_eq!(o.get(), None);
        o.open(Some(3)); // the sheet opens at 3 tries
        o.poll(Some(3));
        assert_eq!(o.get(), Some(3));
        // a wrong PIN: the sheet stays; the status that carried the answer may predate the card's re-read
        o.refused();
        assert_eq!(o.get(), None);
        assert!(o.rereading());
        o.poll(Some(2)); // the next read: the card says 2
        assert_eq!((o.get(), o.rereading()), (Some(2), false));
        o.poll(Some(1)); // later reads don't move it
        assert_eq!(o.get(), Some(2));
        // the sheet opens again: that status, and no re-read pending
        o.refused();
        o.open(Some(5));
        o.poll(Some(4));
        assert_eq!((o.get(), o.rereading()), (Some(5), false));
    }

    #[test]
    fn a_pin_buffer_takes_digits_and_backspace_only_and_wipes() {
        let mut p = PinBuf::default();
        for k in ["0", "1", "x", "2", "3", "\u{1b}"] {
            p.key(k);
        }
        assert_eq!(p.as_bytes(), b"0123");
        assert!(!p.key("a") && !p.key("12") && p.key("\u{8}"));
        assert_eq!(p.as_bytes(), b"012");
        assert_eq!(p.b[3], 0, "a removed digit is zeroed");
        for _ in 0..10 {
            p.key("9");
        }
        assert_eq!(p.len(), 8, "8 digits at most");
        p.clear();
        assert!(p.is_empty() && p.b == [0; 8]);
    }
}
