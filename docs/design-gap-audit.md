# Design gap audit and minimal-fix map

This audit compares the `luwe-settings` implementation at
`tsic404/luwe-settings@3ef4cd7abb4052cf1a9d6b0c610f2c304bfe91e1` (`main`)
against the frozen design `tsic/luwe-design@d97b0cff7a56881e8fe6930175793b02e69a6d03`
(`luwe-settings/`). The design repository is `gitea.tsic.top/tsic/luwe-design`;
`d97b0cff7` is in its default branch history and `luwe-settings/` has no changes
after it.

The per-clause mapping and unit-test names are in
[clause-test-map.md](clause-test-map.md). This file lists each deviation or
missing item, its evidence, the minimum fix and whether that fix is in this
documentation-only change or needs another owner.

## Summary

- Contract clauses C-7, C-8, C-9, C-101 to C-123 (26 clauses): 6 符合, 8 偏离,
  12 缺失. The frozen `design/contracts.md` ends at C-123; deferred settings are
  not a contract clause and are tracked under AC-124/TC-tech-124.
- Acceptance criteria AC-9, AC-14, AC-15, AC-35, AC-36, AC-37 and AC-101 to
  AC-124 (30 criteria): 6 符合, 11 偏离, 13 缺失.
- M-5 responsibilities: authorization/recovery and several device pages are
  implemented; preferences/preview are model-tested but production Session and
  Shell DND read-back are not wired; seat, display/input trial, remote policy,
  default apps, history and banner switches are not.
- This change fixes the documentation anchor in `docs/clause-test-map.md` and
  `README.md`; it does not add feature code. Every deviation and missing item
  below stays transparently listed instead of being implemented by enlarging
  this change.

## Gap list and minimal-fix map

