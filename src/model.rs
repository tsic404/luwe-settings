//! Host-owned settings vocabulary: pages, scopes, row state and service calls.

use std::collections::BTreeMap;

use luwe_sdk_controls::{
    ActionId, ActionSpec, Availability, BusinessStatus, Button, ControlId, ControlModel, Direction,
    Field, MessageBar, MessageSeverity, SelectionList, SelectionOption, Switch,
};
use serde_json::Value as Json;

/// Navigation order follows the frozen prototype: the first item is the default
/// page opened from the launcher (AC-35).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum PageId {
    AccountSeats,
    Overview,
    DisplayLayout,
    Network,
    Sound,
    Bluetooth,
    Input,
    PowerStorage,
    Appearance,
    NotificationsPrivacy,
    DefaultApps,
    RemoteDesktop,
    LanguageTime,
    Accessibility,
}

impl PageId {
    pub const ALL: [PageId; 14] = [
        PageId::AccountSeats,
        PageId::Overview,
        PageId::DisplayLayout,
        PageId::Network,
        PageId::Sound,
        PageId::Bluetooth,
        PageId::Input,
        PageId::PowerStorage,
        PageId::Appearance,
        PageId::NotificationsPrivacy,
        PageId::DefaultApps,
        PageId::RemoteDesktop,
        PageId::LanguageTime,
        PageId::Accessibility,
    ];

    pub fn default_page() -> Self {
        PageId::AccountSeats
    }

    pub fn id(self) -> &'static str {
        match self {
            PageId::AccountSeats => "account_seats",
            PageId::Overview => "overview",
            PageId::DisplayLayout => "display_layout",
            PageId::Network => "network",
            PageId::Sound => "sound",
            PageId::Bluetooth => "bluetooth",
            PageId::Input => "input",
            PageId::PowerStorage => "power_storage",
            PageId::Appearance => "appearance",
            PageId::NotificationsPrivacy => "notifications_privacy",
            PageId::DefaultApps => "default_apps",
            PageId::RemoteDesktop => "remote_desktop",
            PageId::LanguageTime => "language_time",
            PageId::Accessibility => "accessibility",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|page| page.id() == value)
    }

    pub fn title(self) -> &'static str {
        match self {
            PageId::AccountSeats => "账号与 Seat 管理",
            PageId::Overview => "工作站概览",
            PageId::DisplayLayout => "显示与布局",
            PageId::Network => "网络与互联网",
            PageId::Sound => "声音",
            PageId::Bluetooth => "蓝牙与设备",
            PageId::Input => "输入与键盘",
            PageId::PowerStorage => "电源与存储",
            PageId::Appearance => "个性化",
            PageId::NotificationsPrivacy => "通知与隐私",
            PageId::DefaultApps => "默认应用",
            PageId::RemoteDesktop => "远程桌面",
            PageId::LanguageTime => "语言与时间",
            PageId::Accessibility => "辅助功能",
        }
    }

    pub fn scope_label(self) -> &'static str {
        match self {
            PageId::AccountSeats => "本登录 · 账号资料；席位动作需 Seatloom 授权",
            PageId::Overview => "常用分类入口，不代表后端已就绪",
            PageId::DisplayLayout => "本席显示；布局与缩放需 Seatloom 授权",
            PageId::Network => "整机共享网络 · 申请前核对影响范围",
            PageId::Sound => "本登录音频流 · 本席设备",
            PageId::Bluetooth => "整机适配器 · 本席设备 · 配对不附带输入或音频权限",
            PageId::Input => "本席键盘与输入 · 整机默认键盘另列",
            PageId::PowerStorage => "本席熄屏 · 整机挂起与存储",
            PageId::Appearance => "本登录外观偏好",
            PageId::NotificationsPrivacy => "本登录通知、勿扰与隐私",
            PageId::DefaultApps => "本登录默认关联",
            PageId::RemoteDesktop => "本登录远程登录与共享策略",
            PageId::LanguageTime => "本登录格式偏好 · 整机语言、键盘与时区另列",
            PageId::Accessibility => "本登录视觉辅助偏好",
        }
    }

    pub fn keywords(self) -> &'static [&'static str] {
        match self {
            PageId::AccountSeats => &["账号", "席位", "seat", "密码", "自动登录"],
            PageId::Overview => &["概览", "工作站", "常用"],
            PageId::DisplayLayout => &["显示", "布局", "缩放", "刷新率", "背光", "屏幕"],
            PageId::Network => &["网络", "wifi", "有线", "共享"],
            PageId::Sound => &["声音", "音频", "音量", "输入", "输出", "麦克风"],
            PageId::Bluetooth => &["蓝牙", "配对", "设备"],
            PageId::Input => &["输入", "键盘", "布局", "快捷键", "输入法", "指针"],
            PageId::PowerStorage => &["电源", "存储", "挂起", "档位", "卷", "电池"],
            PageId::Appearance => &["个性化", "主题", "壁纸", "强调色"],
            PageId::NotificationsPrivacy => &["通知", "隐私", "勿扰", "锁屏", "历史", "横幅"],
            PageId::DefaultApps => &["默认应用", "关联", "网页", "邮件"],
            PageId::RemoteDesktop => &["远程桌面", "远程登录", "共享"],
            PageId::LanguageTime => &["语言", "时间", "时区", "区域", "格式"],
            PageId::Accessibility => &["辅助功能", "大文本", "高对比", "动画", "透明"],
        }
    }
}

