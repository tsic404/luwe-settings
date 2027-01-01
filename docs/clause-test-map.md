# Clause to code and test map

Frozen design anchor: `tsic/luwe-design@d97b0cff7a56881e8fe6930175793b02e69a6d03`
(`luwe-settings/`; repository `gitea.tsic.top/tsic/luwe-design`). `d97b0cff7` is
in the design repository's default branch history, and `luwe-settings/` has no
changes after it. Earlier revisions of this file named
`tsic/lume-design@0a9751a333a713cf2a57bf48f21cddc9768f66fd`, which is not the
design repository.

Implementation baseline audited: `tsic404/luwe-settings@3ef4cd7abb4052cf1a9d6b0c610f2c304bfe91e1`
(`main`). The frozen design clauses and the implementation were compared at
those two revisions. The gap list and minimal-fix mapping live in
[design-gap-audit.md](design-gap-audit.md).

Verdicts: **符合** means the clause behavior is implemented and a named unit
test decides it; **偏离** means the rule or a required sub-behavior differs or
is only partly wired; **缺失** means the core behavior is not implemented and
only a disabled entry or placeholder remains; **不适用** means the clause is
not applicable to this repository or revision.

Host migration note: the p2 slice moved the host to the merged `luwe-sdk`
facade. The GTK host, its CSS classes, its focus helpers and the 23 bin tests
named `gtk_*` / `host_*` below are historical baseline evidence only; the
display-free `src/composition.rs` tests now cover the window spec, view-model
composition and headless runtime model/event revisions.

## Contract clauses