| ID | Clause / AC | Current implementation and evidence | Frozen requirement | Minimal fix / mapping | Disposition |
| --- | --- | --- | --- | --- | --- |
| G1 | C-8, AC-15 | `display::TrialPhase::{Restoring, RestoreUnproven}`, `RescuePath`, `acknowledge_restore`; `display_trial_window_restore_and_validation`. No isolation step is modeled; `now_ms` is supplied by the caller; no Seatloom display client is wired. | On cancel/timeout/device change, restore the whole layout with current permissions and generations; without new evidence, isolate affected routes, show rescue and never keep the candidate. The window includes suspend. | When a Seatloom display trial client is available, record the isolation request/evidence before `RestoreUnproven`, and make the host pass a suspend-inclusive monotonic clock. Add unit cases for isolation and disconnect. | Not in this change: needs the Seatloom display/device trial client (Seatloom C-46/C-47). Stop here and route the client gap to Lynx. |
| G2 | C-9, AC-14, M-5 | `pages::account_seats` renders disabled `account.seat.*` buttons with reasons; `offline_pages_show_reasons_and_hide_deferred_settings`. No seat list or `SeatFacts` parser exists. | First page shows readable account data and the seat list; create named empty seats, assign/release devices, retire only idle seats, with authoritative read-back. | Add a read-only seat list first, then the lifecycle controls behind the Seatloom seat client; reuse `SettingsController` pending/read-back rules. | Not in this change: requires the Seatloom seat-management client/contract. Stop and report. |
| G3 | C-101, AC-36, AC-15 | `display::{LayoutCandidate::validate, OutputPlacement, parse_scale, scaled_dimension}`, `DisplayTrial::confirm_kept`, `display_trial_window_restore_and_validation`; `pages::display_layout` has only disabled trial buttons and no output readout. Most `LayoutError` variants and `restore(User)` are untested. | Show actual output values, allowed integer/fractional scales and fixed refresh rates; edit logical X/Y/rotation/scale/primary on a canvas; validate and trial; a C-39 fallback must be shown as the actual result, not as full-output success. | Add a display-output facts parser, a candidate editor model using `OutputPlacement`, surface actual read-back values after `confirm_kept` mismatch, and add validation cases for every `LayoutError` variant. | Not in this change: needs the Seatloom display client and the 2D editor UI (prototype already defines the interaction). Stop and report; do not invent a display protocol. |
| G4 | C-106, AC-106 | `pages::power_storage` renders disabled `power.timeout.screen_blank` and `power.timeout.idle_suspend` fields; `PowerFacts`/`VolumeFacts` stay readable. No unit test checks these two rows. | Separate this-seat screen-blank timeout from whole-machine idle suspend; require the executing authority's strategy and confirmation; keep supply/volume readable when unavailable; screen blank must not change lock policy. | Read the current values from the relevant authorities, reuse the confirmation/read-back pipeline, and add page tests for disabled/offline/current-value states. | Not in this change: requires Seatloom screen-blank policy and a whole-machine idle-suspend strategy/authorization path. Stop and report. |
| G5 | C-107, AC-107, TC-tech-107 | `PowerProfileFacts` reads `current`/`available`; `write_capable` also requires `set_profile`; `pages::power_storage` shows the selection read-only; `power_profile_facts_keep_actual_value_read_only` injects facts and asserts `current`, `available` and `!write_capable`, without rendering the page. | List profiles only when Services proves power-profiles-daemon capability; switch only when a path exists and confirm with a matching new read value; AC-107 compares the switched system profile and TC-tech-107 covers delayed read-back and rejection. | Add a profile switch action/capability in `luwe-services` (its closed action list lacks one and `ppd_fields` publishes `write_capable: false`), then wire selection, strict read-back, delayed/rejected branches and a page rendering test. | Cross-repository contract gap: C-107 read-only behavior complies with the no-switch boundary, but AC-107/TC-tech-107 switching claims are missing in this revision. Stop the switch feature and route to design/backend supplement. |
| G6 | C-109 to C-112, AC-109 to AC-112 | `pages::input` renders disabled `input.seat_layout`, `input.seat_layout.apply`, `input.shortcuts`, `input.method` and `input.device.preferences` plus an empty-device message; no specific unit test. | Seat keymap read/add/remove/test-write/apply; input device preferences; installed IMEs with a preedit area and focus cleanup; for shortcuts, C-111 assigns two authorities: Seatloom publishes system-reserved combinations and their reserved-set generation, read through the current login user compositor's control view, while ordinary combinations and same-key/prefix conflicts are arbitrated by the current login user compositor (Seatloom C-36). | Implement seat keyboard/input devices behind the Seatloom input arbitration and IME clients. For shortcuts, wire the current login user compositor control view for the effective registration and ordinary conflicts, and the Seatloom reserved-set publication/read-back; do not attach registration or conflict handling to Seatloom alone. Add disabled/empty/read-only page tests in the meantime. | Not in this change: no Seatloom input/IME client, user-compositor shortcut control view or Seatloom reserved-set publication is wired. Stop and report both authorities' missing clients. |
| G7 | C-113, AC-113 | `pages::account_seats` disables `account.password` with the trusted-dialog reason; `controller::handle_event` returns a non-sensitive failure. | Change the password only in a trusted system dialog; Settings never receives, reads back or stores credentials; no trusted entry means no write. | Add the trusted credential-dialog entry through the system authority, keeping only a non-sensitive result. | Not in this change: no trusted credential dialog client. The disabled boundary already complies. Stop and report. |
| G8 | C-114, AC-114 | `pages::account_seats` renders a read-only `account.auto_login` switch with a reason. | Treat auto-login as a machine login policy; only allow the request when both the account policy authority and Seatloom trusted login confirm support and the policy allows it; read back account, entry and effective state. | Read the policy through the account/trusted-login authority and enable the request only when both confirm; add read-back tests. | Not in this change: no account-policy or trusted-login client. The read-only boundary complies. Stop and report. |
| G9 | C-116, AC-116 | `pages::notifications_privacy` disables `notifications.lock_timeout`; `offline_pages_show_reasons_and_hide_deferred_settings` checks it. | Separate request and effective lock timeout; show managed-policy limits and actual value; only confirm from the lock policy authority; never emulate lock or delay it via screen blank. | Add the Seatloom lock-policy client with request/effective read-back and managed-range rendering. | Not in this change: no Seatloom lock-policy client. Stop and report. |
| G10 | C-117, AC-117 | `pages::notifications_privacy` disables `notifications.clear_history` with a non-deletion reason; no specific test. | Show the Files-confirmed current-user history scope; confirm before submitting; report completion only from a new read value; never delete files or trash or other users' records. | Add the Files history client and a confirmed clear with read-back; add empty/partial/failure tests. | Not in this change: no Files history client. Stop and report. |
| G11 | C-118, AC-118 | `pages::default_apps` renders five disabled selection lists with no candidates and a reason. | Resolve current-user associations for web/mail/media types, list launchable supporting apps, verify with real MIME Apps resolution and never write a fallback silently. | Add the current-user MIME resolver client and candidates; reconcile per type and surface fallback/no-app results. | Not in this change: no default-app resolver client. Stop and report. |
| G12 | C-119, AC-119 | `pages::notifications_privacy` shows `notifications.banners.unavailable`; `preferences::keys::app_banner` and `validate_preference` reserve the key but no controller/page uses it. | List per-app banner switches by verifiable login app identity; show Shell-confirmed effective values; unknown is not presented as saved-effective; scope follows C-7. | Add the Shell notification client for app identities and effective values, wire the reserved key through the scoped preference store, and remove the reservation if it will not be used. | Not in this change: no Shell notification client. Stop and report. |
| G13 | C-121, AC-121 | `pages::language_time` renders an empty read-only `language.system_language` row; `SystemTimezoneFacts` and `SystemLayoutFacts` (timedated/localed) work with confirmation and fresh read-back. | Whole-machine language and default keyboard depend on an authorized localed capability and must read back the system language and keyboard default separately from personal preferences. | Add a system-language read resource and `system.set_language` action/capability in `luwe-services`, then wire it with the same confirmation/read-back path as timezone and default keyboard. | Cross-repository contract gap: the pinned Services protocol has no system-language read or action. Stop the whole-machine language piece and route to design/backend supplement. |
| G14 | C-122, AC-37 | Audio (`read`) hides all audio details on revocation, display brightness (`read_brightness`) hides brightness rows, and Bluetooth (`read_devices`) hides the device list while still rendering adapter rows; covered by `audio_resync_read_revocation_and_missing_write_hide_or_disable_controls` and `display_brightness_page_reflects_read_and_write_scope`. Network (`read_link`), volume (`read_volumes`), UPower (`read_power`), power profile (`read_profile`), timezone (`read_timezone`) and layout (`read_layout`) have no read-capability gate and rely on offline early return. | After read permission is revoked, old details are not kept; unreadable data is hidden rather than presented as current. | Add `can_read` gates to the six facts structs, return a revocation notice before rendering details in `pages`, and add one revocation test per domain mirroring the audio test; apply the same rule to the Bluetooth adapter rows. Existing fixtures must set the new read capability so they keep exercising the online path. | Settings-only follow-up. Not done here because it touches six domains and many existing fixtures and is beyond "audit plus mapping"; no new design rule is needed. Reviewers may create a small follow-up issue. |
| G15 | M-5 (remote policy) | `pages::remote_desktop` renders two disabled switches with a reason; no client or tests. | Present the two remote login/share policy switches, actual connection/revocation status, without taking over remote authentication, seat handoff or per-connection local consent. | Add the `luwe-remote` policy client and read-back for the two policies; keep the disabled boundary until then. | Not in this change: no `luwe-remote` policy client. Stop and report. |
| G16 | C-7 (optional prompt) | `save_regional`/`save_appearance`/`apply_accessibility` publish only to the scoped store; no prompt tells an already-running app to restart. | Already-running apps that cannot reload context may prompt for a separate restart; do not modify other processes' environments or require a whole-machine re-login. | Optional behavior; add a host/presentation hint only when the desktop exposes app context. | Optional, not blocking; recorded for completeness only. |
| G17 | C-104 (optional profile) | `AudioNode` has no device profile field; `pages::sound` shows routes, device volume and current route only. | A device profile read value may be displayed when present; absent read means no inference; no profile switching in the first release. | None required until Services publishes a profile field; never infer or switch. | Not applicable to the pinned Services audio adapter, which publishes no profile field. |
| G18 | C-7, C-102, C-115, C-120, M-5 preference, AC-9, AC-37, AC-102, AC-115, AC-120, TC-tech-9 | Production `src/main.rs:224` `build_controller` always calls `SettingsPreferences::without_session`, so login-only preferences are unavailable in the deployed entry. Model tests such as `regional_preview_and_scoped_defaults`, `appearance_preview_wallpaper_and_login_scope` and `login_apply_changes_host_presentation_but_preview_and_default_do_not` inject `MemoryStore`/`FileStore` sessions directly and prove model behavior only. Default-scope saves and previews work in production. | 「仅此登录」 validates and publishes the login's effective context; the Session owns that context and other running logins do not reload on default save. | Wire the formal Session client that reads and publishes the login-effective context into `build_controller` and the host; keep the login-only buttons disabled with the existing reason until then. Do not substitute a Settings-owned session snapshot. Add an integration test using the real Session boundary and rerun AC-9/37/102/115/120. | Settings production integration gap. Not in this change (documentation-only repair). Stop feature work until the Session client exists; recovery condition is the wired Session login context in the deployed entry. |
| G19 | C-120, AC-120, TC-tech-120 | `controller::SettingsController::set_shell_dnd_readback` (`src/controller.rs:1233`) has no production caller; only `src/tests.rs:903` and `src/tests.rs:917` inject confirmed/unconfirmed read-back. The DND plan rules, validation, scopes and unconfirmed-vs-null rendering in `pages::saved_dnd_plan_text` are tested. | Settings shows the Shell-confirmed current login plan, manual state and actual DND reason; when read-back is lost or stale it marks 未确认, does not treat unknown as off, and does not replay writes. | Wire the Shell read-back of the current login revision/plan/manual/reason into the host event loop and controller in production, using the real Session login context (G18). Keep displaying 未确认 until a current revision arrives; never replay writes on recovery. | Settings production integration gap. Not in this change (documentation-only repair). Stop feature work until the Shell DND readback is wired; recovery condition is a production caller feeding the current revision. |
| G20 | AC-124, TC-tech-124 | No deferred page or action exists in `model::PageId::ALL` or `pages`; `offline_pages_show_reasons_and_hide_deferred_settings` (`src/tests.rs:3620`) checks only six deferred action ids on the offline overview (`vpn`, `proxy`, `hotspot`, `print`, `icc`, `window_effect`). | Deferred settings have no executable entry; acceptance is judged by navigable pages and whether controls can submit, including deployments where a specialized backend is installed. | Extend the unit check to category search and every page, and run the TC-uat-108 walkthrough with specialized backends installed but not opened. | Document/test coverage gap; no new feature required. Recorded as AC-124 偏离 rather than claiming the overview assertion is complete TC-tech-124 evidence. |

