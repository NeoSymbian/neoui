// SPDX-License-Identifier: GPL-3.0-only
//! ST10 (docs apps/store.md NS17): the packages NEOINST installed, for Settings → Apps, and their Uninstall (or, for a
//! built-in app's update, Remove updates: ST15). NEOINST (0xE0009002) answers inst-ipc 1.1; NEOSET's SID is one it
//! trusts to uninstall.
//!
//! The name, version, SID, opcodes and phase below mirror NeoSymbian/store `crates/inst-ipc` 1.0 (the LIST line format:
//! neoui-proto `settings_app::packages`). shortcut: a copy, since store is private and neoui's public CI can't fetch
//! it; take `inst-ipc` itself if store goes public.

use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;
use e32::ipc::{Session, TIpcArgs, TVersion};
use e32::sys::TPtr8;
use neoui_proto::settings_app::packages::{Package, parse_list};

const NAME: &str = "NeoInst";
const SID: u32 = 0xE000_9002;
const WATCH: i32 = 3;
pub const UNINSTALL: i32 = 4;
const LIST: i32 = 5;
pub const REMOVE_UPDATE: i32 = 7;
/// WATCH's phase that ends a job (`phase << 8 | percent`).
const DONE: i32 = 5;
const KERR_OVERFLOW: i32 = -9;

fn session() -> Result<Session, i32> {
    let v = TVersion {
        major: 1,
        minor: 0,
        build: 0,
    };
    Session::connect_checked(NAME, v, SID)
}

/// The installed packages; `None` when NEOINST can't be reached (an image without it).
pub fn list() -> Option<Vec<Package>> {
    let s = session().ok()?;
    let mut size = 2048;
    loop {
        let mut buf = vec![0u8; size];
        let r = {
            let mut out = TPtr8::new(&mut buf);
            let mut args = TIpcArgs::new();
            args.des8(0, &mut out);
            s.send_receive(LIST, &args).map(|_| out.len())
        };
        match r {
            Ok(n) => return Some(parse_list(&String::from_utf8_lossy(&buf[..n]))),
            Err(KERR_OVERFLOW) if size < 256 * 1024 => size *= 4,
            Err(e) => {
                e32::dprintln!("settings: NEOINST LIST failed ({})", e);
                return None;
            }
        }
    }
}

/// Removes package `uid` (`op`: [`UNINSTALL`], or [`REMOVE_UPDATE`] for a built-in app's update) and waits for its job
/// to end.
// shortcut: blocks NEOSET until NEOINST is done (NEOINST's jobs are synchronous too, so WATCH answers at once); move
// to `Session::send` when NEOINST reports progress
pub fn remove(op: i32, uid: u32) -> Result<(), i32> {
    let s = session()?;
    let mut args = TIpcArgs::new();
    args.int(0, uid as i32);
    let job = s.send_receive(op, &args)?;
    loop {
        let mut args = TIpcArgs::new();
        args.int(0, job);
        if s.send_receive(WATCH, &args)? >> 8 == DONE {
            return Ok(());
        }
    }
}
