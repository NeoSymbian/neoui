# neoui

neoui is NeoSymbian's touch UI: the shell (`SYSSTART.EXE`: home, lock screen, top panel, navigation, keyboard),
the Settings app and the **kit** that every app builds its screens from. It is Rust and [Slint](https://slint.dev)
on the 2010 Symbian user side (`no_std` + `alloc`, ARMv8-A AArch32), drawn by Slint's software renderer into a raw
framebuffer: the Pixel 3a XL's 1080×2160 screen, or QEMU `virt` in CI.

Every picture below is a snapshot test: the real renderer draws it on the host and the test checks it
(`snapshots/`, refreshed with `cargo test`).

## The shell

| Home | Lock screen | Notifications | Control centre |
| :-: | :-: | :-: | :-: |
| <img src="snapshots/home-pixel.png" width="200" alt="Home: clock, agenda, favourites, media, dock"> | <img src="snapshots/nt-lock.png" width="200" alt="Lock screen with a live timer, media and cards"> | <img src="snapshots/tp4-reply-shade.png" width="200" alt="The shade with a message card: Reply, Mark read, Call"> | <img src="snapshots/tp-control.png" width="200" alt="Control centre: Wi-Fi, mobile data, tiles, brightness, volume"> |
| widgets on pages, a dock, three navigation modes | live activities, media and cards; swipe or PIN | grouped cards with actions and inline reply | tiles, sliders; hold a tile for its settings |

| Apps menu | Incoming call | Power menu | Settings |
| :-: | :-: | :-: | :-: |
| <img src="snapshots/menu-pixel.png" width="200" alt="Apps menu grid"> | <img src="snapshots/nt-call-banner.png" width="200" alt="Incoming call banner over home"> | <img src="snapshots/sh-power-menu-v2.png" width="200" alt="Power menu: hold to power off or restart"> | <img src="snapshots/set2-root-list.png" width="200" alt="Settings main list"> |
| long-press an app to pin it to home | the banner answers over any app; the island keeps the call | hold to confirm, screenshot, airplane, profile | `NEOSET.EXE`, every row searchable |

**In Armenian and Russian too** (Settings → Language & keyboard → Display language; it switches live and survives a
reboot):

| Հայերեն: home | Հայերեն: PIN | Русский: control centre | Русский: Settings |
| :-: | :-: | :-: | :-: |
| <img src="snapshots/hy-home.png" width="200" alt="Home in Armenian"> | <img src="snapshots/hy-lock-pin.png" width="200" alt="PIN pad in Armenian"> | <img src="snapshots/ru-shade.png" width="200" alt="Control centre in Russian"> | <img src="snapshots/ru-set2-root-list.png" width="200" alt="Settings in Russian"> |

The design lives in [docs/neoui-shell](https://github.com/NeoSymbian/docs/blob/main/neoui-shell/README.md): the top
panel, navigation, home, keyboard, Settings, the protocol and the kit.

## The kit

One theme, one set of components, one look for every app, in any repo. The shell draws the status bar, the
navigation and the panels; the app draws its screen with the kit, and `neoapp` (`symbian/neoapp`) connects it to the
shell.

| Controls | Lists and rows | Headers | Menus and sheets |
| :-: | :-: | :-: | :-: |
| <img src="snapshots/kit-controls.png" width="200" alt="Buttons, fields, slider, switches, chips, progress"> | <img src="snapshots/kit-lists.png" width="200" alt="List rows, settings rows, selection, swipe actions, fast scroll"> | <img src="snapshots/kit-headers.png" width="200" alt="Header, subheader, form header, search, selection"> | <img src="snapshots/kit-menus.png" width="200" alt="A menu at the finger and a choice sheet"> |
| `Button` (primary, flat, danger), `TextField`, `Slider`, `Switch`, `Chip`, `ProgressBar` | `NeoList`, `ListRow`, `RowActions` (swipe), `FastScroll`, selection | `Header` (≤ 3 actions + ⋮, search, selection), `SubHeader`, `FormHeader` | `Menu`, `Sheet`, `ChoiceSheet`; Back closes them first |

| Feedback | Phone parts | Pickers | Footer tabs |
| :-: | :-: | :-: | :-: |
| <img src="snapshots/kit-feedback.png" width="200" alt="Toast, pull to refresh, skeleton, error state"> | <img src="snapshots/kit-phone.png" width="200" alt="Chips, keypad, FAB, bubbles, composer"> | <img src="snapshots/kit-date.png" width="200" alt="Date picker sheet"> | <img src="snapshots/kit-footer.png" width="200" alt="Footer tabs with badges"> |
| `Toast`, `PullIndicator`, `Skeleton`, `EmptyState`, `ErrorState`, `Spinner` | `Keypad`, `Fab`, `Bubble`, `Composer` | `DatePicker`, `TimePicker` | `Footer`, `TabPages`, `Badge` |

The full list with every property is [kit.md](https://github.com/NeoSymbian/docs/blob/main/neoui-shell/kit.md); the
gallery app `NEOKIT.EXE` (`symbian/apps/kit`) shows them all on the phone and is the template for a new app.

### An app with the kit

**Build.** Depend on `neoui-kit` (a git rev of this repo) and compile the UI with it; it maps `@neoui` to `ui/`,
bakes in the glyphs and images, and bundles the UI translations:

```toml
[build-dependencies]
neoui-kit = { git = "https://github.com/NeoSymbian/neoui", rev = "<rev>" }
```

```rust
// build.rs
fn main() {
    neoui_kit::compile("ui/app.slint");
}
```

**Screen.** One import gives the theme and the components; glyphs are `@neoui/icons/sys/<name>.svg`:

```slint
import "@neoui/fonts/NeoSans-Regular.ttf";
import "@neoui/fonts/NeoSans-SemiBold.ttf";
import { Theme, Kit, Scroll, Header, NeoList, ListRow, Fab } from "@neoui/kit.slint";
export { Theme, Kit, Scroll }   // Rust sets Theme.dp; Kit carries Back through menus and sheets

export component AlarmsApp inherits Window {
    background: Theme.bg;
    VerticalLayout {
        Header { title: @tr("Alarms"); }
        NeoList {
            for a in [{ t: "07:30", s: "Wake up · Weekdays" }, { t: "06:45", s: "Work" }]: ListRow {
                title: a.t;
                subtitle: a.s;
                has-switch: true;
            }
        }
    }
    Fab { icon: @image-url("@neoui/icons/sys/add.svg"); x: parent.width - self.width - 16 * Theme.dp; y: parent.height - self.height - 16 * Theme.dp; }
}
```

**Run.** On the phone the app is its own process: `neoapp` connects to the shell, gets a drawing surface and events,
and hands Back to the kit first:

```rust
let app = App::connect()?;
let ui = AlarmsApp::new().map_err(|_| -2)?;  // the Slint component above
ui.global::<Theme>().set_dp(app.dp);
app.watch_language()?;                        // the kit's text follows Settings → Display language
app.run(|e| match e {
    AppEvent::Back => { neoapp::kit_back!(ui); } // closes the top menu or sheet; else the shell takes Back
    AppEvent::Settings { .. } => { app.language(); }
    _ => {}
})
```

`neoapp` also posts notifications and live activities, opens other apps (Files' picker, the Phone), asks for the
keyboard and plays haptics; see [kit.md](https://github.com/NeoSymbian/docs/blob/main/neoui-shell/kit.md) "The app
API". Apps in other repos work the same way: [phone](https://github.com/NeoSymbian/phone),
[files](https://github.com/NeoSymbian/files), [datetime](https://github.com/NeoSymbian/datetime),
[browser](https://github.com/NeoSymbian/browser).

## Layout

| Path | What |
| --- | --- |
| `ui/shell.slint`, `ui/screens/`, `ui/components/` | The shell's screens (home, Apps menu, Open apps, lock, shade, control centre, island, power menu, keyboard) and the kit's components |
| `ui/kit.slint` | The kit: what an app imports as `@neoui/kit.slint` |
| `ui/icons/sys/` | The system glyphs (one 24-unit grid, `tools/make_icons.py`) |
| `ui/fonts/` | NeoSans (Inter + Noto Sans Armenian, `tools/make_fonts.py`), DejaVu Sans (typed text in every keyboard language), Ubuntu Mono |
| `ui/components/keyboard/` | The system keyboard: English, Armenian, Western Armenian and Russian layouts as data, a terminal mode, number and phone pads |
| `po/{hy,ru}/neoui.po` | The UI translations (gettext), bundled into every crate that compiles Slint through `neoui-kit` |
| `crates/neoui-proto` | `no_std` pure logic, host-tested: the app ↔ shell protocol (`ipc`, `page`), settings (registry, store, access), gestures, lock, notifications policy, the Rust string catalogue (`i18n`) |
| `crates/neoui-render` | `no_std` + `alloc`: the Slint platform on `MinimalSoftwareWindow`, the shell's state and drawing |
| `crates/neoui-kit` | The build helper apps use: `compile`, `compile_with`, `config` |
| `crates/settings-ui` | NEOSET's screens |
| `crates/neoui-gallery` | The kit gallery's screens (snapshots `kit-*.png`) |
| `crates/neoui-host` | Mac/Linux desktop host: winit + softbuffer, mouse as touch |
| `symbian/` | The Symbian side (GPL-3.0, its own workspace): `SYSSTART.EXE` (the shell and UI server), `neoapp` (the app API), `apps/` (`NEOSET.EXE` Settings, `NEOKIT.EXE` the kit gallery, `NEODEV.EXE` dev tools) |
| `snapshots/` | PNGs written by the snapshot tests |

## Run

```sh
cargo run -p neoui-host                          # the shell at 1080x2160, shown at 50 %
cargo run -p neoui-host -- --screen music/playing   # start on a shell screen: <screen>[/<view>]
```

## Test

```sh
cargo fmt --check
cargo clippy --all-targets -- -D warnings
cargo test                     # unit tests + every snapshot in snapshots/
rustup target add thumbv7em-none-eabihf
cargo build -p neoui-proto -p neoui-render --target thumbv7em-none-eabihf   # no_std check
```

The snapshot tests render the screens, check they are not blank, drive taps and swipes, and check that every
changed pixel lies inside the reported damage.

## On Symbian (the phone)

`symbian/` runs the launcher on the 2010 Symbian user side **instead of the window server**: estart starts
`SYSSTART.EXE` when the ROM has one. It reads the frame buffer from the HAL, registers as the window server to take
raw pointer and key events from the kernel, renders into a RAM frame and copies the damaged rectangles to the screen.

```sh
cd symbian && cargo arm        # target/armv8a-neosymbian-eabi/release/libneoui_symbian.a (nightly pinned here)
# with NeoSymbian/build: copy the .a and exes.txt into its rust/, then
neo rom && DTB=… neo kernel bonito && neo flash   # RAM-boots the image on the phone
```

**Apps are separate processes (R6).** The UI server is also the `NeoUi` IPC server (protocol in
`neoui-proto::ipc`). When the shell navigates to an app that exists as an EXE (`neoui_proto::apps`: `terminal` →
`NEOTERM.EXE` in NeoSymbian/neoterm, `clock` → `NEOCLOCK.EXE` in NeoSymbian/datetime), the server starts it
through the Symbian loader. The app connects, receives its drawing surface (a global chunk shared by handle, mapped
at the same address in both processes), renders its own Slint UI into it and reports damage. The server shows
the surface in the shell's body, between the live status bar and toolbar. Touches in the body go to the app; Back
makes the server send `Quit`, and the app exits. A service (protocol 1.19: `DTSRV.EXE`, NeoSymbian/datetime, which
rings alarms and reminders) has no screen: the server starts it at boot, keeps it running and shows its next alarm
and event (`dtsrv.next`) on home.

**Phone, Contacts and Messages are an app: `NEOPHONE.EXE` in [NeoSymbian/phone](https://github.com/NeoSymbian/phone)**
(its contacts model is that repo's `crates/contacts`). The UI server starts it hidden at boot and keeps it running
(`host::RESIDENT`); the Phone, Contacts and Messages icons, the Settings row, the shade and a ringing call open it on
one of its pages (`host::PAGES`, `ALIASES`). The shell keeps only a phone service (`symbian/src/phone.rs`): MODEMD's
status for the status bar, the SIM PIN prompt, the "Modem unavailable" banner, the shade's missed calls, unread
messages (and the status bar's envelope) and "return to call",
the screen during calls, the volume keys in a call, the radio and ring settings and the network time.

**A Terminal app (R6b): ESHELL and the 2010 text programs inside the Rust UI.** `NEOTERM.EXE`
(NeoSymbian/neoterm since 2026-11-27) is the Symbian text console server `!E32WindowServer`; the UI ROM ships the stock
`econs.dll` (a client of that server) as `ECONS.DLL`, so `Console::NewL` in ESHELL and in any text program lands in
our terminal. The grid (neoterm's `crates/neoui-term`, host-tested) follows the stock console's rules: newline mode, wrap,
destructive backspace, tabs, scrolling. Keys come from the system keyboard in its terminal mode (Esc, Tab and arrows
on top) and from hardware keys. `dir` and
`neotest` run in it. Apps share their plumbing (connect, surface, Slint platform) in `symbian/neoapp`.

**Dev tools (`NEODEV.EXE`, `symbian/apps/devtools`): the phone as a developer sees it.** Five tabs: Home (uptime,
memory, CPU, storage, processes, devices, modem, kernel), Devices, Console (the kernel log, live or the last boot's,
filtered by tag), Procs (processes and their threads) and More (Settings read-only, Tools: save logs, kernel
console, power; About). Devices lists every component of a phone with its state, from the kernel's device registry
(HAL `0x4e19`, `A64_DEVICE` in the arm64 baseport), the app's own probes (HAL values, NeoModem, the drives) and
the kernel log; "Run checks" tests what can be tested without side effects, and each device opens a view with its
live values, its log lines and its tests (touch grid, display colours, storage speed, audio loopback). The pure
parts (registry lines, merging, log tags, stats) are host-tested in `neoui-proto::devtools`; the HAL and system
calls are in `neoapp::hal` and `neoapp::sys`.

The UI adapts to whatever the device reports: the display size comes from the HAL, touches are raw screen pixels
and the layout follows the design's `dp` unit. The UI CI (`.github/workflows/virt-taps.yml`) boots that
user side on QEMU `virt` with our AArch64 kernel (a phone-shaped, odd-sized 539x1079 screen; taps, swipes and keys from
`symbian/taps.sh` through NeoSymbian/neoqemu's `ui-qemu.py`, each step waiting for its line in the serial log). It publishes
screenshots and logs, never the ROM (see the licence
note below).

## Licence

Apache-2.0, see `LICENSE`. Dependencies carry their own licences, notably:

- **Slint** is GPL-3.0-only, or the Slint Royalty-free Desktop/Mobile/Web
  licence, or a commercial licence. The royalty-free licence excludes embedded
  systems and applications that expose Slint's APIs. A launcher/UI server that
  is part of a phone OS may fall outside it, so decide the Slint licence before
  shipping neoui in a NeoSymbian image. For now (2026-11-06) the Symbian EXE in `symbian/` uses Slint under
  GPL-3.0 and is itself GPL-3.0; ROM images that contain it are not distributed.
- **Inter** font (`ui/fonts/`): OFL-1.1-RFN.
