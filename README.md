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

**Design only.** This repository contains no code, no build, no package, and no
release, so there is nothing to install or run yet. The authoritative behavior
is the design in the project design repository (`tsic/lume-design`, private;
ask a maintainer for access), under `luwe-settings/`:

- `01-scope.md` — position, goals, scope, and forbidden behavior.
- `design/contracts.md` and `design/modules.md` — external contracts and module
  responsibilities.
- `usage/scenarios.md` and `usage/prototype.md` — the settings pages, seat
  creation and delegation, and display layout trials.
- `verification/criteria.md` and `verification/uat.md` — acceptance criteria and
  user acceptance steps.

## Contributing

There is no contribution guide, test suite, release process, or security
policy published yet; open an issue here for now. No license has been declared.
