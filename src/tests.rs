use std::collections::{BTreeMap, BTreeSet};
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use luwe_sdk::{
    ActionId, Availability, BusinessStatus, ControlModel, MessageSeverity, Theme, UserEvent,
    UserEventKind,
};
use serde_json::{json, Value as Json};

use crate::controller::{
    encode_challenge_action, format_minutes, parse_minutes, DndEffective, SamplePreview,
    SettingsController, ShellDndReadback, READBACK_TIMEOUT_MS, SAMPLE_INSTANT,
};
use crate::display::{
    DisplayOutput, DisplayTrial, LayoutCandidate, LayoutError, OutputPlacement,
    PresentationPlacement, PresentationSnapshot, RescuePath, RestoreReason, TrialError, TrialPhase,
    TRIAL_WINDOW_MS,
};
use crate::dnd::{effective_reason, DndError, DndPlan, DndReason};
use crate::locale::{RegionalError, RegionalFormatter, RegionalSample, RegionalSettings};
use crate::model::{
    button_control, combined_row_outcome, disabled, field_control, message_control, read_only,
    selection_control, selection_option, switch_control, ActionResult, ActionSubmission, Health,
    PageId, RowOutcome, RowOutcomeKind, RowStatus, SaveScope,
};
use crate::preferences::{
    keys, validate_preference, FileStore, MemoryStore, PreferenceStore, SettingsPreferences,
    StoreError, UnavailableStore,
};
use crate::presentation::{self, RowLayout, RowVisualState};
use crate::services::fake::{domain_state, resource, snapshot_map, FakeServices};
use crate::services::wire::{
    AccountFacts, AudioFacts, BluetoothFacts, NetworkFacts, PowerFacts, PowerProfileFacts,
    SystemLayoutFacts, SystemTimezoneFacts, VolumeFacts,
};
use crate::services::{DomainState, OfflineServices, ServicesError, ServicesEvent, ServicesPort};

fn temp_path(label: &str) -> PathBuf {
    std::env::temp_dir().join(format!(
        "luwe-settings-{label}-{}-{}.tmp",
        std::process::id(),
        luwe_services::util::monotonic_ns()
    ))
}

fn result_for(
    submission: &ActionSubmission,
    state: &str,
    revision: Option<u64>,
    reason_code: Option<&str>,
    detail: Option<&str>,
) -> ActionResult {
    ActionResult {
        request_id: submission.request_id.clone(),
        state: state.to_string(),
        reason_code: reason_code.map(str::to_string),
        reason_detail: detail.map(str::to_string),
        revision,
        action: Some(submission.action.clone()),
        domain: Some(submission.domain.clone()),
        login_generation: Some(submission.login_generation.clone()),
        source_generation: Some(submission.source_generation.clone()),
    }
}

fn pending_token(controller: &SettingsController) -> String {
    controller
        .pending_confirmation
        .as_ref()
        .expect("confirmation dialog is staged")
        .token
        .to_string()
}

fn confirm(controller: &mut SettingsController, token: &str) {
    controller.handle_event(event(&format!("confirm:{token}"), UserEventKind::Activated));
}

fn cancel(controller: &mut SettingsController, token: &str) {
    controller.handle_event(event(&format!("cancel:{token}"), UserEventKind::Activated));
}

#[derive(Clone)]
struct SharedStore(Arc<Mutex<MemoryStore>>);

impl SharedStore {
    fn new() -> Self {
        Self(Arc::new(Mutex::new(MemoryStore::new())))
    }
}

impl PreferenceStore for SharedStore {
    fn revision(&self) -> u64 {
        self.0.lock().unwrap().revision()
    }

    fn get(&self, key: &str) -> Option<Json> {
        self.0.lock().unwrap().get(key)
    }

    fn entries(&self) -> BTreeMap<String, Json> {
        self.0.lock().unwrap().entries().clone()
    }

    fn set(
        &mut self,
        key: &str,
        value: Option<Json>,
        expected_revision: u64,
    ) -> Result<u64, StoreError> {
        self.0.lock().unwrap().set(key, value, expected_revision)
    }

    fn set_many(
        &mut self,
        entries: &[(String, Option<Json>)],
        expected_revision: u64,
    ) -> Result<u64, StoreError> {
        self.0.lock().unwrap().set_many(entries, expected_revision)
    }
}

/// Simulates Session publishing the login's effective context from the
/// defaults as they stand at login time. Settings itself never snapshots
/// defaults into the session store.
fn session_seeded_at_login(defaults: &dyn PreferenceStore) -> SharedStore {
    let mut session = SharedStore::new();
    let entries: Vec<(String, Option<Json>)> = defaults
        .entries()
        .into_iter()
        .map(|(key, value)| (key, Some(value)))
        .collect();
    if !entries.is_empty() {
        session
            .set_many(&entries, 0)
            .expect("session seeds at login");
    }
    session
}

#[derive(Clone)]
struct SharedFake(Arc<Mutex<FakeServices>>);

impl SharedFake {
    fn new(fake: FakeServices) -> Self {
        Self(Arc::new(Mutex::new(fake)))
    }

    fn push_action(&self, result: ActionResult) {
        self.0.lock().unwrap().push_action(result);
    }

    fn set_domain(&self, state: DomainState) {
        self.0.lock().unwrap().set_domain(state);
    }

    fn push_service_unavailable(&self, reason: &str) {
        self.0.lock().unwrap().push_service_unavailable(reason);
    }

    fn submissions(&self) -> Vec<ActionSubmission> {
        self.0.lock().unwrap().submissions().to_vec()
    }

    fn reloads(&self) -> Vec<String> {
        self.0.lock().unwrap().reloads().to_vec()
    }
}

impl ServicesPort for SharedFake {
    fn domain(&self, domain: &str) -> Option<DomainState> {
        self.0.lock().unwrap().domain(domain)
    }

    fn submit(&mut self, submission: ActionSubmission) -> Result<(), ServicesError> {
        self.0.lock().unwrap().submit(submission)
    }

    fn reload(&mut self, domain: &str) -> Result<(), ServicesError> {
        self.0.lock().unwrap().reload(domain)
    }

    fn reload_all(&mut self) -> Result<(), ServicesError> {
        self.0.lock().unwrap().reload_all()
    }

    fn drain_events(&mut self) -> Vec<ServicesEvent> {
        self.0.lock().unwrap().drain_events()
    }
}

#[derive(Default)]
struct FakeFormatter;

impl RegionalFormatter for FakeFormatter {
    fn validate(&self, settings: &RegionalSettings) -> Result<(), RegionalError> {
        if settings.time_zone == "Invalid/Zone" {
            return Err(RegionalError::Invalid("未知时区 Invalid/Zone".into()));
        }
        if settings.languages.is_empty() {
            return Err(RegionalError::Invalid("未选择显示语言".into()));
        }
        Ok(())
    }

    fn sample(
        &self,
        settings: &RegionalSettings,
        instant_rfc3339: &str,
    ) -> Result<RegionalSample, RegionalError> {
        self.validate(settings)?;
        Ok(RegionalSample {
            number: "12,345.67".into(),
            date_time: format!("{} @ {instant_rfc3339}", settings.time_zone),
            language: settings.languages.first().cloned().unwrap_or_default(),
        })
    }
}

fn controller_with(fake: SharedFake) -> SettingsController {
    SettingsController::new(
        Box::new(fake),
        SettingsPreferences::new(Box::new(MemoryStore::new()), Box::new(MemoryStore::new())),
        Box::new(FakeFormatter),
    )
}

fn controller_with_services(services: Box<dyn ServicesPort>) -> SettingsController {
    SettingsController::new(
        services,
        SettingsPreferences::new(Box::new(MemoryStore::new()), Box::new(MemoryStore::new())),
        Box::new(FakeFormatter),
    )
}

fn controller_pair(fake: FakeServices) -> (SettingsController, SharedFake) {
    let shared = SharedFake::new(fake);
    (controller_with(shared.clone()), shared)
}

fn online_domain(
    domain: &str,
    revision: u64,
    capabilities: Json,
    resources: Vec<Json>,
) -> DomainState {
    let map = snapshot_map(
        domain,
        "online",
        revision,
        capabilities,
        resources,
        "login-gen-1",
        "source-gen-1",
    );
    domain_state(&map)
}

fn network_domain_with(
    revision: u64,
    device_generation: &str,
    connections: &[(&str, &str)],
) -> DomainState {
    let connections: Vec<(&str, &str, Json, Option<&str>)> = connections
        .iter()
        .map(|(id, device_id)| (*id, *device_id, json!(2), Some("profile-1")))
        .collect();
    network_domain_with_connections(revision, device_generation, &connections)
}

fn network_domain_with_connections(
    revision: u64,
    device_generation: &str,
    connections: &[(&str, &str, Json, Option<&str>)],
) -> DomainState {
    let mut device = resource(
        "device-1",
        "device",
        "system",
        json!({"name": "eth0", "device_type": "ethernet", "state": "disconnected", "managed": true}),
        &[],
    );
    device["generation"] = json!(device_generation);
    let mut resources = vec![
        device,
        resource(
            "profile-1",
            "profile",
            "system",
            json!({"name": "Home", "type": "802-11-wireless"}),
            &[],
        ),
    ];
    for (id, device_id, state, profile) in connections {
        let mut fields = json!({"state": state, "device": device_id});
        if let Some(profile) = profile {
            fields["profile"] = json!(profile);
        }
        resources.push(resource(id, "active_connection", "system", fields, &[]));
    }
    online_domain(
        "network",
        revision,
        json!({"activate": true, "disconnect": false}),
        resources,
    )
}

fn pairing_challenge(challenge_id: &str, expires_at_monotonic_ns: u64) -> Json {
    json!({
        "challenge_id": challenge_id,
        "pair_request_id": "req-1",
        "prompt_kind": "confirm",
        "comparison_code": "123456",
        "expires_at_monotonic_ns": expires_at_monotonic_ns
    })
}

fn bluetooth_domain(
    revision: u64,
    device_generation: &str,
    paired: Option<bool>,
    challenge: Option<Json>,
) -> DomainState {
    let mut device_fields = json!({
        "name": "Headset",
        "address": "AA:BB",
        "paired": paired,
        "connected": false
    });
    if let Some(challenge) = challenge {
        device_fields["pairing_challenge"] = challenge;
    }
    let missing: &[&str] = if paired.is_none() { &["paired"] } else { &[] };
    let mut device = resource("dev-1", "device", "seat", device_fields, missing);
    device["generation"] = json!(device_generation);
    let resources = vec![
        resource(
            "hci0",
            "adapter",
            "system",
            json!({"name": "hci0", "address": "00:11", "powered": true}),
            &[],
        ),
        device,
    ];
    online_domain(
        "bluetooth",
        revision,
        json!({
            "pair": true,
            "unpair": true,
            "respond_pairing_challenge": true,
            "set_adapter_powered": true,
            "read_devices": true
        }),
        resources,
    )
}

fn test_view_id() -> luwe_sdk::ViewId {
    static VIEW_ID: std::sync::OnceLock<luwe_sdk::ViewId> = std::sync::OnceLock::new();
    *VIEW_ID.get_or_init(|| {
        let runtime =
            luwe_sdk::HeadlessRuntime::new().expect("headless runtime for test event identities");
        luwe_sdk::ViewId {
            runtime_id: runtime.runtime_id(),
            value: 0,
        }
    })
}

fn event(action: &str, kind: UserEventKind) -> UserEvent {
    UserEvent {
        view_id: test_view_id(),
        control_id: luwe_sdk::ControlId::new("test"),
        action_id: ActionId::new(action),
        revision: 1,
        kind,
    }
}

fn control_availability(control: &ControlModel) -> Option<&Availability> {
    match control {
        ControlModel::Button(button) => Some(&button.availability),
        ControlModel::Switch(switch) => Some(&switch.availability),
        ControlModel::Field(field) => Some(&field.availability),
        ControlModel::SelectionList(list) => Some(&list.availability),
        ControlModel::MessageBar(_)
        | ControlModel::NavigationGroup(_)
        | ControlModel::ConfirmationDialog(_) => None,
    }
}

fn control<'a>(view: &'a crate::model::PageView, id: &str) -> &'a ControlModel {
    view.controls
        .iter()
        .find(|control| control.control_id().as_str() == id)
        .unwrap_or_else(|| panic!("missing control {id}"))
}

fn field_model<'a>(view: &'a crate::model::PageView, id: &str) -> &'a luwe_sdk::Field {
    match control(view, id) {
        ControlModel::Field(field) => field,
        other => panic!("control {id} is not a field: {other:?}"),
    }
}

fn action_ids(view: &crate::model::PageView) -> Vec<String> {
    view.controls
        .iter()
        .filter_map(|control| match control {
            ControlModel::Button(button) => Some(button.action_id.as_str().to_string()),
            ControlModel::Switch(switch) => Some(switch.action_id.as_str().to_string()),
            ControlModel::Field(field) => Some(field.action_id.as_str().to_string()),
            ControlModel::SelectionList(list) => Some(list.action_id.as_str().to_string()),
            ControlModel::MessageBar(bar) => bar
                .action
                .as_ref()
                .map(|action| action.id.as_str().to_string()),
            ControlModel::NavigationGroup(group) => {
                Some(group.current.as_ref().map(|id| id.as_str().to_string())?)
            }
            ControlModel::ConfirmationDialog(dialog) => {
                Some(dialog.confirm_action.id.as_str().to_string())
            }
        })
        .collect()
}

fn make_outputs() -> Vec<DisplayOutput> {
    vec![
        DisplayOutput {
            id: "DP-1".into(),
            generation: "DP-1-1".into(),
            approved: true,
            width: 1920,
            height: 1080,
            scale: "1".into(),
            refresh_hz: 60,
            allowed_scales: vec!["1".into(), "1.25".into(), "2".into()],
            allowed_refresh_hz: vec![60, 120],
        },
        DisplayOutput {
            id: "HDMI-A-1".into(),
            generation: "HDMI-A-1-1".into(),
            approved: true,
            width: 2560,
            height: 1440,
            scale: "1".into(),
            refresh_hz: 60,
            allowed_scales: vec!["1".into(), "2".into()],
            allowed_refresh_hz: vec![60],
        },
    ]
}

fn baseline() -> Vec<PresentationPlacement> {
    vec![
        PresentationPlacement {
            output_id: "DP-1".into(),
            x: 0,
            y: 0,
            width: 1920,
            height: 1080,
            scale: "1".into(),
            refresh_hz: 60,
            primary: true,
        },
        PresentationPlacement {
            output_id: "HDMI-A-1".into(),
            x: 1920,
            y: 0,
            width: 2560,
            height: 1440,
            scale: "1".into(),
            refresh_hz: 60,
            primary: false,
        },
    ]
}

fn candidate_above() -> LayoutCandidate {
    let outputs = make_outputs();
    let placements = vec![
        OutputPlacement {
            output_id: "DP-1".into(),
            x: 0,
            y: 0,
            rotation: 0,
            scale: "1".into(),
            refresh_hz: 60,
            primary: true,
        },
        OutputPlacement {
            output_id: "HDMI-A-1".into(),
            x: 320,
            y: -1440,
            rotation: 0,
            scale: "1".into(),
            refresh_hz: 60,
            primary: false,
        },
    ];
    LayoutCandidate::for_outputs(&outputs, placements)
}

#[test]
fn navigation_search_and_page_skeletons() {
    let (mut controller, _fake) = controller_pair(FakeServices::new());
    assert_eq!(PageId::ALL[0], PageId::AccountSeats);
    assert_eq!(controller.page(), PageId::AccountSeats);
    assert_eq!(controller.render_current().title, "账号与 Seat 管理");
    let categories_ids: Vec<String> = controller
        .categories_controls()
        .into_iter()
        .map(|control| control.control_id().as_str().to_string())
        .collect();
    assert_eq!(
        categories_ids,
        vec!["search".to_string(), "navigation".to_string()]
    );

    controller.set_search("蓝牙");
    assert_eq!(controller.visible_pages(), vec![PageId::Bluetooth]);
    controller.set_search("绝不存在的分类");
    assert!(controller.visible_pages().is_empty());
    let search_controls = controller.search_controls();
    assert!(search_controls
        .iter()
        .any(|control| control.control_id().as_str() == "search.empty"));
    assert!(search_controls
        .iter()
        .any(|control| control.control_id().as_str() == "search.clear"));

    controller.open_page(PageId::Sound);
    assert!(controller.search.is_empty());

    controller.set_narrow(true);
    controller.open_categories();
    assert_eq!(controller.page(), PageId::Overview);
    let categories_view = controller.render_current();
    assert_eq!(categories_view.title, "分类");
    let navigation = categories_view
        .controls
        .iter()
        .find_map(|control| match control {
            ControlModel::NavigationGroup(group) => Some(group),
            _ => None,
        })
        .expect("categories view renders navigation");
    assert_eq!(
        navigation.current.as_ref().map(|id| id.as_str()),
        Some("nav:sound")
    );

    controller.set_search("绝不存在的分类");
    let empty_view = controller.render_current();
    assert!(empty_view
        .controls
        .iter()
        .any(|control| control.control_id().as_str() == "search.empty"));
    assert!(!empty_view
        .controls
        .iter()
        .any(|control| control.control_id().as_str() == "navigation"));

    controller.set_search("蓝牙");
    let filtered_view = controller.render_current();
    let filtered_navigation = filtered_view
        .controls
        .iter()
        .find_map(|control| match control {
            ControlModel::NavigationGroup(group) => Some(group),
            _ => None,
        })
        .expect("matching search keeps navigation");
    assert_eq!(filtered_navigation.items.len(), 1);
    assert_eq!(filtered_navigation.items[0].label, "蓝牙与设备");
    assert!(filtered_navigation.current.is_none());

    controller.open_page(PageId::Network);
    assert_eq!(controller.page(), PageId::Network);
    assert!(!controller.categories_open());
    assert!(controller.search.is_empty());
    assert_eq!(controller.render_current().title, "网络与互联网");
    controller.set_narrow(false);

    for page in PageId::ALL {
        controller.open_page(page);
        let view = controller.render_current();
        assert_eq!(view.page, page);
        assert_eq!(view.title, page.title());
        assert_eq!(view.scope, page.scope_label());
        assert!(
            !view.controls.is_empty(),
            "{} rendered no controls",
            page.id()
        );
    }
}

#[test]
fn regional_preview_and_scoped_defaults() {
    let defaults_path = temp_path("regional-defaults.json");
    let session_a_path = temp_path("regional-session-a.json");
    let session_c_path = temp_path("regional-session-c.json");
    let session_b_path = temp_path("regional-session-b.json");
    let session_later_path = temp_path("regional-session-later.json");
    {
        let mut defaults = FileStore::open(&defaults_path).unwrap();
        defaults
            .set_many(
                &[
                    (keys::LANGUAGE.to_string(), Some(json!("zh-Hans"))),
                    (keys::REGION.to_string(), Some(json!("CN"))),
                    (
                        keys::DISPLAY_TIME_ZONE.to_string(),
                        Some(json!("Asia/Shanghai")),
                    ),
                    (keys::DATE_FORMAT.to_string(), Some(json!("short"))),
                ],
                0,
            )
            .unwrap();
    }
    // Session publishes the effective context when a login starts; a login
    // that has not opened Settings yet keeps the defaults from its login time.
    let seed_session_at_login = |session_path: &std::path::Path| {
        let defaults = FileStore::open(&defaults_path).unwrap();
        let mut session = FileStore::open(session_path).unwrap();
        if session.entries().is_empty() {
            let entries: Vec<(String, Option<Json>)> = defaults
                .entries()
                .into_iter()
                .filter(|(_, value)| !value.is_null())
                .map(|(key, value)| (key, Some(value)))
                .collect();
            session.set_many(&entries, 0).unwrap();
        }
    };
    let open_controller = |session_path: &std::path::Path| {
        seed_session_at_login(session_path);
        SettingsController::new(
            Box::new(FakeServices::new()),
            SettingsPreferences::new(
                Box::new(FileStore::open(&defaults_path).unwrap()),
                Box::new(FileStore::open(session_path).unwrap()),
            ),
            Box::new(FakeFormatter),
        )
    };

    // B is already logged in with the initial defaults but never opened
    // Settings before A saves a new default for later logins.
    seed_session_at_login(&session_b_path);
    let mut a = open_controller(&session_a_path);
    let c = open_controller(&session_c_path);
    assert_eq!(a.preferences.revision(SaveScope::LoginOnly), 1);
    assert_eq!(a.preferences.revision(SaveScope::Default), 1);
    assert_eq!(
        a.preferences.effective(keys::DISPLAY_TIME_ZONE),
        Some(json!("Asia/Shanghai"))
    );

    a.edit_regional("time_zone", "Asia/Tokyo");
    a.preview_regional();
    assert_eq!(
        a.regional.preview.as_ref().unwrap().date_time,
        format!("Asia/Tokyo @ {SAMPLE_INSTANT}")
    );
    assert_eq!(a.preferences.revision(SaveScope::LoginOnly), 1);
    assert_eq!(a.preferences.revision(SaveScope::Default), 1);
    assert_eq!(
        a.preferences.effective(keys::DISPLAY_TIME_ZONE),
        Some(json!("Asia/Shanghai"))
    );

    a.save_regional(SaveScope::LoginOnly);
    assert_eq!(a.preferences.revision(SaveScope::LoginOnly), 2);
    assert_eq!(a.preferences.revision(SaveScope::Default), 1);
    let language_saved = a.row("language.save.login");
    assert!(matches!(
        &language_saved.status,
        RowStatus::Saved { value } if value.contains("仅此登录")
    ));
    let language_feedback = language_saved
        .status
        .feedback_text(language_saved.last_confirmed.as_deref())
        .expect("saved receipt feedback");
    assert!(
        !language_feedback.contains("已生效"),
        "unexpected feedback: {language_feedback}"
    );
    assert_eq!(
        a.preferences.effective(keys::DISPLAY_TIME_ZONE),
        Some(json!("Asia/Tokyo"))
    );
    assert!(a
        .preferences
        .get(SaveScope::Default, keys::DISPLAY_TIME_ZONE)
        .is_some_and(|value| value == json!("Asia/Shanghai")));
    drop(a);

    let mut reopened_a = open_controller(&session_a_path);
    assert_eq!(reopened_a.preferences.revision(SaveScope::LoginOnly), 2);
    assert_eq!(
        reopened_a.preferences.effective(keys::DISPLAY_TIME_ZONE),
        Some(json!("Asia/Tokyo"))
    );

    reopened_a.edit_regional("time_zone", "Europe/Berlin");
    reopened_a.save_regional(SaveScope::Default);
    assert_eq!(reopened_a.preferences.revision(SaveScope::Default), 2);
    let default_language_saved = reopened_a.row("language.save.default");
    assert!(matches!(
        &default_language_saved.status,
        RowStatus::Saved { value } if value.contains("以后登录的默认")
    ));
    assert_eq!(
        default_language_saved.status.business_status(),
        BusinessStatus::Idle
    );
    assert_eq!(
        reopened_a.preferences.effective(keys::DISPLAY_TIME_ZONE),
        Some(json!("Asia/Tokyo"))
    );
    assert_eq!(
        c.preferences.effective(keys::DISPLAY_TIME_ZONE),
        Some(json!("Asia/Shanghai"))
    );
    drop(reopened_a);

    let reopened_again = open_controller(&session_a_path);
    assert_eq!(
        reopened_again
            .preferences
            .effective(keys::DISPLAY_TIME_ZONE),
        Some(json!("Asia/Tokyo"))
    );
    assert_eq!(reopened_again.preferences.revision(SaveScope::LoginOnly), 2);

    // B's first open happens after A saved Europe/Berlin as the later-login
    // default: B must keep the context it had at login.
    let b = open_controller(&session_b_path);
    assert_eq!(b.preferences.revision(SaveScope::LoginOnly), 1);
    assert_eq!(
        b.preferences.effective(keys::DISPLAY_TIME_ZONE),
        Some(json!("Asia/Shanghai"))
    );
    // A login that starts after the save inherits the new default.
    let later_login = open_controller(&session_later_path);
    assert_eq!(
        later_login.preferences.effective(keys::DISPLAY_TIME_ZONE),
        Some(json!("Europe/Berlin"))
    );
    let mut a = reopened_again;

    a.edit_regional("time_zone", "Invalid/Zone");
    a.preview_regional();
    assert!(a.regional.preview.is_none());
    assert!(a.regional.preview_error.is_some());
    a.save_regional(SaveScope::LoginOnly);
    assert_eq!(a.preferences.revision(SaveScope::LoginOnly), 2);
    assert!(matches!(
        a.row("language.save.login").status,
        RowStatus::Failed { ref code, .. } if code == "invalid_field"
    ));

    let revision_before = a.preferences.revision(SaveScope::LoginOnly);
    a.edit_regional("time_zone", "Asia/Seoul");
    a.save_regional_with_revision(SaveScope::LoginOnly, Some(99));
    assert_eq!(
        a.preferences.revision(SaveScope::LoginOnly),
        revision_before
    );
    assert!(matches!(
        a.row("language.save.login").status,
        RowStatus::Failed { ref code, .. } if code == "stale_revision"
    ));

    for path in [
        defaults_path,
        session_a_path,
        session_b_path,
        session_c_path,
        session_later_path,
    ] {
        let _ = std::fs::remove_file(&path);
        let _ = std::fs::remove_file(format!("{}.lock", path.display()));
    }
}