/// Scope a setting row applies to, shown next to each row (C-7, C-122).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SettingScope {
    Login,
    Seat,
    System,
}

impl SettingScope {
    pub fn label(self) -> &'static str {
        match self {
            SettingScope::Login => "仅此登录",
            SettingScope::Seat => "本席",
            SettingScope::System => "整机 · 需授权",
        }
    }
}

/// Save target for personal preferences (C-7).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SaveScope {
    LoginOnly,
    Default,
}

impl SaveScope {
    pub fn id(self) -> &'static str {
        match self {
            SaveScope::LoginOnly => "login",
            SaveScope::Default => "default",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "login" => Some(SaveScope::LoginOnly),
            "default" => Some(SaveScope::Default),
            _ => None,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            SaveScope::LoginOnly => "仅此登录",
            SaveScope::Default => "以后登录的默认",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Health {
    Connecting,
    Online,
    Stale,
    Offline,
    Incompatible,
}

impl Health {
    pub fn parse(value: &str) -> Self {
        match value {
            "connecting" => Health::Connecting,
            "online" => Health::Online,
            "stale" => Health::Stale,
            "offline" => Health::Offline,
            "incompatible" => Health::Incompatible,
            _ => Health::Offline,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Health::Connecting => "connecting",
            Health::Online => "online",
            Health::Stale => "stale",
            Health::Offline => "offline",
            Health::Incompatible => "incompatible",
        }
    }

    pub fn is_online(self) -> bool {
        matches!(self, Health::Online)
    }

    pub fn label(self) -> &'static str {
        match self {
            Health::Connecting => "正在连接",
            Health::Online => "在线",
            Health::Stale => "读值可能过期",
            Health::Offline => "离线",
            Health::Incompatible => "后端不兼容",
        }
    }
}

/// A row's phase after a user action. The confirmed value and the requested
/// value stay separate: an accepted request is not a confirmed result (C-122).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RowStatus {
    Idle,
    Loading,
    Submitting {
        requested: String,
    },
    AwaitingReadback {
        requested: String,
    },
    Confirmed {
        value: String,
    },
    /// Receipt for a preference store write. Saving a default for later
    /// logins is not an effective state, so this stays separate from
    /// `Confirmed`, which is reserved for observed results.
    Saved {
        value: String,
    },
    Rejected {
        requested: Option<String>,
        code: String,
        detail: Option<String>,
    },
    Failed {
        requested: Option<String>,
        code: String,
        detail: Option<String>,
    },
    Unknown {
        requested: Option<String>,
        reason: String,
    },
}

/// Typed result attached to the row whose target and scope produced it.
///
/// Presentation never infers a result from helper or rejection prose; only
/// this value decides whether a row is waiting, confirmed, rejected, failed,
/// unknown or partially failed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RowOutcomeKind {
    Loading,
    Submitting,
    AwaitingReadback,
    Confirmed,
    Saved,
    Cleared,
    Rejected,
    Failed,
    Unknown,
    PartialFailure,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RowOutcome {
    pub target: String,
    pub scope: String,
    pub kind: RowOutcomeKind,
}

