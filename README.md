# luwe-settings

`luwe-settings` is the settings center of the LUWE desktop. It manages personal
desktop preferences and workstation-wide settings that require authorization,
covering accounts and seats, displays and input devices, network, sound,
language, and time.

## Where it sits

- Opened by the logged-in user from the launcher or the shell.
- Reads device facts through `luwe-services` and asks the system owner for
  changes that exceed the session. It shows the requested preference and the
  actual device result separately; one cannot sign for the other.
- Holds the remote desktop switches that `luwe-remote` acts on, but a switch
  does not grant per-connection sharing or handoff permission.

There is no LUWE-specific Settings protocol for applications; it is a desktop
application for the user.

## Design intent

- Let a change apply to this login only or be saved as the default, and keep a
  display preference from writing the system clock.
- Create empty seats and assign devices only within delegated scope, and show
  what was requested, what was granted, and what the device actually reports.
- Trial a display layout with a real restore path: keep it or restore within a
  bounded window, and show the actual result after a timeout or a disconnected
  screen instead of claiming a restore that was not proven.
- Label the scope of system actions on each page and reflect the real read-back.

## What it will not do

- Authenticate the user on the system's behalf or hold physical devices
  directly.
- Claim a device from a name or preferred value, force-retire an in-use seat, or
  report a restore as proven when the evidence is missing.

## Status

**Initial implementation in place.** The application host, data model and state
machine, `luwe-services` client adapter, page control models for all categories,
unit tests and CI are in place. The host runs on the published `luwe-sdk`
facade with neutral windows, handles and view models only; it requests the
1100 × 680 and 360 × 620 window sizes, renders the shared SDK controls and
supports category search; full runtime acceptance against live hardware
services and the facade-only interaction gaps reported on TSI-5665 still
follow.
The authoritative behavior is the design in the project design repository
(`gitea.tsic.top/tsic/luwe-design`, private; ask a maintainer for access),
under `luwe-settings/`, anchored at
`tsic/luwe-design@d97b0cff7a56881e8fe6930175793b02e69a6d03`:

- `01-scope.md` — position, goals, scope, and forbidden behavior.
- `design/contracts.md` and `design/modules.md` — external contracts and module
  responsibilities.
- `usage/scenarios.md` and `usage/prototype.md` — the settings pages, seat
  creation and delegation, and display layout trials.
- `verification/criteria.md` and `verification/uat.md` — acceptance criteria and
  user acceptance steps.

The clause-to-code and test mapping, current gap list and minimal-fix map are
in `docs/clause-test-map.md` and `docs/design-gap-audit.md`.

## Architecture

- `src/model.rs` — pages, scopes, row phases and the SDK control model helpers.
- `src/services/` — the only path to `org.luwe.Services1`. `wire.rs` parses
  snapshots without inventing missing values, `live.rs` owns the background
  D-Bus runtime, and `fake.rs` drives unit tests and the offline fallback.
- `src/controller.rs` — drafts, previews, scoped preference writes, pending
  actions and read-back reconciliation. Shared writes stay closed unless
  Services publishes the capability; only login-owned attributed audio streams
  are written as login scope.
- `src/dnd.rs`, `src/display.rs`, `src/preferences.rs`, `src/locale.rs` —
  focused rules for the weekly DND plan, bounded display trials, scoped
  preference stores and SDK locale preview.
- `src/pages.rs` — host-owned page skeletons for all 14 categories, using only
  neutral `luwe-sdk` model types. Pages without a formal client or
  authorization path keep readable facts and disable writes with a reason.
- `src/presentation.rs` — host-side setting-group assignment and row-state
  classification; it keeps SDK controls unchanged while defining titled cards,
  row scope/value/action composition and distinct disabled, read-only, waiting,
  rejected, partial, failed and success states.
- `src/composition.rs` — neutral `WindowSpec`, `PresentationIntent` and
  `ViewModel` composition for the settings shell and its pages.
- `src/main.rs` — thin `luwe-sdk` facade host: window loop, category
  navigation and search, and display-free `--self-check` / `--version` modes.

## Build, test and run

```sh
cargo build
cargo test            # headless; no display is required
cargo fmt --all -- --check
cargo clippy --all-targets --locked -- -D warnings
cargo run -- --self-check
cargo run            # 1100 × 680 GTK 4 window; needs a graphical session
cargo run -- --narrow  # 360 × 620 narrow window
```

The `Makefile` exposes the same entry points (`make check`, `make run`).
CI runs formatting, clippy, tests (under Xvfb), build and `--self-check` on
Ubuntu; the application source and its direct Cargo dependencies contain no
GTK/GDK/GLib/Cairo/Pango crates, so the graphics stack enters only through
`luwe-sdk`.

## Install and launcher entry

`make install` builds the release binary and installs `/usr/bin/luwe-settings`
plus the standard Desktop Entry `/usr/share/applications/luwe-settings.desktop`.
Both honor `DESTDIR` and `PREFIX` for staged or prefix installs, including
paths containing spaces:

```sh
make install DESTDIR="$pkgdir" PREFIX=/usr
```

The Desktop Entry names the application 「设置」, sets `Exec=luwe-settings` and
uses the `Settings` main category. On Arch Linux, `packaging/arch/PKGBUILD`
provides a VCS recipe that tracks `main` and installs the same binary and
Desktop Entry when built from a commit containing them; it is not itself a
released artifact for this candidate.

This repository delivers the entry file and its install rules only. The
current `luwe-shell` launcher renders demo snapshot data; its existing Desktop
Entry filtering does not read `/usr/share/applications` yet, so launcher
discovery and launch of the installed Settings entry still require the real
Shell/Session integration and verification in a LUWE session.

`make check` runs the static packaging consistency test
`packaging_entry_point_matches_binary_and_desktop_file`, which parses the
Desktop Entry and checks that the active install rules in the Makefile and
PKGBUILD install the expected binary and entry with the same `Exec` binary
name. It does not exercise a real launcher.

## Current boundaries and unverified items

- Facts and writes go only through `luwe-services`; Settings never opens DRM,
  evdev, ALSA, BlueZ or UPower directly.
- Seat management, display layout trials, input/shortcut/IME, lock screen,
  recent-history clearing, default apps, remote policy, system language and
  app banners have no confirmed client/authorization path yet; those pages are
  read-only or disabled with visible reasons.
- Unit tests do not cover live hardware services or D-Bus authorization flows;
  those user journeys are checked separately. The facade host runs with a local
  `luwe-services` fixture for protocol-level pages, but real hardware devices
  (network, audio, Bluetooth, power, displays) still require runtime acceptance
  on a real session.
- Installed launcher discovery and launch are not verified here: the current
  Shell launcher uses demo data, so the installed entry needs real Shell and
  Session integration plus verification in a LUWE session.
- `luwe-sdk-locale` preview needs the installed CLDR/tzdb data pack; if it is
  absent the page reports the preview as unavailable instead of using host
  locale data.

## Contributing

There is no contribution guide, release process, or security policy published
yet; open an issue here for now. No license has been declared.