#[test]
fn dnd_plan_validation_persistence_and_shell_readback() {
    let plan = DndPlan::new(true, [5, 1, 5], 1320, 420).unwrap();
    assert_eq!(plan.start_weekdays, vec![1, 5]);
    assert!(plan.is_active_on(5, 22 * 60 + 30));
    assert!(plan.is_active_on(6, 0));
    assert!(!plan.is_active_on(6, 7 * 60));
    assert!(!plan.is_active_on(6, 22 * 60 + 30));
    let roundtrip = DndPlan::from_json(&plan.to_json()).unwrap().unwrap();
    assert_eq!(roundtrip, plan);
    assert_eq!(DndPlan::from_json(&Json::Null).unwrap(), None);

    assert_eq!(
        DndPlan::new(true, [], 60, 120),
        Err(DndError::EmptyWeekdays)
    );
    assert_eq!(DndPlan::new(true, [1], 120, 120), Err(DndError::EqualTimes));
    assert_eq!(
        DndPlan::new(true, [1], 1440, 120),
        Err(DndError::InvalidMinute(1440))
    );
    assert_eq!(
        DndPlan::new(true, [0], 60, 120),
        Err(DndError::InvalidWeekday(0))
    );
    assert_eq!(
        DndPlan::from_json(&json!({
            "enabled": true,
            "start_weekdays": [5],
            "start_minute": 1320,
            "end_minute": 420,
            "timezone": "UTC"
        })),
        Err(DndError::UnknownField("timezone".into()))
    );
    assert_eq!(
        effective_reason(Some(&plan), false, 5, 1380),
        DndReason::Schedule
    );
    assert_eq!(
        effective_reason(Some(&plan), true, 5, 1380),
        DndReason::ManualAndSchedule
    );
    assert_eq!(
        effective_reason(Some(&plan), false, 6, 1380),
        DndReason::Off
    );

    let mut default_store = SharedStore::new();
    default_store
        .set(keys::DND_PLAN, Some(plan.to_json()), 0)
        .unwrap();
    let mut controller = SettingsController::new(
        Box::new(FakeServices::new()),
        SettingsPreferences::new(
            Box::new(default_store.clone()),
            Box::new(session_seeded_at_login(&default_store)),
        ),
        Box::new(FakeFormatter),
    );
    let other_login = SettingsController::new(
        Box::new(FakeServices::new()),
        SettingsPreferences::new(
            Box::new(default_store.clone()),
            Box::new(session_seeded_at_login(&default_store)),
        ),
        Box::new(FakeFormatter),
    );
    assert_eq!(controller.preferences.revision(SaveScope::LoginOnly), 1);
    assert_eq!(controller.preferences.revision(SaveScope::Default), 1);
    assert_eq!(
        controller.preferences.effective_dnd_plan(),
        Some(plan.clone())
    );
    assert_eq!(
        controller.saved_dnd_plan(SaveScope::LoginOnly),
        Some(plan.clone())
    );
    assert_eq!(
        controller.saved_dnd_plan(SaveScope::Default),
        Some(plan.clone())
    );
    controller.dnd_set_enabled(true);
    controller.dnd_set_weekday(1, false);
    controller.dnd_set_weekday(5, true);
    controller.dnd_set_time("start", "22:00");
    controller.dnd_set_time("end", "07:00");
    controller.save_dnd(SaveScope::LoginOnly);
    let friday = DndPlan::new(true, [5], 1320, 420).unwrap();
    assert_eq!(
        controller.saved_dnd_plan(SaveScope::LoginOnly),
        Some(friday.clone())
    );
    assert_eq!(
        controller.saved_dnd_plan(SaveScope::Default),
        Some(plan.clone())
    );
    assert_eq!(controller.preferences.revision(SaveScope::LoginOnly), 2);
    assert_eq!(controller.preferences.revision(SaveScope::Default), 1);
    let dnd_saved = controller.row("dnd.save.login");
    assert!(matches!(
        &dnd_saved.status,
        RowStatus::Saved { value } if value.contains("仅此登录")
    ));
    let dnd_feedback = dnd_saved
        .status
        .feedback_text(dnd_saved.last_confirmed.as_deref())
        .expect("saved receipt feedback");
    assert!(
        !dnd_feedback.contains("已生效"),
        "unexpected feedback: {dnd_feedback}"
    );

    let unconfirmed = controller.dnd_effective();
    assert!(matches!(
        unconfirmed,
        DndEffective::Unconfirmed {
            last_confirmed: None
        }
    ));
    let shell_revision = controller.preferences.revision(SaveScope::LoginOnly);
    controller.set_shell_dnd_readback(Some(ShellDndReadback {
        revision: shell_revision,
        plan: Some(friday.clone()),
        manual: false,
        reason: DndReason::Schedule,
    }));
    assert!(matches!(
        controller.dnd_effective(),
        DndEffective::Confirmed {
            ref plan,
            manual: false,
            reason: DndReason::Schedule,
        } if plan == &Some(friday.clone())
    ));
    controller.set_shell_dnd_readback(Some(ShellDndReadback {
        revision: shell_revision.saturating_sub(1),
        plan: Some(plan.clone()),
        manual: false,
        reason: DndReason::Schedule,
    }));
    assert!(matches!(
        controller.dnd_effective(),
        DndEffective::Unconfirmed {
            last_confirmed: Some(_)
        }
    ));

    // Disabling keeps the chosen weekdays and times and can be saved again
    // after the expected revision was refreshed by the first save.
    controller.dnd_set_enabled(false);
    controller.save_dnd(SaveScope::LoginOnly);
    assert_eq!(controller.preferences.revision(SaveScope::LoginOnly), 3);
    let disabled = controller.saved_dnd_plan(SaveScope::LoginOnly).unwrap();
    assert!(!disabled.enabled);
    assert_eq!(disabled.start_weekdays, vec![5]);
    assert_eq!(disabled.start_minute, 1320);
    assert_eq!(disabled.end_minute, 420);

    controller.dnd_set_enabled(true);
    controller.dnd_set_weekday(5, false);
    controller.save_dnd(SaveScope::LoginOnly);
    assert_eq!(controller.preferences.revision(SaveScope::LoginOnly), 3);
    assert!(matches!(
        controller.row("dnd.save.login").status,
        RowStatus::Failed { ref code, .. } if code == "invalid_field"
    ));

    // Clearing the login plan writes an explicit null; it must not fall back
    // to the still-configured default plan.
    controller.clear_dnd(SaveScope::LoginOnly);
    assert_eq!(controller.preferences.revision(SaveScope::LoginOnly), 4);
    assert_eq!(controller.saved_dnd_plan(SaveScope::LoginOnly), None);
    assert_eq!(controller.preferences.effective_dnd_plan(), None);
    assert_eq!(
        controller.saved_dnd_plan(SaveScope::Default),
        Some(plan.clone())
    );
    assert_eq!(controller.preferences.effective(keys::DND_PLAN), None);
    assert_eq!(
        controller
            .preferences
            .get(SaveScope::LoginOnly, keys::DND_PLAN),
        Some(Json::Null)
    );
    assert!(matches!(
        &controller.row("dnd.clear.login").status,
        RowStatus::Saved { value } if value.contains("已清除计划")
    ));
    assert_eq!(
        other_login.preferences.effective_dnd_plan(),
        Some(plan.clone())
    );

    // Saving a new default leaves running logins on their snapshotted context
    // and only later logins inherit the new default.
    controller.dnd_set_enabled(true);
    for weekday in 1..=7u8 {
        controller.dnd_set_weekday(weekday, true);
    }
    controller.dnd_set_time("start", "22:00");
    controller.dnd_set_time("end", "07:00");
    controller.save_dnd(SaveScope::Default);
    let weekly = DndPlan::new(true, [1, 2, 3, 4, 5, 6, 7], 1320, 420).unwrap();
    assert_eq!(controller.preferences.revision(SaveScope::Default), 2);
    assert_eq!(
        controller.saved_dnd_plan(SaveScope::Default),
        Some(weekly.clone())
    );
    assert_eq!(controller.preferences.effective_dnd_plan(), None);
    assert_eq!(
        other_login.preferences.effective_dnd_plan(),
        Some(plan.clone())
    );
    let new_login_session = session_seeded_at_login(&default_store);
    let new_login = SettingsController::new(
        Box::new(FakeServices::new()),
        SettingsPreferences::new(Box::new(default_store), Box::new(new_login_session)),
        Box::new(FakeFormatter),
    );
    assert_eq!(new_login.preferences.effective_dnd_plan(), Some(weekly));

    // Stale expected revisions cannot overwrite a newer default.
    controller.dnd_set_enabled(false);
    controller.save_dnd_with_revision(SaveScope::Default, Some(1));
    assert_eq!(controller.preferences.revision(SaveScope::Default), 2);
    assert!(matches!(
        controller.row("dnd.save.default").status,
        RowStatus::Failed { ref code, .. } if code == "stale_revision"
    ));

    // Explicit null in the session store overrides an inherited default.
    let mut explicit_defaults = MemoryStore::new();
    explicit_defaults
        .set(keys::DND_PLAN, Some(plan.to_json()), 0)
        .unwrap();
    let mut explicit_session = MemoryStore::new();
    explicit_session.set(keys::DND_PLAN, None, 0).unwrap();
    let explicit =
        SettingsPreferences::new(Box::new(explicit_defaults), Box::new(explicit_session));
    assert_eq!(explicit.effective_dnd_plan(), None);
    assert_eq!(
        explicit.get(SaveScope::Default, keys::DND_PLAN),
        Some(plan.to_json())
    );
    assert_eq!(parse_minutes("22:00"), Some(1320));
    assert_eq!(parse_minutes("24:00"), None);
    assert_eq!(format_minutes(420), "07:00");
}

#[test]
fn dnd_login_readout_distinguishes_unconfirmed_from_explicit_null() {
    let plan = DndPlan::new(true, [5], 1320, 420).unwrap();
    let mut defaults = SharedStore::new();
    defaults
        .set(keys::DND_PLAN, Some(plan.to_json()), 0)
        .unwrap();

    // Without a formal Session client the login-only readout is unconfirmed,
    // never the explicit null (no plan) value.
    let mut unavailable = SettingsController::new(
        Box::new(FakeServices::new()),
        SettingsPreferences::without_session(
            Box::new(defaults.clone()),
            "缺少 Session 登录有效上下文接口",
        ),
        Box::new(FakeFormatter),
    );
    unavailable.open_page(PageId::NotificationsPrivacy);
    let view = unavailable.render_current();
    let login = field_model(&view, "dnd.saved.login")
        .value
        .clone()
        .expect("login readout");
    assert!(login.contains("未确认"), "unexpected readout: {login}");
    assert!(!login.contains("无计划"), "unexpected readout: {login}");
    assert!(
        field_model(&view, "dnd.saved.default")
            .value
            .as_deref()
            .is_some_and(|value| value.contains("已启用")),
        "default readout must keep the saved plan"
    );

    // A Session snapshot that explicitly cleared the plan shows the null plan.
    let mut cleared_session = SharedStore::new();
    cleared_session.set(keys::DND_PLAN, None, 0).unwrap();
    let mut cleared = SettingsController::new(
        Box::new(FakeServices::new()),
        SettingsPreferences::new(Box::new(defaults.clone()), Box::new(cleared_session)),
        Box::new(FakeFormatter),
    );
    cleared.open_page(PageId::NotificationsPrivacy);
    let view = cleared.render_current();
    assert_eq!(
        field_model(&view, "dnd.saved.login").value.as_deref(),
        Some("无计划（null）")
    );

    // A Session snapshot with an explicit plan renders that plan.
    let mut planned_session = SharedStore::new();
    planned_session
        .set(keys::DND_PLAN, Some(plan.to_json()), 0)
        .unwrap();
    let mut planned = SettingsController::new(
        Box::new(FakeServices::new()),
        SettingsPreferences::new(Box::new(defaults), Box::new(planned_session)),
        Box::new(FakeFormatter),
    );
    planned.open_page(PageId::NotificationsPrivacy);
    let view = planned.render_current();
    assert!(field_model(&view, "dnd.saved.login")
        .value
        .as_deref()
        .is_some_and(|value| value.contains("已启用") && value.contains("周五")));
}

#[test]
fn display_trial_window_restore_and_validation() {
    let outputs = make_outputs();
    let candidate = candidate_above();
    let logical = candidate.validate(&outputs).unwrap();
    assert_eq!(logical.len(), 2);
    let snapshot = candidate.presentation(&outputs, 10).unwrap();
    assert_eq!(snapshot.placements.len(), 2);
    assert_eq!(
        snapshot
            .placements
            .iter()
            .find(|placement| placement.output_id == "HDMI-A-1")
            .unwrap()
            .y,
        -1440
    );

    let unapproved = vec![DisplayOutput {
        approved: false,
        ..outputs[0].clone()
    }];
    let mut trial = DisplayTrial::new();
    assert_eq!(
        trial.preview(candidate.clone(), &unapproved),
        Err(TrialError::InvalidLayout(LayoutError::UnapprovedOutput(
            "DP-1".into()
        )))
    );

    let overlapping = LayoutCandidate::for_outputs(
        &outputs,
        vec![
            OutputPlacement {
                output_id: "DP-1".into(),
                x: 0,
                y: 0,
                rotation: 0,
                scale: "1".into(),
                refresh_hz: 60,
                primary: true,
            },
            OutputPlacement {
                output_id: "HDMI-A-1".into(),
                x: 100,
                y: 100,
                rotation: 0,
                scale: "1".into(),
                refresh_hz: 60,
                primary: false,
            },
        ],
    );
    assert!(matches!(
        overlapping.validate(&outputs),
        Err(LayoutError::Overlap { .. })
    ));

    let fractional = LayoutCandidate::for_outputs(
        &outputs,
        vec![
            OutputPlacement {
                output_id: "DP-1".into(),
                x: 0,
                y: 0,
                rotation: 0,
                scale: "1.25".into(),
                refresh_hz: 120,
                primary: true,
            },
            OutputPlacement {
                output_id: "HDMI-A-1".into(),
                x: 1536,
                y: 0,
                rotation: 0,
                scale: "2".into(),
                refresh_hz: 60,
                primary: false,
            },
        ],
    );
    let fractional_logical = fractional.validate(&outputs).unwrap();
    assert_eq!(fractional_logical[0].width, 1536);
    let no_fractional = LayoutCandidate::for_outputs(
        &outputs[1..],
        vec![OutputPlacement {
            output_id: "HDMI-A-1".into(),
            x: 0,
            y: 0,
            rotation: 0,
            scale: "1.25".into(),
            refresh_hz: 60,
            primary: true,
        }],
    );
    assert_eq!(
        no_fractional.validate(&outputs[1..]),
        Err(LayoutError::FractionalScaleUnsupported {
            output: "HDMI-A-1".into(),
            scale: "1.25".into()
        })
    );

    trial.preview(candidate.clone(), &outputs).unwrap();
    assert!(matches!(trial.phase(), TrialPhase::Preview { .. }));
    let baseline = baseline();
    let deadline = trial
        .begin_trial(baseline.clone(), 1000, RescuePath::independent())
        .unwrap();
    assert_eq!(deadline, 1000 + TRIAL_WINDOW_MS);
    assert!(!trial.tick(1000 + TRIAL_WINDOW_MS - 1));
    assert!(trial.tick(1000 + TRIAL_WINDOW_MS));
    assert!(matches!(
        trial.phase(),
        TrialPhase::Restoring {
            reason: RestoreReason::Timeout,
            ..
        }
    ));
    trial.acknowledge_restore(PresentationSnapshot {
        observed_at_ms: 900,
        placements: baseline.clone(),
    });
    assert!(matches!(trial.phase(), TrialPhase::RestoreUnproven { .. }));

    let mut trial = DisplayTrial::new();
    trial.preview(candidate.clone(), &outputs).unwrap();
    trial
        .begin_trial(baseline.clone(), 1000, RescuePath::independent())
        .unwrap();
    assert_eq!(trial.keep(1000 + TRIAL_WINDOW_MS), Err(TrialError::Expired));
    assert!(matches!(trial.phase(), TrialPhase::Restoring { .. }));

    let mut trial = DisplayTrial::new();
    trial.preview(candidate.clone(), &outputs).unwrap();
    trial
        .begin_trial(baseline.clone(), 1000, RescuePath::independent())
        .unwrap();
    trial.close_window(2000);
    assert!(matches!(
        trial.phase(),
        TrialPhase::Restoring {
            reason: RestoreReason::Closed,
            ..
        }
    ));
    trial.acknowledge_restore(PresentationSnapshot {
        observed_at_ms: 2500,
        placements: baseline.clone(),
    });
    assert!(matches!(trial.phase(), TrialPhase::Restored { .. }));

    let mut trial = DisplayTrial::new();
    trial.preview(candidate.clone(), &outputs).unwrap();
    trial
        .begin_trial(baseline.clone(), 1000, RescuePath::independent())
        .unwrap();
    assert!(trial.on_output_lost("HDMI-A-1", 1500));
    assert!(matches!(
        trial.phase(),
        TrialPhase::Restoring {
            reason: RestoreReason::DeviceChanged,
            ..
        }
    ));
    trial.report_restore_missing("后端无呈现回读");
    assert!(matches!(trial.phase(), TrialPhase::RestoreUnproven { .. }));

    let mut trial = DisplayTrial::new();
    trial.preview(candidate, &outputs).unwrap();
    trial
        .begin_trial(baseline.clone(), 1000, RescuePath::independent())
        .unwrap();
    assert_eq!(trial.keep(2000), Ok(()));
    assert!(!trial.confirm_kept(PresentationSnapshot {
        observed_at_ms: 2500,
        placements: vec![],
    }));
    let kept = candidate_above().presentation(&outputs, 3000).unwrap();
    assert!(trial.confirm_kept(PresentationSnapshot {
        observed_at_ms: 3000,
        placements: kept.placements,
    }));
}

#[test]
fn audio_grouping_capability_and_partial_results() {
    let resources = vec![
        resource(
            "s1",
            "node",
            "login",
            json!({
                "is_stream": true,
                "direction": "output",
                "volume_percent": 80,
                "mute": false,
                "write_capable": true,
                "owner_pid": 101,
                "owner_application": "Player"
            }),
            &[],
        ),
        resource(
            "s2",
            "node",
            "login",
            json!({
                "is_stream": true,
                "direction": "output",
                "volume_percent": 60,
                "mute": true,
                "write_capable": true,
                "owner_pid": 101,
                "owner_application": "Player"
            }),
            &[],
        ),
        resource(
            "s3",
            "node",
            "login",
            json!({
                "is_stream": true,
                "direction": "output",
                "volume_percent": 70,
                "mute": false,
                "write_capable": true,
                "owner_pid": 102,
                "owner_application": "Player"
            }),
            &[],
        ),
        resource(
            "u1",
            "node",
            "login",
            json!({
                "is_stream": true,
                "direction": "output",
                "volume_percent": 50,
                "mute": false,
                "write_capable": true,
                "owner_pid": 103
            }),
            &[],
        ),
        resource(
            "s4",
            "node",
            "system",
            json!({
                "is_stream": true,
                "direction": "output",
                "volume_percent": 30,
                "mute": false,
                "write_capable": true,
                "owner_pid": 101,
                "owner_application": "Player"
            }),
            &[],
        ),
        resource(
            "out1",
            "node",
            "seat",
            json!({
                "is_stream": false,
                "direction": "output",
                "volume_percent": 70,
                "mute": false,
                "write_capable": false,
                "is_default": true
            }),
            &[],
        ),
        resource(
            "out2",
            "node",
            "seat",
            json!({
                "is_stream": false,
                "direction": "output",
                "volume_percent": 60,
                "mute": false,
                "write_capable": false,
                "is_default": false
            }),
            &[],
        ),
    ];
    let capabilities = |writable: bool| {
        json!({
            "read": true,
            "set_stream_volume": writable,
            "set_stream_mute": writable,
            "set_device_volume": writable,
            "set_route": writable
        })
    };
    let fake = FakeServices::new().with_state(online_domain(
        "audio",
        1,
        capabilities(true),
        resources.clone(),
    ));
    let (mut controller, shared) = controller_pair(fake);
    let state = controller.domain("audio").unwrap();
    let facts = AudioFacts::from_domain(&state);
    assert!(facts.can_read);
    assert_eq!(facts.streams().count(), 4);
    assert!(facts.nodes.iter().all(|node| node.id != "s4"));
    let groups = facts.app_groups();
    assert_eq!(groups.len(), 2);
    assert_eq!(groups[0].key, "101:Player");
    assert_eq!(groups[0].application, "Player");
    assert_eq!(groups[0].owner_pid, 101);
    assert_eq!(groups[0].streams.len(), 2);
    assert_eq!(groups[1].key, "102:Player");
    assert_eq!(groups[1].streams.len(), 1);
    assert_eq!(facts.unattributed_streams().len(), 1);
    assert_eq!(
        facts.current_route("output").map(|node| node.id.as_str()),
        Some("out1")
    );
    let out = facts.nodes.iter().find(|node| node.id == "out1").unwrap();
    assert!(facts.device_volume_writable(out));
    assert!(facts.can_set_route);

    controller.open_page(PageId::Sound);
    let before = controller.render_current();
    let group_before = field_model(&before, "sound.app.volume.101:Player");
    let helper = group_before.helper_text.as_deref().unwrap();
    assert!(helper.contains("2 条流（可写 2）"));
    assert!(helper.contains("s1: 80%"));
    assert!(helper.contains("s2: 60%"));
    assert!(!helper.contains("s3:"));
    // Page bindings are driven by the rendered model's action ids, which must
    // match what the controller dispatches.
    let group_action = group_before.action_id.as_str().to_string();
    assert_eq!(group_action, "sound.app.volume:101:Player");
    let stream_action = field_model(&before, "sound.stream.volume.s1")
        .action_id
        .as_str()
        .to_string();
    assert_eq!(stream_action, "sound.stream.volume:s1");
    let device_action = field_model(&before, "sound.device.volume.out1")
        .action_id
        .as_str()
        .to_string();
    assert_eq!(device_action, "sound.device.volume:out1");
    let mute_action = match control(&before, "sound.stream.mute.s1") {
        ControlModel::Switch(switch) => switch.action_id.as_str().to_string(),
        other => panic!("mute control is not a switch: {other:?}"),
    };
    assert_eq!(mute_action, "sound.stream.mute:s1");
    controller.handle_event(event(
        &group_action,
        UserEventKind::FieldEditRequested { value: "40".into() },
    ));
    let submissions = shared.submissions();
    assert_eq!(submissions.len(), 2);
    let mut targets: Vec<String> = submissions
        .iter()
        .map(|submission| submission.targets[0].id.clone())
        .collect();
    targets.sort();
    assert_eq!(targets, vec!["s1", "s2"]);
    for submission in &submissions {
        assert_eq!(submission.scope, "login");
        assert_eq!(submission.action, "audio.set_stream_volume");
        assert_eq!(submission.expected_revision, 1);
        assert_eq!(submission.values.get("volume"), Some(&json!(40)));
    }
    let s2_row = controller.row("audio.stream.volume:s2");
    assert_eq!(s2_row.last_confirmed.as_deref(), Some("60%"));
    let feedback = s2_row
        .status
        .feedback_text(s2_row.last_confirmed.as_deref())
        .unwrap();
    assert!(feedback.contains("本次申请 40%"));
    assert!(feedback.contains("上次确认 60%"));

    let mut updated = resources.clone();
    updated[0]["fields"]["volume_percent"] = json!(40);
    updated.push(resource(
        "s5",
        "node",
        "login",
        json!({
            "is_stream": true,
            "direction": "output",
            "volume_percent": 80,
            "mute": false,
            "write_capable": true,
            "owner_pid": 101,
            "owner_application": "Player"
        }),
        &[],
    ));
    shared.set_domain(online_domain(
        "audio",
        2,
        capabilities(true),
        updated.clone(),
    ));
    assert!(controller.pump());
    assert!(matches!(
        controller.row("audio.stream.volume:s1").status,
        RowStatus::Confirmed { ref value } if value == "40%"
    ));
    assert!(matches!(
        controller.row("audio.stream.volume:s2").status,
        RowStatus::Submitting { ref requested } if requested == "40%"
    ));
    let s2_submission = submissions
        .iter()
        .find(|submission| submission.targets[0].id == "s2")
        .unwrap()
        .clone();
    shared.push_action(result_for(
        &s2_submission,
        "rejected",
        None,
        Some("not_authorized"),
        Some("backend refused"),
    ));
    assert!(controller.pump());
    assert!(matches!(
        controller.row("audio.stream.volume:s2").status,
        RowStatus::Rejected { ref code, .. } if code == "not_authorized"
    ));
    assert_eq!(shared.submissions().len(), 2);
    let after = controller.render_current();
    let group_after = field_model(&after, "sound.app.volume.101:Player");
    assert_eq!(group_after.value, None);
    let helper = group_after.helper_text.as_deref().unwrap();
    assert!(helper.contains("3 条流（可写 3）"));
    assert!(helper.contains("s1: 40%"));
    assert!(helper.contains("s2: 60%"));
    assert!(helper.contains("s5: 80%"));
    assert!(helper.contains("已拒绝（本次申请 40%；上次确认 60%）：not_authorized/backend refused"));
    assert_eq!(
        field_model(&after, "sound.stream.volume.s1")
            .value
            .as_deref(),
        Some("40")
    );
    assert_eq!(
        field_model(&after, "sound.stream.volume.s2")
            .value
            .as_deref(),
        Some("60")
    );

    controller.handle_event(event(
        crate::model::action_id("sound.stream.volume", "u1").as_str(),
        UserEventKind::FieldEditRequested { value: "20".into() },
    ));
    assert_eq!(shared.submissions().len(), 2);
    assert!(matches!(
        controller.row("audio.stream.volume:u1").status,
        RowStatus::Failed { ref code, .. } if code == "not_authorized"
    ));

    controller.handle_event(event(
        &device_action,
        UserEventKind::FieldEditRequested { value: "55".into() },
    ));
    assert_eq!(shared.submissions().len(), 2);
    let token = pending_token(&controller);
    assert!(controller.render_current().controls.iter().any(|control| {
        matches!(
            control,
            ControlModel::ConfirmationDialog(dialog)
                if dialog.confirm_action.id.as_str() == format!("confirm:{token}")
        )
    }));
    cancel(&mut controller, &token);
    assert_eq!(shared.submissions().len(), 2);
    assert!(controller.pending_confirmation.is_none());
    controller.handle_event(event(
        &device_action,
        UserEventKind::FieldEditRequested { value: "55".into() },
    ));
    let token = pending_token(&controller);
    confirm(&mut controller, &token);
    let submissions = shared.submissions();
    assert_eq!(submissions.len(), 3);
    assert_eq!(submissions[2].scope, "system");
    assert_eq!(submissions[2].action, "audio.set_device_volume");
    assert_eq!(submissions[2].targets.len(), 1);
    assert_eq!(submissions[2].targets[0].id, "out1");
    assert_eq!(submissions[2].targets[0].kind, "node");
    assert_eq!(submissions[2].values.get("volume"), Some(&json!(55)));

    let mut device_updated = updated.clone();
    let out1_index = device_updated
        .iter()
        .position(|resource| resource["id"] == json!("out1"))
        .expect("out1 resource");
    device_updated[out1_index]["fields"]["volume_percent"] = json!(55);
    shared.set_domain(online_domain(
        "audio",
        3,
        capabilities(true),
        device_updated.clone(),
    ));
    assert!(controller.pump());
    assert!(matches!(
        controller.row("audio.device.volume:out1").status,
        RowStatus::Confirmed { ref value } if value == "55%"
    ));
    let out2 = controller
        .domain("audio")
        .unwrap()
        .resource("node", "out2")
        .and_then(|resource| crate::services::wire::field_i64(resource, "volume_percent"));
    assert_eq!(out2, Some(60));

    // The mute control binds to the same dispatched sound.* id; a toggle is a
    // login-scoped submission confirmed from the stream's mute readback.
    controller.handle_event(event(
        &mute_action,
        UserEventKind::SwitchRequested { desired: true },
    ));
    let mut mute_updated = device_updated.clone();
    let s1_index = mute_updated
        .iter()
        .position(|resource| resource["id"] == json!("s1"))
        .expect("s1 resource");
    mute_updated[s1_index]["fields"]["mute"] = json!(true);
    shared.set_domain(online_domain("audio", 4, capabilities(true), mute_updated));
    assert!(controller.pump());
    let submissions = shared.submissions();
    assert_eq!(submissions.len(), 4);
    assert_eq!(submissions[3].scope, "login");
    assert_eq!(submissions[3].action, "audio.set_stream_mute");
    assert_eq!(submissions[3].values.get("mute"), Some(&json!(true)));
    assert!(matches!(
        controller.row("audio.stream.mute:s1").status,
        RowStatus::Confirmed { ref value } if value == "已静音"
    ));

    let closed = FakeServices::new().with_state(online_domain(
        "audio",
        1,
        capabilities(false),
        vec![resource(
            "s1",
            "node",
            "login",
            json!({
                "is_stream": true,
                "direction": "output",
                "volume_percent": 80,
                "write_capable": true,
                "owner_pid": 101,
                "owner_application": "Player"
            }),
            &[],
        )],
    ));
    let (mut closed_controller, closed_fake) = controller_pair(closed);
    closed_controller.open_page(PageId::Sound);
    let closed_view = closed_controller.render_current();
    let closed_group_action = field_model(&closed_view, "sound.app.volume.101:Player")
        .action_id
        .as_str()
        .to_string();
    assert_eq!(closed_group_action, "sound.app.volume:101:Player");
    closed_controller.handle_event(event(
        &closed_group_action,
        UserEventKind::FieldEditRequested { value: "10".into() },
    ));
    assert!(closed_fake.submissions().is_empty());
    assert!(matches!(
        closed_controller.row("audio.app.volume:101:Player").status,
        RowStatus::Failed { ref code, .. } if code == "not_authorized"
    ));
}