impl RowOutcome {
    pub fn from_status(
        target: impl Into<String>,
        scope: impl Into<String>,
        status: &RowStatus,
    ) -> Option<Self> {
        let kind = match status {
            RowStatus::Idle => return None,
            RowStatus::Loading => RowOutcomeKind::Loading,
            RowStatus::Submitting { .. } => RowOutcomeKind::Submitting,
            RowStatus::AwaitingReadback { .. } => RowOutcomeKind::AwaitingReadback,
            RowStatus::Confirmed { .. } => RowOutcomeKind::Confirmed,
            RowStatus::Saved { .. } => RowOutcomeKind::Saved,
            RowStatus::Rejected { .. } => RowOutcomeKind::Rejected,
            RowStatus::Failed { .. } => RowOutcomeKind::Failed,
            RowStatus::Unknown { .. } => RowOutcomeKind::Unknown,
        };
        Some(Self {
            target: target.into(),
            scope: scope.into(),
            kind,
        })
    }

    pub fn partial_failure(target: impl Into<String>, scope: impl Into<String>) -> Self {
        Self {
            target: target.into(),
            scope: scope.into(),
            kind: RowOutcomeKind::PartialFailure,
        }
    }

    /// Receipt for an explicit null write, e.g. clearing a saved plan.
    pub fn cleared(target: impl Into<String>, scope: impl Into<String>) -> Self {
        Self {
            target: target.into(),
            scope: scope.into(),
            kind: RowOutcomeKind::Cleared,
        }
    }
}

pub fn combined_row_outcome(
    target: &str,
    scope: &str,
    statuses: &[&RowStatus],
) -> Option<RowOutcome> {
    let outcomes: Vec<RowOutcome> = statuses
        .iter()
        .filter_map(|status| RowOutcome::from_status(target, scope, status))
        .collect();
    if outcomes.is_empty() {
        return None;
    }
    let has = |kind: RowOutcomeKind| outcomes.iter().any(|outcome| outcome.kind == kind);
    let waiting = if has(RowOutcomeKind::AwaitingReadback) {
        Some(RowOutcomeKind::AwaitingReadback)
    } else if has(RowOutcomeKind::Submitting) {
        Some(RowOutcomeKind::Submitting)
    } else if has(RowOutcomeKind::Loading) {
        Some(RowOutcomeKind::Loading)
    } else {
        None
    };
    if let Some(kind) = waiting {
        return Some(RowOutcome {
            target: target.to_string(),
            scope: scope.to_string(),
            kind,
        });
    }
    let saved = has(RowOutcomeKind::Saved) || has(RowOutcomeKind::Cleared);
    let confirmed = has(RowOutcomeKind::Confirmed) || saved;
    let rejected = has(RowOutcomeKind::Rejected);
    let failed = has(RowOutcomeKind::Failed);
    let unknown = has(RowOutcomeKind::Unknown);
    let kind = if confirmed && (rejected || failed || unknown) {
        RowOutcomeKind::PartialFailure
    } else if rejected {
        RowOutcomeKind::Rejected
    } else if failed {
        RowOutcomeKind::Failed
    } else if unknown {
        RowOutcomeKind::Unknown
    } else if saved && !has(RowOutcomeKind::Confirmed) {
        RowOutcomeKind::Saved
    } else {
        RowOutcomeKind::Confirmed
    };
    Some(RowOutcome {
        target: target.to_string(),
        scope: scope.to_string(),
        kind,
    })
}

impl RowStatus {
    pub fn business_status(&self) -> BusinessStatus {
        match self {
            RowStatus::Idle => BusinessStatus::Idle,
            RowStatus::Loading => BusinessStatus::Loading,
            RowStatus::Submitting { .. } => BusinessStatus::Submitting,
            RowStatus::AwaitingReadback { .. } => BusinessStatus::AwaitingReadback,
            RowStatus::Confirmed { .. } => BusinessStatus::Confirmed,
            RowStatus::Saved { .. } => BusinessStatus::Idle,
            RowStatus::Rejected { code, detail, .. } => BusinessStatus::Failed {
                reason: format_reason(code, detail.as_deref()),
            },
            RowStatus::Failed { code, detail, .. } => BusinessStatus::Failed {
                reason: format_reason(code, detail.as_deref()),
            },
            RowStatus::Unknown { reason, .. } => BusinessStatus::Failed {
                reason: reason.clone(),
            },
        }
    }