| Clause | Implementation symbols | Unit tests | Verdict | Notes |
| --- | --- | --- | --- | --- |
| C-7 personal defaults vs login-effective preferences, preview, conflict | `preferences::{SettingsPreferences::save, save_many, effective}; preferences::{MemoryStore, FileStore}; locale::{SdkFormatter::validate, SdkFormatter::sample}; controller::{SettingsController::edit_regional, preview_regional, save_regional_with_revision, edit_appearance_theme, edit_appearance_accent, edit_appearance_wallpaper, save_appearance_with_revision, apply_accessibility, set_store_failure}` | `regional_preview_and_scoped_defaults`, `preference_store_conflict_rollback_and_file_roundtrip`, `appearance_preview_wallpaper_and_login_scope`, `accessibility_preview_and_apply_scopes`, `dnd_plan_validation_persistence_and_shell_readback` | 偏离 | Default-scope writes, revision conflicts, unknown timezone rejection and preview-only sample are model-tested with injected stores. Production `src/main.rs:224` `build_controller` calls `SettingsPreferences::without_session`, so the login-only scope is unavailable in the deployed entry; model tests inject an in-memory Session. Recovery condition: G18. The optional "prompt a separate restart" is not implemented. |
| C-8 layout trial, bounded window, restore evidence, rescue | `display::{DisplayTrial::preview, begin_trial, keep, restore, tick, close_window, on_disconnect, on_output_lost, acknowledge_restore, report_restore_missing, confirm_kept}; display::{LayoutCandidate::validate, TrialPhase, RescuePath}; controller::SettingsController::{tick_display, close_window}; pages::display_trial_state` | `display_trial_window_restore_and_validation` | 偏离 | Rule layer covers the 15 s window, close/disconnect/output loss, fresh-evidence restore and rescue entry. Isolation of affected routes on an unproven restore is not modeled; the clock including suspend is only a caller-provided `now_ms`; no Seatloom display client is wired. `on_disconnect`, `restore(User)` and most `LayoutError` variants have no unit test. |
| C-9 seats created, assigned, released and retired on demand | `pages::account_seats` (disabled seat actions); `controller::handle_event` (`account.seat.*`); `preferences::keys::NEXT_LOGIN_SEAT` read-only. No seat client or fact parser. | `offline_pages_show_reasons_and_hide_deferred_settings` (disabled buttons only) | 缺失 | No seat list, no create/assign/release/remove; needs a Seatloom seat client. |
| C-101 scale and refresh by output | `display::{DisplayOutput, OutputPlacement, LayoutCandidate::validate, parse_scale, scaled_dimension, LayoutError}; display::DisplayTrial::confirm_kept; pages::display_layout` | `display_trial_window_restore_and_validation` | 偏离 | Validation covers integer/fractional scale, allowed scale/refresh, logical size and rotation. No actual output readout, no scale/refresh candidate UI, no Seatloom trial client, and no display of the actual fallback values after `confirm_kept` returns false. Most `LayoutError` variants are untested. |
| C-102 appearance preview, unreadable wallpaper, lost resource | `controller::{edit_appearance_theme, edit_appearance_accent, edit_appearance_wallpaper, save_appearance_with_revision, appearance_wallpaper_lost, sample_preview}; pages::appearance; main.rs::{SHELL_CSS, shell_classes, sample_card_classes}` | `appearance_preview_wallpaper_and_login_scope`, `login_apply_changes_host_presentation_but_preview_and_default_do_not`, `host_frame_css_uses_frozen_26h2_tokens`, `sample_preview_caption_reflects_draft_values`, `gtk_sample_preview_tracks_draft_values_and_wide_narrow_allocation` | 偏离 | Preview, unreadable/lost wallpaper fallback and default-scope save are tested with injected stores; login-only appearance apply depends on the missing production Session (G18) and is unavailable in the deployed entry. Real desktop/other-login observation remains runtime. |
| C-103 app volume per attributed stream, partial failure | `services::wire::{AudioFacts::app_groups, AudioFacts::unattributed_streams, AudioNode::attributed_application, AudioFacts::stream_volume_writable, AudioFacts::stream_mute_writable}; controller::{request_audio_app_volume, submit_audio_stream_volume, request_audio_stream_volume, request_audio_stream_mute, reject_audio_stream_volume_input}; pages::sound; model::combined_row_outcome` | `audio_grouping_capability_and_partial_results`, `app_volume_rows_group_by_application_and_keep_partial_failures`, `group_badge_folds_only_the_same_whole_group_request`, `group_badge_does_not_upgrade_when_a_failed_stream_loses_write_capability`, `group_badge_keeps_both_receipts_when_queued_invalid_stream_input_arrives_mid_group_request`, `stream_validation_hint_does_not_leak_to_reused_stream_id`, `combined_row_outcome_folds_child_statuses_by_severity` | 符合 | Groups login-scoped streams by owner pid and application, shows each stream value, keeps unattributed streams read-only, and folds per-stream partial failures without a single shared value. |
| C-104 device route and device volume | `services::wire::{AudioFacts::current_route, AudioFacts::output_devices, AudioFacts::input_devices, AudioFacts::device_volume_writable, AudioNode}; controller::{select_audio_route, cancel_audio_route, request_audio_route, request_audio_device_volume}; controller::readback_matches (Route, Field); pages::sound` | `audio_grouping_capability_and_partial_results`, `pages_reflect_live_facts_and_capabilities`, `audio_resync_read_revocation_and_missing_write_hide_or_disable_controls` | 符合 | Output/input and device volume are separate rows with scope labels and read-back confirmation; no fallback target on revoke or removal. Device profile readout is optional in the clause and Services publishes no profile field, so nothing is inferred or switched. |
| C-105 Bluetooth pairing, challenge and capability | `services::wire::{BluetoothFacts::from_domain, BluetoothDevice, BluetoothAdapter, PairingChallenge}; controller::{request_bluetooth_pair_or_unpair, request_bluetooth_challenge, request_bluetooth_powered, encode_challenge_action, parse_challenge_target, validate_prepared}; pages::bluetooth; controller::readback_matches (Field, ActionTerminal)` | `bluetooth_pairing_confirmation_requires_observed_state_and_readback`, `bluetooth_challenge_rejects_stale_expired_unknown_and_wrong_generation` | 符合 | Capability gates, target/scope confirmation, challenge deadline and generation binding, fresh paired-state read-back, empty/read-only states; pairing grants no audio, microphone or input permission. |
| C-106 power timeouts per impact scope | `pages::power_storage` (disabled `power.timeout.screen_blank` and `power.timeout.idle_suspend`); `controller::handle_event` (`power.timeout`); `services::wire::{PowerFacts, VolumeFacts}` | `wire_parsers_and_domain_state_resync_heartbeat` (supply parsing only; no power-timeout page test) | 缺失 | Both timeout rows are disabled placeholders without current values or a write path; readable supply and volume facts remain available. |
| C-107 power profile reflects machine fact | `services::wire::{PowerProfileFacts::from_domain, PowerProfileFacts::write_capable}; pages::power_storage; controller::handle_event` (`power.profile`) | `power_profile_facts_keep_actual_value_read_only` | 符合 | The read-only boundary complies with C-107's no-switch-capability branch; Services has no profile switch action. AC-107/TC-tech-107 switching, delayed read-back and rejection criteria have no path and are recorded as 偏离 below. `power_profile_facts_keep_actual_value_read_only` checks facts only and does not render the page. |
| C-108 one-shot suspend with machine authorization | `services::wire::{PowerActionFacts::from_domain, Inhibitor}; controller::{request_suspend, validate_prepared, confirmation_copy, on_action_finished, readback_matches}; pages::power_storage` | `suspend_requires_confirmation_and_authoritative_terminal`, `reconnect_marks_pending_unknown_without_replay` | 符合 | Whole-machine impact is shown before confirmation; cancel submits nothing; `availability["suspend"] == "yes"` and the `suspend` capability gate the path; accepted and applied stay separate; only an attributable terminal result confirms. |
| C-109 keyboard layout by current seat keymap | `pages::input` (disabled `input.seat_layout` and `input.seat_layout.apply`); `services::wire::SystemLayoutFacts` covers only the whole-machine default layout | `navigation_search_and_page_skeletons` (page render only) | 缺失 | No seat layout read/add/remove/trial/apply; needs a Seatloom input arbitration client. |
| C-110 input device preferences by current authority | `pages::input` (`input.devices.empty`, disabled `input.device.preferences`) | none specific (page render only) | 缺失 | No device preference controls or read-back; needs a Seatloom input device client. |
| C-111 desktop shortcuts arbitrated by current seat | `pages::input` (disabled `input.shortcuts`); `controller::handle_event` (`input.shortcut`) | none specific | 缺失 | No shortcut listing, rebinding, conflict or restore behavior. Per C-111, Seatloom publishes system-reserved combinations and their reserved-set generation (read through the current login user compositor's control view), while ordinary combinations and same-key or prefix conflicts are arbitrated by the current login user compositor (Seatloom C-36). Recovery needs both the user-compositor control view and the Seatloom reserved-set publication, not Seatloom input arbitration alone. |
| C-112 input methods from the login input service | `pages::input` (disabled `input.method`); `controller::handle_event` (`input.method`) | none specific | 缺失 | No IME list, selection or preedit area; needs a login input-method service client. |
| C-113 password change only in a trusted system dialog | `pages::account_seats` (disabled `account.password`); `controller::handle_event` (`account.password`) | `offline_pages_show_reasons_and_hide_deferred_settings` | 缺失 | No trusted credential-dialog client. The disabled boundary matches "no trusted entry, no write"; Settings stores no credentials. |
| C-114 auto-login cannot replace trusted login | `pages::account_seats` (read-only `account.auto_login`) | `offline_pages_show_reasons_and_hide_deferred_settings` | 缺失 | No account-policy or trusted-login client; the switch stays read-only with a reason. |
| C-115 visual accessibility preferences apply separately | `controller::{toggle_accessibility_preview, apply_accessibility, effective_accessibility, accessibility_preferences, display_tokens, sample_preview}; pages::accessibility; main.rs::{shell_classes, sample_card_classes, SHELL_CSS}; presentation` | `accessibility_preview_and_apply_scopes`, `accessibility_preview_toggle_never_inherits_apply_receipt`, `host_shell_classes_follow_effective_theme_and_accessibility`, `login_apply_changes_host_presentation_but_preview_and_default_do_not`, `host_group_css_uses_frozen_surfaces_and_distinct_row_states`, `host_group_css_resolves_theme_foreground_for_every_high_contrast_state`, `host_group_css_light_and_dark_badge_colors_are_distinct_per_state`, `gtk_high_contrast_waiting_badge_uses_theme_foreground_color`, `gtk_high_contrast_distinguishes_foreground_highlight_state_bar_and_focus_outline` | 偏离 | Four visual preferences preview and default-scope apply are model-tested, and host classes follow effective values. Production Session is absent (`without_session`), so login-only apply is unavailable in the deployed entry (G18). Zoom and screen reader stay disabled without an approved service. Keyboard/focus/text-contrast runtime checks remain QA. |
| C-116 automatic lock timeout confirmed by Seatloom | `pages::notifications_privacy` (disabled `notifications.lock_timeout`); `controller::handle_event` | `offline_pages_show_reasons_and_hide_deferred_settings` | 缺失 | No lock-policy client, no request/effective values or managed-policy range. |
| C-117 clearing recent files clears history only | `pages::notifications_privacy` (disabled `notifications.clear_history`); `controller::handle_event` | none specific | 缺失 | No Files history client; the entry is disabled and never deletes files or trash. |
| C-118 default apps confirmed by current-user associations | `pages::default_apps` (five disabled selection lists); `controller::handle_event` (`defaults.select`) | none specific | 缺失 | No MIME association resolver client or candidates; disabled entries state the reason. |
| C-119 per-app ordinary banner switches | `pages::notifications_privacy` (`notifications.banners.unavailable`); `preferences::keys::app_banner` and `preferences::validate_preference` (reserved, unused by the controller) | none specific | 缺失 | No Shell notification client to list verifiable identities or read effective values; the reserved preference key has no read/write path. |
| C-120 weekly DND plan shared with Shell | `dnd::{DndPlan, DndError, DndReason, effective_reason}; controller::{DndDraft, dnd_set_enabled, dnd_set_weekday, dnd_set_time, save_dnd_with_revision, clear_dnd_with_revision, set_shell_dnd_readback, dnd_effective, saved_dnd_plan, format_minutes, parse_minutes, dnd_error_text}; preferences::{SettingsPreferences::save, save_many, effective_dnd_plan}; pages::{notifications_privacy, plan_summary, saved_dnd_plan_text}` | `dnd_plan_validation_persistence_and_shell_readback`, `dnd_login_readout_distinguishes_unconfirmed_from_explicit_null` | 偏离 | Four-field whole-value validation, scopes, disable/clear and no-replay rules are model-tested; default-scope save works. Production lacks Session, so login-only plan save/readout is unavailable (G18), and `controller::set_shell_dnd_readback` has no production caller (only tests at `src/tests.rs:903`/`917` inject read-back), so the Shell-confirmed effective plan/manual/reason readout is not wired in production (G19). |
| C-121 machine locale settings separate from personal preferences | `services::wire::{SystemTimezoneFacts, SystemLayoutFacts}; controller::{request_system_timezone, request_system_layout, validate_prepared}; pages::language_time; locale::SdkFormatter`; whole-machine language is a placeholder at `pages::language_time` (`language.system_language`) | `system_timezone_and_layout_require_confirmation_and_fresh_readback`, `regional_preview_and_scoped_defaults` | 偏离 | System timezone and default keyboard use confirmation plus fresh read-back; whole-machine language has no Services read or action and only renders an empty read-only row. Personal preview/save never writes system settings. |
| C-122 authorization and effect checked per authority | `controller::{stage_system_submission, confirm_pending, cancel_pending, validate_prepared, submit_service, on_domain_changed, on_action_finished, readback_matches, pending_targets_current, applied_evidence_matches, observed_confirmed, active_connection_confirmable, confirmation_copy, mark_all_pending_unknown}; services::DomainState::{write_capability, read_capability}; services::live::{followup_decision, followup_error_result}; model::{RowStatus, PendingWrite, ReadbackRule}` | `network_activation_confirmation_and_strict_readback`, `network_activation_closes_write_path_without_profile_evidence`, `applied_field_write_without_matching_projection_expires_unknown`, `readback_rejects_foreign_login_or_source_generation`, `readback_revocation_marks_pending_unknown`, `reconnect_marks_pending_unknown_without_replay`, `system_timezone_and_layout_require_confirmation_and_fresh_readback`, `brightness_requires_candidate_target_capability_and_readback`, `suspend_requires_confirmation_and_authoritative_terminal`, `bluetooth_pairing_confirmation_requires_observed_state_and_readback`, `bluetooth_challenge_rejects_stale_expired_unknown_and_wrong_generation`, `audio_resync_read_revocation_and_missing_write_hide_or_disable_controls`, `wire_parsers_and_domain_state_resync_heartbeat`, `followup_waits_then_consumes_terminal_or_timeout_unknown`, `followup_error_maps_expired_and_transport_to_unknown`, `reply_map_parses_metadata_and_fills_missing_submission_identity`, `signal_disconnect_marks_every_domain_unavailable_without_claiming_success`, `network_rejection_detail_keeps_request_context_and_lists_reason_once`, `confirmation_close_returns_to_trigger_or_heading` | 偏离 | Wired paths show target/value/scope/authorization, gate on live capability, confirm only from attributed read-back or terminal evidence, keep rejected/pending/unknown separate and never replay. Explicit read-revocation handling exists for audio (all detail), display brightness (brightness rows) and Bluetooth (device list only); network, volume, UPower, power profile, timezone and layout rely on offline early return. Authorities without a client remain disabled. |
| C-123 backlight only for the selected output | `services::wire::{BrightnessFacts, BrightnessLevel}; controller::{request_brightness, validate_prepared, readback_matches, observed_confirmed, format_brightness}; pages::display_layout` | `brightness_requires_candidate_target_capability_and_readback`, `display_brightness_page_reflects_read_and_write_scope` | 符合 | Read and write capability, candidate bounds, output generation, strict read-back, read-revocation hiding or read-only reason, no reassignment to another output. |

The frozen `design/contracts.md` ends at C-123; there is no C-124 contract
clause. Deferred settings come from `01-scope.md`'s 「延后与不提供的设置」 and
are tracked under AC-124 / TC-tech-124 below.

## Module responsibilities (M-5)

| M-5 area | Implementation symbols | Unit tests | Verdict | Notes |
| --- | --- | --- | --- | --- |
| Preferences, preview and effective revision | `preferences`, `locale`, `controller` drafts, `dnd` | `regional_preview_and_scoped_defaults`, `preference_store_conflict_rollback_and_file_roundtrip`, `appearance_preview_wallpaper_and_login_scope`, `accessibility_preview_and_apply_scopes`, `dnd_plan_validation_persistence_and_shell_readback` | 偏离 | Default-scope writes, preview and conflict rules are model-tested. Session owns login-effective values, but the production entry (`src/main.rs:224` `build_controller`) uses `SettingsPreferences::without_session`, so login-only preferences are unavailable in the deployed build (G18). |
| Account and seat lifecycle | `services::wire::AccountFacts`, `pages::account_seats`; seat actions disabled | `wire_parsers_and_domain_state_resync_heartbeat`, `offline_pages_show_reasons_and_hide_deferred_settings` | 偏离 | Account profile is read; seat list and create/assign/release/retire are missing. |
| Display and input trial | `display::{DisplayOutput, LayoutCandidate, DisplayTrial}`, `pages::display_layout`; input disabled | `display_trial_window_restore_and_validation` | 偏离 | Display trial rules are implemented; no Seatloom display client or 2D editor; input trial is missing. |
| Device and remote policy | `services::wire::{NetworkFacts, AudioFacts, BluetoothFacts, PowerFacts, PowerProfileFacts, PowerActionFacts, VolumeFacts}`, `pages::{network, sound, bluetooth, power_storage}`; `pages::remote_desktop` disabled | `network_activation_confirmation_and_strict_readback`, `audio_grouping_capability_and_partial_results`, `bluetooth_pairing_confirmation_requires_observed_state_and_readback`, `suspend_requires_confirmation_and_authoritative_terminal`, `pages_reflect_live_facts_and_capabilities` | 偏离 | Network, audio, Bluetooth, suspend and volume are wired; remote desktop policy switches are missing. |
| Special preferences and effective state | `controller` appearance/accessibility/DND rules, `pages::{appearance, accessibility, notifications_privacy}`, `main.rs` host classes; window effects deferred by design | `appearance_preview_wallpaper_and_login_scope`, `accessibility_preview_and_apply_scopes`, `dnd_plan_validation_persistence_and_shell_readback`, `host_shell_classes_follow_effective_theme_and_accessibility` | 偏离 | Appearance, visual accessibility and DND rules are model-tested; default apps, recent history and app banner switches are missing. Production Session is absent (G18), and the Shell-confirmed effective DND readout has no production entry (G19). |
| Authorization entry and recovery | `controller` confirmation/read-back pipeline, `services::live` terminal follow-up | the C-122 tests listed above | 符合 | Confirmation, cancel, revocation, reconnect/no-replay and terminal-vs-read-back separation are implemented for every wired path. |

## Acceptance and technical criteria (AC / TC-tech)

| AC | TC-tech | Implementation symbols | Unit tests | Verdict | Runtime / UAT |
| --- | --- | --- | --- | --- | --- |
| AC-9 | TC-tech-9 | `preferences`, `locale::SdkFormatter`, `controller::{preview_regional, save_regional_with_revision}` | `regional_preview_and_scoped_defaults` | 偏离 | Preview and default scope are model-tested with injected stores; production Session is absent (`without_session`), so 「仅此登录」 is unavailable and two-login effect cannot be observed (G18). TC-uat-3 not executed. |
| AC-14 | TC-tech-14 | `pages::account_seats` (disabled); no seat client | none | 缺失 | TC-uat-4 blocked on seat client |
| AC-15 | TC-tech-15 | `display::{DisplayTrial, TrialPhase, RescuePath}`; `pages::display_trial_state` | `display_trial_window_restore_and_validation` | 偏离 | TC-uat-4, TC-uat-101, TC-uat-109; no Seatloom trial client, isolation and focus/Tab/Esc runtime pending |
| AC-35 | TC-tech-35 | `model::PageId::default_page`, `controller::{visible_pages, set_search, clear_search, open_page, open_categories, navigation_model, categories_controls, search_controls}`, `pages::{render, categories_view, overview}`, `main.rs::{parse_launch_options, sdk_event_superseded_by_host_search, live_search_widget_matches}` | `navigation_search_and_page_skeletons`, `launch_options_parse_known_flags_and_reject_unknown`, `host_search_drops_only_sdk_search_enter_and_passes_navigation`, `live_search_reuses_widget_only_for_same_text_and_presentation`, `gtk_sidebar_keeps_search_label_and_restores_input_focus_after_clear`, `packaging_entry_point_matches_binary_and_desktop_file` | 符合 | TC-uat-3, TC-uat-108 not executed; wide/narrow keyboard navigation evidence is manual GTK |
| AC-36 | TC-tech-36 | `display::{OutputPlacement, LayoutCandidate::validate}`; no canvas or coordinate editor | `display_trial_window_restore_and_validation` (validation only) | 缺失 | TC-uat-4 blocked; 2D editing/retain UI absent |
| AC-37 | TC-tech-37 | `model::{RowStatus, RowOutcome, combined_row_outcome}`, `presentation::{row_visual_state, page_sections_with_outcomes}`, `controller::{on_action_finished, on_domain_changed, tick_readback}` | `network_activation_confirmation_and_strict_readback`, `applied_field_write_without_matching_projection_expires_unknown`, `readback_revocation_marks_pending_unknown`, `reconnect_marks_pending_unknown_without_replay`, `row_visual_state_separates_disabled_readonly_waiting_rejection_and_partial_failure`, `group_badge_*`, `common_notices_stay_in_their_own_status_group`, `controller_notice_and_reload_failure_are_reported` | 偏离 | Device readback/pending/rejected/offline rows are model-tested; 「仅此登录」 and 「以后登录的默认」 personal preference apply cannot both run in the deployed entry because production Session is absent (G18). TC-uat-3 and TC-uat-109 not executed; real-device rejection/offline by QA. |
| AC-101 | TC-tech-101 | `display::{DisplayOutput, LayoutCandidate::validate, DisplayTrial::confirm_kept}`, `pages::display_layout` | `display_trial_window_restore_and_validation` | 偏离 | TC-uat-101; no output readout or trial UI, runtime pending |
| AC-102 | TC-tech-102 | `controller::{edit_appearance_*, save_appearance_with_revision, appearance_wallpaper_lost, sample_preview}`, `pages::appearance`, `main.rs::{shell_classes, sample_card_classes}` | `appearance_preview_wallpaper_and_login_scope`, `login_apply_changes_host_presentation_but_preview_and_default_do_not`, `sample_preview_caption_reflects_draft_values` | 偏离 | Preview, wallpaper fallback and default scope are model-tested; the login-only appearance apply and two-login comparison depend on the missing production Session (G18). TC-uat-101 not executed. |
| AC-103 | TC-tech-103 | `services::wire::AudioFacts::{app_groups, unattributed_streams}`, `controller::{request_audio_app_volume, submit_audio_stream_volume}` | `audio_grouping_capability_and_partial_results`, `app_volume_rows_group_by_application_and_keep_partial_failures` | 符合 | TC-uat-102 |
| AC-104 | TC-tech-104 | `services::wire::AudioFacts::{current_route, device_volume_writable}`, `controller::{request_audio_route, request_audio_device_volume}`, `pages::sound` | `pages_reflect_live_facts_and_capabilities`, `audio_grouping_capability_and_partial_results`, `audio_resync_read_revocation_and_missing_write_hide_or_disable_controls` | 符合 | TC-uat-102 |
| AC-105 | TC-tech-105 | `services::wire::{BluetoothFacts, PairingChallenge}`, `controller::{request_bluetooth_pair_or_unpair, request_bluetooth_challenge}`, `pages::bluetooth` | `bluetooth_pairing_confirmation_requires_observed_state_and_readback`, `bluetooth_challenge_rejects_stale_expired_unknown_and_wrong_generation` | 符合 | TC-uat-102 |
| AC-106 | TC-tech-106 | `pages::power_storage` (disabled timeout rows) | none | 缺失 | TC-uat-103, TC-uat-109 blocked |
| AC-107 | TC-tech-107 | `services::wire::PowerProfileFacts`, `pages::power_storage` | `power_profile_facts_keep_actual_value_read_only` (facts only) | 偏离 | The read-only display complies with the C-107 boundary; AC-107 switching comparison and TC-tech-107 delayed/rejected branches have no switch path in the pinned Services protocol (G5). The facts test does not render the page. TC-uat-103 not executed. |
| AC-108 | TC-tech-108 | `services::wire::PowerActionFacts`, `controller::{request_suspend, validate_prepared}`, `pages::power_storage` | `suspend_requires_confirmation_and_authoritative_terminal` | 符合 | TC-uat-103 |
| AC-109 | TC-tech-109 | `pages::input` (disabled) | none | 缺失 | TC-uat-104 blocked |
| AC-110 | TC-tech-110 | `pages::input` (disabled) | none | 缺失 | TC-uat-104 blocked |
| AC-111 | TC-tech-111 | `pages::input` (disabled) | none | 缺失 | TC-uat-104 blocked |
| AC-112 | TC-tech-112 | `pages::input` (disabled) | none | 缺失 | TC-uat-104 blocked |
| AC-113 | TC-tech-113 | `pages::account_seats` (disabled `account.password`) | `offline_pages_show_reasons_and_hide_deferred_settings` | 缺失 | TC-uat-105 blocked; disabled boundary complies |
| AC-114 | TC-tech-114 | `pages::account_seats` (read-only `account.auto_login`) | `offline_pages_show_reasons_and_hide_deferred_settings` | 缺失 | TC-uat-105 blocked; read-only boundary complies |
| AC-115 | TC-tech-115 | `controller::{toggle_accessibility_preview, apply_accessibility, effective_accessibility}`, `pages::accessibility`, `main.rs::{shell_classes, sample_card_classes}` | `accessibility_preview_and_apply_scopes`, `accessibility_preview_toggle_never_inherits_apply_receipt`, `host_shell_classes_follow_effective_theme_and_accessibility` | 偏离 | Preview, default scope and host class rules are model-tested; production Session is absent (G18), so login-only apply is unavailable in the deployed entry. TC-uat-101 not executed; keyboard/focus runtime pending. |
| AC-116 | TC-tech-116 | `pages::notifications_privacy` (disabled) | `offline_pages_show_reasons_and_hide_deferred_settings` | 缺失 | TC-uat-106 blocked |
| AC-117 | TC-tech-117 | `pages::notifications_privacy` (disabled) | none | 缺失 | TC-uat-106 blocked |
| AC-118 | TC-tech-118 | `pages::default_apps` (disabled) | none | 缺失 | TC-uat-106 blocked |
| AC-119 | TC-tech-119 | `pages::notifications_privacy` (`banners.unavailable`) | none | 缺失 | TC-uat-107 blocked |
| AC-120 | TC-tech-120 | `dnd::{DndPlan, effective_reason}`, `controller::{save_dnd_with_revision, clear_dnd_with_revision, dnd_effective}`, `pages::{notifications_privacy, plan_summary}` | `dnd_plan_validation_persistence_and_shell_readback`, `dnd_login_readout_distinguishes_unconfirmed_from_explicit_null` | 偏离 | Validation and scopes are model-tested; production Session is absent (G18), and the Shell-confirmed effective readout has no production caller (G19). TC-uat-107 not executed. |
| AC-121 | TC-tech-121 | `controller::{request_system_timezone, request_system_layout}`, `pages::language_time`, `services::wire::{SystemTimezoneFacts, SystemLayoutFacts}` | `system_timezone_and_layout_require_confirmation_and_fresh_readback`, `regional_preview_and_scoped_defaults` | 偏离 | TC-uat-103; whole-machine language absent |
| AC-122 | TC-tech-122 | `controller::{stage_system_submission, confirm_pending, validate_prepared, readback_matches, on_action_finished, on_domain_changed}`, `services::live::{followup_decision, followup_error_result}` | the C-122 test list above | 偏离 | TC-uat-103, TC-uat-109; read-revocation hiding partial |
| AC-123 | TC-tech-123 | `services::wire::BrightnessFacts`, `controller::{request_brightness, validate_prepared}`, `pages::display_layout` | `brightness_requires_candidate_target_capability_and_readback`, `display_brightness_page_reflects_read_and_write_scope` | 符合 | TC-uat-101 |
| AC-124 | TC-tech-124 | `model::PageId::ALL`, `pages::overview` and all page skeletons | `offline_pages_show_reasons_and_hide_deferred_settings` | 偏离 | No deferred page or action exists in code. `offline_pages_show_reasons_and_hide_deferred_settings` (`src/tests.rs:3620`) checks only that the offline overview exposes six deferred action ids (vpn, proxy, hotspot, print, icc, window_effect) and no executable entry; it does not cover category search, every relevant page, or a deployment where a specialized backend is installed. The unit test is not the complete TC-tech-124 evidence; TC-uat-108 not executed. |

## UAT criteria

`TC-uat-3`, `TC-uat-4` and `TC-uat-101` to `TC-uat-109` are runtime acceptance
on a deployed LUWE session; they are not unit-test coverage and were not
executed in this audit. The frozen `verification/uat.md` ends at `TC-uat-109`
and has no `TC-uat-110`; none is invented here. Each scenario has both
testable sub-paths and known missing paths:

| UAT | Status | Testable sub-paths present | Known missing path |
| --- | --- | --- | --- |
| TC-uat-3 | 未执行；已知缺路径 | Default-scope preference save/conflict, scope labels, offline/rejection notes, narrow navigation state | Two-login effective comparison and 「仅此登录」 need the production Session (G18); real device actions and reconnect need live Services |
| TC-uat-4 | 未执行；已知无路径 | Display trial rule layer and `account_seats` disabled reasons | Seat create/assign/release/retire client (G2), display trial client, 2D editor and real rescue (G1/G3) |
| TC-uat-101 | 未执行；已知缺路径 | Brightness read/write/read-back and appearance preview/fallback | Dual-output scale/refresh trial and actual output readout (G3); two-login appearance apply needs Session (G18) |
| TC-uat-102 | 未执行；可验子项就绪 | Audio grouping/partial failure, route and device volume, Bluetooth pair/challenge | No known missing client; live PipeWire/BlueZ devices and two-login observation remain runtime (QA) |
| TC-uat-103 | 未执行；已知缺路径 | Suspend authorization/read-back, timezone/layout confirmation; modeled power-profile read-only | Power timeouts (G4), power-profile switch (G5), whole-machine language (G13); no Session for personal login-only path (G18) |
| TC-uat-104 | 未执行；已知无路径 | Disabled input reasons | Seat layout, device preferences, shortcuts (compositor + Seatloom reserved set) and IME (G6) |
| TC-uat-105 | 未执行；已知无路径 | Disabled password and read-only auto-login boundaries | Trusted credential dialog (G7), auto-login policy/trusted-login client (G8) |
| TC-uat-106 | 未执行；已知无路径 | — | Lock timeout (G9), Files history (G10), default apps (G11) |
| TC-uat-107 | 未执行；已知缺路径 | DND default-scope persistence, validation, disable/clear | App banners (G12), Shell-confirmed DND readout (G19), production Session (G18) |
| TC-uat-108 | 未执行 | Category entry, search and disabled deferred boundary in model | Runtime walk of every category with installed specialized backends (TC-uat-108); offline test covers only the overview action ids (G20) |
| TC-uat-109 | 未执行；已知缺路径 | Suspend flow and audio/brightness revocation handling | Power-timeout phases (G4), display trial restoration/rescue (G1/G3) |

Every scenario above is runtime acceptance and none was executed in this
audit. "可验子项就绪" means no known missing client blocks the scenario;
"已知缺路径" means at least one sub-path has no client in this revision while
other sub-paths can be exercised; "已知无路径" means the scenario's core path
has no client.

## Packaging entry and AC-35 entry evidence

| Area | Implementation symbols | Unit tests | Verdict | Notes |
| --- | --- | --- | --- | --- |
| AC-35 installable entry and Desktop Entry consistency | `packaging/arch/PKGBUILD`, `packaging/applications/luwe-settings.desktop`, `Makefile`, `src/main.rs` | `packaging_entry_point_matches_binary_and_desktop_file` | 符合 | The Desktop Entry names 「设置」, uses `Exec=luwe-settings` and `Categories=Settings;`; the Makefile and PKGBUILD install the same binary and entry. The test is static and does not launch a real launcher. |

Hosted GTK interaction evidence is manual and not a unit test: wide and narrow
navigation, live category search, focus handoff to category rows and page
headings, confirmation-dialog focus order (cancel focus, Tab trap, Esc/cancel
with zero submissions, one submission on confirm, focus restoration), and
keyboard access to the main action and exit entry at enlarged text size. The
unit tests that do exist for host focus are `confirmation_close_returns_to_trigger_or_heading`,
`gtk_focus_returns_to_visible_row_title_when_editor_becomes_readonly`,
`gtk_render_returns_focus_to_visible_row_title_when_field_becomes_readonly`,
`gtk_render_keeps_content_page_heading_focus_on_unrelated_refresh`,
`gtk_property_row_folds_real_mounted_editor_in_narrow_window`,
`gtk_property_row_widens_label_left_and_value_right_and_folds_narrow`,
`gtk_property_row_mounts_real_sdk_readonly_value_and_hides_duplicate_heading`,
`gtk_split_action_row_keeps_host_copy_left_and_button_right`,
`gtk_disabled_property_row_hides_sdk_helpers_and_empty_entry`,
`gtk_sidebar_keeps_search_label_and_restores_input_focus_after_clear`, and
`gtk_row_mounts_state_class_and_badge_from_outcome`.

## Supporting row composition and SDK mapping

These rows are host presentation and shared SDK composition evidence, not
additional `luwe-settings` design clauses. The design anchor for the shared
SDK is `tsic404/luwe-sdk@a52bc83677111a474527638ae0ba961e9ea581dc`.

| Design source | Implementation symbols | Unit tests |
| --- | --- | --- |
| `usage/prototype.md` grouped settings rows and narrow single-column folding | `src/presentation.rs`, `src/main.rs` | `pages_group_controls_into_titled_cards_without_losing_order`, `app_volume_rows_group_by_application_and_keep_partial_failures`, `action_rows_pair_host_copy_with_sdk_buttons_only_when_distinct`, `common_notices_stay_in_their_own_status_group`, `row_detail_merges_unique_reasons_and_drops_sdk_duplicates`, `network_rejection_detail_keeps_request_context_and_lists_reason_once`, `gtk_property_row_widens_label_left_and_value_right_and_folds_narrow`, `gtk_split_action_row_keeps_host_copy_left_and_button_right` |
| SDK S4 / VIS-01 / VIS-02 / VIS-03 setting-row composition, surfaces, row state emphasis and readable reasons | `src/presentation.rs`, `src/main.rs` (`SHELL_CSS`, grouped GTK rows), `src/pages.rs` (field-adjacent validation hint) | `row_visual_state_separates_disabled_readonly_waiting_rejection_and_partial_failure`, `host_group_css_uses_frozen_surfaces_and_distinct_row_states`, `host_group_css_resolves_theme_foreground_for_every_high_contrast_state`, `host_group_css_light_and_dark_badge_colors_are_distinct_per_state`, `host_frame_css_uses_frozen_26h2_tokens`, `gtk_row_mounts_state_class_and_badge_from_outcome`, `gtk_high_contrast_waiting_badge_uses_theme_foreground_color`, `gtk_property_row_mounts_real_sdk_readonly_value_and_hides_duplicate_heading`, `gtk_property_row_folds_real_mounted_editor_in_narrow_window`, `gtk_focus_returns_to_visible_row_title_when_editor_becomes_readonly`, `gtk_render_returns_focus_to_visible_row_title_when_field_becomes_readonly`, `gtk_render_keeps_content_page_heading_focus_on_unrelated_refresh`, `group_badge_keeps_both_receipts_when_queued_invalid_stream_input_arrives_mid_group_request`, `stream_validation_hint_does_not_leak_to_reused_stream_id` |

`packaging_entry_point_matches_binary_and_desktop_file` checks Desktop Entry
fields and the active install rules in the Makefile and PKGBUILD only. It is
not a launcher test; installed discovery and launch still depend on real
Shell/Session integration and verification in a LUWE session.

C-102/C-115 host presentation is checked in the same real GTK run: changing
the draft theme, accent, large text, high contrast, reduce transparency or
reduce motion updates only the host sample panel built from `sample_preview()`;
the window and SDK controls keep the effective `display_tokens()` and
`effective_accessibility()` until the preview is saved or applied to the login.
Settings' own frame and sample preview follow the frozen 26H2 shared tokens
(surface.frame/content/card, text.primary/secondary, border.subtle,
accent.action and focus.ring). Shared SDK controls come from the merged 26H2
SDK `a52bc83677111a474527638ae0ba961e9ea581dc`; its navigation rows emit one
activation for pointer and one for keyboard, so the host forwards navigation
events verbatim and only drops the SDK search-Enter event while live search is
connected. Settings' frame and shared 26H2 controls are already opaque, so
effective reduce transparency is not applied as a shell class and never
overrides a preview-off draft; `sample-reduce-transparency` is draft-only on the
sample card. C-108/C-121/C-122 confirmation dialogs are also exercised with
mouse and keyboard: initial safe focus on cancel, Tab trap, Esc/cancel with
zero service submissions, one submission on confirm, and focus restoration to
the trigger or page heading. These are hosted GTK evidence, not unit-test
coverage.

## Verification at the audited baseline

The following commands were run on `tsic404/luwe-settings@3ef4cd7abb4052cf1a9d6b0c610f2c304bfe91e1`
with the repository's existing CI entry points:

- `cargo fmt --all -- --check` — passed.
- `cargo clippy --all-targets --locked -- -D warnings` — passed.
- `xvfb-run -a cargo test --locked` — 69 tests passed (44 library tests and 25
  binary tests), 0 failed.

Runtime acceptance and hardware-backed user journeys are not covered by this
unit suite; see the UAT section and the gap audit.