#[test]
fn network_activation_confirmation_and_strict_readback() {
    let fake = FakeServices::new().with_state(network_domain_with(
        1,
        "device-1-1",
        &[("conn-existing", "device-1")],
    ));
    let (mut controller, shared) = controller_pair(fake);

    // Clicking a profile stages a confirmation; cancel submits nothing.
    controller.handle_event(event(
        "network.activate:profile-1",
        UserEventKind::Activated,
    ));
    assert!(shared.submissions().is_empty());
    let token = pending_token(&controller);
    let dialog = controller.render_current();
    assert!(dialog.controls.iter().any(|candidate| {
        matches!(
            candidate,
            ControlModel::ConfirmationDialog(dialog)
                if dialog.body.contains("device:device-1")
                    && dialog.body.contains("profile:profile-1")
                    && dialog.body.contains("共享网络接口")
                    && dialog.body.contains("整机")
        )
    }));
    cancel(&mut controller, &token);
    assert!(shared.submissions().is_empty());
    assert!(controller.pending_confirmation.is_none());

    controller.handle_event(event(
        "network.activate:profile-1",
        UserEventKind::Activated,
    ));
    let token = pending_token(&controller);
    confirm(&mut controller, &token);
    let submissions = shared.submissions();
    assert_eq!(submissions.len(), 1);
    let submission = submissions[0].clone();
    assert_eq!(submission.scope, "system");
    assert_eq!(submission.action, "network.activate_saved");
    assert_eq!(submission.expected_revision, 1);
    assert_eq!(
        submission
            .targets
            .iter()
            .map(|target| {
                (
                    target.kind.as_str(),
                    target.id.as_str(),
                    target.generation.as_str(),
                )
            })
            .collect::<Vec<_>>(),
        vec![
            ("device", "device-1", "device-1-1"),
            ("profile", "profile-1", "profile-1-1"),
        ]
    );

    shared.push_action(result_for(&submission, "accepted", Some(1), None, None));
    assert!(controller.pump());
    assert!(matches!(
        controller.row("network.activate:profile-1").status,
        RowStatus::AwaitingReadback { .. }
    ));
    // A pending row refuses a second request until the first resolves.
    controller.handle_event(event(
        "network.activate:profile-1",
        UserEventKind::Activated,
    ));
    assert!(controller.pending_confirmation.is_none());
    assert_eq!(shared.submissions().len(), 1);

    // A snapshot at the same revision cannot confirm even with the new connection.
    shared.set_domain(network_domain_with(
        1,
        "device-1-1",
        &[("conn-1", "device-1")],
    ));
    assert!(controller.pump());
    assert!(matches!(
        controller.row("network.activate:profile-1").status,
        RowStatus::AwaitingReadback { .. }
    ));

    // A newer revision with an unrelated connection cannot confirm.
    shared.set_domain(network_domain_with(
        2,
        "device-1-1",
        &[("conn-1", "device-2")],
    ));
    assert!(controller.pump());
    assert!(matches!(
        controller.row("network.activate:profile-1").status,
        RowStatus::AwaitingReadback { .. }
    ));

    // Reusing the device id with a new generation must not confirm the old request.
    shared.set_domain(network_domain_with(
        3,
        "device-1-2",
        &[("conn-1", "device-1")],
    ));
    assert!(controller.pump());
    assert!(matches!(
        controller.row("network.activate:profile-1").status,
        RowStatus::Failed { ref code, .. } if code == "target_gone"
    ));
    assert_eq!(shared.submissions().len(), 1);

    // A new request on the changed target confirms only with a new connection
    // that was not present when the request was made.
    controller.handle_event(event(
        "network.activate:profile-1",
        UserEventKind::Activated,
    ));
    let token = pending_token(&controller);
    confirm(&mut controller, &token);
    let submissions = shared.submissions();
    assert_eq!(submissions.len(), 2);
    let submission = submissions[1].clone();
    assert_eq!(submission.expected_revision, 3);
    shared.push_action(result_for(&submission, "accepted", Some(3), None, None));
    assert!(controller.pump());

    // The same device still activating is not a final state.
    shared.set_domain(network_domain_with_connections(
        4,
        "device-1-2",
        &[
            ("conn-1", "device-1", json!(2), Some("profile-1")),
            ("conn-new", "device-1", json!(1), Some("profile-1")),
        ],
    ));
    assert!(controller.pump());
    assert!(matches!(
        controller.row("network.activate:profile-1").status,
        RowStatus::AwaitingReadback { .. }
    ));

    // An activated connection on the same device for another profile cannot
    // confirm the selected profile.
    shared.set_domain(network_domain_with_connections(
        5,
        "device-1-2",
        &[
            ("conn-1", "device-1", json!(2), Some("profile-1")),
            ("conn-new", "device-1", json!(2), Some("profile-2")),
        ],
    ));
    assert!(controller.pump());
    assert!(matches!(
        controller.row("network.activate:profile-1").status,
        RowStatus::AwaitingReadback { .. }
    ));

    // An activated connection without profile association is insufficient
    // evidence and stays unconfirmed.
    shared.set_domain(network_domain_with_connections(
        6,
        "device-1-2",
        &[
            ("conn-1", "device-1", json!(2), Some("profile-1")),
            ("conn-new", "device-1", json!(2), None),
        ],
    ));
    assert!(controller.pump());
    assert!(matches!(
        controller.row("network.activate:profile-1").status,
        RowStatus::AwaitingReadback { .. }
    ));

    // Only an activated connection for the requested profile on this device
    // confirms the activation.
    shared.set_domain(network_domain_with_connections(
        7,
        "device-1-2",
        &[
            ("conn-1", "device-1", json!(2), Some("profile-1")),
            ("conn-new", "device-1", json!(2), Some("profile-1")),
        ],
    ));
    assert!(controller.pump());
    let status = controller.row("network.activate:profile-1").status;
    assert!(
        matches!(&status, RowStatus::Confirmed { value } if value == "连接 conn-new"),
        "unexpected status: {status:?}"
    );
    assert_eq!(shared.submissions().len(), 2);
}

#[test]
fn network_activation_closes_write_path_without_profile_evidence() {
    let mut without_profile = resource(
        "device-1",
        "device",
        "system",
        json!({"name": "eth0", "device_type": "ethernet", "state": "connected", "managed": true}),
        &[],
    );
    without_profile["generation"] = json!("device-1-1");
    let profile = resource(
        "profile-1",
        "profile",
        "system",
        json!({"name": "Home", "type": "802-11-wireless"}),
        &[],
    );
    let empty_state = online_domain(
        "network",
        1,
        json!({"activate": true, "disconnect": false}),
        vec![without_profile.clone(), profile.clone()],
    );
    let no_profile_state = online_domain(
        "network",
        2,
        json!({"activate": true, "disconnect": false}),
        vec![
            without_profile.clone(),
            profile.clone(),
            resource(
                "conn-1",
                "active_connection",
                "system",
                json!({"state": 2, "device": "device-1"}),
                &[],
            ),
        ],
    );
    let (mut controller, shared) = controller_pair(FakeServices::new().with_state(empty_state));
    controller.open_page(PageId::Network);

    // Empty active connections do not prove profile attribution; the fixed
    // Services contract does not provide it, so entry stays closed.
    let view = controller.render_current();
    assert!(matches!(
        control_availability(control(&view, "network.activate.button.profile-1")),
        Some(Availability::Disabled { reason }) if reason.contains("profile")
    ));
    controller.handle_event(event(
        "network.activate:profile-1",
        UserEventKind::Activated,
    ));
    assert!(controller.pending_confirmation.is_none());
    assert!(shared.submissions().is_empty());
    assert!(matches!(
        controller.row("network.activate:profile-1").status,
        RowStatus::Failed { ref code, .. } if code == "readback_unavailable"
    ));

    // Existing connections without profile attribution keep the path closed.
    shared.set_domain(no_profile_state);
    assert!(controller.pump());
    let view = controller.render_current();
    assert!(matches!(
        control_availability(control(&view, "network.activate.button.profile-1")),
        Some(Availability::Disabled { reason }) if reason.contains("profile")
    ));
    controller.handle_event(event(
        "network.activate:profile-1",
        UserEventKind::Activated,
    ));
    assert!(controller.pending_confirmation.is_none());
    assert!(shared.submissions().is_empty());

    // Once the projection publishes profile association, the write path opens.
    shared.set_domain(network_domain_with(
        3,
        "device-1-1",
        &[("conn-1", "device-1")],
    ));
    assert!(controller.pump());
    let view = controller.render_current();
    assert!(matches!(
        control_availability(control(&view, "network.activate.button.profile-1")),
        Some(Availability::Enabled)
    ));
    controller.handle_event(event(
        "network.activate:profile-1",
        UserEventKind::Activated,
    ));
    assert!(controller.pending_confirmation.is_some());
    let token = pending_token(&controller);

    // Losing profile attribution before confirmation must also reject the
    // submission instead of sending an unconfirmable write.
    shared.set_domain(online_domain(
        "network",
        4,
        json!({"activate": true, "disconnect": false}),
        vec![without_profile, profile],
    ));
    assert!(controller.pump());
    confirm(&mut controller, &token);
    assert!(shared.submissions().is_empty());
    assert!(controller.pending_confirmation.is_none());
    assert!(matches!(
        controller.row("network.activate:profile-1").status,
        RowStatus::Failed { ref code, .. } if code == "readback_unavailable"
    ));

    // Restoring profile attribution allows a fresh confirmation to submit.
    shared.set_domain(network_domain_with(
        5,
        "device-1-1",
        &[("conn-existing", "device-1")],
    ));
    assert!(controller.pump());
    controller.handle_event(event(
        "network.activate:profile-1",
        UserEventKind::Activated,
    ));
    let token = pending_token(&controller);
    confirm(&mut controller, &token);
    assert_eq!(shared.submissions().len(), 1);
    assert_eq!(shared.submissions()[0].action, "network.activate_saved");
}

#[test]
fn applied_field_write_without_matching_projection_expires_unknown() {
    let audio_resources = vec![
        resource(
            "s1",
            "node",
            "login",
            json!({
                "is_stream": true,
                "direction": "output",
                "volume_percent": 40,
                "mute": false,
                "write_capable": true,
                "owner_pid": 101,
                "owner_application": "Player"
            }),
            &[],
        ),
        resource(
            "out1",
            "node",
            "seat",
            json!({
                "is_stream": false,
                "direction": "output",
                "volume_percent": 70,
                "mute": false,
                "write_capable": false,
                "is_default": true
            }),
            &[],
        ),
    ];
    let audio_state = |revision: u64, resource_list: Vec<Json>| {
        online_domain(
            "audio",
            revision,
            json!({
                "read": true,
                "set_stream_volume": true,
                "set_stream_mute": true,
                "set_route": true,
                "set_device_volume": true
            }),
            resource_list,
        )
    };
    let (mut controller, shared) =
        controller_pair(FakeServices::new().with_state(audio_state(1, audio_resources.clone())));
    controller.open_page(PageId::Sound);
    let view = controller.render_current();
    let action = field_model(&view, "sound.stream.volume.s1")
        .action_id
        .as_str()
        .to_string();

    // Resubmitting the current 40% keeps the projection revision unchanged, so
    // the applied result cannot match a strictly newer readback.
    controller.handle_event(event(
        &action,
        UserEventKind::FieldEditRequested { value: "40".into() },
    ));
    let submission = shared.submissions()[0].clone();
    shared.push_action(result_for(&submission, "applied", Some(1), None, None));
    assert!(controller.pump());
    assert!(matches!(
        controller.row("audio.stream.volume:s1").status,
        RowStatus::AwaitingReadback { .. }
    ));

    // The wait is bounded: the first tick starts the deadline and the row
    // stays pending until it expires.
    assert!(!controller.tick_readback(1_000));
    assert!(!controller.tick_readback(1_000 + READBACK_TIMEOUT_MS - 1));
    assert!(matches!(
        controller.row("audio.stream.volume:s1").status,
        RowStatus::AwaitingReadback { .. }
    ));
    assert!(controller.tick_readback(1_000 + READBACK_TIMEOUT_MS));
    let row = controller.row("audio.stream.volume:s1");
    assert_eq!(row.last_confirmed.as_deref(), Some("40%"));
    assert!(row.pending.is_none());
    assert!(matches!(
        &row.status,
        RowStatus::Unknown {
            requested: Some(requested),
            reason,
        } if requested == "40%" && reason.contains("readback_timeout")
    ));
    assert!(!controller.tick_readback(1_000 + READBACK_TIMEOUT_MS * 10));

    // A write whose new revision matches before the deadline confirms and
    // clears the wait instead of expiring.
    controller.handle_event(event(
        &action,
        UserEventKind::FieldEditRequested { value: "30".into() },
    ));
    let submission = shared.submissions()[1].clone();
    shared.push_action(result_for(&submission, "applied", Some(2), None, None));
    assert!(controller.pump());
    assert!(!controller.tick_readback(10_000));
    let mut changed = audio_resources.clone();
    changed[0]["fields"]["volume_percent"] = json!(30);
    shared.set_domain(audio_state(3, changed));
    assert!(controller.pump());
    assert!(matches!(
        controller.row("audio.stream.volume:s1").status,
        RowStatus::Confirmed { ref value } if value == "30%"
    ));
    assert!(!controller.tick_readback(10_000 + READBACK_TIMEOUT_MS * 2));
    assert!(matches!(
        controller.row("audio.stream.volume:s1").status,
        RowStatus::Confirmed { ref value } if value == "30%"
    ));
}

#[test]
fn readback_rejects_foreign_login_or_source_generation() {
    for (login_generation, source_generation, expected_reason) in [
        ("login-gen-2", "source-gen-1", "login_generation_changed"),
        ("login-gen-1", "source-gen-2", "source_generation_changed"),
    ] {
        let fake = FakeServices::new().with_state(network_domain_with(
            1,
            "device-1-1",
            &[("conn-existing", "device-1")],
        ));
        let (mut controller, shared) = controller_pair(fake);
        controller.handle_event(event(
            "network.activate:profile-1",
            UserEventKind::Activated,
        ));
        let token = pending_token(&controller);
        confirm(&mut controller, &token);
        let submission = shared.submissions()[0].clone();
        shared.push_action(result_for(&submission, "accepted", Some(1), None, None));
        assert!(controller.pump());

        let mut device = resource(
            "device-1",
            "device",
            "system",
            json!({"name": "eth0", "device_type": "ethernet", "state": "connected", "managed": true}),
            &[],
        );
        device["generation"] = json!("device-1-1");
        let map = snapshot_map(
            "network",
            "online",
            2,
            json!({"activate": true, "disconnect": false}),
            vec![
                device,
                resource(
                    "profile-1",
                    "profile",
                    "system",
                    json!({"name": "Home", "type": "802-11-wireless"}),
                    &[],
                ),
                resource(
                    "conn-new",
                    "active_connection",
                    "system",
                    json!({"state": 2, "device": "device-1", "profile": "profile-1"}),
                    &[],
                ),
            ],
            login_generation,
            source_generation,
        );
        shared.set_domain(domain_state(&map));
        assert!(controller.pump());
        let status = controller.row("network.activate:profile-1").status;
        assert!(
            matches!(&status, RowStatus::Unknown { reason, .. } if reason.contains(expected_reason)),
            "unexpected status: {status:?}"
        );
        assert_eq!(shared.submissions().len(), 1);
    }
}

#[test]
fn readback_revocation_marks_pending_unknown() {
    let (mut controller, shared) = controller_pair(FakeServices::new().with_state(
        network_domain_with(1, "device-1-1", &[("conn-existing", "device-1")]),
    ));
    controller.handle_event(event(
        "network.activate:profile-1",
        UserEventKind::Activated,
    ));
    let token = pending_token(&controller);
    confirm(&mut controller, &token);
    let submission = shared.submissions()[0].clone();
    shared.push_action(result_for(&submission, "accepted", Some(1), None, None));
    assert!(controller.pump());

    let mut revoked = network_domain_with(2, "device-1-1", &[("conn-new", "device-1")]);
    revoked
        .subscription
        .capabilities
        .insert("activate".into(), json!(false));
    shared.set_domain(revoked);
    assert!(controller.pump());
    let status = controller.row("network.activate:profile-1").status;
    assert!(
        matches!(&status, RowStatus::Unknown { reason, .. } if reason.contains("permission_revoked")),
        "unexpected status: {status:?}"
    );
    assert_eq!(shared.submissions().len(), 1);
}

#[test]
fn reconnect_marks_pending_unknown_without_replay() {
    let fake = FakeServices::new().with_state(network_domain_with(
        1,
        "device-1-1",
        &[("conn-existing", "device-1")],
    ));
    let (mut controller, shared) = controller_pair(fake);
    controller.handle_event(event(
        "network.activate:profile-1",
        UserEventKind::Activated,
    ));
    let token = pending_token(&controller);
    confirm(&mut controller, &token);
    let submission = shared.submissions()[0].clone();
    shared.push_action(result_for(&submission, "accepted", Some(1), None, None));
    assert!(controller.pump());
    assert!(matches!(
        controller.row("network.activate:profile-1").status,
        RowStatus::AwaitingReadback { .. }
    ));

    controller.reload_domain("network");
    assert_eq!(shared.reloads(), vec!["network"]);
    shared.set_domain(DomainState::unavailable("network", "network", "reconnect"));
    assert!(controller.pump());
    assert!(matches!(
        controller.row("network.activate:profile-1").status,
        RowStatus::Unknown { ref reason, .. } if reason == "unconfirmed_after_reconnect"
    ));

    // A fresh matching snapshot after reconnect neither replays nor confirms
    // the old request.
    shared.set_domain(network_domain_with(
        2,
        "device-1-1",
        &[("conn-new", "device-1")],
    ));
    assert!(controller.pump());
    assert!(matches!(
        controller.row("network.activate:profile-1").status,
        RowStatus::Unknown { ref reason, .. } if reason == "unconfirmed_after_reconnect"
    ));
    shared.push_action(result_for(&submission, "applied", Some(2), None, None));
    assert!(controller.pump());
    assert!(matches!(
        controller.row("network.activate:profile-1").status,
        RowStatus::Unknown { ref reason, .. } if reason == "unconfirmed_after_reconnect"
    ));
    assert_eq!(shared.submissions().len(), 1);

    // A reload returning an online projection that does not match the pending
    // request also leaves it unconfirmed instead of waiting forever.
    controller.handle_event(event(
        "network.activate:profile-1",
        UserEventKind::Activated,
    ));
    let token = pending_token(&controller);
    confirm(&mut controller, &token);
    let submission = shared.submissions()[1].clone();
    shared.push_action(result_for(&submission, "accepted", Some(2), None, None));
    assert!(controller.pump());
    controller.reload_domain("network");
    shared.set_domain(network_domain_with(
        2,
        "device-1-1",
        &[("conn-new", "device-1")],
    ));
    assert!(controller.pump());
    assert!(matches!(
        controller.row("network.activate:profile-1").status,
        RowStatus::Unknown { ref reason, .. }
            if reason.contains("恢复后回读与申请不一致")
    ));
    assert_eq!(shared.submissions().len(), 2);
}