    pub fn requested(&self) -> Option<&str> {
        match self {
            RowStatus::Submitting { requested } | RowStatus::AwaitingReadback { requested } => {
                Some(requested)
            }
            RowStatus::Rejected { requested, .. }
            | RowStatus::Failed { requested, .. }
            | RowStatus::Unknown { requested, .. } => requested.as_deref(),
            RowStatus::Confirmed { value } => Some(value),
            RowStatus::Saved { .. } => None,
            RowStatus::Idle | RowStatus::Loading => None,
        }
    }

    pub fn feedback_text(&self, last_confirmed: Option<&str>) -> Option<String> {
        match self {
            RowStatus::Idle => None,
            RowStatus::Loading => Some("正在读取".into()),
            RowStatus::Submitting { requested } => Some(format!(
                "正在提交：本次申请 {requested}；上次确认 {}",
                last_confirmed.unwrap_or("未知")
            )),
            RowStatus::AwaitingReadback { requested } => Some(format!(
                "等待回读：本次申请 {requested}；上次确认 {}",
                last_confirmed.unwrap_or("未知")
            )),
            RowStatus::Confirmed { value } => Some(format!("已生效：{value}")),
            RowStatus::Saved { value } => Some(value.clone()),
            RowStatus::Rejected {
                requested,
                code,
                detail,
            } => Some(outcome_feedback(
                "已拒绝",
                requested.as_deref(),
                last_confirmed,
                &format_reason(code, detail.as_deref()),
            )),
            RowStatus::Failed {
                requested,
                code,
                detail,
            } => Some(outcome_feedback(
                "未生效",
                requested.as_deref(),
                last_confirmed,
                &format_reason(code, detail.as_deref()),
            )),
            RowStatus::Unknown { requested, reason } => Some(outcome_feedback(
                "结果不明",
                requested.as_deref(),
                last_confirmed,
                reason,
            )),
        }
    }
}

fn outcome_feedback(
    label: &str,
    requested: Option<&str>,
    last_confirmed: Option<&str>,
    reason: &str,
) -> String {
    match (requested, last_confirmed) {
        (Some(requested), Some(last)) => {
            format!("{label}（本次申请 {requested}；上次确认 {last}）：{reason}")
        }
        (Some(requested), None) => {
            format!("{label}（本次申请 {requested}；上次确认 未知）：{reason}")
        }
        (None, Some(last)) => format!("{label}（上次确认 {last}）：{reason}"),
        (None, None) => format!("{label}：{reason}"),
    }
}

pub fn format_reason(code: &str, detail: Option<&str>) -> String {
    match detail {
        Some(detail) if !detail.is_empty() => format!("{code}/{detail}"),
        _ => code.to_string(),
    }
}

/// A write request bound to the exact service revision and target generation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TargetRef {
    pub kind: String,
    pub id: String,
    pub generation: String,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ActionSubmission {
    pub request_id: String,
    pub action: String,
    pub purpose: String,
    pub scope: String,
    pub domain: String,
    pub targets: Vec<TargetRef>,
    pub values: BTreeMap<String, Json>,
    pub expected_revision: u64,
    pub login_id: String,
    pub login_generation: String,
    pub source_generation: String,
    pub row_key: String,
}

impl ActionSubmission {
    pub fn target_generation(&self, kind: &str, id: &str) -> Option<&str> {
        self.targets
            .iter()
            .find(|target| target.kind == kind && target.id == id)
            .map(|target| target.generation.as_str())
    }
}

/// Outcome returned by `luwe-services` `SubmitAction` or a local failure.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ActionResult {
    pub request_id: String,
    pub state: String,
    pub reason_code: Option<String>,
    pub reason_detail: Option<String>,
    pub revision: Option<u64>,
    pub action: Option<String>,
    pub domain: Option<String>,
    pub login_generation: Option<String>,
    pub source_generation: Option<String>,
}

impl ActionResult {
    pub fn rejected(request_id: &str, code: &str, detail: Option<&str>) -> Self {
        Self {
            request_id: request_id.to_string(),
            state: "rejected".into(),
            reason_code: Some(code.to_string()),
            reason_detail: detail.map(str::to_string),
            revision: None,
            action: None,
            domain: None,
            login_generation: None,
            source_generation: None,
        }
    }

    pub fn failed(request_id: &str, code: &str, detail: Option<&str>) -> Self {
        Self {
            request_id: request_id.to_string(),
            state: "failed".into(),
            reason_code: Some(code.to_string()),
            reason_detail: detail.map(str::to_string),
            revision: None,
            action: None,
            domain: None,
            login_generation: None,
            source_generation: None,
        }
    }