## Cross-repository and design-supplement stops

The following items cannot be completed inside `luwe-settings` without a
contract or client that the frozen settings clauses refer to. They are stopped
as required by the task, not worked around:

1. **C-121 / AC-121 whole-machine language** — the pinned `luwe-services`
   protocol has no system-language read resource, capability or action, and
   `luwe-services`'s closed action list has no `system.set_language`. The
   design requires an authorized localed read and read-back. Recovery: add the
   Services system-language contract and action, then update the anchor and
   implement the Settings row with the existing confirmation/read-back path.
2. **C-107 / AC-107 power profile switching** — the pinned `luwe-services`
   protocol has no power-profile switch action and `ppd_fields` publishes
   `write_capable: false`. The Settings read-only display complies with the
   "known but no switch permission" branch. Recovery: add the Services profile
   switch contract/action and capability, then wire selection plus strict
   read-back.
3. **C-8 / C-101 / AC-15 / AC-36 display trial and 2D editor** — the design
   assigns the trial authority, 15 s/30 s windows and compensation to Seatloom
   (C-46/C-47) and the display client is not wired in Settings. Recovery:
   provide the Seatloom display trial client and then implement the output
   readout, candidate editor, isolation evidence and fallback display.
4. **C-9 / AC-14 seats** — the Seatloom seat-management client and seat facts
   are absent. Recovery: expose the seat list and lifecycle through the
   authoritative client, then enable the disabled actions.