#[test]
fn system_timezone_and_layout_require_confirmation_and_fresh_readback() {
    let (mut offline, offline_fake) = controller_pair(FakeServices::new());
    offline.handle_event(event(
        "system.timezone",
        UserEventKind::FieldEditRequested {
            value: "UTC".into(),
        },
    ));
    assert!(offline_fake.submissions().is_empty());
    assert!(matches!(
        offline.row("system.timezone").status,
        RowStatus::Failed { ref code, .. } if code == "backend_unavailable"
    ));

    let closed = FakeServices::new().with_state(online_domain(
        "time_zone",
        1,
        json!({"set_timezone": false}),
        vec![resource(
            "time_zone",
            "system_timezone",
            "system",
            json!({"timezone": "Asia/Shanghai", "ntp": true}),
            &[],
        )],
    ));
    let (mut closed_controller, closed_fake) = controller_pair(closed);
    closed_controller.handle_event(event(
        "system.timezone",
        UserEventKind::FieldEditRequested {
            value: "UTC".into(),
        },
    ));
    assert!(closed_fake.submissions().is_empty());
    assert!(matches!(
        closed_controller.row("system.timezone").status,
        RowStatus::Failed { ref code, .. } if code == "not_authorized"
    ));
    let facts = SystemTimezoneFacts::from_domain(&closed_controller.domain("time_zone").unwrap());
    assert_eq!(facts.timezone.as_deref(), Some("Asia/Shanghai"));
    assert!(!facts.can_set);

    let open = FakeServices::new().with_state(online_domain(
        "time_zone",
        1,
        json!({"set_timezone": true}),
        vec![resource(
            "time_zone",
            "system_timezone",
            "system",
            json!({"timezone": "Asia/Shanghai", "ntp": true}),
            &[],
        )],
    ));
    let (mut open_controller, open_fake) = controller_pair(open);
    open_controller.handle_event(event(
        "system.timezone",
        UserEventKind::FieldEditRequested {
            value: "UTC".into(),
        },
    ));
    assert!(open_fake.submissions().is_empty());
    let token = pending_token(&open_controller);
    let dialog = open_controller.render_current();
    assert!(dialog.controls.iter().any(|candidate| {
        matches!(
            candidate,
            ControlModel::ConfirmationDialog(dialog)
                if dialog.body.contains("set_timezone")
                    && dialog.body.contains("整机（无单对象目标）")
                    && dialog.body.contains("整机（所有席与远程登录）")
                    && dialog.body.contains("影响所有登录")
        )
    }));
    cancel(&mut open_controller, &token);
    assert!(open_fake.submissions().is_empty());

    open_controller.handle_event(event(
        "system.timezone",
        UserEventKind::FieldEditRequested {
            value: "UTC".into(),
        },
    ));
    let token = pending_token(&open_controller);
    confirm(&mut open_controller, &token);
    let submission = open_fake.submissions()[0].clone();
    assert_eq!(submission.scope, "system");
    assert_eq!(submission.action, "system.set_timezone");
    assert_eq!(submission.expected_revision, 1);
    assert!(submission.targets.is_empty());
    assert_eq!(submission.values.get("timezone"), Some(&json!("UTC")));
    open_fake.push_action(result_for(&submission, "accepted", Some(1), None, None));
    assert!(open_controller.pump());
    let row = open_controller.row("system.timezone");
    assert!(matches!(row.status, RowStatus::AwaitingReadback { .. }));
    assert_eq!(row.last_confirmed.as_deref(), Some("Asia/Shanghai"));
    let feedback = row
        .status
        .feedback_text(row.last_confirmed.as_deref())
        .unwrap();
    assert!(feedback.contains("本次申请 UTC"));
    assert!(feedback.contains("上次确认 Asia/Shanghai"));

    // A pending request cannot be staged a second time.
    open_controller.handle_event(event(
        "system.timezone",
        UserEventKind::FieldEditRequested {
            value: "UTC".into(),
        },
    ));
    assert!(open_controller.pending_confirmation.is_none());
    assert_eq!(open_fake.submissions().len(), 1);

    // Same-revision snapshot is not fresh evidence, even with the requested value.
    open_fake.set_domain(online_domain(
        "time_zone",
        1,
        json!({"set_timezone": true}),
        vec![resource(
            "time_zone",
            "system_timezone",
            "system",
            json!({"timezone": "UTC", "ntp": true}),
            &[],
        )],
    ));
    assert!(open_controller.pump());
    assert!(matches!(
        open_controller.row("system.timezone").status,
        RowStatus::AwaitingReadback { .. }
    ));
    open_fake.set_domain(online_domain(
        "time_zone",
        2,
        json!({"set_timezone": true}),
        vec![resource(
            "time_zone",
            "system_timezone",
            "system",
            json!({"timezone": "UTC", "ntp": true}),
            &[],
        )],
    ));
    assert!(open_controller.pump());
    assert!(matches!(
        open_controller.row("system.timezone").status,
        RowStatus::Confirmed { ref value } if value == "UTC"
    ));
    assert_eq!(open_fake.submissions().len(), 1);

    let layout_state = online_domain(
        "keyboard_layout",
        1,
        json!({"set_layout": true}),
        vec![resource(
            "keyboard_layout",
            "system_layout",
            "system",
            json!({"layout": "us", "variant": "", "model": "pc105"}),
            &[],
        )],
    );
    let layout_facts = SystemLayoutFacts::from_domain(&layout_state);
    assert_eq!(layout_facts.layout.as_deref(), Some("us"));
    assert!(layout_facts.can_set);
    let (mut layout_controller, layout_fake) =
        controller_pair(FakeServices::new().with_state(layout_state));
    layout_controller.handle_event(event(
        "system.layout",
        UserEventKind::FieldEditRequested { value: "de".into() },
    ));
    assert!(layout_fake.submissions().is_empty());
    let token = pending_token(&layout_controller);
    cancel(&mut layout_controller, &token);
    layout_controller.handle_event(event(
        "system.layout",
        UserEventKind::FieldEditRequested { value: "de".into() },
    ));
    let token = pending_token(&layout_controller);
    confirm(&mut layout_controller, &token);
    let submission = layout_fake.submissions()[0].clone();
    assert_eq!(submission.action, "system.set_default_layout");
    assert_eq!(submission.scope, "system");
    assert_eq!(submission.values.get("layout"), Some(&json!("de")));
    assert_eq!(submission.values.get("variant"), Some(&json!("")));
    layout_fake.push_action(result_for(&submission, "accepted", Some(1), None, None));
    assert!(layout_controller.pump());
    layout_fake.set_domain(online_domain(
        "keyboard_layout",
        2,
        json!({"set_layout": true}),
        vec![resource(
            "keyboard_layout",
            "system_layout",
            "system",
            json!({"layout": "de", "variant": "", "model": "pc105"}),
            &[],
        )],
    ));
    assert!(layout_controller.pump());
    assert!(matches!(
        layout_controller.row("system.layout").status,
        RowStatus::Confirmed { ref value } if value == "de"
    ));
}

#[test]
fn brightness_requires_candidate_target_capability_and_readback() {
    let output = |generation: &str, brightness: Option<f64>, write_capable: bool| {
        let missing: &[&str] = if brightness.is_none() {
            &["brightness"]
        } else {
            &[]
        };
        let mut item = resource(
            "out-1",
            "output",
            "seat",
            json!({
                "brightness": brightness,
                "max_brightness": 100.0,
                "write_capable": write_capable
            }),
            missing,
        );
        item["generation"] = json!(generation);
        item
    };
    let state = |revision: u64, read: bool, set: bool, resources: Vec<Json>| {
        online_domain(
            "display_brightness",
            revision,
            json!({"read_brightness": read, "set_brightness": set}),
            resources,
        )
    };

    let (mut controller, shared) = controller_pair(FakeServices::new().with_state(state(
        1,
        true,
        true,
        vec![output("out-1-1", Some(40.0), true)],
    )));
    controller.handle_event(event(
        "display.brightness:out-1",
        UserEventKind::FieldEditRequested {
            value: "not-a-number".into(),
        },
    ));
    controller.handle_event(event(
        "display.brightness:out-1",
        UserEventKind::FieldEditRequested {
            value: "101".into(),
        },
    ));
    controller.handle_event(event(
        "display.brightness:out-1",
        UserEventKind::FieldEditRequested { value: "-1".into() },
    ));
    assert!(shared.submissions().is_empty());
    assert!(matches!(
        controller.row("display.brightness:out-1").status,
        RowStatus::Failed { ref code, .. } if code == "invalid_field"
    ));

    // Candidate is the entered 65, not the currently observed 40.
    controller.handle_event(event(
        "display.brightness:out-1",
        UserEventKind::FieldEditRequested { value: "65".into() },
    ));
    assert!(shared.submissions().is_empty());
    let token = pending_token(&controller);
    let dialog = controller.render_current();
    assert!(dialog.controls.iter().any(|candidate| {
        matches!(
            candidate,
            ControlModel::ConfirmationDialog(dialog)
                if dialog.body.contains("output:out-1")
                    && dialog.body.contains("仅修改所选输出背光")
                    && dialog.body.contains("不改投其他输出或缩放")
        )
    }));
    cancel(&mut controller, &token);
    assert!(shared.submissions().is_empty());

    controller.handle_event(event(
        "display.brightness:out-1",
        UserEventKind::FieldEditRequested { value: "65".into() },
    ));
    let token = pending_token(&controller);
    confirm(&mut controller, &token);
    let submission = shared.submissions()[0].clone();
    assert_eq!(submission.action, "display.propose_brightness");
    assert_eq!(submission.scope, "system");
    assert_eq!(submission.expected_revision, 1);
    assert_eq!(submission.targets.len(), 1);
    assert_eq!(submission.targets[0].kind, "output");
    assert_eq!(submission.targets[0].id, "out-1");
    assert_eq!(submission.targets[0].generation, "out-1-1");
    assert_eq!(
        submission.values.get("brightness").and_then(Json::as_f64),
        Some(65.0)
    );
    shared.push_action(result_for(&submission, "accepted", Some(1), None, None));
    assert!(controller.pump());
    let row = controller.row("display.brightness:out-1");
    assert!(matches!(row.status, RowStatus::AwaitingReadback { .. }));
    assert_eq!(row.last_confirmed.as_deref(), Some("40"));
    let feedback = row
        .status
        .feedback_text(row.last_confirmed.as_deref())
        .unwrap();
    assert!(feedback.contains("本次申请 65"));
    assert!(feedback.contains("上次确认 40"));

    // Same revision with the requested value does not confirm.
    shared.set_domain(state(
        1,
        true,
        true,
        vec![output("out-1-1", Some(65.0), true)],
    ));
    assert!(controller.pump());
    assert!(matches!(
        controller.row("display.brightness:out-1").status,
        RowStatus::AwaitingReadback { .. }
    ));
    // A newer revision with the wrong brightness does not confirm.
    shared.set_domain(state(
        2,
        true,
        true,
        vec![output("out-1-1", Some(50.0), true)],
    ));
    assert!(controller.pump());
    assert!(matches!(
        controller.row("display.brightness:out-1").status,
        RowStatus::AwaitingReadback { .. }
    ));
    // Only a newer revision with the matching brightness confirms.
    shared.set_domain(state(
        3,
        true,
        true,
        vec![output("out-1-1", Some(65.0), true)],
    ));
    assert!(controller.pump());
    assert!(matches!(
        controller.row("display.brightness:out-1").status,
        RowStatus::Confirmed { ref value } if value == "65"
    ));
    assert_eq!(shared.submissions().len(), 1);

    // Removing the output before confirmation sends nothing.
    let (mut removed, removed_fake) = controller_pair(FakeServices::new().with_state(state(
        1,
        true,
        true,
        vec![output("out-1-1", Some(40.0), true)],
    )));
    removed.handle_event(event(
        "display.brightness:out-1",
        UserEventKind::FieldEditRequested { value: "65".into() },
    ));
    let token = pending_token(&removed);
    removed_fake.set_domain(state(2, true, true, Vec::new()));
    assert!(removed.pump());
    confirm(&mut removed, &token);
    assert!(removed_fake.submissions().is_empty());
    assert!(matches!(
        removed.row("display.brightness:out-1").status,
        RowStatus::Failed { ref code, .. } if code == "target_gone"
    ));

    // A replaced output generation before confirmation sends nothing.
    let (mut replaced, replaced_fake) = controller_pair(FakeServices::new().with_state(state(
        1,
        true,
        true,
        vec![output("out-1-1", Some(40.0), true)],
    )));
    replaced.handle_event(event(
        "display.brightness:out-1",
        UserEventKind::FieldEditRequested { value: "65".into() },
    ));
    let token = pending_token(&replaced);
    replaced_fake.set_domain(state(
        2,
        true,
        true,
        vec![output("out-1-2", Some(40.0), true)],
    ));
    assert!(replaced.pump());
    confirm(&mut replaced, &token);
    assert!(replaced_fake.submissions().is_empty());
    assert!(matches!(
        replaced.row("display.brightness:out-1").status,
        RowStatus::Failed { ref code, .. } if code == "target_gone"
    ));

    // Revoking read or write authorization after staging blocks the confirmation.
    for (read, set) in [(false, true), (true, false)] {
        let (mut revoked, revoked_fake) = controller_pair(FakeServices::new().with_state(state(
            1,
            true,
            true,
            vec![output("out-1-1", Some(40.0), true)],
        )));
        revoked.handle_event(event(
            "display.brightness:out-1",
            UserEventKind::FieldEditRequested { value: "65".into() },
        ));
        let token = pending_token(&revoked);
        revoked_fake.set_domain(state(
            2,
            read,
            set,
            vec![output("out-1-1", Some(40.0), true)],
        ));
        assert!(revoked.pump());
        confirm(&mut revoked, &token);
        assert!(revoked_fake.submissions().is_empty());
        assert!(matches!(
            revoked.row("display.brightness:out-1").status,
            RowStatus::Failed { ref code, .. } if code == "not_authorized"
        ));
    }
}

#[test]
fn display_brightness_page_reflects_read_and_write_scope() {
    let output = |brightness: Option<f64>, write_capable: bool| {
        let missing: &[&str] = if brightness.is_none() {
            &["brightness"]
        } else {
            &[]
        };
        resource(
            "out-1",
            "output",
            "seat",
            json!({
                "brightness": brightness,
                "max_brightness": 100.0,
                "write_capable": write_capable
            }),
            missing,
        )
    };
    let state = |revision: u64, read: bool, set: bool, resource: Json| {
        online_domain(
            "display_brightness",
            revision,
            json!({"read_brightness": read, "set_brightness": set}),
            vec![resource],
        )
    };
    let (mut controller, shared) = controller_pair(FakeServices::new().with_state(state(
        1,
        false,
        true,
        output(Some(40.0), true),
    )));
    controller.open_page(PageId::DisplayLayout);
    let view = controller.render_current();
    assert!(view.controls.iter().any(|candidate| {
        matches!(
            candidate,
            ControlModel::MessageBar(bar) if bar.status_title == "背光读取许可已撤回"
        )
    }));
    assert!(view.controls.iter().all(|candidate| !candidate
        .control_id()
        .as_str()
        .starts_with("display.brightness.")));
    controller.handle_event(event(
        "display.brightness:out-1",
        UserEventKind::FieldEditRequested { value: "65".into() },
    ));
    assert!(shared.submissions().is_empty());
    assert!(matches!(
        controller.row("display.brightness:out-1").status,
        RowStatus::Failed { ref code, .. } if code == "not_authorized"
    ));

    shared.set_domain(state(2, true, false, output(Some(40.0), true)));
    assert!(controller.pump());
    let view = controller.render_current();
    let field = field_model(&view, "display.brightness.out-1");
    assert_eq!(field.value.as_deref(), Some("40"));
    assert!(matches!(
        control_availability(control(&view, "display.brightness.out-1")),
        Some(Availability::ReadOnly { reason }) if reason.contains("尚无 Seatloom 背光写能力")
    ));

    shared.set_domain(state(3, true, true, output(Some(40.0), false)));
    assert!(controller.pump());
    let view = controller.render_current();
    assert!(matches!(
        control_availability(control(&view, "display.brightness.out-1")),
        Some(Availability::ReadOnly { reason }) if reason.contains("该输出只读背光")
    ));

    shared.set_domain(state(4, true, true, output(None, true)));
    assert!(controller.pump());
    let view = controller.render_current();
    let field = field_model(&view, "display.brightness.out-1");
    assert_eq!(field.value, None);
    assert!(matches!(
        control_availability(control(&view, "display.brightness.out-1")),
        Some(Availability::ReadOnly { reason }) if reason.contains("未读取到亮度")
    ));
    assert!(field
        .helper_text
        .as_deref()
        .is_some_and(|helper| helper.contains("最大 100")));
}

#[test]
fn suspend_requires_confirmation_and_authoritative_terminal() {
    let suspend_state = |revision: u64, caps: Json, availability: &str, inhibitors: Json| {
        online_domain(
            "power_action",
            revision,
            caps,
            vec![resource(
                "power_actions",
                "power_actions",
                "system",
                json!({"availability": {"suspend": availability}, "inhibitors": inhibitors}),
                &[],
            )],
        )
    };

    let (mut offline, offline_fake) = controller_pair(FakeServices::new());
    offline.handle_event(event("power.suspend", UserEventKind::Activated));
    assert!(offline_fake.submissions().is_empty());
    assert!(matches!(
        offline.row("power.suspend").status,
        RowStatus::Failed { ref code, .. } if code == "backend_unavailable"
    ));

    for (caps, availability) in [
        (json!({"suspend": false}), "yes"),
        (json!({"suspend": true}), "no"),
    ] {
        let (mut closed, closed_fake) = controller_pair(
            FakeServices::new().with_state(suspend_state(1, caps, availability, json!([]))),
        );
        closed.handle_event(event("power.suspend", UserEventKind::Activated));
        assert!(closed_fake.submissions().is_empty());
        assert!(matches!(
            closed.row("power.suspend").status,
            RowStatus::Failed { ref code, .. } if code == "not_authorized"
        ));
    }

    let inhibitor = json!([{
        "what": "sleep",
        "who": "alice",
        "why": "test",
        "mode": "block",
        "uid": 1000,
        "pid": 1234
    }]);
    let (mut controller, shared) = controller_pair(FakeServices::new().with_state(suspend_state(
        1,
        json!({"suspend": true}),
        "yes",
        inhibitor,
    )));
    controller.open_page(PageId::PowerStorage);
    let view = controller.render_current();
    let button = control(&view, "power.suspend");
    assert!(matches!(
        control_availability(button),
        Some(Availability::Enabled)
    ));
    let helper = match button {
        ControlModel::Button(button) => button.helper_text.as_deref().unwrap_or_default(),
        _ => "",
    };
    assert!(helper.contains("所有席与远程登录"));
    assert!(helper.contains("1 项休眠抑制"));

    controller.handle_event(event("power.suspend", UserEventKind::Activated));
    assert!(shared.submissions().is_empty());
    let token = pending_token(&controller);
    let dialog = controller.render_current();
    assert!(dialog.controls.iter().any(|candidate| {
        matches!(
            candidate,
            ControlModel::ConfirmationDialog(dialog)
                if dialog.body.contains("整机（无单对象目标）")
                    && dialog.body.contains("会影响所有席与远程登录")
        )
    }));
    cancel(&mut controller, &token);
    assert!(shared.submissions().is_empty());

    controller.handle_event(event("power.suspend", UserEventKind::Activated));
    let token = pending_token(&controller);
    confirm(&mut controller, &token);
    let submissions = shared.submissions();
    assert_eq!(submissions.len(), 1);
    let submission = submissions[0].clone();
    assert_eq!(submission.action, "power.suspend");
    assert_eq!(submission.scope, "system");
    assert_eq!(submission.expected_revision, 1);
    assert!(submission.targets.is_empty());
    assert!(submission.values.is_empty());

    shared.push_action(result_for(&submission, "accepted", Some(1), None, None));
    assert!(controller.pump());
    assert!(matches!(
        controller.row("power.suspend").status,
        RowStatus::AwaitingReadback { .. }
    ));
    controller.handle_event(event("power.suspend", UserEventKind::Activated));
    assert!(controller.pending_confirmation.is_none());
    assert_eq!(shared.submissions().len(), 1);

    // An applied result without submission identity, or from another login
    // generation, cannot confirm the pending suspend.
    shared.push_action(ActionResult {
        request_id: submission.request_id.clone(),
        state: "applied".into(),
        reason_code: None,
        reason_detail: None,
        revision: Some(1),
        action: None,
        domain: None,
        login_generation: None,
        source_generation: None,
    });
    assert!(controller.pump());
    assert!(matches!(
        controller.row("power.suspend").status,
        RowStatus::AwaitingReadback { .. }
    ));
    let mut wrong_generation = result_for(&submission, "applied", Some(1), None, None);
    wrong_generation.login_generation = Some("login-gen-2".into());
    shared.push_action(wrong_generation);
    assert!(controller.pump());
    assert!(matches!(
        controller.row("power.suspend").status,
        RowStatus::AwaitingReadback { .. }
    ));
    shared.push_action(result_for(&submission, "applied", Some(0), None, None));
    assert!(controller.pump());
    assert!(matches!(
        controller.row("power.suspend").status,
        RowStatus::Unknown { ref reason, .. } if reason.contains("applied_evidence_stale")
    ));

    // A new explicit request confirms only on a matching terminal applied result.
    controller.handle_event(event("power.suspend", UserEventKind::Activated));
    let token = pending_token(&controller);
    confirm(&mut controller, &token);
    let submissions = shared.submissions();
    assert_eq!(submissions.len(), 2);
    let retry = submissions[1].clone();
    assert_eq!(retry.expected_revision, 1);
    shared.push_action(result_for(&retry, "accepted", Some(1), None, None));
    assert!(controller.pump());
    shared.push_action(result_for(&retry, "applied", Some(1), None, None));
    assert!(controller.pump());
    assert!(matches!(
        controller.row("power.suspend").status,
        RowStatus::Confirmed { ref value } if value == "申请挂起整机"
    ));
    assert_eq!(shared.submissions().len(), 2);

    // Revoking suspend capability while the confirmation is open blocks it.
    let (mut revoked, revoked_fake) =
        controller_pair(FakeServices::new().with_state(suspend_state(
            1,
            json!({"suspend": true}),
            "yes",
            json!([]),
        )));
    revoked.handle_event(event("power.suspend", UserEventKind::Activated));
    let token = pending_token(&revoked);
    revoked_fake.set_domain(suspend_state(
        2,
        json!({"suspend": false}),
        "yes",
        json!([]),
    ));
    assert!(revoked.pump());
    confirm(&mut revoked, &token);
    assert!(revoked_fake.submissions().is_empty());
    assert!(matches!(
        revoked.row("power.suspend").status,
        RowStatus::Failed { ref code, .. } if code == "not_authorized"
    ));
}

#[test]
fn power_profile_facts_keep_actual_value_read_only() {
    let profile_state = online_domain(
        "power_profile",
        1,
        json!({"set_profile": false}),
        vec![resource(
            "profile",
            "profile",
            "system",
            json!({"current": "balanced", "available": ["power-saver", "balanced"], "write_capable": true}),
            &[],
        )],
    );
    let facts = PowerProfileFacts::from_domain(&profile_state);
    assert_eq!(facts.current.as_deref(), Some("balanced"));
    assert_eq!(
        facts.available,
        vec!["power-saver".to_string(), "balanced".to_string()]
    );
    assert!(!facts.write_capable);
}

#[test]
fn bluetooth_pairing_confirmation_requires_observed_state_and_readback() {
    let unreadable = FakeServices::new().with_state(online_domain(
        "bluetooth",
        1,
        json!({"read_devices": false}),
        vec![resource(
            "hci0",
            "adapter",
            "system",
            json!({"name": "hci0", "powered": null}),
            &["powered"],
        )],
    ));
    let facts = BluetoothFacts::from_domain(&unreadable.domain("bluetooth").unwrap());
    assert!(!facts.can_read_devices);
    assert_eq!(facts.adapters[0].powered, None);

    let closed = FakeServices::new().with_state(online_domain(
        "bluetooth",
        1,
        json!({"pair": false, "unpair": false, "read_devices": true}),
        vec![resource(
            "dev-1",
            "device",
            "seat",
            json!({"name": "Headset", "paired": false}),
            &[],
        )],
    ));
    let (mut closed_controller, closed_fake) = controller_pair(closed);
    closed_controller.handle_event(event("bluetooth.pair:dev-1", UserEventKind::Activated));
    closed_controller.handle_event(event("bluetooth.unpair:dev-1", UserEventKind::Activated));
    assert!(closed_fake.submissions().is_empty());
    assert!(matches!(
        closed_controller.row("bluetooth.pair:dev-1").status,
        RowStatus::Failed { ref code, .. } if code == "not_authorized"
    ));
    assert!(matches!(
        closed_controller.row("bluetooth.unpair:dev-1").status,
        RowStatus::Failed { ref code, .. } if code == "not_authorized"
    ));

    let (mut controller, shared) = controller_pair(
        FakeServices::new().with_state(bluetooth_domain(1, "dev-1-1", Some(false), None)),
    );
    controller.handle_event(event("bluetooth.pair:dev-1", UserEventKind::Activated));
    assert!(shared.submissions().is_empty());
    let token = pending_token(&controller);
    let dialog = controller.render_current();
    assert!(dialog.controls.iter().any(|candidate| {
        matches!(
            candidate,
            ControlModel::ConfirmationDialog(dialog)
                if dialog.body.contains("device:dev-1")
                    && dialog.body.contains("整机（所有席与远程登录）")
                    && dialog.body.contains("不授予音频、麦克风或 Seat 输入权限")
        )
    }));
    cancel(&mut controller, &token);
    assert!(shared.submissions().is_empty());

    controller.handle_event(event("bluetooth.pair:dev-1", UserEventKind::Activated));
    let token = pending_token(&controller);
    confirm(&mut controller, &token);
    let submission = shared.submissions()[0].clone();
    assert_eq!(submission.action, "bluetooth.pair");
    assert_eq!(submission.scope, "system");
    assert_eq!(submission.expected_revision, 1);
    assert_eq!(
        (
            submission.targets[0].kind.as_str(),
            submission.targets[0].id.as_str(),
            submission.targets[0].generation.as_str()
        ),
        ("device", "dev-1", "dev-1-1")
    );
    shared.push_action(result_for(&submission, "accepted", Some(1), None, None));
    assert!(controller.pump());
    assert!(matches!(
        controller.row("bluetooth.pair:dev-1").status,
        RowStatus::AwaitingReadback { .. }
    ));

    // A same-revision snapshot cannot confirm even when it says paired.
    shared.set_domain(bluetooth_domain(1, "dev-1-1", Some(true), None));
    assert!(controller.pump());
    assert!(matches!(
        controller.row("bluetooth.pair:dev-1").status,
        RowStatus::AwaitingReadback { .. }
    ));
    shared.set_domain(bluetooth_domain(2, "dev-1-1", Some(true), None));
    assert!(controller.pump());
    assert!(matches!(
        controller.row("bluetooth.pair:dev-1").status,
        RowStatus::Confirmed { ref value } if value == "已配对"
    ));

    controller.handle_event(event("bluetooth.unpair:dev-1", UserEventKind::Activated));
    assert_eq!(shared.submissions().len(), 1);
    let token = pending_token(&controller);
    confirm(&mut controller, &token);
    let submission = shared.submissions()[1].clone();
    assert_eq!(submission.action, "bluetooth.unpair");
    assert_eq!(submission.expected_revision, 2);
    assert_eq!(submission.scope, "system");
    shared.push_action(result_for(&submission, "accepted", Some(2), None, None));
    assert!(controller.pump());
    shared.set_domain(bluetooth_domain(2, "dev-1-1", Some(false), None));
    assert!(controller.pump());
    assert!(matches!(
        controller.row("bluetooth.unpair:dev-1").status,
        RowStatus::AwaitingReadback { .. }
    ));
    shared.set_domain(bluetooth_domain(3, "dev-1-1", Some(false), None));
    assert!(controller.pump());
    assert!(matches!(
        controller.row("bluetooth.unpair:dev-1").status,
        RowStatus::Confirmed { ref value } if value == "未配对"
    ));

    // Pair and unpair require an observed paired state before staging.
    let (mut unknown, unknown_fake) =
        controller_pair(FakeServices::new().with_state(bluetooth_domain(1, "dev-1-1", None, None)));
    unknown.handle_event(event("bluetooth.pair:dev-1", UserEventKind::Activated));
    unknown.handle_event(event("bluetooth.unpair:dev-1", UserEventKind::Activated));
    assert!(unknown_fake.submissions().is_empty());
    assert!(matches!(
        unknown.row("bluetooth.pair:dev-1").status,
        RowStatus::Failed { ref code, .. } if code == "not_authorized"
    ));
    assert!(matches!(
        unknown.row("bluetooth.unpair:dev-1").status,
        RowStatus::Failed { ref code, .. } if code == "not_authorized"
    ));
}