    pub fn finished(request_id: &str, state: &str, revision: Option<u64>) -> Self {
        Self {
            request_id: request_id.to_string(),
            state: state.to_string(),
            reason_code: None,
            reason_detail: None,
            revision,
            action: None,
            domain: None,
            login_generation: None,
            source_generation: None,
        }
    }

    pub fn is_terminal(&self) -> bool {
        matches!(
            self.state.as_str(),
            "rejected" | "applied" | "failed" | "unknown"
        )
    }
}

/// One in-flight action tracked by a row so read-back can confirm it.
#[derive(Debug, Clone, PartialEq)]
pub struct PendingWrite {
    pub request_id: String,
    pub action: String,
    pub domain: String,
    pub capability: String,
    pub targets: Vec<TargetRef>,
    pub requested: String,
    pub requested_json: Json,
    pub expected_revision: u64,
    pub revision: Option<u64>,
    pub login_generation: String,
    pub source_generation: String,
    pub readback: ReadbackRule,
    /// End of the bounded wait for a matching readback. Started by the first
    /// controller tick after the write reaches `AwaitingReadback`; without a
    /// bound an applied write whose projection can never match would stay
    /// pending forever.
    pub readback_deadline_ms: Option<u64>,
}

impl PendingWrite {
    pub fn target_generation(&self, kind: &str, id: &str) -> Option<&str> {
        self.targets
            .iter()
            .find(|target| target.kind == kind && target.id == id)
            .map(|target| target.generation.as_str())
    }
}

/// How a pending write may be confirmed after the backend reports a new
/// revision. Snapshot rules require a strictly newer revision from the same
/// login and source generation; `ActionTerminal` only accepts the service's
/// authoritative terminal result (for example a consumed pairing challenge).
#[derive(Debug, Clone, PartialEq)]
pub enum ReadbackRule {
    ActionTerminal,
    Field {
        resource_kind: String,
        resource_id: String,
        field: String,
        expected: Json,
    },
    Route {
        direction: String,
        target_id: String,
    },
    ActiveConnection {
        device_id: String,
        profile_id: String,
        prior_connection_ids: Vec<String>,
    },
    Disconnected {
        connection_id: String,
        other_active_ids: Vec<String>,
    },
}

#[derive(Debug, Clone, PartialEq)]
pub struct RowState {
    pub last_confirmed: Option<String>,
    pub status: RowStatus,
    pub pending: Option<PendingWrite>,
    /// Input validation message shown beside the field; kept separate from
    /// `status` so an in-flight write's state and a correctable hint can
    /// coexist without either replacing the other (VIS-03).
    pub validation_error: Option<String>,
    /// Request id of the whole-group request that produced this row's current
    /// status, or `None` for an independent write. A group badge folds only
    /// child rows carrying the same id, so one stream's independent receipt is
    /// never counted as the whole group being effective (AC-37).
    pub group_request: Option<String>,
    /// Stream row keys submitted by the whole-group request named in
    /// `group_request`. Keeping the original target set prevents a later
    /// permission revocation from shrinking the folded set and upgrading a
    /// failed request to success (AC-37).
    pub group_targets: Vec<String>,
}

impl Default for RowState {
    fn default() -> Self {
        Self {
            last_confirmed: None,
            status: RowStatus::Idle,
            pending: None,
            validation_error: None,
            group_request: None,
            group_targets: Vec::new(),
        }
    }
}

impl RowState {
    pub fn confirmed(value: impl Into<String>) -> Self {
        let value = value.into();
        Self {
            last_confirmed: Some(value.clone()),
            status: RowStatus::Confirmed { value },
            pending: None,
            validation_error: None,
            group_request: None,
            group_targets: Vec::new(),
        }
    }

    pub fn set_confirmed(&mut self, value: impl Into<String>) {
        let value = value.into();
        self.last_confirmed = Some(value.clone());
        if self.pending.is_none() {
            self.status = RowStatus::Confirmed { value };
        }
    }

    pub fn set_saved(&mut self, value: impl Into<String>) {
        let value = value.into();
        self.last_confirmed = Some(value.clone());
        if self.pending.is_none() {
            self.status = RowStatus::Saved { value };
        }
    }

    pub fn begin_submit(&mut self, pending: PendingWrite) {
        self.status = RowStatus::Submitting {
            requested: pending.requested.clone(),
        };
        self.pending = Some(pending);
    }
}

