//! Host state machine for the settings center.
//!
//! The controller owns drafts, previews, pending requests and read-back
//! reconciliation. It never calls a backend directly: system facts and writes
//! go through the `ServicesPort`, while personal preferences go through the
//! scoped preference stores.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use luwe_sdk_controls::{
    AccessibilityPreferences, ControlModel, DisplayTokens, Theme, UserEvent, UserEventKind,
};
use serde_json::{json, Value as Json};

use crate::display::DisplayTrial;
use crate::dnd::{DndPlan, DndReason};
use crate::locale::{RegionalFormatter, RegionalSample, RegionalSettings};
use crate::model::{
    action_id, button_control, field_control, format_reason, message_control, ActionResult,
    ActionSubmission, PageId, PageView, PendingWrite, ReadbackRule, RowState, RowStatus, SaveScope,
    TargetRef,
};
use crate::pages;
use crate::preferences::{keys, SettingsPreferences, StoreError};
use crate::services::wire::{
    self, AudioFacts, AudioNode, BluetoothFacts, BrightnessFacts, NetworkFacts, PowerActionFacts,
    SystemLayoutFacts, SystemTimezoneFacts, VolumeFacts,
};
use crate::services::{DomainState, ServicesError, ServicesEvent, ServicesPort};

pub const SAMPLE_INSTANT: &str = "2026-12-18T10:24:00Z";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RegionalDraft {
    pub languages: Vec<String>,
    pub region: String,
    pub time_zone: String,
    pub hour_cycle: String,
    pub date_style: String,
    pub preview: Option<RegionalSample>,
    pub preview_error: Option<String>,
    pub expected_login: Option<u64>,
    pub expected_default: Option<u64>,
}