#[test]
fn bluetooth_challenge_rejects_stale_expired_unknown_and_wrong_generation() {
    let deadline = 1_000_000_000 + 60_000_000_000;
    let (mut controller, shared) =
        controller_pair(FakeServices::new().with_state(bluetooth_domain(
            1,
            "dev-1-1",
            Some(false),
            Some(pairing_challenge("ch-1", deadline)),
        )));
    let confirm_action = encode_challenge_action("dev-1", "dev-1-1", "ch-1", "confirm");
    controller.handle_event(event(&confirm_action, UserEventKind::Activated));
    assert!(controller.pending_confirmation.is_none());
    assert_eq!(shared.submissions().len(), 1);
    let submission = shared.submissions()[0].clone();
    assert_eq!(submission.action, "bluetooth.respond_pairing_challenge");
    assert_eq!(submission.scope, "system");
    assert_eq!(submission.expected_revision, 1);
    assert_eq!(submission.targets[0].generation, "dev-1-1");
    assert_eq!(submission.values.get("challenge_id"), Some(&json!("ch-1")));
    assert_eq!(submission.values.get("decision"), Some(&json!("confirm")));
    shared.push_action(result_for(&submission, "accepted", Some(1), None, None));
    assert!(controller.pump());
    assert!(matches!(
        controller.row("bluetooth.challenge:dev-1").status,
        RowStatus::AwaitingReadback { .. }
    ));
    shared.push_action(result_for(&submission, "applied", Some(1), None, None));
    assert!(controller.pump());
    assert!(matches!(
        controller.row("bluetooth.challenge:dev-1").status,
        RowStatus::Confirmed { ref value } if value == "已确认"
    ));

    let cancel_action = encode_challenge_action("dev-1", "dev-1-1", "ch-1", "cancel");
    controller.handle_event(event(&cancel_action, UserEventKind::Activated));
    assert_eq!(shared.submissions().len(), 2);
    let cancel_submission = shared.submissions()[1].clone();
    assert_eq!(
        cancel_submission.values.get("decision"),
        Some(&json!("cancel"))
    );
    shared.push_action(result_for(
        &cancel_submission,
        "applied",
        Some(1),
        None,
        None,
    ));
    assert!(controller.pump());
    assert!(matches!(
        controller.row("bluetooth.challenge:dev-1").status,
        RowStatus::Confirmed { ref value } if value == "已取消"
    ));

    // Replacing the challenge invalidates the old encoded action.
    shared.set_domain(bluetooth_domain(
        2,
        "dev-1-1",
        Some(false),
        Some(pairing_challenge("ch-2", deadline)),
    ));
    assert!(controller.pump());
    controller.handle_event(event(&confirm_action, UserEventKind::Activated));
    assert_eq!(shared.submissions().len(), 2);
    assert!(matches!(
        controller.row("bluetooth.challenge:dev-1").status,
        RowStatus::Failed { ref code, .. } if code == "challenge_expired"
    ));

    // A challenge deadline at or before the observed instant is expired.
    let (mut expired, expired_fake) =
        controller_pair(FakeServices::new().with_state(bluetooth_domain(
            1,
            "dev-1-1",
            Some(false),
            Some(pairing_challenge("ch-expired", 1_000_000_000)),
        )));
    let expired_action = encode_challenge_action("dev-1", "dev-1-1", "ch-expired", "confirm");
    expired.handle_event(event(&expired_action, UserEventKind::Activated));
    assert!(expired_fake.submissions().is_empty());
    assert!(matches!(
        expired.row("bluetooth.challenge:dev-1").status,
        RowStatus::Failed { ref code, .. } if code == "challenge_expired"
    ));
    expired.open_page(PageId::Bluetooth);
    let view = expired.render_current();
    assert!(matches!(
        control_availability(control(&view, "bluetooth.challenge.confirm.dev-1")),
        Some(Availability::Disabled { .. })
    ));

    // Without an observed_at base the service deadline cannot be evaluated.
    let mut map = snapshot_map(
        "bluetooth",
        "online",
        1,
        json!({
            "pair": true,
            "unpair": true,
            "respond_pairing_challenge": true,
            "set_adapter_powered": true,
            "read_devices": true
        }),
        vec![
            resource(
                "hci0",
                "adapter",
                "system",
                json!({"name": "hci0", "powered": true}),
                &[],
            ),
            resource(
                "dev-1",
                "device",
                "seat",
                json!({
                    "name": "Headset",
                    "paired": false,
                    "pairing_challenge": pairing_challenge("ch-nodate", deadline)
                }),
                &[],
            ),
        ],
        "login-gen-1",
        "source-gen-1",
    );
    map.remove("observed_at");
    let (mut no_deadline, no_deadline_fake) =
        controller_pair(FakeServices::new().with_state(domain_state(&map)));
    let no_deadline_action = encode_challenge_action("dev-1", "dev-1-1", "ch-nodate", "confirm");
    no_deadline.handle_event(event(&no_deadline_action, UserEventKind::Activated));
    assert!(no_deadline_fake.submissions().is_empty());
    assert!(matches!(
        no_deadline.row("bluetooth.challenge:dev-1").status,
        RowStatus::Failed { ref code, .. } if code == "challenge_expired"
    ));

    // A device generation change invalidates the encoded action.
    let (mut wrong_generation, wrong_generation_fake) =
        controller_pair(FakeServices::new().with_state(bluetooth_domain(
            1,
            "dev-1-2",
            Some(false),
            Some(pairing_challenge("ch-generation", deadline)),
        )));
    let wrong_generation_action =
        encode_challenge_action("dev-1", "dev-1-1", "ch-generation", "confirm");
    wrong_generation.handle_event(event(&wrong_generation_action, UserEventKind::Activated));
    assert!(wrong_generation_fake.submissions().is_empty());
    assert!(matches!(
        wrong_generation.row("bluetooth.challenge:dev-1").status,
        RowStatus::Failed { ref code, .. } if code == "target_gone"
    ));
}

#[test]
fn appearance_preview_wallpaper_and_login_scope() {
    let defaults = SharedStore::new();
    let session = session_seeded_at_login(&defaults);
    let mut controller = SettingsController::new(
        Box::new(FakeServices::new()),
        SettingsPreferences::new(Box::new(defaults.clone()), Box::new(session.clone())),
        Box::new(FakeFormatter),
    );
    assert_eq!(controller.preferences.revision(SaveScope::LoginOnly), 0);
    assert_eq!(controller.preferences.revision(SaveScope::Default), 0);
    assert_eq!(controller.display_tokens().theme, Theme::Light);
    controller.edit_appearance_theme("dark");
    assert!(controller.appearance.previewing);
    assert_eq!(controller.display_tokens().theme, Theme::Light);
    assert_eq!(
        controller.sample_preview().display_tokens.theme,
        Theme::Dark
    );
    assert_eq!(controller.preferences.revision(SaveScope::LoginOnly), 0);
    assert_eq!(controller.preferences.revision(SaveScope::Default), 0);
    assert_eq!(controller.preferences.effective(keys::THEME), None);

    // Default preview and save must not rewrite the running login; a later
    // login starts from the new default.
    controller.save_appearance(SaveScope::Default);
    assert_eq!(controller.preferences.revision(SaveScope::Default), 1);
    assert_eq!(controller.preferences.revision(SaveScope::LoginOnly), 0);
    assert!(matches!(
        &controller.row("appearance.save.default").status,
        RowStatus::Saved { value } if value.contains("以后登录的默认")
    ));
    assert_eq!(controller.display_tokens().theme, Theme::Light);
    assert_eq!(controller.preferences.effective(keys::THEME), None);
    let new_login_session = session_seeded_at_login(&defaults);
    let new_login = SettingsController::new(
        Box::new(FakeServices::new()),
        SettingsPreferences::new(Box::new(defaults.clone()), Box::new(new_login_session)),
        Box::new(FakeFormatter),
    );
    assert_eq!(
        new_login.preferences.effective(keys::THEME),
        Some(json!("dark"))
    );
    assert_eq!(new_login.display_tokens().theme, Theme::Dark);
    assert_eq!(new_login.sample_preview().display_tokens.theme, Theme::Dark);

    controller.save_appearance(SaveScope::LoginOnly);
    assert_eq!(controller.preferences.revision(SaveScope::LoginOnly), 1);
    assert!(matches!(
        &controller.row("appearance.save.login").status,
        RowStatus::Saved { value } if value.contains("仅此登录")
    ));
    assert_eq!(controller.display_tokens().theme, Theme::Dark);
    assert_eq!(
        controller.preferences.effective(keys::THEME),
        Some(json!("dark"))
    );

    controller.edit_appearance_wallpaper("/definitely/not/readable.png");
    assert!(controller.appearance.wallpaper_error.is_some());
    assert!(controller.appearance.wallpaper.is_empty());
    controller.save_appearance(SaveScope::LoginOnly);
    assert_eq!(controller.preferences.revision(SaveScope::LoginOnly), 1);
    assert!(matches!(
        controller.row("appearance.save.login").status,
        RowStatus::Failed { ref code, .. } if code == "invalid_field"
    ));

    let path = std::env::temp_dir().join(format!(
        "luwe-settings-wallpaper-{}-{}.png",
        std::process::id(),
        luwe_services::util::monotonic_ns()
    ));
    std::fs::write(&path, b"wallpaper").unwrap();
    let path_text = path.to_string_lossy().to_string();
    controller.edit_appearance_wallpaper(&path_text);
    assert!(controller.appearance.wallpaper_error.is_none());
    controller.save_appearance(SaveScope::LoginOnly);
    assert_eq!(controller.preferences.revision(SaveScope::LoginOnly), 2);
    assert_eq!(
        controller.preferences.effective(keys::THEME),
        Some(json!("dark"))
    );
    assert_eq!(
        controller.preferences.effective(keys::WALLPAPER),
        Some(json!(path_text))
    );
    assert!(!controller.appearance_wallpaper_lost());

    // An unreadable selection keeps the previously saved wallpaper and cannot
    // be persisted.
    controller.edit_appearance_wallpaper("/definitely/not/readable.png");
    assert!(controller.appearance.wallpaper_error.is_some());
    assert_eq!(
        controller.preferences.effective(keys::WALLPAPER),
        Some(json!(path_text))
    );
    controller.save_appearance(SaveScope::LoginOnly);
    assert_eq!(controller.preferences.revision(SaveScope::LoginOnly), 2);
    assert!(matches!(
        controller.row("appearance.save.login").status,
        RowStatus::Failed { ref code, .. } if code == "invalid_field"
    ));

    controller.edit_appearance_wallpaper(&path_text);
    assert!(controller.appearance.wallpaper_error.is_none());
    std::fs::remove_file(&path).unwrap();
    assert!(controller.appearance_wallpaper_lost());
    let sample = controller.sample_preview();
    assert_eq!(sample.wallpaper, None);
    assert!(sample
        .fallback_reason
        .as_deref()
        .is_some_and(|reason| reason.contains("壁纸不可读")));
    controller.open_page(PageId::Appearance);
    let view = controller.render_current();
    assert!(view.controls.iter().any(|candidate| {
        matches!(
            candidate,
            ControlModel::MessageBar(bar) if bar.status_title == "壁纸不可用"
        )
    }));
    controller.save_appearance(SaveScope::LoginOnly);
    assert_eq!(controller.preferences.revision(SaveScope::LoginOnly), 2);
    assert_eq!(
        controller.preferences.effective(keys::WALLPAPER),
        Some(json!(path_text))
    );
}

#[test]
fn accessibility_preview_and_apply_scopes() {
    for key in [
        keys::LARGE_TEXT,
        keys::HIGH_CONTRAST,
        keys::REDUCE_TRANSPARENCY,
        keys::REDUCE_MOTION,
    ] {
        let defaults = SharedStore::new();
        let mut session = SharedStore::new();
        session
            .set_many(
                &[
                    (keys::LARGE_TEXT.to_string(), Some(json!(false))),
                    (keys::HIGH_CONTRAST.to_string(), Some(json!(false))),
                    (keys::REDUCE_TRANSPARENCY.to_string(), Some(json!(false))),
                    (keys::REDUCE_MOTION.to_string(), Some(json!(false))),
                ],
                0,
            )
            .unwrap();
        let mut controller = SettingsController::new(
            Box::new(FakeServices::new()),
            SettingsPreferences::new(Box::new(defaults.clone()), Box::new(session.clone())),
            Box::new(FakeFormatter),
        );
        let sample_flag = |sample: &SamplePreview| match key {
            keys::LARGE_TEXT => sample.large_text,
            keys::HIGH_CONTRAST => sample.high_contrast,
            keys::REDUCE_TRANSPARENCY => sample.reduce_transparency,
            keys::REDUCE_MOTION => sample.reduce_motion,
            _ => unreachable!("covered accessibility key"),
        };
        let effective_flag = |controller: &SettingsController| {
            controller
                .preferences
                .effective(key)
                .and_then(|value| value.as_bool())
                .unwrap_or(false)
        };
        assert!(!effective_flag(&controller));
        assert!(!sample_flag(&controller.sample_preview()));
        assert_eq!(controller.preferences.revision(SaveScope::LoginOnly), 1);
        assert_eq!(controller.preferences.revision(SaveScope::Default), 0);

        // Preview updates only the sample; it neither writes nor changes the
        // effective login or shell presentation.
        controller.toggle_accessibility_preview(key, true);
        assert!(sample_flag(&controller.sample_preview()));
        assert!(!effective_flag(&controller));
        assert_eq!(controller.preferences.revision(SaveScope::LoginOnly), 1);
        assert_eq!(controller.preferences.revision(SaveScope::Default), 0);
        if key == keys::HIGH_CONTRAST {
            assert_eq!(controller.display_tokens().theme, Theme::Light);
            assert_eq!(
                controller.sample_preview().display_tokens.theme,
                Theme::HighContrast
            );
        }
        if key == keys::REDUCE_MOTION {
            assert!(!controller.accessibility_preferences().reduced_motion);
            assert!(controller.sample_preview().accessibility.reduced_motion);
        }

        controller.apply_accessibility(key, SaveScope::LoginOnly, Some(1));
        assert!(effective_flag(&controller));
        let applied_accessibility = controller.effective_accessibility();
        let applied_flag = match key {
            keys::LARGE_TEXT => applied_accessibility.large_text,
            keys::HIGH_CONTRAST => applied_accessibility.high_contrast,
            keys::REDUCE_TRANSPARENCY => applied_accessibility.reduce_transparency,
            keys::REDUCE_MOTION => applied_accessibility.reduce_motion,
            _ => unreachable!("covered accessibility key"),
        };
        assert!(applied_flag);
        assert!(matches!(
            &controller.row(&format!("accessibility.{key}.login")).status,
            RowStatus::Confirmed { value }
                if value.contains("已应用") && value.contains("本登录生效")
        ));
        assert_eq!(controller.preferences.revision(SaveScope::LoginOnly), 2);
        assert_eq!(controller.preferences.revision(SaveScope::Default), 0);
        if key == keys::HIGH_CONTRAST {
            assert_eq!(controller.display_tokens().theme, Theme::HighContrast);
        }
        if key == keys::REDUCE_MOTION {
            assert!(controller.accessibility_preferences().reduced_motion);
        }

        // Saving the opposite default for later logins does not rewrite this
        // login's explicit session value.
        controller.toggle_accessibility_preview(key, false);
        controller.apply_accessibility(key, SaveScope::LoginOnly, Some(2));
        assert!(!effective_flag(&controller));
        controller.toggle_accessibility_preview(key, true);
        controller.apply_accessibility(key, SaveScope::Default, Some(0));
        assert_eq!(controller.preferences.revision(SaveScope::Default), 1);
        assert_eq!(controller.preferences.revision(SaveScope::LoginOnly), 3);
        assert!(!effective_flag(&controller));
        let default_row = controller.row(&format!("accessibility.{key}.default"));
        assert!(matches!(
            &default_row.status,
            RowStatus::Saved { value }
                if value.contains("以后登录的默认") && value.contains("当前不生效")
        ));
        assert_eq!(default_row.status.business_status(), BusinessStatus::Idle);
        let feedback = default_row
            .status
            .feedback_text(default_row.last_confirmed.as_deref())
            .expect("saved receipt feedback");
        assert!(
            feedback.contains("已保存"),
            "unexpected feedback: {feedback}"
        );
        assert!(
            !feedback.contains("已生效"),
            "unexpected feedback: {feedback}"
        );
        assert!(sample_flag(&controller.sample_preview()));
        assert_eq!(
            controller.preferences.get(SaveScope::Default, key),
            Some(json!(true))
        );

        let new_login_session = session_seeded_at_login(&defaults);
        let new_login = SettingsController::new(
            Box::new(FakeServices::new()),
            SettingsPreferences::new(Box::new(defaults.clone()), Box::new(new_login_session)),
            Box::new(FakeFormatter),
        );
        assert!(effective_flag(&new_login));
        assert!(sample_flag(&new_login.sample_preview()));

        let reopened = SettingsController::new(
            Box::new(FakeServices::new()),
            SettingsPreferences::new(Box::new(defaults), Box::new(session)),
            Box::new(FakeFormatter),
        );
        assert_eq!(reopened.preferences.revision(SaveScope::LoginOnly), 3);
        assert!(!effective_flag(&reopened));

        // A stale expected revision cannot overwrite the newer default.
        controller.toggle_accessibility_preview(key, false);
        controller.apply_accessibility(key, SaveScope::Default, Some(0));
        assert_eq!(controller.preferences.revision(SaveScope::Default), 1);
        assert_eq!(
            controller.preferences.get(SaveScope::Default, key),
            Some(json!(true))
        );
        assert!(matches!(
            controller
                .row(&format!("accessibility.{key}.default"))
                .status,
            RowStatus::Failed { ref code, .. } if code == "stale_revision"
        ));
    }
}

#[test]
fn offline_pages_show_reasons_and_hide_deferred_settings() {
    let mut controller = controller_with_services(Box::new(OfflineServices::new("offline-test")));
    for page in PageId::ALL {
        controller.open_page(page);
        let view = controller.render_current();
        assert!(!view.controls.is_empty(), "{}", page.id());
    }

    controller.open_page(PageId::AccountSeats);
    let view = controller.render_current();
    assert!(matches!(
        control_availability(control(&view, "account.password")),
        Some(Availability::Disabled { .. })
    ));
    assert!(matches!(
        control_availability(control(&view, "account.seat.new")),
        Some(Availability::Disabled { .. })
    ));
    assert!(matches!(
        control_availability(control(&view, "account.auto_login")),
        Some(Availability::ReadOnly { .. })
    ));

    controller.open_page(PageId::Overview);
    let view = controller.render_current();
    let actions = action_ids(&view);
    for deferred in ["vpn", "proxy", "hotspot", "print", "icc", "window_effect"] {
        assert!(
            actions.iter().all(|action| !action.contains(deferred)),
            "deferred setting {deferred} must not have an executable entry"
        );
    }
    assert!(actions.iter().any(|action| action == "nav:display_layout"));

    controller.open_page(PageId::Sound);
    let view = controller.render_current();
    assert!(view.controls.iter().any(|candidate| {
        matches!(
            candidate,
            ControlModel::MessageBar(bar)
                if bar.status_title == "后台不可用"
                    && bar
                        .action
                        .as_ref()
                        .is_some_and(|action| action.id.as_str() == "reload:audio")
        )
    }));

    controller.open_page(PageId::Bluetooth);
    let view = controller.render_current();
    assert!(view.controls.iter().any(|candidate| {
        matches!(
            candidate,
            ControlModel::MessageBar(bar)
                if bar.status_title == "后台不可用"
                    && bar
                        .action
                        .as_ref()
                        .is_some_and(|action| action.id.as_str() == "reload:bluetooth")
        )
    }));
    assert!(action_ids(&view)
        .iter()
        .all(|action| !action.starts_with("bluetooth.")));

    controller.open_page(PageId::NotificationsPrivacy);
    let view = controller.render_current();
    assert!(matches!(
        control_availability(control(&view, "dnd.manual")),
        Some(Availability::Disabled { .. })
    ));
    assert!(matches!(
        control_availability(control(&view, "notifications.lock_timeout")),
        Some(Availability::Disabled { .. })
    ));
    assert!(view.controls.iter().any(|candidate| {
        matches!(
            candidate,
            ControlModel::MessageBar(bar) if bar.status_title == "实际勿扰未确认"
        )
    }));
}