/// Rendered page skeleton: a heading plus the SDK controls owned by the host.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PageView {
    pub page: PageId,
    pub title: String,
    pub scope: String,
    pub controls: Vec<ControlModel>,
    pub row_outcomes: BTreeMap<String, RowOutcome>,
}

pub fn enabled() -> Availability {
    Availability::Enabled
}

pub fn disabled(reason: impl Into<String>) -> Availability {
    Availability::Disabled {
        reason: reason.into(),
    }
}

pub fn read_only(reason: impl Into<String>) -> Availability {
    Availability::ReadOnly {
        reason: reason.into(),
    }
}

pub fn action_id(verb: &str, target: &str) -> ActionId {
    if target.is_empty() {
        ActionId::new(verb.to_string())
    } else {
        ActionId::new(format!("{verb}:{target}"))
    }
}

pub fn split_action(value: &str) -> (&str, Option<&str>) {
    match value.split_once(':') {
        Some((verb, target)) => (verb, Some(target)),
        None => (value, None),
    }
}

#[allow(clippy::too_many_arguments)]
pub fn field_control(
    control: &str,
    action: &str,
    name: &str,
    unit: Option<&str>,
    scope: Option<&str>,
    value: Option<&str>,
    availability: Availability,
    helper_text: Option<String>,
) -> ControlModel {
    ControlModel::Field(Field {
        control_id: ControlId::new(control),
        action_id: ActionId::new(action),
        name: name.to_string(),
        unit: unit.map(str::to_string),
        scope: scope.map(str::to_string),
        value: value.map(str::to_string),
        availability,
        helper_text,
        direction: Direction::Ltr,
    })
}

pub fn button_control(
    control: &str,
    action: &str,
    label: &str,
    availability: Availability,
    status: BusinessStatus,
    helper_text: Option<String>,
) -> ControlModel {
    ControlModel::Button(Button {
        control_id: ControlId::new(control),
        action_id: ActionId::new(action),
        label: label.to_string(),
        availability,
        status,
        helper_text,
        direction: Direction::Ltr,
    })
}

pub fn switch_control(
    control: &str,
    action: &str,
    label: &str,
    checked: bool,
    availability: Availability,
    status: BusinessStatus,
    helper_text: Option<String>,
) -> ControlModel {
    ControlModel::Switch(Switch {
        control_id: ControlId::new(control),
        action_id: ActionId::new(action),
        label: label.to_string(),
        checked,
        availability,
        status,
        helper_text,
        direction: Direction::Ltr,
    })
}

pub fn selection_control(
    control: &str,
    action: &str,
    name: &str,
    options: Vec<SelectionOption>,
    selected: Option<&str>,
    availability: Availability,
    helper_text: Option<String>,
) -> ControlModel {
    ControlModel::SelectionList(SelectionList {
        control_id: ControlId::new(control),
        name: name.to_string(),
        action_id: ActionId::new(action),
        options,
        selected: selected.map(str::to_string),
        availability,
        helper_text,
        direction: Direction::Ltr,
    })
}

pub fn selection_option(value: &str, label: &str) -> SelectionOption {
    SelectionOption {
        value: value.to_string(),
        label: label.to_string(),
        disabled_reason: None,
    }
}

pub fn disabled_option(value: &str, label: &str, reason: &str) -> SelectionOption {
    SelectionOption {
        value: value.to_string(),
        label: label.to_string(),
        disabled_reason: Some(reason.to_string()),
    }
}

pub fn message_control(
    control: &str,
    title: &str,
    body: &str,
    severity: MessageSeverity,
    action: Option<ActionSpec>,
) -> ControlModel {
    ControlModel::MessageBar(MessageBar {
        control_id: ControlId::new(control),
        status_title: title.to_string(),
        body: body.to_string(),
        severity,
        action,
        direction: Direction::Ltr,
    })
}

pub fn message_action(id: &str, label: &str, availability: Availability) -> ActionSpec {
    ActionSpec {
        id: ActionId::new(id),
        label: label.to_string(),
        primary: true,
        availability,
    }
}

/// Small helper used by page renderers for "available only when capability and
/// health both confirm it" checks.
pub fn capability_availability(
    domain_health: Health,
    capability: bool,
    closed_reason: &str,
    offline_reason: &str,
) -> Availability {
    if !domain_health.is_online() {
        disabled(offline_reason)
    } else if !capability {
        disabled(closed_reason)
    } else {
        enabled()
    }
}