impl RegionalDraft {
    pub fn settings(&self) -> RegionalSettings {
        RegionalSettings {
            languages: self.languages.clone(),
            region: self.region.clone(),
            time_zone: self.time_zone.clone(),
            hour_cycle: self.hour_cycle.clone(),
            date_style: self.date_style.clone(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AppearanceDraft {
    pub theme: String,
    pub accent: String,
    pub wallpaper: String,
    pub wallpaper_error: Option<String>,
    pub previewing: bool,
    pub expected_login: Option<u64>,
    pub expected_default: Option<u64>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DndDraft {
    pub enabled: bool,
    pub weekdays: BTreeSet<u8>,
    pub start_input: String,
    pub end_input: String,
    pub start_minute: Option<u16>,
    pub end_minute: Option<u16>,
    pub validation_error: Option<String>,
    pub expected_login: Option<u64>,
    pub expected_default: Option<u64>,
}

impl DndDraft {
    fn from_plan(plan: Option<&DndPlan>) -> Self {
        match plan {
            Some(plan) => Self {
                enabled: plan.enabled,
                weekdays: plan.start_weekdays.iter().copied().collect(),
                start_input: format_minutes(plan.start_minute),
                end_input: format_minutes(plan.end_minute),
                start_minute: Some(plan.start_minute),
                end_minute: Some(plan.end_minute),
                validation_error: None,
                expected_login: None,
                expected_default: None,
            },
            None => Self::default(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShellDndReadback {
    pub revision: u64,
    pub plan: Option<DndPlan>,
    pub manual: bool,
    pub reason: DndReason,
}

/// How long an applied or accepted write may wait for a matching new
/// projection before the row ends as result unknown.
pub const READBACK_TIMEOUT_MS: u64 = 30_000;

/// Effective accessibility preferences of this login. The SDK's typed
/// preferences cover fewer flags than this feature controls, so the host
/// reads the complete set from here for presentation (C-115).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct EffectiveAccessibilityPreferences {
    pub large_text: bool,
    pub high_contrast: bool,
    pub reduce_transparency: bool,
    pub reduce_motion: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DndEffective {
    Unconfirmed {
        last_confirmed: Option<ShellDndReadback>,
    },
    Confirmed {
        plan: Option<DndPlan>,
        manual: bool,
        reason: DndReason,
    },
}

#[derive(Debug, Clone)]
pub struct PreparedSubmission {
    pub row_key: String,
    pub domain: String,
    pub action: String,
    pub purpose: String,
    pub scope: String,
    pub capability: String,
    pub targets: Vec<TargetRef>,
    pub values: BTreeMap<String, Json>,
    pub requested_display: String,
    pub requested_json: Json,
    pub readback: ReadbackRule,
}

#[derive(Debug, Clone)]
pub struct PendingConfirmation {
    pub token: u64,
    pub title: String,
    pub body: String,
    pub prepared: PreparedSubmission,
    pub login_generation: String,
    pub source_generation: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SamplePreview {
    pub display_tokens: DisplayTokens,
    pub accessibility: AccessibilityPreferences,
    pub accent: String,
    pub wallpaper: Option<String>,
    pub large_text: bool,
    pub high_contrast: bool,
    pub reduce_transparency: bool,
    pub reduce_motion: bool,
    pub fallback_reason: Option<String>,
}

pub struct SettingsController {
    pub(crate) services: Box<dyn ServicesPort>,
    pub(crate) preferences: SettingsPreferences,
    pub(crate) formatter: Box<dyn RegionalFormatter>,
    pub(crate) page: PageId,
    pub(crate) search: String,
    pub(crate) narrow: bool,
    pub(crate) categories_open: bool,
    pub(crate) rows: BTreeMap<String, RowState>,
    pub(crate) regional: RegionalDraft,
    pub(crate) appearance: AppearanceDraft,
    pub(crate) accessibility: BTreeMap<String, bool>,
    pub(crate) dnd: DndDraft,
    pub(crate) dnd_shell: Option<ShellDndReadback>,
    pub(crate) display_trial: DisplayTrial,
    pub(crate) service_unavailable: Option<String>,
    pub(crate) reloading: BTreeSet<String>,
    pub(crate) notice: Option<String>,
    pub(crate) pending_confirmation: Option<PendingConfirmation>,
    pub(crate) next_confirmation_token: u64,
    pub(crate) route_drafts: BTreeMap<String, (String, String)>,
}

impl SettingsController {
    pub fn new(
        services: Box<dyn ServicesPort>,
        preferences: SettingsPreferences,
        formatter: Box<dyn RegionalFormatter>,
    ) -> Self {
        let mut controller = Self {
            services,
            preferences,
            formatter,
            page: PageId::default_page(),
            search: String::new(),
            narrow: false,
            categories_open: false,
            rows: BTreeMap::new(),
            regional: RegionalDraft {
                languages: vec!["zh-Hans".into()],
                region: "CN".into(),
                time_zone: "Asia/Shanghai".into(),
                hour_cycle: "h23".into(),
                date_style: "short".into(),
                preview: None,
                preview_error: None,
                expected_login: None,
                expected_default: None,
            },
            appearance: AppearanceDraft {
                theme: "light".into(),
                accent: "blue".into(),
                wallpaper: String::new(),
                wallpaper_error: None,
                previewing: false,
                expected_login: None,
                expected_default: None,
            },
            accessibility: BTreeMap::new(),
            dnd: DndDraft::default(),
            dnd_shell: None,
            display_trial: DisplayTrial::new(),
            service_unavailable: None,
            reloading: BTreeSet::new(),
            notice: None,
            pending_confirmation: None,
            next_confirmation_token: 0,
            route_drafts: BTreeMap::new(),
        };
        controller.load_preferences();
        controller
    }

    fn load_preferences(&mut self) {
        if let Some(Json::String(language)) = self.preferences.effective(keys::LANGUAGE) {
            self.regional.languages = vec![language];
        }
        if let Some(Json::String(region)) = self.preferences.effective(keys::REGION) {
            self.regional.region = region;
        }
        if let Some(Json::String(time_zone)) = self.preferences.effective(keys::DISPLAY_TIME_ZONE) {
            self.regional.time_zone = time_zone;
        }
        if let Some(Json::String(date_style)) = self.preferences.effective(keys::DATE_FORMAT) {
            self.regional.date_style = date_style;
        }
        if let Some(Json::String(theme)) = self.preferences.effective(keys::THEME) {
            self.appearance.theme = theme;
        }
        if let Some(Json::String(accent)) = self.preferences.effective(keys::ACCENT_COLOR) {
            self.appearance.accent = accent;
        }
        if let Some(Json::String(wallpaper)) = self.preferences.effective(keys::WALLPAPER) {
            self.appearance.wallpaper = wallpaper;
        }
        for key in [
            keys::LARGE_TEXT,
            keys::HIGH_CONTRAST,
            keys::REDUCE_TRANSPARENCY,
            keys::REDUCE_MOTION,
        ] {
            let value = self
                .preferences
                .effective(key)
                .and_then(|value| value.as_bool())
                .unwrap_or(false);
            self.accessibility.insert(key.to_string(), value);
        }
        self.dnd = DndDraft::from_plan(self.preferences.effective_dnd_plan().as_ref());
    }

    pub fn domain(&self, domain: &str) -> Option<DomainState> {
        self.services.domain(domain)
    }

    pub fn page(&self) -> PageId {
        if self.narrow && self.categories_open {
            PageId::Overview
        } else {
            self.page
        }
    }

    pub fn current_page(&self) -> PageId {
        self.page
    }

    pub fn open_page(&mut self, page: PageId) {
        self.page = page;
        self.search.clear();
        self.categories_open = false;
    }

    pub fn open_categories(&mut self) {
        self.categories_open = true;
    }

    pub fn close_categories(&mut self) {
        self.categories_open = false;
    }

    pub fn set_narrow(&mut self, narrow: bool) {
        self.narrow = narrow;
    }

    pub fn narrow_now(&self) -> bool {
        self.narrow
    }

    pub fn categories_open(&self) -> bool {
        self.categories_open
    }

    pub fn set_search(&mut self, query: impl Into<String>) {
        self.search = query.into();
    }

    pub fn clear_search(&mut self) {
        self.search.clear();
    }

    pub fn visible_pages(&self) -> Vec<PageId> {
        let query = self.search.trim().to_lowercase();
        if query.is_empty() {
            return PageId::ALL.to_vec();
        }
        PageId::ALL
            .into_iter()
            .filter(|page| {
                page.title().to_lowercase().contains(&query)
                    || page
                        .keywords()
                        .iter()
                        .any(|keyword| keyword.to_lowercase().contains(&query))
            })
            .collect()
    }

    pub fn row(&self, key: &str) -> RowState {
        self.rows.get(key).cloned().unwrap_or_default()
    }

    pub fn set_row_failure(&mut self, key: &str, code: &str, detail: Option<&str>) {
        let row = self.rows.entry(key.to_string()).or_default();
        row.pending = None;
        row.status = RowStatus::Failed {
            requested: None,
            code: code.to_string(),
            detail: detail.map(str::to_string),
        };
    }

    pub fn set_row_confirmed(&mut self, key: &str, value: impl Into<String>) {
        let row = self.rows.entry(key.to_string()).or_default();
        row.pending = None;
        row.set_confirmed(value);
    }

    pub fn set_row_saved(&mut self, key: &str, value: impl Into<String>) {
        let row = self.rows.entry(key.to_string()).or_default();
        row.pending = None;
        row.set_saved(value);
    }

    pub fn pump(&mut self) -> bool {
        let events = self.services.drain_events();
        let changed = !events.is_empty();
        for event in events {
            match event {
                ServicesEvent::DomainChanged { domain, state } => {
                    self.on_domain_changed(&domain, &state);
                }
                ServicesEvent::ActionFinished { result } => {
                    self.on_action_finished(result);
                }
                ServicesEvent::ServiceUnavailable { reason } => {
                    self.mark_all_pending_unknown("service_unavailable", Some(&reason));
                    self.pending_confirmation = None;
                    self.route_drafts.clear();
                    self.service_unavailable = Some(reason);
                }
            }
        }
        changed
    }

    pub fn tick_display(&mut self, now_ms: u64) -> bool {
        self.display_trial.tick(now_ms)
    }

    /// Bounds how long an applied or accepted write may stay awaiting a
    /// matching projection. A terminal `applied` result whose projection never
    /// changes (for example resubmitting the current value, or a projection
    /// that omits the compared field) would otherwise keep the row disabled
    /// forever. On expiry the pending write is closed as result unknown while
    /// the last confirmed value is kept.
    pub fn tick_readback(&mut self, now_ms: u64) -> bool {
        let mut changed = false;
        for row in self.rows.values_mut() {
            let Some(pending) = row.pending.as_mut() else {
                continue;
            };
            if !matches!(row.status, RowStatus::AwaitingReadback { .. }) {
                continue;
            }
            match pending.readback_deadline_ms {
                None => {
                    pending.readback_deadline_ms = Some(now_ms.saturating_add(READBACK_TIMEOUT_MS));
                }
                Some(deadline) if now_ms >= deadline => {
                    let pending = row.pending.take().expect("pending exists");
                    row.status = RowStatus::Unknown {
                        requested: Some(pending.requested),
                        reason: format!(
                            "readback_timeout：{READBACK_TIMEOUT_MS} 毫秒内未收到与申请相符的新回读，保留上次确认值，不自动重放"
                        ),
                    };
                    changed = true;
                }
                Some(_) => {}
            }
        }
        changed
    }

    pub fn close_window(&mut self, now_ms: u64) {
        self.display_trial.close_window(now_ms);
        self.pending_confirmation = None;
        self.route_drafts.clear();
    }

    pub fn display_trial_active(&self) -> bool {
        matches!(
            self.display_trial.phase(),
            crate::display::TrialPhase::Active { .. }
        )
    }

    pub fn reload_domain(&mut self, domain: &str) {
        if domain == "all" {
            match self.services.reload_all() {
                Ok(()) => {
                    for name in crate::services::domains() {
                        self.reloading.insert(name.to_string());
                    }
                }
                Err(error) => {
                    self.notice = Some(service_error_text(&error));
                }
            }
            return;
        }
        match self.services.reload(domain) {
            Ok(()) => {
                self.reloading.insert(domain.to_string());
            }
            Err(error) => {
                self.notice = Some(service_error_text(&error));
            }
        }
    }

    fn on_domain_changed(&mut self, domain: &str, state: &DomainState) {
        let was_reload = self.reloading.remove(domain);
        if self
            .pending_confirmation
            .as_ref()
            .is_some_and(|confirmation| {
                confirmation.prepared.domain == domain
                    && (!state.is_online()
                        || confirmation.login_generation != state.subscription.login_generation
                        || confirmation.source_generation != state.subscription.source_generation)
            })
        {
            self.pending_confirmation = None;
        }
        if !state.is_online() {
            self.route_drafts.clear();
        }
        let row_keys: Vec<String> = self
            .rows
            .iter()
            .filter(|(_, row)| {
                row.pending
                    .as_ref()
                    .is_some_and(|pending| pending.domain == domain)
            })
            .map(|(key, _)| key.clone())
            .collect();
        for key in row_keys {
            let Some(pending) = self.rows.get(&key).and_then(|row| row.pending.clone()) else {
                continue;
            };
            if !state.is_online() {
                let row = self.rows.entry(key).or_default();
                row.pending = None;
                row.status = RowStatus::Unknown {
                    requested: Some(pending.requested),
                    reason: if was_reload {
                        "unconfirmed_after_reconnect".into()
                    } else {
                        "domain_unavailable".into()
                    },
                };
                continue;
            }
            let matched = readback_matches(&pending.readback, state, &pending);
            match matched {
                ReadbackOutcome::Matched => {
                    let row = self.rows.entry(key).or_default();
                    row.pending = None;
                    let confirmed = observed_confirmed(state, &pending.readback)
                        .unwrap_or_else(|| pending.requested.clone());
                    row.set_confirmed(confirmed);
                }
                ReadbackOutcome::TargetGone => {
                    let row = self.rows.entry(key).or_default();
                    row.pending = None;
                    row.status = RowStatus::Failed {
                        requested: Some(pending.requested),
                        code: "target_gone".into(),
                        detail: Some("目标已不在当前清单".into()),
                    };
                }
                ReadbackOutcome::Unattributable => {
                    let row = self.rows.entry(key).or_default();
                    row.pending = None;
                    row.status = RowStatus::Unknown {
                        requested: Some(pending.requested),
                        reason: if was_reload {
                            "unconfirmed_after_reconnect".into()
                        } else if state.subscription.login_generation != pending.login_generation {
                            "login_generation_changed：不把其他登录的回读当作本次结果".into()
                        } else {
                            "source_generation_changed：不把其他受众的回读当作本次结果".into()
                        },
                    };
                }
                ReadbackOutcome::Revoked => {
                    let row = self.rows.entry(key).or_default();
                    row.pending = None;
                    row.status = RowStatus::Unknown {
                        requested: Some(pending.requested),
                        reason: "permission_revoked：写能力或所需读能力已撤回，不确认该次申请"
                            .into(),
                    };
                }
                ReadbackOutcome::Pending => {
                    if was_reload {
                        let row = self.rows.entry(key).or_default();
                        row.pending = None;
                        row.status = RowStatus::Unknown {
                            requested: Some(pending.requested),
                            reason:
                                "unconfirmed_after_reconnect：恢复后回读与申请不一致，未自动重放"
                                    .into(),
                        };
                    }
                }
            }
        }
        if domain == "audio" && state.is_online() {
            let facts = AudioFacts::from_domain(state);
            self.route_drafts
                .retain(|direction, (node_id, generation)| {
                    facts.nodes.iter().any(|node| {
                        node.id == *node_id
                            && node.generation == *generation
                            && !node.is_stream
                            && node.direction.as_deref() == Some(direction.as_str())
                    })
                });
            if facts.can_read {
                // A hint belongs to the stream that produced it. Clear it as
                // soon as an authoritative readable projection drops that
                // stream, so a later stream reusing the node id cannot
                // inherit the old hint; row status and group tags stay intact.
                for (key, row) in self.rows.iter_mut() {
                    if row.validation_error.is_none() {
                        continue;
                    }
                    let Some(node_id) = key.strip_prefix("audio.stream.volume:") else {
                        continue;
                    };
                    if !facts.streams().any(|stream| stream.id == node_id) {
                        row.validation_error = None;
                    }
                }
            }
        }
    }

    fn on_action_finished(&mut self, result: ActionResult) {
        let Some((key, pending)) = self
            .rows
            .iter()
            .find(|(_, row)| {
                row.pending
                    .as_ref()
                    .is_some_and(|pending| pending.request_id == result.request_id)
            })
            .map(|(key, row)| (key.clone(), row.pending.clone().expect("pending exists")))
        else {
            return;
        };
        if !result_matches_pending(&result, &pending) {
            return;
        }
        let row = self.rows.entry(key).or_default();
        match result.state.as_str() {
            "applied" => {
                let terminal_rule = matches!(pending.readback, ReadbackRule::ActionTerminal);
                if terminal_rule {
                    let Some(state) = self.services.domain(&pending.domain) else {
                        row.pending = None;
                        row.status = RowStatus::Unknown {
                            requested: Some(pending.requested),
                            reason: "service_unavailable".into(),
                        };
                        return;
                    };
                    if !applied_evidence_matches(&result, &state, &pending) {
                        row.pending = None;
                        row.status = RowStatus::Unknown {
                            requested: Some(pending.requested),
                            reason: "applied_evidence_stale".into(),
                        };
                        return;
                    }
                    match pending_targets_current(&state, &pending) {
                        Ok(()) => {
                            row.pending = None;
                            row.set_confirmed(pending.requested);
                        }
                        Err(outcome) => {
                            row.pending = None;
                            row.status = match outcome {
                                ReadbackOutcome::TargetGone => RowStatus::Failed {
                                    requested: Some(pending.requested),
                                    code: "target_gone".into(),
                                    detail: Some("目标已不在当前清单".into()),
                                },
                                _ => RowStatus::Unknown {
                                    requested: Some(pending.requested),
                                    reason: "applied_evidence_stale".into(),
                                },
                            };
                        }
                    }
                } else {
                    if let Some(pending_row) = row.pending.as_mut() {
                        pending_row.revision = Some(
                            pending_row
                                .revision
                                .unwrap_or(0)
                                .max(result.revision.unwrap_or(0)),
                        );
                    }
                    row.status = RowStatus::AwaitingReadback {
                        requested: pending.requested,
                    };
                }
            }
            "accepted" | "received" => {
                if let Some(pending_row) = row.pending.as_mut() {
                    pending_row.revision = Some(
                        pending_row
                            .revision
                            .unwrap_or(0)
                            .max(result.revision.unwrap_or(0)),
                    );
                }
                row.status = RowStatus::AwaitingReadback {
                    requested: pending.requested,
                };
            }
            "rejected" => {
                row.pending = None;
                row.status = RowStatus::Rejected {
                    requested: Some(pending.requested),
                    code: result.reason_code.unwrap_or_else(|| "rejected".into()),
                    detail: result.reason_detail,
                };
            }
            "failed" => {
                row.pending = None;
                row.status = RowStatus::Failed {
                    requested: Some(pending.requested),
                    code: result.reason_code.unwrap_or_else(|| "failed".into()),
                    detail: result.reason_detail,
                };
            }
            _ => {
                row.pending = None;
                row.status = RowStatus::Unknown {
                    requested: Some(pending.requested),
                    reason: format_reason(
                        result.reason_code.as_deref().unwrap_or("unknown"),
                        result.reason_detail.as_deref(),
                    ),
                };
            }
        }
    }

    fn mark_all_pending_unknown(&mut self, code: &str, detail: Option<&str>) {
        for row in self.rows.values_mut() {
            if let Some(pending) = row.pending.take() {
                row.status = RowStatus::Unknown {
                    requested: Some(pending.requested),
                    reason: format_reason(code, detail),
                };
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn submit_service(
        &mut self,
        row_key: &str,
        domain: &str,
        action: &str,
        purpose: &str,
        scope: &str,
        targets: Vec<TargetRef>,
        values: BTreeMap<String, Json>,
        requested_display: String,
        requested_json: Json,
        readback: ReadbackRule,
        capability: &str,
    ) {
        if self
            .rows
            .get(row_key)
            .is_some_and(|row| row.pending.is_some())
        {
            return;
        }
        let Some(state) = self.services.domain(domain) else {
            self.set_row_failure(row_key, "service_unavailable", Some("未连接 luwe-services"));
            return;
        };
        if !state.is_online() {
            let reason = state
                .last_error
                .clone()
                .unwrap_or_else(|| state.health().label().to_string());
            self.set_row_failure(row_key, "backend_unavailable", Some(&reason));
            return;
        }
        let Some(login_id) = state.login_id.clone() else {
            self.set_row_failure(row_key, "unauthenticated", Some("缺少登录上下文"));
            return;
        };
        let expected_revision = state.revision();
        let prior_confirmed = observed_confirmed(&state, &readback).or_else(|| {
            self.rows
                .get(row_key)
                .and_then(|row| row.last_confirmed.clone())
        });
        let request_id = luwe_services::util::new_request_id();
        let submission = ActionSubmission {
            request_id: request_id.clone(),
            action: action.to_string(),
            purpose: purpose.to_string(),
            scope: scope.to_string(),
            domain: domain.to_string(),
            targets: targets.clone(),
            values,
            expected_revision,
            login_id,
            login_generation: state.subscription.login_generation.clone(),
            source_generation: state.subscription.source_generation.clone(),
            row_key: row_key.to_string(),
        };
        match self.services.submit(submission) {
            Ok(()) => {
                let row = self.rows.entry(row_key.to_string()).or_default();
                row.last_confirmed = prior_confirmed;
                row.begin_submit(PendingWrite {
                    request_id,
                    action: action.to_string(),
                    domain: domain.to_string(),
                    capability: capability.to_string(),
                    targets,
                    requested: requested_display,
                    requested_json,
                    expected_revision,
                    revision: None,
                    login_generation: state.subscription.login_generation.clone(),
                    source_generation: state.subscription.source_generation.clone(),
                    readback,
                    readback_deadline_ms: None,
                });
            }
            Err(ServicesError::Unavailable(reason)) => {
                self.set_row_failure(row_key, "service_unavailable", Some(&reason));
            }
            Err(ServicesError::Rejected { code, detail }) => {
                let row = self.rows.entry(row_key.to_string()).or_default();
                row.status = RowStatus::Rejected {
                    requested: Some(requested_display),
                    code,
                    detail,
                };
            }
            Err(ServicesError::Invalid(reason)) => {
                self.set_row_failure(row_key, "invalid_field", Some(&reason));
            }
        }
    }

    // -- preference drafts -------------------------------------------------

    pub fn edit_regional(&mut self, field: &str, value: &str) {
        match field {
            "language" => self.regional.languages = vec![value.to_string()],
            "region" => self.regional.region = value.to_string(),
            "time_zone" => self.regional.time_zone = value.to_string(),
            "date_format" => self.regional.date_style = value.to_string(),
            _ => return,
        }
        self.regional.preview = None;
        self.regional.preview_error = None;
        self.capture_regional_revisions();
    }

    fn capture_regional_revisions(&mut self) {
        if self.regional.expected_login.is_none() {
            self.regional.expected_login = Some(self.preferences.revision(SaveScope::LoginOnly));
        }
        if self.regional.expected_default.is_none() {
            self.regional.expected_default = Some(self.preferences.revision(SaveScope::Default));
        }
    }

    pub fn preview_regional(&mut self) {
        let settings = self.regional.settings();
        match self.formatter.sample(&settings, SAMPLE_INSTANT) {
            Ok(sample) => {
                self.regional.preview = Some(sample);
                self.regional.preview_error = None;
            }
            Err(error) => {
                self.regional.preview = None;
                self.regional.preview_error = Some(error.reason());
            }
        }
    }

    pub fn save_regional(&mut self, scope: SaveScope) {
        let expected = match scope {
            SaveScope::LoginOnly => self.regional.expected_login,
            SaveScope::Default => self.regional.expected_default,
        };
        self.save_regional_with_revision(scope, expected);
    }

    pub fn save_regional_with_revision(&mut self, scope: SaveScope, expected: Option<u64>) {
        let row_key = format!("language.save.{}", scope.id());
        let settings = self.regional.settings();
        if let Err(error) = self.formatter.validate(&settings) {
            self.set_row_failure(&row_key, "invalid_field", Some(&error.reason()));
            return;
        }
        let language = settings
            .languages
            .first()
            .cloned()
            .unwrap_or_else(|| "zh-Hans".into());
        let entries = vec![
            (keys::LANGUAGE.to_string(), Some(Json::String(language))),
            (
                keys::REGION.to_string(),
                Some(Json::String(settings.region)),
            ),
            (
                keys::DISPLAY_TIME_ZONE.to_string(),
                Some(Json::String(settings.time_zone)),
            ),
            (
                keys::DATE_FORMAT.to_string(),
                Some(Json::String(settings.date_style)),
            ),
        ];
        let revision = expected.unwrap_or_else(|| self.preferences.revision(scope));
        match self.preferences.save_many(scope, &entries, revision) {
            Ok(_) => {
                self.regional.preview_error = None;
                self.regional.expected_login = None;
                self.regional.expected_default = None;
                self.set_row_saved(&row_key, format!("已保存（{}）", scope.label()));
            }
            Err(error) => self.set_store_failure(&row_key, error),
        }
    }

    fn set_store_failure(&mut self, row_key: &str, error: StoreError) {
        match error {
            StoreError::Conflict {
                expected,
                current: current_revision,
                current_value,
            } => {
                let current = current_value
                    .map(|value| value.to_string())
                    .unwrap_or_else(|| "未设置".into());
                self.set_row_failure(
                    row_key,
                    "stale_revision",
                    Some(&format!(
                        "已有新值：期望修订 {expected}，当前修订 {current_revision}，当前值 {current}"
                    )),
                );
            }
            StoreError::Invalid(reason) => {
                self.set_row_failure(row_key, "invalid_field", Some(&reason));
            }
            StoreError::Io(reason) => {
                self.set_row_failure(row_key, "failed", Some(&reason));
            }
            StoreError::Unavailable(reason) => {
                self.set_row_failure(row_key, "unavailable", Some(&reason));
            }
        }
    }

    pub fn edit_appearance_theme(&mut self, theme: &str) {
        self.appearance.theme = theme.to_string();
        self.appearance.previewing = true;
        self.capture_appearance_revisions();
    }

    pub fn edit_appearance_accent(&mut self, accent: &str) {
        self.appearance.accent = accent.to_string();
        self.appearance.previewing = true;
        self.capture_appearance_revisions();
    }

    pub fn edit_appearance_wallpaper(&mut self, path: &str) {
        self.capture_appearance_revisions();
        if path.is_empty() {
            self.appearance.wallpaper = String::new();
            self.appearance.wallpaper_error = None;
            return;
        }
        if readable(path) {
            self.appearance.wallpaper = path.to_string();
            self.appearance.wallpaper_error = None;
            self.appearance.previewing = true;
        } else {
            self.appearance.wallpaper_error =
                Some("壁纸不可读，请选择其他文件；原生效值保留".into());
        }
    }

    fn capture_appearance_revisions(&mut self) {
        if self.appearance.expected_login.is_none() {
            self.appearance.expected_login = Some(self.preferences.revision(SaveScope::LoginOnly));
        }
        if self.appearance.expected_default.is_none() {
            self.appearance.expected_default = Some(self.preferences.revision(SaveScope::Default));
        }
    }

    pub fn save_appearance(&mut self, scope: SaveScope) {
        let expected = match scope {
            SaveScope::LoginOnly => self.appearance.expected_login,
            SaveScope::Default => self.appearance.expected_default,
        };
        self.save_appearance_with_revision(scope, expected);
    }

    pub fn save_appearance_with_revision(&mut self, scope: SaveScope, expected: Option<u64>) {
        let row_key = format!("appearance.save.{}", scope.id());
        if self.appearance.wallpaper_error.is_some()
            || (!self.appearance.wallpaper.is_empty() && !readable(&self.appearance.wallpaper))
        {
            self.appearance.wallpaper_error =
                Some("壁纸不可读，请选择其他文件；原生效值保留".into());
            self.set_row_failure(
                &row_key,
                "invalid_field",
                Some("壁纸不可读，请选择其他文件"),
            );
            return;
        }
        let entries = vec![
            (
                keys::THEME.to_string(),
                Some(Json::String(self.appearance.theme.clone())),
            ),
            (
                keys::ACCENT_COLOR.to_string(),
                Some(Json::String(self.appearance.accent.clone())),
            ),
            (
                keys::WALLPAPER.to_string(),
                if self.appearance.wallpaper.is_empty() {
                    None
                } else {
                    Some(Json::String(self.appearance.wallpaper.clone()))
                },
            ),
        ];
        let revision = expected.unwrap_or_else(|| self.preferences.revision(scope));
        match self.preferences.save_many(scope, &entries, revision) {
            Ok(_) => {
                self.appearance.previewing = false;
                self.appearance.expected_login = None;
                self.appearance.expected_default = None;
                self.set_row_saved(&row_key, format!("已保存（{}）", scope.label()));
            }
            Err(error) => self.set_store_failure(&row_key, error),
        }
    }

    pub fn appearance_wallpaper_lost(&self) -> bool {
        let wallpaper = self
            .preferences
            .effective(keys::WALLPAPER)
            .and_then(|value| value.as_str().map(str::to_string))
            .unwrap_or_default();
        !wallpaper.is_empty() && !readable(&wallpaper)
    }

    pub fn toggle_accessibility_preview(&mut self, key: &str, desired: bool) {
        if matches!(
            key,
            keys::LARGE_TEXT
                | keys::HIGH_CONTRAST
                | keys::REDUCE_TRANSPARENCY
                | keys::REDUCE_MOTION
        ) {
            self.accessibility.insert(key.to_string(), desired);
        }
    }

    pub fn apply_accessibility(&mut self, key: &str, scope: SaveScope, expected: Option<u64>) {
        if !matches!(
            key,
            keys::LARGE_TEXT
                | keys::HIGH_CONTRAST
                | keys::REDUCE_TRANSPARENCY
                | keys::REDUCE_MOTION
        ) {
            return;
        }
        let desired = self.accessibility.get(key).copied().unwrap_or(false);
        let row_key = format!("accessibility.{key}.{}", scope.id());
        let revision = expected.unwrap_or_else(|| self.preferences.revision(scope));
        match self
            .preferences
            .save(scope, key, Some(Json::Bool(desired)), revision)
        {
            Ok(_) => match scope {
                SaveScope::Default => {
                    // A default for later logins does not change the running
                    // login, so the receipt must not claim it is in effect.
                    self.set_row_saved(
                        &row_key,
                        format!(
                            "已保存为以后登录的默认（{}，当前不生效）",
                            if desired { "开启" } else { "关闭" }
                        ),
                    );
                }
                SaveScope::LoginOnly => {
                    // Only report the login preference as applied after the
                    // effective value readback reflects it.
                    let effective = self
                        .preferences
                        .effective(key)
                        .and_then(|value| value.as_bool());
                    if effective == Some(desired) {
                        self.set_row_confirmed(
                            &row_key,
                            format!(
                                "已应用（{}，本登录生效{}）",
                                scope.label(),
                                if desired { "开启" } else { "关闭" }
                            ),
                        );
                    } else {
                        self.set_row_failure(
                            &row_key,
                            "readback_unconfirmed",
                            Some("保存成功但本登录有效值未变为目标值，暂不报告生效"),
                        );
                    }
                }
            },
            Err(error) => self.set_store_failure(&row_key, error),
        }
    }

    // -- DND ---------------------------------------------------------------

    pub fn dnd_set_enabled(&mut self, enabled: bool) {
        self.dnd.enabled = enabled;
        self.dnd.validation_error = None;
        self.capture_dnd_revisions();
    }

    pub fn dnd_set_weekday(&mut self, weekday: u8, selected: bool) {
        if !(1..=7).contains(&weekday) {
            return;
        }
        if selected {
            self.dnd.weekdays.insert(weekday);
        } else {
            self.dnd.weekdays.remove(&weekday);
        }
        self.dnd.validation_error = None;
        self.capture_dnd_revisions();
    }

    pub fn dnd_set_time(&mut self, which: &str, input: &str) {
        let parsed = parse_minutes(input);
        match which {
            "start" => {
                self.dnd.start_input = input.to_string();
                self.dnd.start_minute = parsed;
            }
            "end" => {
                self.dnd.end_input = input.to_string();
                self.dnd.end_minute = parsed;
            }
            _ => return,
        }
        self.dnd.validation_error = if parsed.is_none() {
            Some("时间格式应为 HH:MM（00:00–23:59）".into())
        } else {
            None
        };
        self.capture_dnd_revisions();
    }

    fn capture_dnd_revisions(&mut self) {
        if self.dnd.expected_login.is_none() {
            self.dnd.expected_login = Some(self.preferences.revision(SaveScope::LoginOnly));
        }
        if self.dnd.expected_default.is_none() {
            self.dnd.expected_default = Some(self.preferences.revision(SaveScope::Default));
        }
    }

    pub fn save_dnd(&mut self, scope: SaveScope) {
        let expected = match scope {
            SaveScope::LoginOnly => self.dnd.expected_login,
            SaveScope::Default => self.dnd.expected_default,
        };
        self.save_dnd_with_revision(scope, expected);
    }

    pub fn save_dnd_with_revision(&mut self, scope: SaveScope, expected: Option<u64>) {
        let row_key = format!("dnd.save.{}", scope.id());
        let Some(start_minute) = self.dnd.start_minute else {
            self.dnd.validation_error = Some("开始时间无效".into());
            self.set_row_failure(&row_key, "invalid_field", Some("开始时间无效"));
            return;
        };
        let Some(end_minute) = self.dnd.end_minute else {
            self.dnd.validation_error = Some("结束时间无效".into());
            self.set_row_failure(&row_key, "invalid_field", Some("结束时间无效"));
            return;
        };
        let plan = match DndPlan::new(
            self.dnd.enabled,
            self.dnd.weekdays.iter().copied(),
            start_minute,
            end_minute,
        ) {
            Ok(plan) => plan,
            Err(error) => {
                let reason = dnd_error_text(&error);
                self.dnd.validation_error = Some(reason.clone());
                self.set_row_failure(&row_key, "invalid_field", Some(&reason));
                return;
            }
        };
        let revision = expected.unwrap_or_else(|| self.preferences.revision(scope));
        match self
            .preferences
            .save(scope, keys::DND_PLAN, Some(plan.to_json()), revision)
        {
            Ok(_) => {
                self.dnd = DndDraft::from_plan(Some(&plan));
                self.dnd.expected_login = None;
                self.dnd.expected_default = None;
                self.set_row_saved(&row_key, format!("已保存（{}）", scope.label()));
            }
            Err(error) => self.set_store_failure(&row_key, error),
        }
    }

    pub fn clear_dnd(&mut self, scope: SaveScope) {
        let expected = match scope {
            SaveScope::LoginOnly => self.dnd.expected_login,
            SaveScope::Default => self.dnd.expected_default,
        };
        self.clear_dnd_with_revision(scope, expected);
    }

    pub fn clear_dnd_with_revision(&mut self, scope: SaveScope, expected: Option<u64>) {
        let row_key = format!("dnd.clear.{}", scope.id());
        let revision = expected.unwrap_or_else(|| self.preferences.revision(scope));
        match self.preferences.save(scope, keys::DND_PLAN, None, revision) {
            Ok(_) => {
                self.dnd = DndDraft::default();
                self.dnd.expected_login = None;
                self.dnd.expected_default = None;
                self.set_row_saved(&row_key, format!("已清除计划（{}）", scope.label()));
            }
            Err(error) => self.set_store_failure(&row_key, error),
        }
    }

    pub fn set_shell_dnd_readback(&mut self, readback: Option<ShellDndReadback>) {
        self.dnd_shell = readback;
    }

    pub fn dnd_effective(&self) -> DndEffective {
        let revision = self.preferences.revision(SaveScope::LoginOnly);
        match &self.dnd_shell {
            Some(shell) if shell.revision == revision => DndEffective::Confirmed {
                plan: shell.plan.clone(),
                manual: shell.manual,
                reason: shell.reason,
            },
            _ => DndEffective::Unconfirmed {
                last_confirmed: self.dnd_shell.clone(),
            },
        }
    }

    pub fn saved_dnd_plan(&self, scope: SaveScope) -> Option<DndPlan> {
        self.preferences
            .get(scope, keys::DND_PLAN)
            .and_then(|value| DndPlan::from_json(&value).ok().flatten())
    }

    // -- tokens ------------------------------------------------------------

    fn effective_bool(&self, key: &str) -> bool {
        self.preferences
            .effective(key)
            .and_then(|value| value.as_bool())
            .unwrap_or(false)
    }

    pub fn display_tokens(&self) -> DisplayTokens {
        let high_contrast = self.effective_bool(keys::HIGH_CONTRAST);
        let theme = if high_contrast {
            Theme::HighContrast
        } else {
            match self
                .preferences
                .effective(keys::THEME)
                .and_then(|value| value.as_str().map(str::to_string))
                .as_deref()
            {
                Some("dark") => Theme::Dark,
                _ => Theme::Light,
            }
        };
        DisplayTokens { theme }
    }

    pub fn accessibility_preferences(&self) -> AccessibilityPreferences {
        AccessibilityPreferences {
            reduced_motion: self.effective_bool(keys::REDUCE_MOTION),
        }
    }

    /// Complete effective accessibility set of this login, read from the
    /// Session-owned store. Hosts consume it to render the applied state of
    /// every supported preference (C-115).
    pub fn effective_accessibility(&self) -> EffectiveAccessibilityPreferences {
        EffectiveAccessibilityPreferences {
            large_text: self.effective_bool(keys::LARGE_TEXT),
            high_contrast: self.effective_bool(keys::HIGH_CONTRAST),
            reduce_transparency: self.effective_bool(keys::REDUCE_TRANSPARENCY),
            reduce_motion: self.effective_bool(keys::REDUCE_MOTION),
        }
    }

    /// Reason why the login-only scope is unavailable, if the deployment has
    /// no formal Session client to read or publish the login-effective
    /// context.
    pub fn login_context_unavailable(&self) -> Option<&str> {
        self.preferences.login_context_unavailable()
    }

    /// Draft-only sample presentation. Hosts render this beside the settings
    /// window without touching the effective shell tokens (C-102, C-115).
    pub fn sample_preview(&self) -> SamplePreview {
        let high_contrast = self
            .accessibility
            .get(keys::HIGH_CONTRAST)
            .copied()
            .unwrap_or(false);
        let reduce_motion = self
            .accessibility
            .get(keys::REDUCE_MOTION)
            .copied()
            .unwrap_or(false);
        let large_text = self
            .accessibility
            .get(keys::LARGE_TEXT)
            .copied()
            .unwrap_or(false);
        let reduce_transparency = self
            .accessibility
            .get(keys::REDUCE_TRANSPARENCY)
            .copied()
            .unwrap_or(false);
        let theme = if high_contrast {
            Theme::HighContrast
        } else {
            match self.appearance.theme.as_str() {
                "dark" => Theme::Dark,
                _ => Theme::Light,
            }
        };
        let wallpaper =
            if !self.appearance.wallpaper.is_empty() && readable(&self.appearance.wallpaper) {
                Some(self.appearance.wallpaper.clone())
            } else {
                None
            };
        let fallback_reason = self.appearance.wallpaper_error.clone().or_else(|| {
            if !self.appearance.wallpaper.is_empty() && wallpaper.is_none() {
                Some("壁纸不可读，使用主题背景色".into())
            } else if self.appearance.wallpaper.is_empty() && self.appearance_wallpaper_lost() {
                Some("已保存的壁纸不可读，使用主题背景色".into())
            } else {
                None
            }
        });
        SamplePreview {
            display_tokens: DisplayTokens { theme },
            accessibility: AccessibilityPreferences {
                reduced_motion: reduce_motion,
            },
            accent: self.appearance.accent.clone(),
            wallpaper,
            large_text,
            high_contrast,
            reduce_transparency,
            reduce_motion,
            fallback_reason,
        }
    }

    // -- rendering ---------------------------------------------------------

    pub fn render_current(&self) -> PageView {
        pages::render(self)
    }

    pub fn navigation_model(&self) -> ControlModel {
        let visible = self.visible_pages();
        let current_page = self.current_page();
        let current = visible
            .contains(&current_page)
            .then(|| action_id("nav", current_page.id()));
        let items = visible
            .into_iter()
            .map(|page| luwe_sdk_controls::NavigationItem {
                target_id: action_id("nav", page.id()),
                label: page.title().to_string(),
                availability: luwe_sdk_controls::Availability::Enabled,
            })
            .collect();
        ControlModel::NavigationGroup(luwe_sdk_controls::NavigationGroup {
            control_id: luwe_sdk_controls::ControlId::new("navigation"),
            name: "设置".into(),
            items,
            current,
            direction: luwe_sdk_controls::Direction::Ltr,
        })
    }

    pub fn search_model(&self) -> ControlModel {
        field_control(
            "search",
            "search:query",
            "搜索分类",
            None,
            None,
            Some(&self.search),
            luwe_sdk_controls::Availability::Enabled,
            None,
        )
    }

    pub fn search_controls(&self) -> Vec<ControlModel> {
        let mut controls = vec![self.search_model()];
        if !self.search.is_empty() {
            controls.push(button_control(
                "search.clear",
                "search:clear",
                "清除搜索",
                luwe_sdk_controls::Availability::Enabled,
                luwe_sdk_controls::BusinessStatus::Idle,
                None,
            ));
        }
        if self.visible_pages().is_empty() {
            controls.push(message_control(
                "search.empty",
                "没有匹配的分类",
                "清除搜索或返回分类列表。",
                luwe_sdk_controls::MessageSeverity::Info,
                None,
            ));
        }
        controls
    }

    /// Sidebar/narrow category controls: search first, then the filtered
    /// navigation list. A no-match search keeps the empty state instead of an
    /// empty navigation group.
    pub fn categories_controls(&self) -> Vec<ControlModel> {
        let mut controls = self.search_controls();
        if !self.visible_pages().is_empty() {
            controls.push(self.navigation_model());
        }
        controls
    }

    // -- event dispatch ----------------------------------------------------

    pub fn handle_event(&mut self, event: UserEvent) {
        let verb_target = event.action_id.as_str().to_string();
        let (verb, target) = crate::model::split_action(&verb_target);
        let target = target.unwrap_or("");
        match verb {
            "confirm" => {
                if matches!(event.kind, UserEventKind::Activated) {
                    self.confirm_pending(target);
                }
            }
            "cancel" => {
                if matches!(event.kind, UserEventKind::Activated) {
                    self.cancel_pending(target);
                }
            }
            "nav" => {
                if target == "categories" {
                    self.open_categories();
                } else if let Some(page) = PageId::parse(target) {
                    self.open_page(page);
                }
            }
            "search" => match event.kind {
                UserEventKind::FieldEditRequested { value } => self.set_search(value),
                UserEventKind::Activated => self.clear_search(),
                _ => {}
            },
            "reload" => self.reload_domain(target),
            "sound.route" => {
                if let UserEventKind::SelectionRequested { value } = event.kind {
                    self.select_audio_route(target, &value);
                }
            }
            "sound.route.confirm" => {
                if matches!(event.kind, UserEventKind::Activated) {
                    self.request_audio_route(target);
                }
            }
            "sound.route.cancel" => {
                if matches!(event.kind, UserEventKind::Activated) {
                    self.cancel_audio_route(target);
                }
            }
            "sound.app.volume" => {
                if let UserEventKind::FieldEditRequested { value } = event.kind {
                    self.request_audio_app_volume(target, &value);
                }
            }
            "sound.device.volume" => {
                if let UserEventKind::FieldEditRequested { value } = event.kind {
                    self.request_audio_device_volume(target, &value);
                }
            }
            "sound.stream.volume" => {
                if let UserEventKind::FieldEditRequested { value } = event.kind {
                    self.request_audio_stream_volume(target, &value);
                }
            }
            "sound.stream.mute" => {
                if let UserEventKind::SwitchRequested { desired } = event.kind {
                    self.request_audio_stream_mute(target, desired);
                }
            }
            "network.activate" => {
                if matches!(event.kind, UserEventKind::Activated) {
                    self.request_network_activate(target);
                }
            }
            "network.disconnect" => {
                if matches!(event.kind, UserEventKind::Activated) {
                    self.request_network_disconnect(target);
                }
            }
            "bluetooth.pair" => {
                if matches!(event.kind, UserEventKind::Activated) {
                    self.request_bluetooth_pair(target);
                }
            }
            "bluetooth.unpair" => {
                if matches!(event.kind, UserEventKind::Activated) {
                    self.request_bluetooth_unpair(target);
                }
            }
            "bluetooth.challenge" => {
                if matches!(event.kind, UserEventKind::Activated) {
                    self.request_bluetooth_challenge(target);
                }
            }
            "bluetooth.adapter.powered" => {
                if let UserEventKind::SwitchRequested { desired } = event.kind {
                    self.request_bluetooth_powered(target, desired);
                }
            }
            "power.suspend" => {
                if matches!(event.kind, UserEventKind::Activated) {
                    self.request_suspend();
                }
            }
            "power.profile" => {
                self.set_row_failure(
                    "power.profile",
                    "unsupported",
                    Some("Services 未提供节能档位切换路径"),
                );
            }
            "volume.mount" => {
                if matches!(event.kind, UserEventKind::Activated) {
                    self.request_volume_mount(target, true);
                }
            }
            "volume.unmount" => {
                if matches!(event.kind, UserEventKind::Activated) {
                    self.request_volume_mount(target, false);
                }
            }
            "language.field" => {
                if let UserEventKind::FieldEditRequested { value } = event.kind {
                    self.edit_regional(target, &value);
                } else if let UserEventKind::SelectionRequested { value } = event.kind {
                    self.edit_regional(target, &value);
                }
            }
            "language.preview" => self.preview_regional(),
            "language.save" => {
                if let Some(scope) = SaveScope::parse(target) {
                    self.save_regional(scope);
                }
            }
            "system.timezone" => {
                if let UserEventKind::FieldEditRequested { value } = event.kind {
                    self.request_system_timezone(&value);
                }
            }
            "system.layout" => {
                if let UserEventKind::FieldEditRequested { value } = event.kind {
                    self.request_system_layout(&value);
                }
            }
            "appearance.theme" => {
                if let UserEventKind::SelectionRequested { value } = event.kind {
                    self.edit_appearance_theme(&value);
                }
            }
            "appearance.accent" => {
                if let UserEventKind::SelectionRequested { value } = event.kind {
                    self.edit_appearance_accent(&value);
                }
            }
            "appearance.wallpaper" => {
                if let UserEventKind::FieldEditRequested { value } = event.kind {
                    self.edit_appearance_wallpaper(&value);
                }
            }
            "appearance.save" => {
                if let Some(scope) = SaveScope::parse(target) {
                    self.save_appearance(scope);
                }
            }
            "accessibility.toggle" => {
                if let UserEventKind::SwitchRequested { desired } = event.kind {
                    self.toggle_accessibility_preview(target, desired);
                }
            }
            "accessibility.apply" => {
                if matches!(event.kind, UserEventKind::Activated) {
                    let (key, scope) = target.split_once('|').unwrap_or((target, "login"));
                    if let Some(scope) = SaveScope::parse(scope) {
                        self.apply_accessibility(key, scope, None);
                    }
                }
            }
            "notifications.dnd.enabled" => {
                if let UserEventKind::SwitchRequested { desired } = event.kind {
                    self.dnd_set_enabled(desired);
                }
            }
            "notifications.dnd.weekday" => {
                if let UserEventKind::SwitchRequested { desired } = event.kind {
                    if let Ok(weekday) = target.parse::<u8>() {
                        self.dnd_set_weekday(weekday, desired);
                    }
                }
            }
            "notifications.dnd.start" | "notifications.dnd.end" => {
                if let UserEventKind::FieldEditRequested { value } = event.kind {
                    let which = if verb.ends_with("start") {
                        "start"
                    } else {
                        "end"
                    };
                    self.dnd_set_time(which, &value);
                }
            }
            "notifications.dnd.save" => {
                if let Some(scope) = SaveScope::parse(target) {
                    self.save_dnd(scope);
                }
            }
            "notifications.dnd.clear" => {
                if let Some(scope) = SaveScope::parse(target) {
                    self.clear_dnd(scope);
                }
            }
            "notifications.dnd.manual" => {
                self.set_row_failure("dnd.manual", "unsupported", Some("手动勿扰需由 Shell 确认"));
            }
            "notifications.banner" => {
                self.set_row_failure(
                    &format!("notifications.banner:{target}"),
                    "unsupported",
                    Some("尚无 Shell 通知客户端"),
                );
            }
            "notifications.lock_timeout" => {
                self.set_row_failure(
                    "notifications.lock_timeout",
                    "unsupported",
                    Some("尚无 Seatloom 锁屏策略客户端"),
                );
            }
            "notifications.clear_history" => {
                self.set_row_failure(
                    "notifications.clear_history",
                    "unsupported",
                    Some("尚无 Files 历史客户端"),
                );
            }
            "display.preview" | "display.trial" | "display.keep" | "display.restore" => {
                self.set_row_failure(
                    "display.trial",
                    "authorization_unavailable",
                    Some("尚无 Seatloom 显示布局客户端与授权路径"),
                );
            }
            "display.brightness" => {
                if let UserEventKind::FieldEditRequested { value } = event.kind {
                    self.request_brightness(target, &value);
                }
            }
            "account.preferred_seat.save" => {
                self.set_row_failure(
                    "account.preferred_seat",
                    "unsupported",
                    Some("尚未读取到席位清单"),
                );
            }
            "account.seat.new"
            | "account.seat.assign"
            | "account.seat.release"
            | "account.seat.remove" => {
                self.set_row_failure(
                    "account.seat",
                    "authorization_unavailable",
                    Some("尚无 Seat 管理客户端与授权路径"),
                );
            }
            "account.password" => {
                self.set_row_failure(
                    "account.password",
                    "unsupported",
                    Some("密码变更需系统可信对话"),
                );
            }
            "defaults.select" => {
                self.set_row_failure(
                    &format!("defaults.{target}"),
                    "unsupported",
                    Some("尚无正式默认应用解析客户端"),
                );
            }
            "remote.policy" => {
                self.set_row_failure(
                    "remote.policy",
                    "unsupported",
                    Some("尚无 luwe-remote 策略客户端"),
                );
            }
            "input.layout" | "input.shortcut" | "input.method" | "input.device" => {
                self.set_row_failure(
                    "input.controls",
                    "authorization_unavailable",
                    Some("尚无 Seatloom 输入仲裁与输入法服务客户端"),
                );
            }
            "power.timeout" => {
                let key = if target == "idle_suspend" {
                    "power.idle_suspend"
                } else {
                    "power.screen_blank"
                };
                self.set_row_failure(
                    key,
                    "authorization_unavailable",
                    Some(if target == "idle_suspend" {
                        "尚无整机挂起策略与授权路径"
                    } else {
                        "尚无 Seatloom 熄屏策略客户端"
                    }),
                );
            }
            _ => {}
        }
    }

    // -- service action builders ------------------------------------------

    fn online_state(&mut self, row_key: &str, domain: &str) -> Option<DomainState> {
        let Some(state) = self.services.domain(domain) else {
            self.set_row_failure(row_key, "service_unavailable", Some("未连接 luwe-services"));
            return None;
        };
        if !state.is_online() {
            let reason = state
                .last_error
                .clone()
                .unwrap_or_else(|| state.health().label().to_string());
            self.set_row_failure(row_key, "backend_unavailable", Some(&reason));
            return None;
        }
        Some(state)
    }

    fn stage_system_submission(&mut self, prepared: PreparedSubmission) {
        if self.pending_confirmation.is_some()
            || self
                .rows
                .get(&prepared.row_key)
                .is_some_and(|row| row.pending.is_some())
        {
            return;
        }
        let Some(state) = self.services.domain(&prepared.domain) else {
            return;
        };
        if !state.is_online() {
            return;
        }
        self.next_confirmation_token = self.next_confirmation_token.saturating_add(1);
        let token = self.next_confirmation_token;
        let (title, body) = confirmation_copy(&prepared);
        self.pending_confirmation = Some(PendingConfirmation {
            token,
            title,
            body,
            prepared,
            login_generation: state.subscription.login_generation.clone(),
            source_generation: state.subscription.source_generation.clone(),
        });
    }

    fn confirm_pending(&mut self, token: &str) {
        let Ok(token) = token.parse::<u64>() else {
            return;
        };
        let Some(confirmation) = self.pending_confirmation.take() else {
            return;
        };
        if confirmation.token != token {
            self.pending_confirmation = Some(confirmation);
            return;
        }
        if let Err((code, detail)) = self.validate_prepared(&confirmation) {
            self.set_row_failure(&confirmation.prepared.row_key, code, Some(detail.as_str()));
            return;
        }
        if confirmation.prepared.action == "audio.set_route" {
            if let Some(direction) = confirmation
                .prepared
                .values
                .get("direction")
                .and_then(Json::as_str)
            {
                self.route_drafts.remove(direction);
            }
        }
        let prepared = confirmation.prepared;
        self.submit_service(
            &prepared.row_key,
            &prepared.domain,
            &prepared.action,
            &prepared.purpose,
            &prepared.scope,
            prepared.targets,
            prepared.values,
            prepared.requested_display,
            prepared.requested_json,
            prepared.readback,
            &prepared.capability,
        );
    }

    fn cancel_pending(&mut self, token: &str) {
        if self
            .pending_confirmation
            .as_ref()
            .is_some_and(|confirmation| confirmation.token.to_string() == token)
        {
            self.pending_confirmation = None;
        }
    }

    fn validate_prepared(
        &self,
        confirmation: &PendingConfirmation,
    ) -> Result<(), (&'static str, String)> {
        let prepared = &confirmation.prepared;
        let Some(state) = self.services.domain(&prepared.domain) else {
            return Err(("service_unavailable", "未连接 luwe-services".into()));
        };
        if !state.is_online() {
            let reason = state
                .last_error
                .clone()
                .unwrap_or_else(|| state.health().label().to_string());
            return Err(("backend_unavailable", reason));
        }
        if confirmation.login_generation != state.subscription.login_generation
            || confirmation.source_generation != state.subscription.source_generation
        {
            return Err((
                "stale_revision",
                "授权来源或登录代已变化，未提交旧确认".into(),
            ));
        }
        if !state.write_capability(&prepared.capability) {
            return Err(("not_authorized", "写能力已撤回或未获授权".into()));
        }
        if prepared.action == "network.activate_saved"
            && !NetworkFacts::from_domain(&state).activation_profile_evidence()
        {
            return Err((
                "readback_unavailable",
                "Services 未发布活动连接的 profile 关联，无法确认所选配置".into(),
            ));
        }
        if prepared.domain == "display_brightness" && !state.read_capability("read_brightness") {
            return Err(("not_authorized", "该输出读权限已撤回".into()));
        }
        for target in &prepared.targets {
            let Some(resource) = state.resource(&target.kind, &target.id) else {
                return Err(("target_gone", "目标已不在当前清单".into()));
            };
            let Some(meta) = wire::resource_meta(resource) else {
                return Err(("target_gone", "目标缺少资源代".into()));
            };
            if meta.generation != target.generation {
                return Err(("target_gone", "目标已更换，未发送旧申请".into()));
            }
        }
        if prepared.domain == "display_brightness" {
            let Some(target) = prepared.targets.first() else {
                return Err(("target_gone", "缺少目标输出".into()));
            };
            let Some(resource) = state.resource("output", &target.id) else {
                return Err(("target_gone", "目标输出不在当前清单".into()));
            };
            if wire::field_bool(resource, "write_capable") != Some(true) {
                return Err(("not_authorized", "该输出不可写背光".into()));
            }
            if wire::field_f64(resource, "brightness").is_none() {
                return Err(("not_authorized", "当前输出读值已撤回".into()));
            }
            let Some(max) = wire::field_f64(resource, "max_brightness")
                .or_else(|| wire::field_f64(resource, "max"))
            else {
                return Err(("not_authorized", "未读取到该输出最大亮度".into()));
            };
            let Some(candidate) = prepared.requested_json.as_f64() else {
                return Err(("invalid_field", "亮度候选值无效".into()));
            };
            if !candidate.is_finite() || candidate < 0.0 || candidate > max {
                return Err(("invalid_field", "亮度候选值超出当前范围".into()));
            }
        }
        if prepared.action == "power.suspend" {
            let facts = PowerActionFacts::from_domain(&state);
            if !facts.can_suspend
                || facts.availability.get("suspend").map(String::as_str) != Some("yes")
            {
                return Err(("not_authorized", "整机挂起能力或授权路径未确认".into()));
            }
        }
        if prepared.action == "bluetooth.pair" || prepared.action == "bluetooth.unpair" {
            let facts = BluetoothFacts::from_domain(&state);
            let Some(target) = prepared.targets.first() else {
                return Err(("target_gone", "缺少目标蓝牙设备".into()));
            };
            let Some(device) = facts.devices.iter().find(|device| device.id == target.id) else {
                return Err(("target_gone", "设备不在当前清单".into()));
            };
            let expected_paired = prepared.action == "bluetooth.pair";
            if device.paired != Some(!expected_paired) {
                return Err(("stale_revision", "设备配对状态已变化，未提交旧确认".into()));
            }
        }
        if prepared.action == "audio.set_route" {
            let direction = prepared
                .values
                .get("direction")
                .and_then(Json::as_str)
                .unwrap_or("");
            let Some(target) = prepared.targets.first() else {
                return Err(("target_gone", "缺少目标设备".into()));
            };
            if self
                .route_drafts
                .get(direction)
                .map(|(id, generation)| (id.as_str(), generation.as_str()))
                != Some((target.id.as_str(), target.generation.as_str()))
            {
                return Err(("stale_revision", "路由草稿已变化，未提交旧确认".into()));
            }
            let facts = AudioFacts::from_domain(&state);
            let Some(node) = facts.nodes.iter().find(|node| node.id == target.id) else {
                return Err(("target_gone", "目标设备不在当前清单".into()));
            };
            if node.is_stream || node.direction.as_deref() != Some(direction) {
                return Err(("target_gone", "目标设备方向或类型已变化".into()));
            }
            if !facts.can_read {
                return Err(("not_authorized", "音频读取许可已撤回".into()));
            }
        }
        if prepared.action == "audio.set_device_volume" {
            let facts = AudioFacts::from_domain(&state);
            let Some(target) = prepared.targets.first() else {
                return Err(("target_gone", "缺少目标设备".into()));
            };
            let Some(node) = facts.nodes.iter().find(|node| node.id == target.id) else {
                return Err(("target_gone", "目标设备不在当前清单".into()));
            };
            if !facts.device_volume_writable(node) || node.volume_percent.is_none() {
                return Err(("not_authorized", "设备主音量写能力或读值已撤回".into()));
            }
        }
        if prepared.action == "volume.mount" || prepared.action == "volume.unmount" {
            let facts = VolumeFacts::from_domain(&state);
            let Some(target) = prepared.targets.first() else {
                return Err(("target_gone", "缺少目标卷".into()));
            };
            let Some(block) = facts.blocks.iter().find(|block| block.id == target.id) else {
                return Err(("target_gone", "卷不在当前清单".into()));
            };
            let allowed = if prepared.action == "volume.mount" {
                block.write_capable
            } else {
                block.unmount_capable
            };
            if !allowed {
                return Err(("not_authorized", "该卷写能力已撤回".into()));
            }
        }
        Ok(())
    }

    fn select_audio_route(&mut self, direction: &str, node_id: &str) {
        if !matches!(direction, "input" | "output") {
            return;
        }
        let Some(state) = self.services.domain("audio") else {
            return;
        };
        if !state.is_online() {
            return;
        }
        let facts = AudioFacts::from_domain(&state);
        if !facts.can_read || !facts.can_set_route {
            return;
        }
        let valid = facts.nodes.iter().any(|node| {
            !node.is_stream && node.id == node_id && node.direction.as_deref() == Some(direction)
        });
        if valid {
            let generation = facts
                .nodes
                .iter()
                .find(|node| node.id == node_id)
                .map(|node| node.generation.clone())
                .unwrap_or_default();
            self.route_drafts
                .insert(direction.to_string(), (node_id.to_string(), generation));
            let row_key = format!("audio.route.{direction}");
            if let Some(row) = self.rows.get_mut(&row_key) {
                if row.pending.is_none() {
                    row.status = RowStatus::Idle;
                }
            }
        }
    }

    fn cancel_audio_route(&mut self, direction: &str) {
        self.route_drafts.remove(direction);
        let row_key = format!("audio.route.{direction}");
        if let Some(row) = self.rows.get_mut(&row_key) {
            if row.pending.is_none() {
                row.status = RowStatus::Idle;
            }
        }
    }

    fn request_audio_route(&mut self, direction: &str) {
        let row_key = format!("audio.route.{direction}");
        if !matches!(direction, "input" | "output") {
            self.set_row_failure(&row_key, "invalid_field", Some("未知音频方向"));
            return;
        }
        let Some((node_id, selected_generation)) = self.route_drafts.get(direction).cloned() else {
            self.set_row_failure(&row_key, "invalid_field", Some("尚未选择路由候选"));
            return;
        };
        let Some(state) = self.online_state(&row_key, "audio") else {
            return;
        };
        let facts = AudioFacts::from_domain(&state);
        if !facts.can_read {
            self.set_row_failure(&row_key, "not_authorized", Some("音频读取许可已撤回"));
            return;
        }
        if !facts.can_set_route {
            self.set_row_failure(
                &row_key,
                "not_authorized",
                Some("共享路由写能力未开放（需后端授权）"),
            );
            return;
        }
        let Some(node) = facts.nodes.iter().find(|node| node.id == node_id) else {
            self.set_row_failure(&row_key, "target_gone", Some("目标设备不在当前清单"));
            return;
        };
        if node.is_stream || node.direction.as_deref() != Some(direction) {
            self.set_row_failure(&row_key, "invalid_field", Some("设备方向不匹配"));
            return;
        }
        if node.generation != selected_generation {
            self.route_drafts.remove(direction);
            self.set_row_failure(
                &row_key,
                "target_gone",
                Some("所选设备已更换，未发送旧选择"),
            );
            return;
        }
        let mut values = BTreeMap::new();
        values.insert("direction".into(), Json::String(direction.into()));
        self.stage_system_submission(PreparedSubmission {
            row_key,
            domain: "audio".into(),
            action: "audio.set_route".into(),
            purpose: "settings_change".into(),
            scope: "system".into(),
            capability: "set_route".into(),
            targets: vec![TargetRef {
                kind: "node".into(),
                id: node.id.clone(),
                generation: node.generation.clone(),
            }],
            values,
            requested_display: format!("{direction} → {}", node.id),
            requested_json: Json::String(node.id.clone()),
            readback: ReadbackRule::Route {
                direction: direction.into(),
                target_id: node.id.clone(),
            },
        });
    }

    fn request_audio_device_volume(&mut self, node_id: &str, raw: &str) {
        let row_key = format!("audio.device.volume:{node_id}");
        let Ok(volume) = raw.trim().parse::<i64>() else {
            self.set_row_failure(&row_key, "invalid_field", Some("音量必须是 0–100 的整数"));
            return;
        };
        if !(0..=100).contains(&volume) {
            self.set_row_failure(&row_key, "invalid_field", Some("音量必须是 0–100 的整数"));
            return;
        }
        let Some(state) = self.online_state(&row_key, "audio") else {
            return;
        };
        let facts = AudioFacts::from_domain(&state);
        let Some(node) = facts.nodes.iter().find(|node| node.id == node_id) else {
            self.set_row_failure(&row_key, "target_gone", Some("目标设备不在当前清单"));
            return;
        };
        if !facts.device_volume_writable(node) {
            self.set_row_failure(&row_key, "not_authorized", Some("设备主音量写能力未开放"));
            return;
        }
        if node.volume_percent.is_none() {
            self.set_row_failure(&row_key, "not_authorized", Some("未读取到设备音量"));
            return;
        }
        let mut values = BTreeMap::new();
        values.insert("volume".into(), Json::from(volume));
        self.stage_system_submission(PreparedSubmission {
            row_key,
            domain: "audio".into(),
            action: "audio.set_device_volume".into(),
            purpose: "settings_change".into(),
            scope: "system".into(),
            capability: "set_device_volume".into(),
            targets: vec![TargetRef {
                kind: "node".into(),
                id: node.id.clone(),
                generation: node.generation.clone(),
            }],
            values,
            requested_display: format!("{volume}%"),
            requested_json: Json::from(volume),
            readback: ReadbackRule::Field {
                resource_kind: "node".into(),
                resource_id: node.id.clone(),
                field: "volume_percent".into(),
                expected: Json::from(volume),
            },
        });
    }

    fn request_audio_stream_volume(&mut self, node_id: &str, raw: &str) {
        let row_key = format!("audio.stream.volume:{node_id}");
        let volume = match raw.trim().parse::<i64>() {
            Ok(volume) if (0..=100).contains(&volume) => volume,
            _ => {
                self.reject_audio_stream_volume_input(&row_key);
                return;
            }
        };
        // A queued independent input must not overwrite a write already in
        // flight: keeping the pending request and its whole-group tag lets the
        // real receipt confirm and fold into the group badge (AC-37).
        if self
            .rows
            .get(&row_key)
            .is_some_and(|row| row.pending.is_some())
        {
            return;
        }
        let row = self.rows.entry(row_key.clone()).or_default();
        // An independent stream write supersedes any whole-group request tag,
        // so its outcome never folds into the group badge (AC-37).
        row.group_request = None;
        row.validation_error = None;
        self.submit_audio_stream_volume(node_id, volume, None);
    }

    fn reject_audio_stream_volume_input(&mut self, row_key: &str) {
        let message = "音量必须是 0–100 的整数";
        if self
            .rows
            .get(row_key)
            .is_some_and(|row| row.pending.is_some())
        {
            // The in-flight request keeps its status and group tag; the
            // validation hint sits beside the field until a valid value is
            // submitted, and receipts do not clear it (VIS-03, AC-37).
            self.rows
                .entry(row_key.to_string())
                .or_default()
                .validation_error = Some(message.to_string());
            return;
        }
        let row = self.rows.entry(row_key.to_string()).or_default();
        row.group_request = None;
        row.validation_error = None;
        self.set_row_failure(row_key, "invalid_field", Some(message));
    }

    fn submit_audio_stream_volume(
        &mut self,
        node_id: &str,
        volume: i64,
        group_request: Option<&str>,
    ) {
        let row_key = format!("audio.stream.volume:{node_id}");
        let Some(state) = self.online_state(&row_key, "audio") else {
            return;
        };
        let facts = AudioFacts::from_domain(&state);
        let Some(node) = facts.nodes.iter().find(|node| node.id == node_id) else {
            self.set_row_failure(&row_key, "target_gone", Some("音频流已不在当前清单"));
            return;
        };
        if !facts.stream_volume_writable(node) {
            self.set_row_failure(
                &row_key,
                "not_authorized",
                Some(if node.attributed_application().is_none() {
                    "归属未确认的流不提供应用音量写入"
                } else {
                    "本登录音频流写能力未开放"
                }),
            );
            return;
        }
        if node.volume_percent.is_none() {
            self.set_row_failure(&row_key, "not_authorized", Some("未读取到该流音量"));
            return;
        }
        let mut values = BTreeMap::new();
        values.insert("volume".into(), Json::from(volume));
        // Tag the row with the whole-group request id so a group badge folds
        // only rows from the same request; an independent write carries none.
        let row = self.rows.entry(row_key.clone()).or_default();
        if row.pending.is_none() {
            row.group_request = group_request.map(str::to_string);
            row.validation_error = None;
        }
        self.submit_service(
            &row_key,
            "audio",
            "audio.set_stream_volume",
            "settings_change",
            "login",
            vec![TargetRef {
                kind: "node".into(),
                id: node.id.clone(),
                generation: node.generation.clone(),
            }],
            values,
            format!("{volume}%"),
            Json::from(volume),
            ReadbackRule::Field {
                resource_kind: "node".into(),
                resource_id: node.id.clone(),
                field: "volume_percent".into(),
                expected: Json::from(volume),
            },
            "set_stream_volume",
        );
    }

    fn request_audio_app_volume(&mut self, group_key: &str, raw: &str) {
        let row_key = format!("audio.app.volume:{group_key}");
        let Ok(volume) = raw.trim().parse::<i64>() else {
            self.set_row_failure(&row_key, "invalid_field", Some("音量必须是 0–100 的整数"));
            return;
        };
        if !(0..=100).contains(&volume) {
            self.set_row_failure(&row_key, "invalid_field", Some("音量必须是 0–100 的整数"));
            return;
        }
        let Some(state) = self.online_state(&row_key, "audio") else {
            return;
        };
        let facts = AudioFacts::from_domain(&state);
        let Some(group) = facts
            .app_groups()
            .into_iter()
            .find(|group| group.key == group_key)
        else {
            self.set_row_failure(&row_key, "target_gone", Some("应用音频流已不在当前清单"));
            return;
        };
        let writable: Vec<AudioNode> = group
            .streams
            .iter()
            .filter(|stream| {
                facts.stream_volume_writable(stream) && stream.volume_percent.is_some()
            })
            .cloned()
            .collect();
        if writable.is_empty() {
            self.set_row_failure(
                &row_key,
                "not_authorized",
                Some("该应用没有本登录可写的音频流"),
            );
            return;
        }
        let eligible: Vec<String> = writable
            .iter()
            .filter(|stream| {
                !self
                    .rows
                    .get(&format!("audio.stream.volume:{}", stream.id))
                    .is_some_and(|row| row.pending.is_some())
            })
            .map(|stream| stream.id.clone())
            .collect();
        if eligible.is_empty() {
            self.set_row_failure(&row_key, "busy", Some("该应用可写的音频流都在等待结果"));
            return;
        }
        // One request id for the whole group: every stream submitted here is
        // tagged with it, so the group badge folds only this request's rows.
        let group_request = luwe_services::util::new_request_id();
        let group_row = self.rows.entry(row_key.clone()).or_default();
        group_row.status = RowStatus::Idle;
        group_row.pending = None;
        group_row.group_request = Some(group_request.clone());
        group_row.group_targets = eligible
            .iter()
            .map(|stream_id| format!("audio.stream.volume:{stream_id}"))
            .collect();
        for stream_id in &eligible {
            self.submit_audio_stream_volume(stream_id.as_str(), volume, Some(&group_request));
        }
    }

    fn request_audio_stream_mute(&mut self, node_id: &str, desired: bool) {
        let row_key = format!("audio.stream.mute:{node_id}");
        let Some(state) = self.online_state(&row_key, "audio") else {
            return;
        };
        let facts = AudioFacts::from_domain(&state);
        let Some(node) = facts.nodes.iter().find(|node| node.id == node_id) else {
            self.set_row_failure(&row_key, "target_gone", Some("音频流已不在当前清单"));
            return;
        };
        if !facts.stream_mute_writable(node) {
            self.set_row_failure(
                &row_key,
                "not_authorized",
                Some(if node.attributed_application().is_none() {
                    "归属未确认的流不提供应用音量写入"
                } else {
                    "本登录音频流写能力未开放"
                }),
            );
            return;
        }
        if node.mute.is_none() {
            self.set_row_failure(&row_key, "not_authorized", Some("未读取到该流静音状态"));
            return;
        }
        let mut values = BTreeMap::new();
        values.insert("mute".into(), Json::Bool(desired));
        self.submit_service(
            &row_key,
            "audio",
            "audio.set_stream_mute",
            "settings_change",
            "login",
            vec![TargetRef {
                kind: "node".into(),
                id: node.id.clone(),
                generation: node.generation.clone(),
            }],
            values,
            if desired {
                "静音".into()
            } else {
                "取消静音".into()
            },
            Json::Bool(desired),
            ReadbackRule::Field {
                resource_kind: "node".into(),
                resource_id: node.id.clone(),
                field: "mute".into(),
                expected: Json::Bool(desired),
            },
            "set_stream_mute",
        );
    }

    fn request_network_activate(&mut self, profile_id: &str) {
        let row_key = format!("network.activate:{profile_id}");
        let Some(state) = self.online_state(&row_key, "network") else {
            return;
        };
        let facts = NetworkFacts::from_domain(&state);
        if !facts.can_activate {
            self.set_row_failure(
                &row_key,
                "not_authorized",
                Some("共享网络写能力未开放（需后端授权）"),
            );
            return;
        }
        if !facts.activation_profile_evidence() {
            // The projection cannot attribute an activated connection to the
            // requested profile, so the write path stays closed instead of
            // reporting a result it could never verify.
            self.set_row_failure(
                &row_key,
                "readback_unavailable",
                Some("Services 未发布活动连接的 profile 关联，无法确认所选配置"),
            );
            return;
        }
        let Some(profile) = facts
            .profiles
            .iter()
            .find(|profile| profile.id == profile_id)
        else {
            self.set_row_failure(&row_key, "target_gone", Some("配置不在当前清单"));
            return;
        };
        let Some(device) = facts.devices.first() else {
            self.set_row_failure(&row_key, "target_gone", Some("没有可用的网络设备"));
            return;
        };
        let prior_connection_ids = facts
            .active_connections
            .iter()
            .filter(|connection| {
                connection.device.as_deref() == Some(device.id.as_str())
                    || connection
                        .devices
                        .as_ref()
                        .is_some_and(|devices| devices.iter().any(|id| id == &device.id))
            })
            .map(|connection| connection.id.clone())
            .collect();
        self.stage_system_submission(PreparedSubmission {
            row_key,
            domain: "network".into(),
            action: "network.activate_saved".into(),
            purpose: "settings_change".into(),
            scope: "system".into(),
            capability: "activate".into(),
            targets: vec![
                TargetRef {
                    kind: "device".into(),
                    id: device.id.clone(),
                    generation: device.generation.clone(),
                },
                TargetRef {
                    kind: "profile".into(),
                    id: profile.id.clone(),
                    generation: profile.generation.clone(),
                },
            ],
            values: BTreeMap::new(),
            requested_display: profile.name.clone().unwrap_or_else(|| profile.id.clone()),
            requested_json: Json::String(profile.id.clone()),
            readback: ReadbackRule::ActiveConnection {
                device_id: device.id.clone(),
                profile_id: profile.id.clone(),
                prior_connection_ids,
            },
        });
    }

    fn request_network_disconnect(&mut self, connection_id: &str) {
        let row_key = format!("network.disconnect:{connection_id}");
        let Some(state) = self.online_state(&row_key, "network") else {
            return;
        };
        let facts = NetworkFacts::from_domain(&state);
        if !facts.can_disconnect {
            self.set_row_failure(
                &row_key,
                "not_authorized",
                Some("共享网络写能力未开放（需后端授权）"),
            );
            return;
        }
        let Some(connection) = facts
            .active_connections
            .iter()
            .find(|connection| connection.id == connection_id)
        else {
            self.set_row_failure(&row_key, "target_gone", Some("连接不在当前清单"));
            return;
        };
        let other_active_ids = facts
            .active_connections
            .iter()
            .filter(|other| other.id != connection.id)
            .map(|other| other.id.clone())
            .collect();
        self.stage_system_submission(PreparedSubmission {
            row_key,
            domain: "network".into(),
            action: "network.disconnect".into(),
            purpose: "settings_change".into(),
            scope: "system".into(),
            capability: "disconnect".into(),
            targets: vec![TargetRef {
                kind: "active_connection".into(),
                id: connection.id.clone(),
                generation: connection.generation.clone(),
            }],
            values: BTreeMap::new(),
            requested_display: format!("断开 {}", connection.id),
            requested_json: Json::String(connection.id.clone()),
            readback: ReadbackRule::Disconnected {
                connection_id: connection.id.clone(),
                other_active_ids,
            },
        });
    }

    fn request_bluetooth_pair(&mut self, device_id: &str) {
        self.request_bluetooth_pair_or_unpair(device_id, true);
    }

    fn request_bluetooth_unpair(&mut self, device_id: &str) {
        self.request_bluetooth_pair_or_unpair(device_id, false);
    }

    fn request_bluetooth_pair_or_unpair(&mut self, device_id: &str, pair: bool) {
        let row_key = format!(
            "bluetooth.{}:{device_id}",
            if pair { "pair" } else { "unpair" }
        );
        let Some(state) = self.online_state(&row_key, "bluetooth") else {
            return;
        };
        let facts = BluetoothFacts::from_domain(&state);
        let allowed = if pair {
            facts.can_pair
        } else {
            facts.can_unpair
        };
        if !allowed {
            self.set_row_failure(
                &row_key,
                "not_authorized",
                Some("蓝牙配对写能力未开放（需后端授权）"),
            );
            return;
        }
        let Some(device) = facts.devices.iter().find(|device| device.id == device_id) else {
            self.set_row_failure(&row_key, "target_gone", Some("设备不在当前清单"));
            return;
        };
        if pair && device.paired != Some(false) {
            self.set_row_failure(
                &row_key,
                "not_authorized",
                Some("设备已配对或当前配对状态未读取"),
            );
            return;
        }
        if !pair && device.paired != Some(true) {
            self.set_row_failure(
                &row_key,
                "not_authorized",
                Some("设备未配对或当前配对状态未读取"),
            );
            return;
        }
        self.stage_system_submission(PreparedSubmission {
            row_key,
            domain: "bluetooth".into(),
            action: if pair {
                "bluetooth.pair".into()
            } else {
                "bluetooth.unpair".into()
            },
            purpose: "settings_change".into(),
            scope: "system".into(),
            capability: if pair { "pair" } else { "unpair" }.into(),
            targets: vec![TargetRef {
                kind: "device".into(),
                id: device.id.clone(),
                generation: device.generation.clone(),
            }],
            values: BTreeMap::new(),
            requested_display: if pair { "已配对" } else { "已解除配对" }.into(),
            requested_json: Json::Bool(pair),
            readback: ReadbackRule::Field {
                resource_kind: "device".into(),
                resource_id: device.id.clone(),
                field: "paired".into(),
                expected: Json::Bool(pair),
            },
        });
    }

    fn request_bluetooth_challenge(&mut self, encoded: &str) {
        let Some((device_id, device_generation, challenge_id, decision)) =
            parse_challenge_target(encoded)
        else {
            self.set_row_failure(
                "bluetooth.challenge",
                "invalid_field",
                Some("挑战动作缺少设备、资源代或挑战标识"),
            );
            return;
        };
        let row_key = format!("bluetooth.challenge:{device_id}");
        let Some(state) = self.online_state(&row_key, "bluetooth") else {
            return;
        };
        let facts = BluetoothFacts::from_domain(&state);
        if !facts.can_respond_challenge {
            self.set_row_failure(&row_key, "not_authorized", Some("蓝牙挑战确认写能力未开放"));
            return;
        }
        let Some(device) = facts.devices.iter().find(|device| device.id == device_id) else {
            self.set_row_failure(&row_key, "target_gone", Some("设备不在当前清单"));
            return;
        };
        if device.generation != device_generation {
            self.set_row_failure(
                &row_key,
                "target_gone",
                Some("设备对象已更换，未发送旧挑战决定"),
            );
            return;
        }
        if !matches!(decision.as_str(), "confirm" | "cancel") {
            self.set_row_failure(&row_key, "invalid_field", Some("未知挑战决定"));
            return;
        }
        let Some(challenge) = &device.challenge else {
            self.set_row_failure(&row_key, "challenge_expired", Some("当前没有待确认挑战"));
            return;
        };
        if challenge.challenge_id != challenge_id {
            self.set_row_failure(
                &row_key,
                "challenge_expired",
                Some("挑战已更新或取消，未发送旧决定"),
            );
            return;
        }
        let Some(remaining_ns) =
            state.service_deadline_remaining_ns(challenge.expires_at_monotonic_ns)
        else {
            self.set_row_failure(
                &row_key,
                "challenge_expired",
                Some("无法判定服务挑战期限，不发送迟到确认"),
            );
            return;
        };
        if remaining_ns == 0 {
            self.set_row_failure(
                &row_key,
                "challenge_expired",
                Some("挑战已过期，未发送确认"),
            );
            return;
        }
        let mut values = BTreeMap::new();
        values.insert(
            "challenge_id".into(),
            Json::String(challenge.challenge_id.clone()),
        );
        values.insert("decision".into(), Json::String(decision.clone()));
        self.submit_service(
            &row_key,
            "bluetooth",
            "bluetooth.respond_pairing_challenge",
            "settings_change",
            "system",
            vec![TargetRef {
                kind: "device".into(),
                id: device.id.clone(),
                generation: device.generation.clone(),
            }],
            values,
            if decision == "confirm" {
                "已确认"
            } else {
                "已取消"
            }
            .into(),
            Json::String(decision),
            ReadbackRule::ActionTerminal,
            "respond_pairing_challenge",
        );
    }

    fn request_bluetooth_powered(&mut self, adapter_id: &str, desired: bool) {
        let row_key = format!("bluetooth.adapter.powered:{adapter_id}");
        let Some(state) = self.online_state(&row_key, "bluetooth") else {
            return;
        };
        let facts = BluetoothFacts::from_domain(&state);
        if !facts.can_set_powered {
            self.set_row_failure(&row_key, "not_authorized", Some("适配器写能力未开放"));
            return;
        }
        let Some(adapter) = facts
            .adapters
            .iter()
            .find(|adapter| adapter.id == adapter_id)
        else {
            self.set_row_failure(&row_key, "target_gone", Some("适配器不在当前清单"));
            return;
        };
        let mut values = BTreeMap::new();
        values.insert("powered".into(), Json::Bool(desired));
        self.stage_system_submission(PreparedSubmission {
            row_key,
            domain: "bluetooth".into(),
            action: "bluetooth.set_adapter_powered".into(),
            purpose: "settings_change".into(),
            scope: "system".into(),
            capability: "set_adapter_powered".into(),
            targets: vec![TargetRef {
                kind: "adapter".into(),
                id: adapter.id.clone(),
                generation: adapter.generation.clone(),
            }],
            values,
            requested_display: if desired { "已开启" } else { "已关闭" }.into(),
            requested_json: Json::Bool(desired),
            readback: ReadbackRule::Field {
                resource_kind: "adapter".into(),
                resource_id: adapter.id.clone(),
                field: "powered".into(),
                expected: Json::Bool(desired),
            },
        });
    }

    fn request_suspend(&mut self) {
        let row_key = "power.suspend";
        let Some(state) = self.online_state(row_key, "power_action") else {
            return;
        };
        let facts = PowerActionFacts::from_domain(&state);
        if !facts.can_suspend
            || facts.availability.get("suspend").map(String::as_str) != Some("yes")
        {
            self.set_row_failure(row_key, "not_authorized", Some("无整机挂起授权路径"));
            return;
        }
        self.stage_system_submission(PreparedSubmission {
            row_key: row_key.into(),
            domain: "power_action".into(),
            action: "power.suspend".into(),
            purpose: "system_action".into(),
            scope: "system".into(),
            capability: "suspend".into(),
            targets: Vec::new(),
            values: BTreeMap::new(),
            requested_display: "申请挂起整机".into(),
            requested_json: Json::String("suspend".into()),
            readback: ReadbackRule::ActionTerminal,
        });
    }

    fn request_volume_mount(&mut self, block_id: &str, mount: bool) {
        let row_key = format!(
            "volume.{}:{block_id}",
            if mount { "mount" } else { "unmount" }
        );
        let Some(state) = self.online_state(&row_key, "volume") else {
            return;
        };
        let facts = VolumeFacts::from_domain(&state);
        let allowed = if mount {
            facts.can_mount
        } else {
            facts.can_unmount
        };
        if !allowed {
            self.set_row_failure(
                &row_key,
                "not_authorized",
                Some("卷挂载/卸载写能力未开放（需后端授权）"),
            );
            return;
        }
        let Some(block) = facts.blocks.iter().find(|block| block.id == block_id) else {
            self.set_row_failure(&row_key, "target_gone", Some("卷不在当前清单"));
            return;
        };
        if mount && !block.write_capable {
            self.set_row_failure(&row_key, "not_authorized", Some("该卷不可挂载"));
            return;
        }
        if !mount && !block.unmount_capable {
            self.set_row_failure(&row_key, "not_authorized", Some("该卷不可卸载"));
            return;
        }
        self.stage_system_submission(PreparedSubmission {
            row_key,
            domain: "volume".into(),
            action: if mount {
                "volume.mount".into()
            } else {
                "volume.unmount".into()
            },
            purpose: "settings_change".into(),
            scope: "system".into(),
            capability: if mount { "mount" } else { "unmount" }.into(),
            targets: vec![TargetRef {
                kind: "block".into(),
                id: block.id.clone(),
                generation: block.generation.clone(),
            }],
            values: BTreeMap::new(),
            requested_display: if mount { "已挂载" } else { "已卸载" }.into(),
            requested_json: Json::Bool(mount),
            readback: ReadbackRule::Field {
                resource_kind: "block".into(),
                resource_id: block.id.clone(),
                field: "mounted".into(),
                expected: Json::Bool(mount),
            },
        });
    }

    fn request_system_timezone(&mut self, timezone: &str) {
        let row_key = "system.timezone";
        if timezone.trim().is_empty() {
            self.set_row_failure(row_key, "invalid_field", Some("时区不能为空"));
            return;
        }
        let Some(state) = self.online_state(row_key, "time_zone") else {
            return;
        };
        let facts = SystemTimezoneFacts::from_domain(&state);
        if !facts.can_set {
            self.set_row_failure(
                row_key,
                "not_authorized",
                Some("timedated 无写权限或授权路径未确认"),
            );
            return;
        }
        let mut values = BTreeMap::new();
        values.insert("timezone".into(), Json::String(timezone.to_string()));
        self.stage_system_submission(PreparedSubmission {
            row_key: row_key.into(),
            domain: "time_zone".into(),
            action: "system.set_timezone".into(),
            purpose: "settings_change".into(),
            scope: "system".into(),
            capability: "set_timezone".into(),
            targets: Vec::new(),
            values,
            requested_display: timezone.to_string(),
            requested_json: Json::String(timezone.to_string()),
            readback: ReadbackRule::Field {
                resource_kind: "system_timezone".into(),
                resource_id: "time_zone".into(),
                field: "timezone".into(),
                expected: Json::String(timezone.to_string()),
            },
        });
    }

    fn request_system_layout(&mut self, layout: &str) {
        let row_key = "system.layout";
        if layout.trim().is_empty() {
            self.set_row_failure(row_key, "invalid_field", Some("键盘布局不能为空"));
            return;
        }
        let Some(state) = self.online_state(row_key, "keyboard_layout") else {
            return;
        };
        let facts = SystemLayoutFacts::from_domain(&state);
        if !facts.can_set {
            self.set_row_failure(
                row_key,
                "not_authorized",
                Some("localed 无写权限或授权路径未确认"),
            );
            return;
        }
        let mut values = BTreeMap::new();
        values.insert("layout".into(), Json::String(layout.to_string()));
        values.insert(
            "variant".into(),
            Json::String(facts.variant.clone().unwrap_or_default()),
        );
        self.stage_system_submission(PreparedSubmission {
            row_key: row_key.into(),
            domain: "keyboard_layout".into(),
            action: "system.set_default_layout".into(),
            purpose: "settings_change".into(),
            scope: "system".into(),
            capability: "set_layout".into(),
            targets: Vec::new(),
            values,
            requested_display: layout.to_string(),
            requested_json: Json::String(layout.to_string()),
            readback: ReadbackRule::Field {
                resource_kind: "system_layout".into(),
                resource_id: "keyboard_layout".into(),
                field: "layout".into(),
                expected: Json::String(layout.to_string()),
            },
        });
    }

    fn request_brightness(&mut self, output_id: &str, raw: &str) {
        let row_key = format!("display.brightness:{output_id}");
        let Ok(candidate) = raw.trim().parse::<f64>() else {
            self.set_row_failure(
                &row_key,
                "invalid_field",
                Some("亮度必须是 0 到最大值的数值"),
            );
            return;
        };
        if !candidate.is_finite() || candidate < 0.0 {
            self.set_row_failure(
                &row_key,
                "invalid_field",
                Some("亮度必须是 0 到最大值的数值"),
            );
            return;
        }
        let Some(state) = self.online_state(&row_key, "display_brightness") else {
            return;
        };
        let facts = BrightnessFacts::from_domain(&state);
        if !facts.can_read {
            self.set_row_failure(
                &row_key,
                "not_authorized",
                Some("该输出背光读权限未获准或已撤回"),
            );
            return;
        }
        if !facts.can_set {
            self.set_row_failure(&row_key, "not_authorized", Some("尚无 Seatloom 背光写能力"));
            return;
        }
        let Some(level) = facts.levels.iter().find(|level| level.id == output_id) else {
            self.set_row_failure(&row_key, "target_gone", Some("输出不在获准清单"));
            return;
        };
        if !level.write_capable {
            self.set_row_failure(&row_key, "not_authorized", Some("该输出不可写背光"));
            return;
        }
        if level.brightness.is_none() {
            self.set_row_failure(&row_key, "not_authorized", Some("未读取到当前亮度"));
            return;
        }
        let Some(max) = level.max else {
            self.set_row_failure(&row_key, "not_authorized", Some("未读取到该输出最大亮度"));
            return;
        };
        if candidate > max {
            self.set_row_failure(
                &row_key,
                "invalid_field",
                Some(&format!("亮度不能超过最大值 {}", format_brightness(max))),
            );
            return;
        }
        let mut values = BTreeMap::new();
        values.insert("brightness".into(), json!(candidate));
        self.stage_system_submission(PreparedSubmission {
            row_key,
            domain: "display_brightness".into(),
            action: "display.propose_brightness".into(),
            purpose: "settings_change".into(),
            scope: "system".into(),
            capability: "set_brightness".into(),
            targets: vec![TargetRef {
                kind: "output".into(),
                id: level.id.clone(),
                generation: level.generation.clone(),
            }],
            values,
            requested_display: format_brightness(candidate),
            requested_json: json!(candidate),
            readback: ReadbackRule::Field {
                resource_kind: "output".into(),
                resource_id: level.id.clone(),
                field: "brightness".into(),
                expected: json!(candidate),
            },
        });
    }
}

pub enum ReadbackOutcome {
    Matched,
    TargetGone,
    Pending,
    Unattributable,
    Revoked,
}

pub fn readback_matches(
    rule: &ReadbackRule,
    state: &DomainState,
    pending: &PendingWrite,
) -> ReadbackOutcome {
    if !state.is_online() {
        return ReadbackOutcome::Pending;
    }
    if state.subscription.login_generation != pending.login_generation
        || state.subscription.source_generation != pending.source_generation
    {
        return ReadbackOutcome::Unattributable;
    }
    if !state.write_capability(&pending.capability)
        || (pending.domain == "audio" && !state.read_capability("read"))
        || (pending.domain == "display_brightness" && !state.read_capability("read_brightness"))
    {
        return ReadbackOutcome::Revoked;
    }
    let required_revision = pending.revision.unwrap_or(0).max(pending.expected_revision);
    if state.revision() <= required_revision {
        return ReadbackOutcome::Pending;
    }
    match rule {
        ReadbackRule::ActionTerminal => ReadbackOutcome::Pending,
        ReadbackRule::Field {
            resource_kind,
            resource_id,
            field,
            expected,
        } => {
            if let Err(outcome) = pending_targets_current(state, pending) {
                return outcome;
            }
            let Some(resource) = state.resource(resource_kind, resource_id) else {
                return ReadbackOutcome::TargetGone;
            };
            match wire::field(resource, field) {
                Some(value) if field_matches(field, value, expected) => ReadbackOutcome::Matched,
                _ => ReadbackOutcome::Pending,
            }
        }
        ReadbackRule::Route {
            direction,
            target_id,
        } => {
            if let Err(outcome) = pending_targets_current(state, pending) {
                return outcome;
            }
            let facts = AudioFacts::from_domain(state);
            let Some(node) = facts.nodes.iter().find(|node| node.id == *target_id) else {
                return ReadbackOutcome::TargetGone;
            };
            if pending
                .target_generation("node", target_id)
                .is_some_and(|generation| generation != node.generation)
            {
                return ReadbackOutcome::TargetGone;
            }
            if facts
                .current_route(direction)
                .is_some_and(|route| route.id == *target_id)
            {
                ReadbackOutcome::Matched
            } else {
                ReadbackOutcome::Pending
            }
        }
        ReadbackRule::ActiveConnection {
            device_id,
            profile_id,
            prior_connection_ids,
        } => {
            if let Err(outcome) = pending_targets_current(state, pending) {
                return outcome;
            }
            let facts = NetworkFacts::from_domain(state);
            let matched = facts.active_connections.iter().any(|connection| {
                active_connection_confirmable(
                    connection,
                    device_id,
                    profile_id,
                    prior_connection_ids,
                )
            });
            if matched {
                ReadbackOutcome::Matched
            } else {
                ReadbackOutcome::Pending
            }
        }
        ReadbackRule::Disconnected {
            connection_id,
            other_active_ids,
        } => {
            if state.resource("active_connection", connection_id).is_some() {
                return ReadbackOutcome::Pending;
            }
            if other_active_ids
                .iter()
                .any(|other| state.resource("active_connection", other).is_none())
            {
                return ReadbackOutcome::Pending;
            }
            ReadbackOutcome::Matched
        }
    }
}

fn pending_targets_current(
    state: &DomainState,
    pending: &PendingWrite,
) -> Result<(), ReadbackOutcome> {
    for target in &pending.targets {
        if matches!(pending.readback, ReadbackRule::Disconnected { .. })
            && target.kind == "active_connection"
        {
            continue;
        }
        let Some(resource) = state.resource(&target.kind, &target.id) else {
            return Err(ReadbackOutcome::TargetGone);
        };
        let Some(meta) = wire::resource_meta(resource) else {
            return Err(ReadbackOutcome::TargetGone);
        };
        if meta.generation != target.generation {
            return Err(ReadbackOutcome::TargetGone);
        }
    }
    Ok(())
}

fn applied_evidence_matches(
    result: &ActionResult,
    state: &DomainState,
    pending: &PendingWrite,
) -> bool {
    if !state.is_online() {
        return false;
    }
    if state.subscription.login_generation != pending.login_generation
        || state.subscription.source_generation != pending.source_generation
    {
        return false;
    }
    if !state.write_capability(&pending.capability) {
        return false;
    }
    if (pending.domain == "audio" && !state.read_capability("read"))
        || (pending.domain == "display_brightness" && !state.read_capability("read_brightness"))
    {
        return false;
    }
    result_matches_pending(result, pending)
        && result
            .revision
            .is_some_and(|revision| revision >= pending.expected_revision)
}

fn result_matches_pending(result: &ActionResult, pending: &PendingWrite) -> bool {
    option_matches(&result.action, &pending.action)
        && option_matches(&result.domain, &pending.domain)
        && option_matches(&result.login_generation, &pending.login_generation)
        && option_matches(&result.source_generation, &pending.source_generation)
}

fn option_matches(value: &Option<String>, expected: &str) -> bool {
    value.as_deref() == Some(expected)
}

fn field_matches(field: &str, value: &Json, expected: &Json) -> bool {
    if field == "brightness" {
        if let (Some(actual), Some(expected)) = (value.as_f64(), expected.as_f64()) {
            return (actual - expected).abs() < 1e-9;
        }
    }
    value == expected
}

fn observed_confirmed(state: &DomainState, rule: &ReadbackRule) -> Option<String> {
    if !state.is_online() {
        return None;
    }
    match rule {
        ReadbackRule::Field {
            resource_kind,
            resource_id,
            field,
            ..
        } => {
            if resource_kind == "node" && !state.read_capability("read") {
                return None;
            }
            if field == "brightness" && !state.read_capability("read_brightness") {
                return None;
            }
            let resource = state.resource(resource_kind, resource_id)?;
            let value = wire::field(resource, field)?;
            Some(format_field_value(field, value))
        }
        ReadbackRule::Route { direction, .. } => {
            let facts = AudioFacts::from_domain(state);
            facts
                .current_route(direction)
                .map(|route| format!("{direction} → {}", route.id))
        }
        ReadbackRule::ActiveConnection {
            device_id,
            profile_id,
            prior_connection_ids,
        } => {
            let facts = NetworkFacts::from_domain(state);
            facts
                .active_connections
                .iter()
                .find(|connection| {
                    active_connection_confirmable(
                        connection,
                        device_id,
                        profile_id,
                        prior_connection_ids,
                    )
                })
                .map(|connection| format!("连接 {}", connection.id))
        }
        ReadbackRule::Disconnected { connection_id, .. } => state
            .resource("active_connection", connection_id)
            .map(|_| format!("连接 {connection_id}")),
        ReadbackRule::ActionTerminal => None,
    }
}

/// Confirms a network activation only from a connection created by this
/// request: same device, final `activated` state, and the requested profile
/// association. A connection still activating, carrying another profile, or
/// lacking profile evidence cannot confirm the request.
fn active_connection_confirmable(
    connection: &wire::ActiveConnection,
    device_id: &str,
    profile_id: &str,
    prior_connection_ids: &[String],
) -> bool {
    !prior_connection_ids.contains(&connection.id)
        && (connection.device.as_deref() == Some(device_id)
            || connection
                .devices
                .as_ref()
                .is_some_and(|devices| devices.iter().any(|id| id == device_id)))
        && connection.is_activated()
        && connection.profile.as_deref() == Some(profile_id)
}

fn format_field_value(field: &str, value: &Json) -> String {
    match value {
        Json::Bool(true) => match field {
            "paired" => "已配对".into(),
            "powered" => "已开启".into(),
            "mute" => "已静音".into(),
            _ => "是".into(),
        },
        Json::Bool(false) => match field {
            "paired" => "未配对".into(),
            "powered" => "已关闭".into(),
            "mute" => "未静音".into(),
            _ => "否".into(),
        },
        _ if field == "volume_percent" => match value.as_i64() {
            Some(value) => format!("{value}%"),
            None => value.to_string(),
        },
        _ if field == "brightness" => match value.as_f64() {
            Some(value) => format_brightness(value),
            None => value.to_string(),
        },
        Json::String(text) => text.clone(),
        other => other.to_string(),
    }
}

pub fn format_brightness(value: f64) -> String {
    if (value.fract()).abs() < 1e-9 {
        format!("{value:.0}")
    } else {
        format!("{value:.2}")
            .trim_end_matches('0')
            .trim_end_matches('.')
            .to_string()
    }
}

fn confirmation_copy(prepared: &PreparedSubmission) -> (String, String) {
    let targets = if prepared.targets.is_empty() {
        "整机（无单对象目标）".to_string()
    } else {
        prepared
            .targets
            .iter()
            .map(|target| format!("{}:{}", target.kind, target.id))
            .collect::<Vec<_>>()
            .join("、")
    };
    let scope_label = if prepared.scope == "system" {
        "整机（所有席与远程登录）"
    } else {
        "仅此登录"
    };
    let impact = match prepared.action.as_str() {
        "power.suspend" => "会影响所有席与远程登录，当前会话可能中断",
        "network.activate_saved" | "network.disconnect" => "共享网络接口，影响整机连接",
        "audio.set_route" | "audio.set_device_volume" => "共享音频设备，影响所有使用该设备的席位",
        "audio.set_stream_volume" | "audio.set_stream_mute" => "仅修改本登录已授权的音频流",
        "bluetooth.pair" | "bluetooth.unpair" | "bluetooth.set_adapter_powered" => {
            "仅作用于所选蓝牙设备；不授予音频、麦克风或 Seat 输入权限"
        }
        "display.propose_brightness" => "仅修改所选输出背光，不改投其他输出或缩放",
        "volume.mount" | "volume.unmount" => "整机存储卷挂载状态",
        "system.set_timezone" | "system.set_default_layout" => "整机系统设置，影响所有登录",
        _ => "按所选范围生效",
    };
    let title = format!("确认申请：{}", prepared.requested_display);
    let body = format!(
        "目标：{targets}；目标值：{}；范围：{scope_label}；影响：{impact}；授权要求：{} 能力经 Services 确认。取消不提交；只有与本次申请相符的权威回读或终态才显示生效。",
        prepared.requested_display, prepared.capability
    );
    (title, body)
}

pub fn encode_challenge_action(
    device_id: &str,
    device_generation: &str,
    challenge_id: &str,
    decision: &str,
) -> String {
    format!(
        "bluetooth.challenge:{}|{}|{}|{}",
        escape_pipe(device_id),
        escape_pipe(device_generation),
        escape_pipe(challenge_id),
        escape_pipe(decision)
    )
}

fn parse_challenge_target(encoded: &str) -> Option<(String, String, String, String)> {
    let parts: Vec<&str> = encoded.split('|').collect();
    if parts.len() != 4 {
        return None;
    }
    Some((
        unescape_pipe(parts[0])?,
        unescape_pipe(parts[1])?,
        unescape_pipe(parts[2])?,
        unescape_pipe(parts[3])?,
    ))
}

fn escape_pipe(value: &str) -> String {
    value.replace('%', "%25").replace('|', "%7C")
}

fn unescape_pipe(value: &str) -> Option<String> {
    let mut out = String::with_capacity(value.len());
    let mut chars = value.chars();
    while let Some(ch) = chars.next() {
        if ch != '%' {
            out.push(ch);
            continue;
        }
        let first = chars.next()?;
        let second = chars.next()?;
        match (first, second) {
            ('2', '5') => out.push('%'),
            ('7', 'C') => out.push('|'),
            _ => return None,
        }
    }
    Some(out)
}

fn service_error_text(error: &ServicesError) -> String {
    match error {
        ServicesError::Unavailable(reason) => reason.clone(),
        ServicesError::Rejected { code, detail } => format_reason(code, detail.as_deref()),
        ServicesError::Invalid(reason) => reason.clone(),
    }
}

fn dnd_error_text(error: &crate::dnd::DndError) -> String {
    match error {
        crate::dnd::DndError::EmptyWeekdays => "启用计划时至少选择一个起始星期".into(),
        crate::dnd::DndError::EqualTimes => "开始时间与结束时间不能相同".into(),
        crate::dnd::DndError::InvalidMinute(_) => "时间必须在 00:00–23:59".into(),
        crate::dnd::DndError::InvalidWeekday(_) => "星期必须在周一至周日".into(),
        other => format!("计划无效：{other:?}"),
    }
}

pub fn format_minutes(minutes: u16) -> String {
    format!("{:02}:{:02}", minutes / 60, minutes % 60)
}

pub fn parse_minutes(input: &str) -> Option<u16> {
    let (hour, minute) = input.trim().split_once(':')?;
    if hour.len() > 2 || minute.len() != 2 {
        return None;
    }
    let hour: u16 = hour.parse().ok()?;
    let minute: u16 = minute.parse().ok()?;
    if hour > 23 || minute > 59 {
        return None;
    }
    Some(hour * 60 + minute)
}

fn readable(path: &str) -> bool {
    Path::new(path).is_file() && std::fs::File::open(path).is_ok()
}