#[test]
fn pages_reflect_live_facts_and_capabilities() {
    let stream_one = resource(
        "s1",
        "node",
        "login",
        json!({
            "is_stream": true,
            "direction": "output",
            "volume_percent": 80,
            "mute": false,
            "write_capable": true,
            "owner_pid": 101,
            "owner_application": "Player"
        }),
        &[],
    );
    let unattributed_stream = resource(
        "u1",
        "node",
        "login",
        json!({
            "is_stream": true,
            "direction": "output",
            "volume_percent": 50,
            "mute": false,
            "write_capable": true,
            "owner_pid": 103
        }),
        &[],
    );
    let audio_domain =
        |revision: u64, out1_default: bool, out2_default: bool, out2_generation: &str| {
            let mut out2 = resource(
                "out2",
                "node",
                "seat",
                json!({
                    "is_stream": false,
                    "direction": "output",
                    "is_default": out2_default,
                    "volume_percent": 60,
                    "mute": false,
                    "write_capable": false
                }),
                &[],
            );
            out2["generation"] = json!(out2_generation);
            online_domain(
                "audio",
                revision,
                json!({
                    "read": true,
                    "set_stream_volume": true,
                    "set_stream_mute": true,
                    "set_route": true,
                    "set_device_volume": true
                }),
                vec![
                    stream_one.clone(),
                    unattributed_stream.clone(),
                    resource(
                        "out1",
                        "node",
                        "seat",
                        json!({
                            "is_stream": false,
                            "direction": "output",
                            "is_default": out1_default,
                            "volume_percent": 70,
                            "mute": false,
                            "write_capable": false
                        }),
                        &[],
                    ),
                    out2,
                ],
            )
        };
    let network_resources = vec![
        resource(
            "device-1",
            "device",
            "system",
            json!({"name": "eth0", "device_type": "ethernet", "state": "connected", "managed": true}),
            &[],
        ),
        resource(
            "conn-1",
            "active_connection",
            "system",
            json!({"state": "activated", "device": "device-1"}),
            &[],
        ),
    ];
    let bluetooth_resources = vec![
        resource(
            "hci0",
            "adapter",
            "system",
            json!({"name": "hci0", "address": "00:11", "powered": false}),
            &[],
        ),
        resource(
            "dev-1",
            "device",
            "seat",
            json!({"name": "Keyboard", "address": "AA:BB", "paired": false, "connected": false}),
            &[],
        ),
        resource(
            "dev-2",
            "device",
            "seat",
            json!({"name": "Mouse", "address": "CC:DD", "paired": true, "connected": true}),
            &[],
        ),
    ];
    let fake = FakeServices::new()
        .with_state(audio_domain(1, false, true, "out2-1"))
        .with_state(online_domain(
            "network",
            1,
            json!({"activate": false, "disconnect": false}),
            network_resources,
        ))
        .with_state(online_domain(
            "bluetooth",
            1,
            json!({"pair": true, "unpair": true, "set_adapter_powered": false, "read_devices": true}),
            bluetooth_resources,
        ));
    let (mut controller, shared) = controller_pair(fake);

    controller.open_page(PageId::Sound);
    let view = controller.render_current();
    assert!(matches!(
        control_availability(control(&view, "sound.stream.volume.s1")),
        Some(Availability::Enabled)
    ));
    assert!(matches!(
        control_availability(control(&view, "sound.stream.mute.s1")),
        Some(Availability::Enabled)
    ));
    assert_eq!(
        field_model(&view, "sound.stream.volume.s1")
            .action_id
            .as_str(),
        "sound.stream.volume:s1"
    );
    assert_eq!(
        field_model(&view, "sound.app.volume.101:Player")
            .action_id
            .as_str(),
        "sound.app.volume:101:Player"
    );
    let unattributed = control(&view, "sound.stream.unattributed.u1");
    assert!(matches!(
        control_availability(unattributed),
        Some(Availability::ReadOnly { .. })
    ));
    assert_eq!(
        field_model(&view, "sound.route.actual.output")
            .value
            .as_deref(),
        Some("out2")
    );
    let route = control(&view, "sound.route.output");
    assert!(matches!(
        route,
        ControlModel::SelectionList(list)
            if list.action_id.as_str() == "sound.route:output"
    ));
    assert!(matches!(
        control_availability(control(&view, "sound.route.confirm.output")),
        Some(Availability::Disabled { .. })
    ));

    // Selecting a route changes only the draft; it submits nothing and enables
    // the explicit confirmation button.
    controller.handle_event(event(
        "sound.route:output",
        UserEventKind::SelectionRequested {
            value: "out1".into(),
        },
    ));
    assert!(shared.submissions().is_empty());
    let view = controller.render_current();
    assert!(matches!(
        control_availability(control(&view, "sound.route.confirm.output")),
        Some(Availability::Enabled)
    ));
    controller.handle_event(event(
        "sound.route.confirm:output",
        UserEventKind::Activated,
    ));
    assert!(shared.submissions().is_empty());
    let token = pending_token(&controller);
    let dialog = controller.render_current();
    assert!(dialog.controls.iter().any(|candidate| {
        matches!(
            candidate,
            ControlModel::ConfirmationDialog(dialog)
                if dialog.body.contains("node:out1")
                    && dialog.body.contains("output → out1")
                    && dialog.body.contains("set_route")
                    && dialog.body.contains("共享音频设备")
        )
    }));
    cancel(&mut controller, &token);
    assert!(shared.submissions().is_empty());

    // Changing the draft while the confirmation is open invalidates that
    // confirmation instead of submitting the stale target.
    controller.handle_event(event(
        "sound.route.confirm:output",
        UserEventKind::Activated,
    ));
    let stale_token = pending_token(&controller);
    controller.handle_event(event(
        "sound.route:output",
        UserEventKind::SelectionRequested {
            value: "out2".into(),
        },
    ));
    confirm(&mut controller, &stale_token);
    assert!(shared.submissions().is_empty());
    assert!(matches!(
        controller.row("audio.route.output").status,
        RowStatus::Failed { ref code, .. } if code == "stale_revision"
    ));

    controller.handle_event(event(
        "sound.route:output",
        UserEventKind::SelectionRequested {
            value: "out1".into(),
        },
    ));
    controller.handle_event(event(
        "sound.route.confirm:output",
        UserEventKind::Activated,
    ));
    let token = pending_token(&controller);
    confirm(&mut controller, &token);
    let submissions = shared.submissions();
    assert_eq!(submissions.len(), 1);
    let submission = submissions[0].clone();
    assert_eq!(submission.action, "audio.set_route");
    assert_eq!(submission.scope, "system");
    assert_eq!(submission.expected_revision, 1);
    assert_eq!(
        (
            submission.targets[0].kind.as_str(),
            submission.targets[0].id.as_str(),
            submission.targets[0].generation.as_str()
        ),
        ("node", "out1", "out1-1")
    );
    assert_eq!(submission.values.get("direction"), Some(&json!("output")));
    shared.push_action(result_for(&submission, "accepted", Some(1), None, None));
    assert!(controller.pump());
    assert!(matches!(
        controller.row("audio.route.output").status,
        RowStatus::AwaitingReadback { .. }
    ));
    shared.set_domain(audio_domain(2, true, false, "out2-1"));
    assert!(controller.pump());
    assert!(matches!(
        controller.row("audio.route.output").status,
        RowStatus::Confirmed { ref value } if value == "output → out1"
    ));
    let view = controller.render_current();
    assert_eq!(
        field_model(&view, "sound.route.actual.output")
            .value
            .as_deref(),
        Some("out1")
    );

    // An output replaced before confirmation is rejected without submitting.
    controller.handle_event(event(
        "sound.route:output",
        UserEventKind::SelectionRequested {
            value: "out2".into(),
        },
    ));
    controller.handle_event(event(
        "sound.route.confirm:output",
        UserEventKind::Activated,
    ));
    let token = pending_token(&controller);
    shared.set_domain(audio_domain(3, true, false, "out2-2"));
    assert!(controller.pump());
    confirm(&mut controller, &token);
    assert_eq!(shared.submissions().len(), 1);
    assert!(matches!(
        controller.row("audio.route.output").status,
        RowStatus::Failed { ref code, .. } if code == "target_gone"
    ));

    let view = controller.render_current();
    assert!(matches!(
        control_availability(control(&view, "sound.route.input")),
        Some(Availability::Disabled { .. })
    ));
    assert!(matches!(
        control_availability(control(&view, "sound.route.confirm.input")),
        Some(Availability::Disabled { .. })
    ));

    controller.open_page(PageId::Network);
    let view = controller.render_current();
    assert!(matches!(
        control_availability(control(&view, "network.disconnect.button.conn-1")),
        Some(Availability::Disabled { .. })
    ));

    controller.open_page(PageId::Bluetooth);
    let view = controller.render_current();
    assert!(matches!(
        control_availability(control(&view, "bluetooth.adapter.powered.hci0")),
        Some(Availability::ReadOnly { .. })
    ));
    assert!(matches!(
        control_availability(control(&view, "bluetooth.pair.button.dev-1")),
        Some(Availability::Enabled)
    ));
    assert!(matches!(
        control_availability(control(&view, "bluetooth.unpair.button.dev-1")),
        Some(Availability::Disabled { .. })
    ));
    assert!(matches!(
        control_availability(control(&view, "bluetooth.pair.button.dev-2")),
        Some(Availability::Disabled { .. })
    ));
    assert!(matches!(
        control_availability(control(&view, "bluetooth.unpair.button.dev-2")),
        Some(Availability::Enabled)
    ));
}

#[test]
fn audio_resync_read_revocation_and_missing_write_hide_or_disable_controls() {
    let audio_resources = || {
        vec![
            resource(
                "s1",
                "node",
                "login",
                json!({
                    "is_stream": true,
                    "direction": "output",
                    "volume_percent": 80,
                    "mute": false,
                    "write_capable": true,
                    "owner_pid": 101,
                    "owner_application": "Player"
                }),
                &[],
            ),
            resource(
                "out1",
                "node",
                "seat",
                json!({
                    "is_stream": false,
                    "direction": "output",
                    "is_default": true,
                    "volume_percent": 70,
                    "mute": false,
                    "write_capable": false
                }),
                &[],
            ),
        ]
    };
    let audio_state = |revision: u64, read: bool, set_stream_volume: bool| {
        online_domain(
            "audio",
            revision,
            json!({
                "read": read,
                "set_stream_volume": set_stream_volume,
                "set_stream_mute": true,
                "set_route": true,
                "set_device_volume": true
            }),
            audio_resources(),
        )
    };
    let initial = audio_state(1, true, true);
    let (mut controller, shared) = controller_pair(FakeServices::new().with_state(initial.clone()));
    controller.open_page(PageId::Sound);
    let view = controller.render_current();
    assert!(matches!(
        control_availability(control(&view, "sound.stream.volume.s1")),
        Some(Availability::Enabled)
    ));
    let stream_action = field_model(&view, "sound.stream.volume.s1")
        .action_id
        .as_str()
        .to_string();
    controller.handle_event(event(
        "sound.route:output",
        UserEventKind::SelectionRequested {
            value: "out1".into(),
        },
    ));
    assert!(!controller.route_drafts.is_empty());

    // A resync drops the old projection and capabilities instead of rendering
    // stale audio facts as current.
    let mut resynced = initial;
    resynced.mark_resync("delta_buffer_overflow");
    shared.set_domain(resynced);
    assert!(controller.pump());
    assert!(controller.route_drafts.is_empty());
    let facts = AudioFacts::from_domain(&controller.domain("audio").unwrap());
    assert!(facts.nodes.is_empty());
    assert!(!facts.can_read);
    assert!(!facts.can_set_stream_volume);
    let view = controller.render_current();
    assert!(view.controls.iter().any(|candidate| {
        matches!(
            candidate,
            ControlModel::MessageBar(bar)
                if bar.status_title == "后台不可用"
                    && bar.action.as_ref().is_some_and(|action| {
                        action.id.as_str() == "reload:audio" && bar.body.contains("delta_buffer_overflow")
                    })
        )
    }));
    assert!(view
        .controls
        .iter()
        .all(|candidate| !candidate.control_id().as_str().starts_with("sound.")));
    controller.handle_event(event(
        &stream_action,
        UserEventKind::FieldEditRequested { value: "40".into() },
    ));
    assert!(shared.submissions().is_empty());

    // A fresh online projection restores audio controls.
    shared.set_domain(audio_state(2, true, true));
    assert!(controller.pump());
    let view = controller.render_current();
    assert!(matches!(
        control_availability(control(&view, "sound.stream.volume.s1")),
        Some(Availability::Enabled)
    ));

    // Revoking read permission while stale resources remain hides all audio
    // details and offers no executable write.
    shared.set_domain(audio_state(3, false, true));
    assert!(controller.pump());
    let facts = AudioFacts::from_domain(&controller.domain("audio").unwrap());
    assert_eq!(facts.nodes.len(), 2);
    assert!(!facts.can_read);
    let view = controller.render_current();
    assert!(view.controls.iter().any(|candidate| {
        matches!(
            candidate,
            ControlModel::MessageBar(bar)
                if bar.control_id.as_str() == "sound.read.revoked"
                    && bar.status_title == "音频读取许可已撤回"
                    && bar.action.as_ref().is_some_and(|action| {
                        action.id.as_str() == "reload:audio"
                    })
        )
    }));
    assert!(view.controls.iter().all(|candidate| {
        let id = candidate.control_id();
        let id = id.as_str();
        !id.starts_with("sound.stream.")
            && !id.starts_with("sound.route.")
            && !id.starts_with("sound.device.")
            && !id.starts_with("sound.app.")
    }));
    controller.handle_event(event(
        &stream_action,
        UserEventKind::FieldEditRequested { value: "40".into() },
    ));
    assert!(shared.submissions().is_empty());
    assert!(matches!(
        controller.row("audio.stream.volume:s1").status,
        RowStatus::Failed { ref code, .. } if code == "not_authorized"
    ));

    // With read restored but the stream-volume write capability closed, rows
    // stay visible as read-only and field edits submit nothing.
    shared.set_domain(audio_state(4, true, false));
    assert!(controller.pump());
    let view = controller.render_current();
    assert!(matches!(
        control_availability(control(&view, "sound.stream.volume.s1")),
        Some(Availability::ReadOnly { .. })
    ));
    assert!(matches!(
        control_availability(control(&view, "sound.app.volume.101:Player")),
        Some(Availability::ReadOnly { .. })
    ));
    controller.handle_event(event(
        &stream_action,
        UserEventKind::FieldEditRequested { value: "40".into() },
    ));
    assert!(shared.submissions().is_empty());
    assert!(matches!(
        controller.row("audio.stream.volume:s1").status,
        RowStatus::Failed { ref code, .. } if code == "not_authorized"
    ));
}

#[test]
fn wire_parsers_and_domain_state_resync_heartbeat() {
    let state = online_domain(
        "upower",
        1,
        json!({"read": true}),
        vec![
            resource(
                "summary",
                "power_summary",
                "system",
                json!({"on_battery": false, "lid_present": true}),
                &["lid_closed"],
            ),
            resource(
                "battery-0",
                "battery",
                "system",
                json!({"percentage": 82.5, "present": true, "state": "discharging"}),
                &[],
            ),
        ],
    );
    let facts = PowerFacts::from_domain(&state);
    let summary = facts.summary.as_ref().unwrap();
    assert_eq!(summary.on_battery, Some(false));
    assert_eq!(summary.lid_closed, None);
    assert_eq!(summary.lid_present, Some(true));
    assert_eq!(facts.batteries[0].percentage, Some(82.5));

    let account = AccountFacts::from_domain(&online_domain(
        "account_profile",
        1,
        json!({}),
        vec![resource(
            "account-1",
            "account",
            "login",
            json!({"user_name": "alice", "real_name": "Alice", "avatar_is_default": true}),
            &["avatar_path"],
        )],
    ));
    assert_eq!(
        account.profile.as_ref().unwrap().user_name.as_deref(),
        Some("alice")
    );
    assert!(!account.can_set_avatar);

    let volume = VolumeFacts::from_domain(&online_domain(
        "volume",
        1,
        json!({"mount": false, "unmount": false}),
        vec![resource(
            "block-1",
            "block",
            "system",
            json!({"label": "USB", "mounted": false, "write_capable": true, "unmount_capable": false}),
            &["fs_type"],
        )],
    ));
    assert_eq!(volume.blocks[0].fs_type, None);
    assert!(!volume.can_mount);
    assert!(volume.blocks[0].write_capable);

    let network = NetworkFacts::from_domain(&online_domain(
        "network",
        1,
        json!({"activate": true}),
        vec![],
    ));
    assert!(network.can_activate);
    assert!(!network.can_disconnect);

    // NetworkManager publishes numeric NMActiveConnectionState values; text
    // fixtures and the profile association field are parsed the same way.
    let parsed_network = NetworkFacts::from_domain(&online_domain(
        "network",
        1,
        json!({"activate": true}),
        vec![
            resource(
                "conn-numeric",
                "active_connection",
                "system",
                json!({"state": 2, "device": "device-1", "profile_id": "profile-1"}),
                &[],
            ),
            resource(
                "conn-activating",
                "active_connection",
                "system",
                json!({"state": 1, "device": "device-1", "profile": "profile-1"}),
                &[],
            ),
            resource(
                "conn-text",
                "active_connection",
                "system",
                json!({"state": "activated", "device": "device-2"}),
                &[],
            ),
        ],
    ));
    let numeric = parsed_network
        .active_connections
        .iter()
        .find(|connection| connection.id == "conn-numeric")
        .unwrap();
    assert_eq!(numeric.state.as_deref(), Some("activated"));
    assert!(numeric.is_activated());
    assert_eq!(numeric.profile.as_deref(), Some("profile-1"));
    let activating = parsed_network
        .active_connections
        .iter()
        .find(|connection| connection.id == "conn-activating")
        .unwrap();
    assert_eq!(activating.state.as_deref(), Some("activating"));
    assert!(!activating.is_activated());
    assert_eq!(activating.profile.as_deref(), Some("profile-1"));
    let text = parsed_network
        .active_connections
        .iter()
        .find(|connection| connection.id == "conn-text")
        .unwrap();
    assert!(text.is_activated());
    assert_eq!(text.profile, None);
    assert!(parsed_network.activation_profile_evidence());
    let without_connections = NetworkFacts::from_domain(&online_domain(
        "network",
        1,
        json!({"activate": true}),
        vec![resource(
            "device-1",
            "device",
            "system",
            json!({"name": "eth0"}),
            &[],
        )],
    ));
    assert!(!without_connections.activation_profile_evidence());

    let mut state = online_domain("network", 1, json!({"activate": true}), vec![]);
    assert_eq!(state.health(), Health::Online);
    assert!(state.is_online());
    let delta = snapshot_map(
        "network",
        "online",
        2,
        json!({"activate": true}),
        vec![],
        "login-gen-1",
        "source-gen-1",
    );
    assert!(matches!(
        state.apply_delta(&delta),
        luwe_services::client::ApplyOutcome::Applied
    ));
    assert_eq!(state.revision(), 2);
    let gap = snapshot_map(
        "network",
        "online",
        4,
        json!({"activate": true}),
        vec![],
        "login-gen-1",
        "source-gen-1",
    );
    assert!(matches!(
        state.apply_delta(&gap),
        luwe_services::client::ApplyOutcome::Resync("delta_gap")
    ));
    assert_eq!(state.health(), Health::Stale);
    assert!(!state.is_online());
    assert!(!state.write_capability("activate"));

    let mut heartbeat = online_domain("volume", 1, json!({}), vec![]);
    let base = luwe_services::util::monotonic_ns();
    let timeout = base + 30_000_000_001;
    assert!(!heartbeat.check_heartbeat(base));
    assert!(heartbeat.check_heartbeat(timeout));
    assert_eq!(heartbeat.health(), Health::Offline);
    assert!(!heartbeat.is_online());
    heartbeat.on_heartbeat(timeout + 2);
    assert_eq!(heartbeat.health(), Health::Offline);
    assert!(!heartbeat.is_online());
    let delta = snapshot_map(
        "volume",
        "online",
        2,
        json!({}),
        vec![],
        "login-gen-1",
        "source-gen-1",
    );
    assert!(matches!(
        heartbeat.apply_delta(&delta),
        luwe_services::client::ApplyOutcome::Applied
    ));
    assert_eq!(heartbeat.health(), Health::Online);
}

#[test]
fn preference_store_conflict_rollback_and_file_roundtrip() {
    assert!(validate_preference(keys::THEME, Some(&json!("light"))).is_ok());
    assert!(validate_preference(keys::THEME, Some(&json!("neon"))).is_err());
    assert!(validate_preference(keys::LANGUAGE, Some(&json!(""))).is_err());
    assert!(validate_preference(keys::DND_PLAN, Some(&json!({"enabled": true}))).is_err());

    let mut store = MemoryStore::new();
    assert_eq!(store.set(keys::THEME, Some(json!("dark")), 0), Ok(1));
    assert!(matches!(
        store.set(keys::THEME, Some(json!("light")), 0),
        Err(StoreError::Conflict {
            expected: 0,
            current: 1,
            ..
        })
    ));
    assert_eq!(store.get(keys::THEME), Some(json!("dark")));
    assert_eq!(store.revision(), 1);

    let path = std::env::temp_dir().join(format!(
        "luwe-settings-store-{}-{}.json",
        std::process::id(),
        luwe_services::util::monotonic_ns()
    ));
    {
        let mut file_store = FileStore::open(&path).unwrap();
        assert_eq!(
            file_store.set(keys::ACCENT_COLOR, Some(json!("teal")), 0),
            Ok(1)
        );
        assert!(matches!(
            file_store.set(keys::ACCENT_COLOR, Some(json!("red")), 0),
            Err(StoreError::Conflict { .. })
        ));
        assert_eq!(file_store.revision(), 1);
    }
    let reopened = FileStore::open(&path).unwrap();
    assert_eq!(reopened.revision(), 1);
    assert_eq!(reopened.get(keys::ACCENT_COLOR), Some(json!("teal")));
    std::fs::remove_file(&path).unwrap();
    let _ = std::fs::remove_file(path.with_file_name(format!(
        "{}.lock",
        path.file_name().unwrap().to_string_lossy()
    )));

    // Two open stores share a revision lineage: the second must reload under
    // the lock and reject a stale expected revision without clobbering A.
    let shared_path = temp_path("two-instances");
    let mut first = FileStore::open(&shared_path).unwrap();
    let mut second = FileStore::open(&shared_path).unwrap();
    assert_eq!(first.set(keys::THEME, Some(json!("dark")), 0), Ok(1));
    assert!(matches!(
        second.set(keys::THEME, Some(json!("light")), 0),
        Err(StoreError::Conflict {
            expected: 0,
            current: 1,
            ..
        })
    ));
    let on_disk = FileStore::open(&shared_path).unwrap();
    assert_eq!(on_disk.revision(), 1);
    assert_eq!(on_disk.get(keys::THEME), Some(json!("dark")));
    assert_eq!(second.set(keys::THEME, Some(json!("light")), 1), Ok(2));
    let on_disk = FileStore::open(&shared_path).unwrap();
    assert_eq!(on_disk.revision(), 2);
    assert_eq!(on_disk.get(keys::THEME), Some(json!("light")));
    std::fs::remove_file(&shared_path).unwrap();
    let _ = std::fs::remove_file(shared_path.with_file_name(format!(
        "{}.lock",
        shared_path.file_name().unwrap().to_string_lossy()
    )));

    // Persistence failure after mutation must roll back the published revision.
    let rollback_dir = temp_path("rollback-dir");
    std::fs::create_dir_all(&rollback_dir).unwrap();
    let rollback_path = rollback_dir.join("preferences.json");
    let mut rolling = FileStore::open(&rollback_path).unwrap();
    assert_eq!(rolling.set(keys::THEME, Some(json!("dark")), 0), Ok(1));
    std::fs::set_permissions(&rollback_dir, std::fs::Permissions::from_mode(0o555)).unwrap();
    assert!(matches!(
        rolling.set(keys::THEME, Some(json!("light")), 1),
        Err(StoreError::Io(_))
    ));
    assert_eq!(rolling.revision(), 1);
    assert_eq!(rolling.get(keys::THEME), Some(json!("dark")));
    std::fs::set_permissions(&rollback_dir, std::fs::Permissions::from_mode(0o755)).unwrap();
    let on_disk = FileStore::open(&rollback_path).unwrap();
    assert_eq!(on_disk.revision(), 1);
    assert_eq!(on_disk.get(keys::THEME), Some(json!("dark")));
    std::fs::remove_dir_all(&rollback_dir).unwrap();

    // Corrupt startup state is an explicit error, not a silent MemoryStore
    // fallback that would lose later-login defaults.
    let corrupt_path = temp_path("corrupt");
    std::fs::write(&corrupt_path, b"{not json").unwrap();
    assert!(matches!(
        FileStore::open(&corrupt_path),
        Err(StoreError::Io(_))
    ));
    std::fs::remove_file(&corrupt_path).unwrap();
    let mut unavailable = UnavailableStore::new("store startup failed");
    assert_eq!(unavailable.revision(), 0);
    assert!(matches!(
        unavailable.set(keys::THEME, Some(json!("dark")), 0),
        Err(StoreError::Io(_))
    ));

    // Persistent login sessions keep their revision and explicit null values
    // across reopen, without falling back to a newer or older default.
    let defaults_path = temp_path("defaults-file");
    let session_path = temp_path("session-file");
    let mut default_seed = FileStore::open(&defaults_path).unwrap();
    assert_eq!(default_seed.set(keys::THEME, Some(json!("dark")), 0), Ok(1));
    drop(default_seed);
    // Session publishes the login-effective value when the login starts.
    let mut session_seed = FileStore::open(&session_path).unwrap();
    assert_eq!(session_seed.set(keys::THEME, Some(json!("dark")), 0), Ok(1));
    drop(session_seed);
    let mut prefs = SettingsPreferences::new(
        Box::new(FileStore::open(&defaults_path).unwrap()),
        Box::new(FileStore::open(&session_path).unwrap()),
    );
    assert_eq!(prefs.revision(SaveScope::LoginOnly), 1);
    assert_eq!(prefs.effective(keys::THEME), Some(json!("dark")));
    assert_eq!(
        prefs.save(SaveScope::LoginOnly, keys::THEME, Some(json!("light")), 1,),
        Ok(2)
    );
    assert_eq!(prefs.effective(keys::THEME), Some(json!("light")));
    assert_eq!(
        prefs.save(SaveScope::LoginOnly, keys::THEME, None, 2),
        Ok(3)
    );
    assert_eq!(
        prefs.get(SaveScope::LoginOnly, keys::THEME),
        Some(Json::Null)
    );
    assert_eq!(
        prefs.get(SaveScope::Default, keys::THEME),
        Some(json!("dark"))
    );
    assert_eq!(prefs.effective(keys::THEME), None);
    drop(prefs);

    let reopened_prefs = SettingsPreferences::new(
        Box::new(FileStore::open(&defaults_path).unwrap()),
        Box::new(FileStore::open(&session_path).unwrap()),
    );
    assert_eq!(reopened_prefs.revision(SaveScope::LoginOnly), 3);
    assert_eq!(reopened_prefs.revision(SaveScope::Default), 1);
    assert_eq!(
        reopened_prefs.get(SaveScope::LoginOnly, keys::THEME),
        Some(Json::Null)
    );
    assert_eq!(
        reopened_prefs.get(SaveScope::Default, keys::THEME),
        Some(json!("dark"))
    );
    assert_eq!(reopened_prefs.effective(keys::THEME), None);
    for path in [&defaults_path, &session_path] {
        std::fs::remove_file(path).unwrap();
        let _ = std::fs::remove_file(path.with_file_name(format!(
            "{}.lock",
            path.file_name().unwrap().to_string_lossy()
        )));
    }

    let mut prefs =
        SettingsPreferences::new(Box::new(MemoryStore::new()), Box::new(MemoryStore::new()));
    assert_eq!(
        prefs.save_many(
            SaveScope::LoginOnly,
            &[
                (keys::LANGUAGE.to_string(), Some(json!("en-US"))),
                (keys::REGION.to_string(), Some(json!("US"))),
                (keys::DISPLAY_TIME_ZONE.to_string(), Some(json!("UTC"))),
                (keys::DATE_FORMAT.to_string(), Some(json!("short"))),
            ],
            0,
        ),
        Ok(1)
    );
    assert_eq!(prefs.effective(keys::LANGUAGE), Some(json!("en-US")));
    assert_eq!(prefs.revision(SaveScope::Default), 0);
    assert!(matches!(
        prefs.save_many(
            SaveScope::LoginOnly,
            &[(keys::LANGUAGE.to_string(), Some(json!("en-US")))],
            0,
        ),
        Err(StoreError::Conflict { .. })
    ));
    assert_eq!(prefs.revision(SaveScope::LoginOnly), 1);
    assert!(matches!(
        prefs.save(SaveScope::LoginOnly, keys::THEME, Some(json!("neon")), 1,),
        Err(StoreError::Invalid(_))
    ));
    assert_eq!(prefs.revision(SaveScope::LoginOnly), 1);

    // Without a formal Session client, login-only reads and writes present the
    // scope as unavailable instead of falling back to later-login defaults.
    let mut defaults = MemoryStore::new();
    assert_eq!(defaults.set(keys::THEME, Some(json!("dark")), 0), Ok(1));
    let mut unavailable_prefs =
        SettingsPreferences::without_session(Box::new(defaults), "缺少 Session 登录有效上下文接口");
    assert_eq!(
        unavailable_prefs.login_context_unavailable(),
        Some("缺少 Session 登录有效上下文接口")
    );
    assert_eq!(unavailable_prefs.effective(keys::THEME), None);
    assert_eq!(unavailable_prefs.revision(SaveScope::LoginOnly), 0);
    assert_eq!(unavailable_prefs.effective_dnd_plan(), None);
    assert!(matches!(
        unavailable_prefs.save(SaveScope::LoginOnly, keys::THEME, Some(json!("light")), 0),
        Err(StoreError::Unavailable(_))
    ));
    assert_eq!(
        unavailable_prefs.save(SaveScope::Default, keys::THEME, Some(json!("light")), 1),
        Ok(2)
    );
}

