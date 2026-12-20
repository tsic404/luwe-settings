# Clause to code and test map

Frozen design anchor: `tsic/lume-design@0a9751a333a713cf2a57bf48f21cddc9768f66fd` (`luwe-settings/`).

| Clause | Code | Unit test |
| --- | --- | --- |
| C-7 personal defaults vs login effective, preview, conflict | `src/preferences.rs`, `src/controller.rs`, `src/locale.rs` | `regional_preview_and_scoped_defaults`, `dnd_plan_validation_persistence_and_shell_readback`, `preference_store_conflict_rollback_and_file_roundtrip`, `appearance_preview_wallpaper_and_login_scope`, `accessibility_preview_and_apply_scopes` |
| C-8 layout trial, timeout incl. suspend, restore evidence, rescue | `src/display.rs`, `src/pages.rs` | `display_trial_window_restore_and_validation` |
| C-9 seats create/assign/release/remove | `src/pages.rs`, `src/controller.rs` (disabled without Seatloom client) | `offline_pages_show_reasons_and_hide_deferred_settings` |
| C-101 scale and refresh by output | `src/display.rs` | `display_trial_window_restore_and_validation` |
| C-102 appearance preview, unreadable wallpaper, lost resource | `src/controller.rs`, `src/preferences.rs`, `src/main.rs` | `appearance_preview_wallpaper_and_login_scope`, `host_frame_css_uses_frozen_26h2_tokens`, `login_apply_changes_host_presentation_but_preview_and_default_do_not` |
| C-103 app volume per attributed stream, partial failure | `src/services/wire.rs`, `src/controller.rs`, `src/pages.rs` | `audio_grouping_capability_and_partial_results`, `audio_resync_read_revocation_and_missing_write_hide_or_disable_controls` |
| C-104 device route and device volume | `src/services/wire.rs`, `src/controller.rs`, `src/pages.rs` | `audio_grouping_capability_and_partial_results`, `pages_reflect_live_facts_and_capabilities`, `audio_resync_read_revocation_and_missing_write_hide_or_disable_controls` |
| C-105 Bluetooth pairing/challenge/capability | `src/services/wire.rs`, `src/controller.rs`, `src/pages.rs` | `bluetooth_pairing_confirmation_requires_observed_state_and_readback`, `bluetooth_challenge_rejects_stale_expired_unknown_and_wrong_generation` |
| C-106/C-107/C-108 power facts, profile, suspend | `src/services/wire.rs`, `src/controller.rs`, `src/pages.rs` | `suspend_requires_confirmation_and_authoritative_terminal`, `power_profile_facts_keep_actual_value_read_only`, `wire_parsers_and_domain_state_resync_heartbeat` |
| C-109..C-112 input and IME | `src/pages.rs`, `src/controller.rs` (disabled without Seatloom client) | `offline_pages_show_reasons_and_hide_deferred_settings` |
| C-113/C-114 password change and auto-login | `src/pages.rs`, `src/controller.rs` | `offline_pages_show_reasons_and_hide_deferred_settings` |
| C-115 accessibility preferences | `src/controller.rs`, `src/pages.rs`, `src/main.rs` | `accessibility_preview_and_apply_scopes`, `host_shell_classes_follow_effective_theme_and_accessibility`, `login_apply_changes_host_presentation_but_preview_and_default_do_not` |
| C-116/C-117/C-119 privacy, lock, history, banners | `src/pages.rs`, `src/controller.rs` | `offline_pages_show_reasons_and_hide_deferred_settings` |
| C-118 default apps | `src/pages.rs`, `src/controller.rs` | `offline_pages_show_reasons_and_hide_deferred_settings` |
| C-120 DND plan, validation, readback | `src/dnd.rs`, `src/controller.rs`, `src/preferences.rs`, `src/pages.rs` | `dnd_plan_validation_persistence_and_shell_readback`, `dnd_login_readout_distinguishes_unconfirmed_from_explicit_null` |
| C-121/C-122 system authorization and readback | `src/services/{mod,wire,live,fake}.rs`, `src/controller.rs` | `network_activation_confirmation_and_strict_readback`, `network_activation_closes_write_path_without_profile_evidence`, `readback_rejects_foreign_login_or_source_generation`, `readback_revocation_marks_pending_unknown`, `reconnect_marks_pending_unknown_without_replay`, `system_timezone_and_layout_require_confirmation_and_fresh_readback`, `suspend_requires_confirmation_and_authoritative_terminal`, `followup_waits_then_consumes_terminal_or_timeout_unknown`, `followup_error_maps_expired_and_transport_to_unknown`, `reply_map_parses_metadata_and_fills_missing_submission_identity`, `signal_disconnect_marks_every_domain_unavailable_without_claiming_success` |
| C-123 backlight per-output capability | `src/services/wire.rs`, `src/controller.rs`, `src/pages.rs` | `brightness_requires_candidate_target_capability_and_readback`, `display_brightness_page_reflects_read_and_write_scope` |
| C-124 deferred settings have no entry | `src/pages.rs` | `offline_pages_show_reasons_and_hide_deferred_settings` |
| AC-35 default page, search, narrow navigation | `src/model.rs`, `src/controller.rs`, `src/pages.rs`, `src/main.rs` | `navigation_search_and_page_skeletons`, `launch_options_parse_known_flags_and_reject_unknown`, `host_search_drops_only_sdk_search_enter_and_passes_navigation` |
| AC-35 installable entry and Desktop Entry consistency | `packaging/arch/PKGBUILD`, `packaging/applications/luwe-settings.desktop`, `Makefile`, `src/main.rs` | `packaging_entry_point_matches_binary_and_desktop_file` |
| AC-37 preference save vs device read-back | `src/model.rs`, `src/controller.rs`, `src/pages.rs` | `network_activation_confirmation_and_strict_readback`, `network_activation_closes_write_path_without_profile_evidence`, `applied_field_write_without_matching_projection_expires_unknown`, `readback_rejects_foreign_login_or_source_generation`, `readback_revocation_marks_pending_unknown`, `reconnect_marks_pending_unknown_without_replay`, `brightness_requires_candidate_target_capability_and_readback`, `suspend_requires_confirmation_and_authoritative_terminal`, `pages_reflect_live_facts_and_capabilities`, `audio_resync_read_revocation_and_missing_write_hide_or_disable_controls`, `regional_preview_and_scoped_defaults`, `accessibility_preview_and_apply_scopes` |

AC-35 also has hosted GTK interaction evidence in the PR: wide and narrow
navigation with one keyboard or mouse activation, live category search with
clear/empty states and rapid typing, and focus handoff to category rows and
page headings. Those checks are manual and are not run by unit tests.

`packaging_entry_point_matches_binary_and_desktop_file` checks the Desktop
Entry fields and the active install rules in the Makefile and PKGBUILD only.
It is not a launcher test; installed discovery and launch still depend on real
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