5. **C-109 to C-112 / AC-109 to AC-112 input, IME and shortcuts** — Seatloom
   input arbitration and the login input-method service are absent. For C-111,
   Seatloom publishes system-reserved combinations and their generation (read
   through the current login user compositor's control view), while ordinary
   combinations and same-key/prefix conflicts belong to the current login user
   compositor (Seatloom C-36). Recovery: provide the Seatloom input/IME clients,
   the user-compositor shortcut control view and the Seatloom reserved-set
   publication.
6. **C-113 / C-114 / C-116 / C-117 / C-118 / C-119 and M-5 remote** — trusted
   credential dialog, account login policy, Seatloom lock policy, Files
   history, MIME resolver, Shell notification and `luwe-remote` policy clients
   are absent. The disabled or read-only boundaries comply with their clauses
   and grant no permission; recovery is the corresponding client.
7. **C-7/C-102/C-115/C-120 Session and Shell integration** — the deployed entry
   uses `SettingsPreferences::without_session`, and the Shell DND read-back has
   no production caller (G18/G19). Recovery: wire the formal Session client
   (reads/publishes the login-effective context) and the Shell DND read-back
   into `build_controller`/the host event loop. No Settings-owned session
   snapshot or automatic write replay is acceptable.

No clause in the frozen `luwe-settings` design was changed or reinterpreted in
this audit.

## Unit-test coverage gaps on implemented paths

These are existing implemented paths whose deciding unit test is missing or
partial. They are recorded here rather than added in a documentation-only
change:

- `display::LayoutCandidate::validate` / `parse_scale`: `LayoutError::{Empty,
  DuplicateOutput, UnknownOutput, StaleGeneration, InvalidRotation,
  InvalidScale, ScaleNotAllowed, RefreshNotAllowed, NoPrimary, MultiplePrimary}`
  have no test. `DisplayTrial::on_disconnect` and `restore(RestoreReason::User)`
  have no test. `restore(DeviceChanged)` is indirectly covered by
  `on_output_lost`.
- `pages::power_storage` power-profile rendering and the disabled timeout rows
  have no page-level test; `power_profile_facts_keep_actual_value_read_only`
  tests only the facts and cannot substitute for AC-107/TC-tech-107 switching,
  delayed or rejected evidence.
- `pages::input`, `pages::default_apps`, `pages::remote_desktop` and the
  banner/history rows have no page-level tests for their disabled/read-only
  reasons; `offline_pages_show_reasons_and_hide_deferred_settings` covers
  account, overview, sound, Bluetooth and notifications lock/DND only.
- `pages::language_time` whole-machine language placeholder has no test.
- `C-122` read-revocation hiding is tested only for audio and display
  brightness (see G14).
- AC-124's deferred-entry assertion checks six overview action ids only, not
  every page, category search or specialized-backend deployment (G20).
- Production Session and Shell DND read-back are absent (`src/main.rs:224`
  `without_session`; `set_shell_dnd_readback` only in tests); model assertions
  do not prove deployment integration (G18/G19).
- AC-35 wide/narrow keyboard navigation, search-to-page activation and
  confirmation-dialog focus order are manual hosted GTK evidence, not unit
  tests; `confirmation_close_returns_to_trigger_or_heading` covers only focus
  restoration.

## Documentation fixes applied in this change

The frozen design anchor was corrected from the non-existent
`tsic/lume-design@0a9751a333a713cf2a57bf48f21cddc9768f66fd` to
`tsic/luwe-design@d97b0cff7a56881e8fe6930175793b02e69a6d03` in
`docs/clause-test-map.md` and `README.md`. The clause table now covers C-7,
C-8, C-9, C-101 to C-123 (the frozen contract set), M-5, every AC and
TC-tech criterion, the UAT scenarios and the packaging entry; every row names
its implementation symbols, unit tests and verdict, and every gap above has a
minimal-fix mapping or a stop condition. This revision also corrects the UAT
table per scenario, removes the non-existent C-124 contract clause (deferred
items belong to AC-124/TC-tech-124), fixes the AC-35 symbol list, and records
the Session/Shell integration gaps and the two shortcut authorities.

No design file, prototype, contract or implementation module was changed.

## Verification commands and unverified items

Run on `tsic404/luwe-settings@3ef4cd7abb4052cf1a9d6b0c610f2c304bfe91e1` with the
repository entry points:

- `cargo fmt --all -- --check` — passed.
- `cargo clippy --all-targets --locked -- -D warnings` — passed.
- `xvfb-run -a cargo test --locked` — 69 passed, 0 failed (44 library tests,
  25 binary tests).

Unverified here: live `luwe-services` D-Bus authorization flows, real hardware
devices, real desktop/Shell/Seatloom clients, installed launcher discovery and
launch, and all runtime UAT items. They require a deployed LUWE session and
separate runtime QA on the same build.