#[test]
fn controller_notice_and_reload_failure_are_reported() {
    let mut fake = FakeServices::new();
    fake.fail_reload(Some(ServicesError::Unavailable("bus down".into())));
    let (mut controller, shared) = controller_pair(fake);
    controller.reload_domain("network");
    assert!(controller.notice.as_deref().unwrap().contains("bus down"));
    shared.push_service_unavailable("services gone");
    assert!(controller.pump());
    assert_eq!(
        controller.service_unavailable.as_deref(),
        Some("services gone")
    );
    let view = controller.render_current();
    assert!(view.controls.iter().any(|control| {
        matches!(
            control,
            ControlModel::MessageBar(bar) if bar.status_title == "后台服务不可用"
        )
    }));
}

#[test]
fn pages_group_controls_into_titled_cards_without_losing_order() {
    let mut controller = controller_with_services(Box::new(OfflineServices::new("grouping-test")));
    for page in PageId::ALL {
        controller.open_page(page);
        let view = controller.render_current();
        let sections = presentation::page_sections(view.page, &view.controls);
        let mut keys = BTreeSet::new();
        let mut row_ids = Vec::new();
        for group in &sections.groups {
            assert!(!group.title.trim().is_empty(), "{}", page.id());
            assert!(!group.rows.is_empty(), "{}", page.id());
            assert!(
                keys.insert(group.key.clone()),
                "duplicate group key {} on {}",
                group.key,
                page.id()
            );
            for row in &group.rows {
                if row.layout == RowLayout::SplitAction {
                    let title = row.title.as_deref().unwrap_or("").trim();
                    let scope = row.scope.as_deref().unwrap_or("").trim();
                    assert!(!title.is_empty(), "{}", row.control_id);
                    assert!(!scope.is_empty(), "{}", row.control_id);
                    if let ControlModel::Button(button) = &row.control {
                        assert_ne!(
                            title,
                            button.label.trim(),
                            "host row copy duplicates SDK label: {}",
                            row.control_id
                        );
                    }
                }
            }
            row_ids.extend(group.rows.iter().map(|row| row.control_id.clone()));
        }
        let expected = view
            .controls
            .iter()
            .filter(|control| !matches!(control, ControlModel::ConfirmationDialog(_)))
            .map(|control| control.control_id().as_str().to_string())
            .collect::<Vec<_>>();
        assert_eq!(row_ids, expected, "{}", page.id());
        assert!(sections.dialog.is_none(), "{}", page.id());
    }

    let titles_for = |controller: &mut SettingsController, page: PageId| {
        controller.open_page(page);
        let view = controller.render_current();
        presentation::page_sections(view.page, &view.controls)
            .groups
            .into_iter()
            .map(|group| group.title)
            .collect::<Vec<_>>()
    };
    assert_eq!(
        titles_for(&mut controller, PageId::AccountSeats),
        vec!["账号资料", "登录与安全", "席位与下次登录"]
    );
    assert_eq!(
        titles_for(&mut controller, PageId::DisplayLayout),
        vec!["布局与试用", "显示背光", "布局候选"]
    );
    assert_eq!(
        titles_for(&mut controller, PageId::Input),
        vec!["键盘布局", "快捷键与输入法", "设备偏好"]
    );
    assert_eq!(
        titles_for(&mut controller, PageId::PowerStorage),
        vec!["供电与电池", "超时", "节能档位", "挂起", "存储卷"]
    );
    assert_eq!(
        titles_for(&mut controller, PageId::NotificationsPrivacy),
        vec!["勿扰计划", "手动勿扰", "锁屏", "最近文件历史", "通知偏好"]
    );
    assert_eq!(
        titles_for(&mut controller, PageId::LanguageTime),
        vec!["个人区域偏好", "整机设置"]
    );
    assert_eq!(
        titles_for(&mut controller, PageId::Accessibility),
        vec!["视觉偏好", "放大与屏幕阅读器"]
    );
}

#[test]
fn app_volume_rows_group_by_application_and_keep_partial_failures() {
    let controls = vec![
        field_control(
            "sound.device.volume.out1",
            "sound.device.volume:out1",
            "设备音量 · 扬声器",
            Some("%"),
            Some("共享设备 · 整机"),
            Some("70"),
            Availability::Enabled,
            None,
        ),
        field_control(
            "sound.app.volume.101:Player",
            "sound.app.volume:101:Player",
            "应用音量 · Player（PID 101，2 条流）",
            Some("%"),
            Some("仅此登录 · 整组应用音量"),
            Some("70"),
            Availability::Enabled,
            Some(
                "仅此登录 · PID 101 · 2 条流（可写 2）；各流实际值：s1: 80%、s2: 60%；s1 已生效：80%；s2 已拒绝（本次申请 40%；上次确认 60%）：not_authorized"
                    .into(),
            ),
        ),
        field_control(
            "sound.stream.volume.s1",
            "sound.stream.volume:s1",
            "Player · 流 s1",
            Some("%"),
            Some("仅此登录 · 应用音量"),
            Some("80"),
            Availability::Enabled,
            None,
        ),
        switch_control(
            "sound.stream.mute.s2",
            "sound.stream.mute:s2",
            "Player · 静音（流 s2）",
            true,
            Availability::Enabled,
            BusinessStatus::Idle,
            None,
        ),
        field_control(
            "sound.app.volume.102:Player",
            "sound.app.volume:102:Player",
            "应用音量 · Player（PID 102，1 条流）",
            Some("%"),
            Some("仅此登录 · 整组应用音量"),
            Some("50"),
            Availability::Enabled,
            None,
        ),
        field_control(
            "sound.stream.volume.s3",
            "sound.stream.volume:s3",
            "Player · 流 s3",
            Some("%"),
            Some("仅此登录 · 应用音量"),
            Some("50"),
            Availability::Enabled,
            None,
        ),
        field_control(
            "sound.stream.unattributed.u1",
            "readonly:sound.stream.unattributed.u1",
            "未归属音频流 · u1",
            None,
            Some("仅此登录 · 只读"),
            Some("30%"),
            Availability::ReadOnly {
                reason: "只读".into(),
            },
            None,
        ),
    ];
    let outcomes = BTreeMap::from([
        (
            "sound.app.volume.101:Player".to_string(),
            RowOutcome {
                target: "sound.app.volume.101:Player".into(),
                scope: "仅此登录 · 整组应用音量".into(),
                kind: RowOutcomeKind::PartialFailure,
            },
        ),
        (
            "sound.stream.volume.s1".to_string(),
            RowOutcome {
                target: "sound.stream.volume.s1".into(),
                scope: "仅此登录 · 应用音量".into(),
                kind: RowOutcomeKind::Confirmed,
            },
        ),
        (
            "sound.stream.volume.s2".to_string(),
            RowOutcome {
                target: "sound.stream.volume.s2".into(),
                scope: "仅此登录 · 应用音量".into(),
                kind: RowOutcomeKind::Rejected,
            },
        ),
    ]);
    let sections = presentation::page_sections_with_outcomes(PageId::Sound, &controls, &outcomes);
    let titles = sections
        .groups
        .iter()
        .map(|group| group.title.as_str())
        .collect::<Vec<_>>();
    assert_eq!(
        titles,
        vec![
            "设备主音量",
            "应用音量 · Player（PID 101）",
            "应用音量 · Player（PID 102）",
            "未归属音频流",
        ]
    );
    assert_eq!(
        sections.groups[1]
            .rows
            .iter()
            .map(|row| row.control_id.as_str())
            .collect::<Vec<_>>(),
        vec![
            "sound.app.volume.101:Player",
            "sound.stream.volume.s1",
            "sound.stream.mute.s2",
        ]
    );
    assert_eq!(
        sections.groups[2]
            .rows
            .iter()
            .map(|row| row.control_id.as_str())
            .collect::<Vec<_>>(),
        vec!["sound.app.volume.102:Player", "sound.stream.volume.s3"]
    );
    let partial = &sections.groups[1].rows[0];
    assert_eq!(
        (partial.state, partial.state_text),
        (RowVisualState::PartialFailure, Some("部分失败"))
    );
}

#[test]
fn group_badge_folds_only_the_same_whole_group_request() {
    let resources = vec![
        resource(
            "s1",
            "node",
            "login",
            json!({
                "is_stream": true,
                "direction": "output",
                "volume_percent": 80,
                "mute": false,
                "write_capable": true,
                "owner_pid": 101,
                "owner_application": "Player"
            }),
            &[],
        ),
        resource(
            "s2",
            "node",
            "login",
            json!({
                "is_stream": true,
                "direction": "output",
                "volume_percent": 60,
                "mute": false,
                "write_capable": true,
                "owner_pid": 101,
                "owner_application": "Player"
            }),
            &[],
        ),
    ];
    let capabilities = json!({
        "read": true,
        "set_stream_volume": true,
        "set_stream_mute": true,
        "set_device_volume": true,
        "set_route": true
    });
    let fake = FakeServices::new().with_state(online_domain(
        "audio",
        1,
        capabilities.clone(),
        resources.clone(),
    ));
    let (mut controller, shared) = controller_pair(fake);
    controller.open_page(PageId::Sound);

    let group_outcome = |controller: &SettingsController| {
        let view = controller.render_current();
        let sections = presentation::page_sections_for_view(&view);
        let group_row = sections
            .groups
            .iter()
            .flat_map(|group| group.rows.iter())
            .find(|row| row.control_id == "sound.app.volume.101:Player")
            .expect("group row");
        (
            group_row.state,
            group_row.state_text,
            group_row.outcome.clone(),
        )
    };
    assert_eq!(
        group_outcome(&controller),
        (RowVisualState::Default, None, None)
    );

    let view = controller.render_current();
    let stream_action = field_model(&view, "sound.stream.volume.s1")
        .action_id
        .as_str()
        .to_string();
    controller.handle_event(event(
        &stream_action,
        UserEventKind::FieldEditRequested { value: "40".into() },
    ));
    assert_eq!(shared.submissions().len(), 1);
    let mut updated = resources.clone();
    updated[0]["fields"]["volume_percent"] = json!(40);
    shared.set_domain(online_domain(
        "audio",
        2,
        capabilities.clone(),
        updated.clone(),
    ));
    assert!(controller.pump());
    assert!(matches!(
        controller.row("audio.stream.volume:s1").status,
        RowStatus::Confirmed { ref value } if value == "40%"
    ));
    // An independent stream write must not be folded into the whole-group
    // badge; the per-stream row still carries its own receipt.
    assert_eq!(
        group_outcome(&controller),
        (RowVisualState::Default, None, None),
        "independent stream success must not mark the whole group effective"
    );
    let independent_view = controller.render_current();
    let sections = presentation::page_sections_for_view(&independent_view);
    let stream_row = sections
        .groups
        .iter()
        .flat_map(|group| group.rows.iter())
        .find(|row| row.control_id == "sound.stream.volume.s1")
        .expect("stream row");
    assert_eq!(
        (stream_row.state, stream_row.state_text),
        (RowVisualState::Success, Some("已生效")),
        "the per-stream row still carries its own receipt"
    );

    // Submitting the whole-group row tags both streams with one request id;
    // only that same request is folded into the group badge.
    let group_action = field_model(&independent_view, "sound.app.volume.101:Player")
        .action_id
        .as_str()
        .to_string();
    controller.handle_event(event(
        &group_action,
        UserEventKind::FieldEditRequested { value: "40".into() },
    ));
    let submissions = shared.submissions();
    assert_eq!(submissions.len(), 3);
    let s2_submission = submissions
        .iter()
        .find(|submission| submission.targets[0].id == "s2")
        .unwrap()
        .clone();
    assert!(matches!(group_outcome(&controller).1, Some("正在提交")));

    // One stream confirms, the other is rejected: the partial failure comes
    // from the same whole-group request and stays on the group badge, while
    // the helper text keeps each stream's actual value and failure reason.
    shared.push_action(result_for(
        &s2_submission,
        "rejected",
        None,
        Some("not_authorized"),
        Some("backend refused"),
    ));
    let mut group_updated = updated.clone();
    group_updated[0]["fields"]["volume_percent"] = json!(40);
    shared.set_domain(online_domain(
        "audio",
        3,
        capabilities.clone(),
        group_updated.clone(),
    ));
    assert!(controller.pump());
    assert!(matches!(
        controller.row("audio.stream.volume:s1").status,
        RowStatus::Confirmed { ref value } if value == "40%"
    ));
    assert!(matches!(
        controller.row("audio.stream.volume:s2").status,
        RowStatus::Rejected { ref code, .. } if code == "not_authorized"
    ));
    assert_eq!(
        group_outcome(&controller),
        (
            RowVisualState::PartialFailure,
            Some("部分失败"),
            Some(RowOutcome {
                target: "sound.app.volume.101:Player".into(),
                scope: "仅此登录 · 整组应用音量".into(),
                kind: RowOutcomeKind::PartialFailure,
            })
        )
    );
    let partial_view = controller.render_current();
    let helper = field_model(&partial_view, "sound.app.volume.101:Player")
        .helper_text
        .as_deref()
        .unwrap();
    assert!(helper.contains("s1: 40%"));
    assert!(helper.contains("s2: 60%"));
    assert!(helper.contains("已拒绝（本次申请 40%；上次确认 60%）：not_authorized/backend refused"));

    // A later independent write on one stream still must not turn the whole
    // group badge into "已生效"; the group request's partial failure remains.
    controller.handle_event(event(
        &stream_action,
        UserEventKind::FieldEditRequested { value: "20".into() },
    ));
    let mut reupdated = updated.clone();
    reupdated[0]["fields"]["volume_percent"] = json!(20);
    shared.set_domain(online_domain("audio", 4, capabilities, reupdated));
    assert!(controller.pump());
    assert!(matches!(
        controller.row("audio.stream.volume:s1").status,
        RowStatus::Confirmed { ref value } if value == "20%"
    ));
    assert_eq!(
        group_outcome(&controller),
        (RowVisualState::Default, None, None),
        "independent stream write after a group request supersedes the group badge"
    );
}

#[test]
fn group_badge_does_not_upgrade_when_a_failed_stream_loses_write_capability() {
    let resources = vec![
        resource(
            "s1",
            "node",
            "login",
            json!({
                "is_stream": true,
                "direction": "output",
                "volume_percent": 80,
                "mute": false,
                "write_capable": true,
                "owner_pid": 101,
                "owner_application": "Player"
            }),
            &[],
        ),
        resource(
            "s2",
            "node",
            "login",
            json!({
                "is_stream": true,
                "direction": "output",
                "volume_percent": 60,
                "mute": false,
                "write_capable": true,
                "owner_pid": 101,
                "owner_application": "Player"
            }),
            &[],
        ),
    ];
    let capabilities = json!({
        "read": true,
        "set_stream_volume": true,
        "set_stream_mute": true,
        "set_device_volume": true,
        "set_route": true
    });
    let fake = FakeServices::new().with_state(online_domain(
        "audio",
        1,
        capabilities.clone(),
        resources.clone(),
    ));
    let (mut controller, shared) = controller_pair(fake);
    controller.open_page(PageId::Sound);

    let group_outcome = |controller: &SettingsController| {
        let view = controller.render_current();
        let sections = presentation::page_sections_for_view(&view);
        sections
            .groups
            .iter()
            .flat_map(|group| group.rows.iter())
            .find(|row| row.control_id == "sound.app.volume.101:Player")
            .map(|row| (row.state, row.state_text))
            .expect("group row")
    };

    let view = controller.render_current();
    let group_action = field_model(&view, "sound.app.volume.101:Player")
        .action_id
        .as_str()
        .to_string();
    controller.handle_event(event(
        &group_action,
        UserEventKind::FieldEditRequested { value: "40".into() },
    ));
    let submissions = shared.submissions();
    assert_eq!(submissions.len(), 2);
    let s2_submission = submissions
        .iter()
        .find(|submission| submission.targets[0].id == "s2")
        .unwrap()
        .clone();

    // s1 confirms and s2 is rejected under the same whole-group request.
    shared.push_action(result_for(
        &s2_submission,
        "rejected",
        None,
        Some("not_authorized"),
        Some("backend refused"),
    ));
    let mut updated = resources.clone();
    updated[0]["fields"]["volume_percent"] = json!(40);
    shared.set_domain(online_domain(
        "audio",
        2,
        capabilities.clone(),
        updated.clone(),
    ));
    assert!(controller.pump());
    assert_eq!(
        group_outcome(&controller),
        (RowVisualState::PartialFailure, Some("部分失败"))
    );

    // Revoking only the failed stream's write capability shrinks the current
    // writable set, but must not upgrade the old request to success.
    let mut revoked = updated.clone();
    revoked[1]["fields"]["write_capable"] = json!(false);
    shared.set_domain(online_domain("audio", 3, capabilities, revoked));
    assert!(controller.pump());
    assert_eq!(
        group_outcome(&controller),
        (RowVisualState::PartialFailure, Some("部分失败")),
        "a permission revocation must not upgrade the whole request to success"
    );
    let view = controller.render_current();
    let helper = field_model(&view, "sound.app.volume.101:Player")
        .helper_text
        .as_deref()
        .unwrap();
    assert!(helper.contains("s2: 60%"));
    assert!(helper.contains("已拒绝（本次申请 40%；上次确认 60%）：not_authorized/backend refused"));
}

#[test]
fn group_badge_keeps_both_receipts_when_queued_invalid_stream_input_arrives_mid_group_request() {
    let resources = vec![
        resource(
            "s1",
            "node",
            "login",
            json!({
                "is_stream": true,
                "direction": "output",
                "volume_percent": 80,
                "mute": false,
                "write_capable": true,
                "owner_pid": 101,
                "owner_application": "Player"
            }),
            &[],
        ),
        resource(
            "s2",
            "node",
            "login",
            json!({
                "is_stream": true,
                "direction": "output",
                "volume_percent": 60,
                "mute": false,
                "write_capable": true,
                "owner_pid": 101,
                "owner_application": "Player"
            }),
            &[],
        ),
    ];
    let capabilities = json!({
        "read": true,
        "set_stream_volume": true,
        "set_stream_mute": true,
        "set_device_volume": true,
        "set_route": true
    });
    let fake = FakeServices::new().with_state(online_domain(
        "audio",
        1,
        capabilities.clone(),
        resources.clone(),
    ));
    let (mut controller, shared) = controller_pair(fake);
    controller.open_page(PageId::Sound);

    let group_outcome = |controller: &SettingsController| {
        let view = controller.render_current();
        let sections = presentation::page_sections_for_view(&view);
        sections
            .groups
            .iter()
            .flat_map(|group| group.rows.iter())
            .find(|row| row.control_id == "sound.app.volume.101:Player")
            .map(|row| (row.state, row.state_text))
            .expect("group row")
    };

    let view = controller.render_current();
    let group_action = field_model(&view, "sound.app.volume.101:Player")
        .action_id
        .as_str()
        .to_string();
    let stream_action = field_model(&view, "sound.stream.volume.s1")
        .action_id
        .as_str()
        .to_string();
    controller.handle_event(event(
        &group_action,
        UserEventKind::FieldEditRequested { value: "40".into() },
    ));
    let submissions = shared.submissions();
    assert_eq!(submissions.len(), 2);
    let group_request = controller
        .row("audio.app.volume:101:Player")
        .group_request
        .expect("group request id");
    let s1_request_id = controller
        .row("audio.stream.volume:s1")
        .pending
        .as_ref()
        .expect("in-flight stream request")
        .request_id
        .clone();

    // The invalid single-stream input is queued in the same batch as the
    // whole-group submit; it must not overwrite the in-flight stream request
    // or detach it from the group badge.
    controller.handle_event(event(
        &stream_action,
        UserEventKind::FieldEditRequested {
            value: "abc".into(),
        },
    ));
    assert_eq!(shared.submissions().len(), 2);
    let s1_row = controller.row("audio.stream.volume:s1");
    assert_eq!(
        s1_row
            .pending
            .as_ref()
            .map(|pending| pending.request_id.as_str()),
        Some(s1_request_id.as_str())
    );
    assert!(matches!(
        s1_row.status,
        RowStatus::Submitting { ref requested } if requested == "40%"
    ));
    assert_eq!(
        s1_row.group_request.as_deref(),
        Some(group_request.as_str())
    );
    assert_eq!(
        group_outcome(&controller),
        (RowVisualState::Waiting, Some("正在提交"))
    );
    let pending_view = controller.render_current();
    let stream_helper = field_model(&pending_view, "sound.stream.volume.s1")
        .helper_text
        .as_deref()
        .unwrap_or_default();
    assert!(
        stream_helper.contains("音量必须是 0–100 的整数"),
        "invalid queued input must keep a correctable hint beside the stream field: {stream_helper}"
    );
    let sections = presentation::page_sections_for_view(&pending_view);
    let stream_row = sections
        .groups
        .iter()
        .flat_map(|group| group.rows.iter())
        .find(|row| row.control_id == "sound.stream.volume.s1")
        .expect("stream row");
    assert_eq!(
        (stream_row.state, stream_row.state_text),
        (RowVisualState::Waiting, Some("正在提交")),
        "the validation hint must coexist with the in-flight stream state"
    );

    // Both valid receipts still confirm, and the independent invalid input is
    // not folded into the group badge.
    for submission in &submissions {
        shared.push_action(result_for(submission, "applied", Some(1), None, None));
    }
    let mut updated = resources.clone();
    updated[0]["fields"]["volume_percent"] = json!(40);
    updated[1]["fields"]["volume_percent"] = json!(40);
    shared.set_domain(online_domain(
        "audio",
        2,
        capabilities.clone(),
        updated.clone(),
    ));
    assert!(controller.pump());
    assert!(matches!(
        controller.row("audio.stream.volume:s1").status,
        RowStatus::Confirmed { ref value } if value == "40%"
    ));
    assert!(matches!(
        controller.row("audio.stream.volume:s2").status,
        RowStatus::Confirmed { ref value } if value == "40%"
    ));
    assert_eq!(
        group_outcome(&controller),
        (RowVisualState::Success, Some("已生效"))
    );
    let confirmed_view = controller.render_current();
    let stream_helper = field_model(&confirmed_view, "sound.stream.volume.s1")
        .helper_text
        .as_deref()
        .unwrap_or_default();
    assert!(
        stream_helper.contains("音量必须是 0–100 的整数"),
        "receipts must not wipe the uncorrected validation hint: {stream_helper}"
    );
    let helper = field_model(&confirmed_view, "sound.app.volume.101:Player")
        .helper_text
        .as_deref()
        .unwrap();
    assert!(!helper.contains("部分失败"));
    assert!(!helper.contains("invalid_field"));

    // Submitting a valid value on the stream row corrects the draft and
    // clears the hint.
    controller.handle_event(event(
        &stream_action,
        UserEventKind::FieldEditRequested { value: "50".into() },
    ));
    let submissions = shared.submissions();
    assert_eq!(submissions.len(), 3);
    let corrected_view = controller.render_current();
    let stream_helper = field_model(&corrected_view, "sound.stream.volume.s1")
        .helper_text
        .as_deref()
        .unwrap_or_default();
    assert!(
        !stream_helper.contains("音量必须是 0–100 的整数"),
        "a valid stream write must clear the validation hint: {stream_helper}"
    );
    let correction = submissions[2].clone();
    shared.push_action(result_for(&correction, "applied", Some(2), None, None));
    let mut corrected = updated;
    corrected[0]["fields"]["volume_percent"] = json!(50);
    shared.set_domain(online_domain("audio", 3, capabilities, corrected));
    assert!(controller.pump());
    assert!(matches!(
        controller.row("audio.stream.volume:s1").status,
        RowStatus::Confirmed { ref value } if value == "50%"
    ));
}

#[test]
fn stream_validation_hint_does_not_leak_to_reused_stream_id() {
    let capabilities = json!({
        "read": true,
        "set_stream_volume": true,
        "set_stream_mute": true,
        "set_device_volume": true,
        "set_route": true
    });
    let stream = |id: &str, pid: u64, application: &str, volume: i64| {
        resource(
            id,
            "node",
            "login",
            json!({
                "is_stream": true,
                "direction": "output",
                "volume_percent": volume,
                "mute": false,
                "write_capable": true,
                "owner_pid": pid,
                "owner_application": application
            }),
            &[],
        )
    };

    for reuse_in_same_pump in [false, true] {
        let resources = vec![
            stream("s1", 101, "Player", 80),
            stream("s2", 101, "Player", 60),
        ];
        let fake = FakeServices::new().with_state(online_domain(
            "audio",
            1,
            capabilities.clone(),
            resources.clone(),
        ));
        let (mut controller, shared) = controller_pair(fake);
        controller.open_page(PageId::Sound);

        let group_outcome = |controller: &SettingsController| {
            let view = controller.render_current();
            let sections = presentation::page_sections_for_view(&view);
            sections
                .groups
                .iter()
                .flat_map(|group| group.rows.iter())
                .find(|row| row.control_id == "sound.app.volume.101:Player")
                .map(|row| (row.state, row.state_text))
                .expect("group row")
        };

        let view = controller.render_current();
        let group_action = field_model(&view, "sound.app.volume.101:Player")
            .action_id
            .as_str()
            .to_string();
        let stream_action = field_model(&view, "sound.stream.volume.s1")
            .action_id
            .as_str()
            .to_string();
        controller.handle_event(event(
            &group_action,
            UserEventKind::FieldEditRequested { value: "40".into() },
        ));
        let submissions = shared.submissions();
        assert_eq!(submissions.len(), 2);
        controller.handle_event(event(
            &stream_action,
            UserEventKind::FieldEditRequested {
                value: "abc".into(),
            },
        ));
        assert_eq!(shared.submissions().len(), 2);

        for submission in &submissions {
            shared.push_action(result_for(submission, "applied", Some(1), None, None));
        }
        let mut updated = resources.clone();
        updated[0]["fields"]["volume_percent"] = json!(40);
        updated[1]["fields"]["volume_percent"] = json!(40);
        shared.set_domain(online_domain(
            "audio",
            2,
            capabilities.clone(),
            updated.clone(),
        ));
        assert!(controller.pump());
        assert_eq!(
            group_outcome(&controller),
            (RowVisualState::Success, Some("已生效"))
        );
        let confirmed_view = controller.render_current();
        let stream_helper = field_model(&confirmed_view, "sound.stream.volume.s1")
            .helper_text
            .as_deref()
            .unwrap_or_default();
        assert!(
            stream_helper.contains("音量必须是 0–100 的整数"),
            "precondition: the uncorrected hint survives the receipts: {stream_helper}"
        );

        let removed = vec![updated[1].clone()];
        let reused = vec![stream("s1", 202, "Recorder", 35), updated[1].clone()];
        if reuse_in_same_pump {
            shared.set_domain(online_domain("audio", 3, capabilities.clone(), removed));
            shared.set_domain(online_domain("audio", 4, capabilities.clone(), reused));
            assert!(controller.pump());
        } else {
            shared.set_domain(online_domain("audio", 3, capabilities.clone(), removed));
            assert!(controller.pump());
            shared.set_domain(online_domain("audio", 4, capabilities.clone(), reused));
            assert!(controller.pump());
        }

        let reused_view = controller.render_current();
        let reused_field = field_model(&reused_view, "sound.stream.volume.s1");
        assert_eq!(reused_field.value.as_deref(), Some("35"));
        let reused_helper = reused_field.helper_text.as_deref().unwrap_or_default();
        assert!(
            reused_helper.contains("PID 202"),
            "the reused stream field must show its own attribution: {reused_helper}"
        );
        assert!(
            !reused_helper.contains("输入有误")
                && !reused_helper.contains("音量必须是 0–100 的整数"),
            "a reused node id must not inherit the removed stream's validation hint: {reused_helper}"
        );
        assert!(controller
            .row("audio.stream.volume:s1")
            .validation_error
            .is_none());
    }
}

#[test]
fn combined_row_outcome_folds_child_statuses_by_severity() {
    assert_eq!(combined_row_outcome("row", "scope", &[]), None);
    assert_eq!(
        combined_row_outcome("row", "scope", &[&RowStatus::Idle]),
        None
    );
    let confirmed = |value: &str| RowStatus::Confirmed {
        value: value.to_string(),
    };
    let rejected = |code: &str| RowStatus::Rejected {
        requested: None,
        code: code.to_string(),
        detail: None,
    };
    let failed = |code: &str| RowStatus::Failed {
        requested: None,
        code: code.to_string(),
        detail: None,
    };
    let unknown = |reason: &str| RowStatus::Unknown {
        requested: None,
        reason: reason.to_string(),
    };
    assert_eq!(
        combined_row_outcome("row", "scope", &[&confirmed("1"), &confirmed("2")]),
        Some(RowOutcome {
            target: "row".into(),
            scope: "scope".into(),
            kind: RowOutcomeKind::Confirmed,
        })
    );
    assert_eq!(
        combined_row_outcome("row", "scope", &[&confirmed("1"), &rejected("denied")]),
        Some(RowOutcome {
            target: "row".into(),
            scope: "scope".into(),
            kind: RowOutcomeKind::PartialFailure,
        })
    );
    assert_eq!(
        combined_row_outcome("row", "scope", &[&confirmed("1"), &failed("io")]),
        Some(RowOutcome {
            target: "row".into(),
            scope: "scope".into(),
            kind: RowOutcomeKind::PartialFailure,
        })
    );
    assert_eq!(
        combined_row_outcome("row", "scope", &[&confirmed("1"), &unknown("timeout")]),
        Some(RowOutcome {
            target: "row".into(),
            scope: "scope".into(),
            kind: RowOutcomeKind::PartialFailure,
        })
    );
    assert_eq!(
        combined_row_outcome("row", "scope", &[&rejected("denied")]),
        Some(RowOutcome {
            target: "row".into(),
            scope: "scope".into(),
            kind: RowOutcomeKind::Rejected,
        })
    );
    assert_eq!(
        combined_row_outcome(
            "row",
            "scope",
            &[&RowStatus::AwaitingReadback {
                requested: "80".into()
            }]
        ),
        Some(RowOutcome {
            target: "row".into(),
            scope: "scope".into(),
            kind: RowOutcomeKind::AwaitingReadback,
        })
    );
    assert_eq!(
        combined_row_outcome(
            "row",
            "scope",
            &[
                &RowStatus::Submitting {
                    requested: "80".into()
                },
                &rejected("denied"),
            ]
        ),
        Some(RowOutcome {
            target: "row".into(),
            scope: "scope".into(),
            kind: RowOutcomeKind::Submitting,
        })
    );
    assert_eq!(
        combined_row_outcome(
            "row",
            "scope",
            &[
                &RowStatus::Loading,
                &RowStatus::Submitting {
                    requested: "80".into()
                },
            ]
        ),
        Some(RowOutcome {
            target: "row".into(),
            scope: "scope".into(),
            kind: RowOutcomeKind::Submitting,
        })
    );
    assert_eq!(
        combined_row_outcome(
            "row",
            "scope",
            &[&RowStatus::Saved {
                value: "已保存".into()
            }]
        ),
        Some(RowOutcome {
            target: "row".into(),
            scope: "scope".into(),
            kind: RowOutcomeKind::Saved,
        })
    );
    assert_eq!(
        combined_row_outcome(
            "row",
            "scope",
            &[
                &RowStatus::Saved {
                    value: "已保存".into()
                },
                &confirmed("1"),
            ]
        ),
        Some(RowOutcome {
            target: "row".into(),
            scope: "scope".into(),
            kind: RowOutcomeKind::Confirmed,
        })
    );
}

#[test]
fn accessibility_preview_toggle_never_inherits_apply_receipt() {
    let (mut controller, _) = controller_pair(FakeServices::new());
    controller.open_page(PageId::Accessibility);
    controller.toggle_accessibility_preview(keys::HIGH_CONTRAST, true);
    controller.apply_accessibility(keys::HIGH_CONTRAST, SaveScope::LoginOnly, None);
    let applied = controller.render_current();
    let sections = presentation::page_sections_for_view(&applied);
    let rows = &sections.groups[0].rows;
    let apply_login = rows
        .iter()
        .find(|row| row.control_id == "accessibility.apply.high_contrast.login")
        .expect("apply login row");
    assert_eq!(
        (apply_login.state, apply_login.state_text),
        (RowVisualState::Success, Some("已生效"))
    );
    assert_eq!(apply_login.scope.as_deref(), Some("仅此登录应用"));
    assert_eq!(
        apply_login
            .outcome
            .as_ref()
            .map(|outcome| outcome.scope.as_str()),
        Some("仅此登录")
    );
    assert_eq!(
        apply_login.outcome.as_ref().map(|outcome| &outcome.kind),
        Some(&RowOutcomeKind::Confirmed)
    );
    let apply_default = rows
        .iter()
        .find(|row| row.control_id == "accessibility.apply.high_contrast.default")
        .expect("apply default row");
    assert_eq!(
        (apply_default.state, apply_default.state_text),
        (RowVisualState::Default, None),
        "default-scope apply row must not inherit the login receipt"
    );

    // Reverse the draft preview after applying: the switch row describes the
    // draft, not the applied result, so it must not stay marked as applied.
    controller.toggle_accessibility_preview(keys::HIGH_CONTRAST, false);
    let toggled = controller.render_current();
    let toggled_sections = presentation::page_sections_for_view(&toggled);
    let toggle_row = toggled_sections.groups[0]
        .rows
        .iter()
        .find(|row| row.control_id == "accessibility.toggle.high_contrast")
        .expect("preview toggle row");
    assert_eq!(
        (toggle_row.state, toggle_row.state_text),
        (RowVisualState::Default, None)
    );
    assert_eq!(toggle_row.outcome, None);
    let still_applied = toggled_sections.groups[0]
        .rows
        .iter()
        .find(|row| row.control_id == "accessibility.apply.high_contrast.login")
        .expect("apply login row");
    assert_eq!(
        (still_applied.state, still_applied.state_text),
        (RowVisualState::Success, Some("已生效"))
    );
}

#[test]
fn row_visual_state_separates_disabled_readonly_waiting_rejection_and_partial_failure() {
    let field = |helper: Option<&str>| {
        field_control(
            "display.brightness.DP-1",
            "display.brightness:DP-1",
            "背光 · DP-1",
            Some("%"),
            Some("本席 · 该输出"),
            Some("80"),
            Availability::Enabled,
            helper.map(str::to_string),
        )
    };
    let outcome = |kind| RowOutcome {
        target: "display.brightness.DP-1".into(),
        scope: "本席 · 该输出".into(),
        kind,
    };
    assert_eq!(
        presentation::row_visual_state(&field(None), None),
        (RowVisualState::Default, None)
    );
    assert_eq!(
        presentation::row_visual_state(
            &field_control(
                "display.brightness.DP-1",
                "display.brightness:DP-1",
                "背光 · DP-1",
                Some("%"),
                Some("本席 · 该输出"),
                Some("80"),
                disabled("尚无 Seatloom 背光写能力"),
                None,
            ),
            None,
        ),
        (RowVisualState::Disabled, Some("不可用"))
    );
    assert_eq!(
        presentation::row_visual_state(
            &field_control(
                "display.brightness.DP-1",
                "readonly:display.brightness.DP-1",
                "背光 · DP-1",
                Some("%"),
                Some("本席 · 该输出"),
                Some("80"),
                read_only("尚无 Seatloom 背光写能力"),
                None,
            ),
            None,
        ),
        (RowVisualState::ReadOnly, Some("只读"))
    );
    assert_eq!(
        presentation::row_visual_state(
            &field(Some("最大 100%；等待回读：本次申请 80%；上次确认 70%")),
            Some(&outcome(RowOutcomeKind::AwaitingReadback)),
        ),
        (RowVisualState::Waiting, Some("正在等待回读"))
    );
    assert_eq!(
        presentation::row_visual_state(
            &field(Some("已拒绝（本次申请 80%；上次确认 70%）：not_authorized")),
            Some(&outcome(RowOutcomeKind::Rejected)),
        ),
        (RowVisualState::Rejected, Some("已拒绝"))
    );
    // A rejection detail can mention "已生效" while explaining that the value
    // was not applied; only the typed outcome decides the badge.
    assert_eq!(
        presentation::row_visual_state(
            &field(Some("已拒绝（本次申请 80%；上次确认 70%）：未标成已生效")),
            Some(&outcome(RowOutcomeKind::Rejected)),
        ),
        (RowVisualState::Rejected, Some("已拒绝"))
    );
    assert_eq!(
        presentation::row_visual_state(
            &field(Some(
                "未生效（本次申请 80%；上次确认 70%）：backend refused"
            )),
            Some(&outcome(RowOutcomeKind::Failed)),
        ),
        (RowVisualState::Failed, Some("未生效"))
    );
    assert_eq!(
        presentation::row_visual_state(
            &field(Some("结果不明（本次申请 80%；上次确认 70%）：timeout")),
            Some(&outcome(RowOutcomeKind::Unknown)),
        ),
        (RowVisualState::Unknown, Some("结果不明"))
    );
    assert_eq!(
        presentation::row_visual_state(
            &field(Some(
                "仅此登录 · 2 条流；s1 已生效：80%；s2 已拒绝（本次申请 40%；上次确认 60%）：denied"
            )),
            Some(&outcome(RowOutcomeKind::PartialFailure)),
        ),
        (RowVisualState::PartialFailure, Some("部分失败"))
    );
    assert_eq!(
        presentation::row_visual_state(
            &field(Some("已生效：80%")),
            Some(&outcome(RowOutcomeKind::Confirmed)),
        ),
        (RowVisualState::Success, Some("已生效"))
    );
    assert_eq!(
        presentation::row_visual_state(
            &field(Some("已保存（仅此登录）")),
            Some(&outcome(RowOutcomeKind::Saved)),
        ),
        (RowVisualState::Success, Some("已保存"))
    );
    assert_eq!(
        presentation::row_visual_state(
            &field(Some("已清除计划（仅此登录）")),
            Some(&outcome(RowOutcomeKind::Cleared)),
        ),
        (RowVisualState::Success, Some("已保存"))
    );
    assert_eq!(
        presentation::row_visual_state(
            &field(Some("正在读取")),
            Some(&outcome(RowOutcomeKind::Loading)),
        ),
        (RowVisualState::Waiting, Some("正在读取"))
    );
    assert_eq!(
        presentation::row_visual_state(
            &field(Some("正在提交")),
            Some(&outcome(RowOutcomeKind::Submitting)),
        ),
        (RowVisualState::Waiting, Some("正在提交"))
    );
    // Prose keywords alone must not infer a row result.
    for prose in [
        "等待回读",
        "已拒绝：not_authorized",
        "未生效：backend refused",
        "结果不明：timeout",
        "仅此登录 · 2 条流；s1 已生效：80%；s2 已拒绝：denied",
        "已生效：80%",
        "已保存（仅此登录）",
    ] {
        assert_eq!(
            presentation::row_visual_state(&field(Some(prose)), None),
            (RowVisualState::Default, None),
            "helper prose alone inferred state: {prose}"
        );
    }

    let submitting = button_control(
        "display.apply",
        "display.trial",
        "应用布局候选",
        Availability::Enabled,
        BusinessStatus::Submitting,
        Some("正在提交：本次申请 125%；上次确认 100%".into()),
    );
    assert_eq!(
        presentation::row_visual_state(&submitting, None),
        (RowVisualState::Waiting, Some("正在提交"))
    );
    let confirmed = button_control(
        "display.apply",
        "display.trial",
        "应用布局候选",
        Availability::Enabled,
        BusinessStatus::Confirmed,
        None,
    );
    assert_eq!(
        presentation::row_visual_state(&confirmed, None),
        (RowVisualState::Success, Some("已生效"))
    );

    let notice = message_control(
        "message.display_brightness",
        "后台不可用",
        "显示背光：offline",
        MessageSeverity::Warning,
        None,
    );
    assert_eq!(
        presentation::row_visual_state(&notice, None),
        (RowVisualState::Default, None)
    );
    assert_eq!(presentation::row_layout(&notice).0, RowLayout::Notice);
    assert_eq!(
        presentation::row_layout(&field(None)).0,
        RowLayout::Property
    );
    let selection = selection_control(
        "network.wifi.list",
        "network.wifi.select",
        "无线网络",
        vec![selection_option("home", "Home")],
        Some("home"),
        Availability::Enabled,
        None,
    );
    let (selection_layout, selection_title, selection_scope) = presentation::row_layout(&selection);
    assert_eq!(selection_layout, RowLayout::Property);
    assert_eq!(selection_title.as_deref(), Some("无线网络"));
    assert_eq!(selection_scope, None);

    assert_ne!(
        RowVisualState::Rejected.css_class(),
        RowVisualState::PartialFailure.css_class()
    );
    assert_ne!(
        RowVisualState::PartialFailure.css_class(),
        RowVisualState::Waiting.css_class()
    );
    assert_ne!(
        RowVisualState::Disabled.css_class(),
        RowVisualState::ReadOnly.css_class()
    );
}

#[test]
fn action_rows_pair_host_copy_with_sdk_buttons_only_when_distinct() {
    let controls = vec![
        button_control(
            "account.seat.assign",
            "account.seat.assign",
            "分配设备",
            disabled("尚无 Seat 管理客户端与授权路径"),
            BusinessStatus::Idle,
            None,
        ),
        switch_control(
            "account.auto_login",
            "account.auto_login",
            "自动登录（整机登录策略）",
            false,
            read_only("尚无可信登录策略客户端"),
            BusinessStatus::Idle,
            None,
        ),
    ];
    let sections = presentation::page_sections(PageId::AccountSeats, &controls);
    let assign = &sections.groups[0].rows[0];
    assert_eq!(assign.layout, RowLayout::SplitAction);
    assert_eq!(assign.title.as_deref(), Some("设备分配"));
    assert_eq!(assign.scope.as_deref(), Some("从获准空闲设备组选择"));
    assert_eq!(
        (assign.state, assign.state_text),
        (RowVisualState::Disabled, Some("不可用"))
    );
    let switch_row = &sections.groups[1].rows[0];
    assert_eq!(switch_row.layout, RowLayout::Control);
    assert_eq!(switch_row.title, None);
    assert_eq!(switch_row.scope, None);
    assert_eq!(
        (switch_row.state, switch_row.state_text),
        (RowVisualState::ReadOnly, Some("只读"))
    );

    let overview = vec![button_control(
        "overview.open.network",
        "nav:network",
        "网络与互联网",
        Availability::Enabled,
        BusinessStatus::Idle,
        None,
    )];
    let sections = presentation::page_sections(PageId::Overview, &overview);
    let row = &sections.groups[0].rows[0];
    assert_eq!(row.layout, RowLayout::Control);
    assert_eq!(row.title, None);
    assert_eq!(row.scope, None);

    let history = vec![button_control(
        "notifications.clear_history",
        "notifications.clear_history",
        "清理最近文件历史",
        disabled("尚无 Files 历史客户端；不删除实际文件或回收站内容"),
        BusinessStatus::Idle,
        None,
    )];
    let sections = presentation::page_sections(PageId::NotificationsPrivacy, &history);
    let row = &sections.groups[0].rows[0];
    assert_eq!(row.layout, RowLayout::SplitAction);
    assert_eq!(row.title.as_deref(), Some("清理历史"));
    assert_eq!(row.scope.as_deref(), Some("不删除实际文件或回收站内容"));
    assert_eq!(
        (row.state, row.state_text),
        (RowVisualState::Disabled, Some("不可用"))
    );
}

#[test]
fn row_detail_merges_unique_reasons_and_drops_sdk_duplicates() {
    let repeated_helper = button_control(
        "account.seat.assign",
        "account.seat.assign",
        "分配设备",
        disabled("尚无 Seat 管理客户端与授权路径"),
        BusinessStatus::Idle,
        Some("尚无 Seat 管理客户端与授权路径".into()),
    );
    let sections = presentation::page_sections(PageId::AccountSeats, &[repeated_helper]);
    let row = &sections.groups[0].rows[0];
    assert_eq!(
        row.detail.as_deref(),
        Some("尚无 Seat 管理客户端与授权路径"),
        "identical availability reason and SDK helper text collapse into one detail line"
    );

    let read_only_with_prefix = field_control(
        "display.brightness.DP-1",
        "display.brightness:DP-1",
        "背光 · DP-1",
        Some("%"),
        Some("本席 · 该输出"),
        Some("80"),
        read_only("Read-only: 面板不可用"),
        Some("面板不可用".into()),
    );
    let sections = presentation::page_sections(PageId::DisplayLayout, &[read_only_with_prefix]);
    let row = &sections.groups[0].rows[0];
    assert_eq!(
        row.detail.as_deref(),
        Some("面板不可用"),
        "the SDK Read-only prefix is stripped and an identical helper line is not repeated"
    );

    let scope_reason = field_control(
        "sound.device.volume.out1",
        "sound.device.volume:out1",
        "设备主音量",
        None,
        Some("仅此登录"),
        Some("50"),
        read_only("仅此登录"),
        None,
    );
    let sections = presentation::page_sections(PageId::Sound, &[scope_reason]);
    let row = &sections.groups[0].rows[0];
    assert_eq!(
        row.detail, None,
        "an availability reason that only repeats the row scope is not shown again"
    );

    let failed_with_helper = button_control(
        "display.apply",
        "display.trial",
        "应用布局候选",
        Availability::Enabled,
        BusinessStatus::Failed {
            reason: "写入被拒绝".into(),
        },
        Some("请重试".into()),
    );
    let sections = presentation::page_sections(PageId::DisplayLayout, &[failed_with_helper]);
    let row = &sections.groups[0].rows[0];
    assert_eq!(
        row.detail.as_deref(),
        Some("写入被拒绝 · 请重试"),
        "a unique failure reason and helper text stay visible together"
    );
}

#[test]
fn network_rejection_detail_keeps_request_context_and_lists_reason_once() {
    let fake = FakeServices::new().with_state(network_domain_with(
        1,
        "device-1-1",
        &[("conn-existing", "device-1")],
    ));
    let (mut controller, shared) = controller_pair(fake);
    controller.open_page(PageId::Network);

    controller.handle_event(event(
        "network.activate:profile-1",
        UserEventKind::Activated,
    ));
    let token = pending_token(&controller);
    confirm(&mut controller, &token);
    let first = shared.submissions()[0].clone();
    shared.push_action(result_for(&first, "accepted", Some(1), None, None));
    assert!(controller.pump());
    shared.set_domain(network_domain_with_connections(
        2,
        "device-1-1",
        &[("conn-1", "device-1", json!(2), Some("profile-1"))],
    ));
    assert!(controller.pump());
    assert!(matches!(
        controller.row("network.activate:profile-1").status,
        RowStatus::Confirmed { ref value } if value == "连接 conn-1"
    ));

    controller.handle_event(event(
        "network.activate:profile-1",
        UserEventKind::Activated,
    ));
    let token = pending_token(&controller);
    confirm(&mut controller, &token);
    let second = shared.submissions()[1].clone();
    shared.push_action(result_for(
        &second,
        "rejected",
        None,
        Some("not_authorized"),
        Some("backend refused"),
    ));
    assert!(controller.pump());
    assert!(matches!(
        controller.row("network.activate:profile-1").status,
        RowStatus::Rejected { ref code, .. } if code == "not_authorized"
    ));

    let view = controller.render_current();
    let sections = presentation::page_sections_for_view(&view);
    let row = sections
        .groups
        .iter()
        .flat_map(|group| &group.rows)
        .find(|row| row.control_id == "network.activate.button.profile-1")
        .expect("network profile row is presented");
    let detail = row
        .detail
        .as_deref()
        .expect("rejected row keeps its detail");
    assert_eq!(
        detail.matches("not_authorized/backend refused").count(),
        1,
        "the bare failure reason must not repeat inside the receipt detail: {detail}"
    );
    assert!(
        detail.contains("类型 802-11-wireless；申请前核对整机影响"),
        "the base row helper stays visible: {detail}"
    );
    assert!(
        detail.contains("已拒绝"),
        "receipt state is present: {detail}"
    );
    assert!(
        detail.contains("本次申请 Home"),
        "requested value is present: {detail}"
    );
    assert!(
        detail.contains("上次确认 连接 conn-1"),
        "last confirmed value is present: {detail}"
    );
    assert_eq!(row.state, RowVisualState::Rejected);
    assert_eq!(row.state_text, Some("已拒绝"));
}

#[test]
fn common_notices_stay_in_their_own_status_group() {
    let controls = vec![
        message_control(
            "notice.service",
            "后台服务不可用",
            "bus down",
            MessageSeverity::Error,
            None,
        ),
        message_control(
            "notice.action",
            "操作未发送",
            "bus down",
            MessageSeverity::Warning,
            None,
        ),
        button_control(
            "account.seat.new",
            "account.seat.new",
            "新建空席",
            disabled("尚无 Seat 管理客户端"),
            BusinessStatus::Idle,
            None,
        ),
    ];
    let sections = presentation::page_sections(PageId::AccountSeats, &controls);
    assert_eq!(sections.groups.len(), 2);
    assert_eq!(sections.groups[0].title, "当前状态");
    assert_eq!(sections.groups[0].rows.len(), 2);
    assert!(sections.groups[0]
        .rows
        .iter()
        .all(|row| row.layout == RowLayout::Notice));
    assert_eq!(sections.groups[1].title, "席位与下次登录");
}
