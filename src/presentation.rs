//! Host-side grouping and row-state presentation for the settings center.
//!
//! The merged SDK exposes controls and host-mountable widgets, not a grouped
//! settings component. Settings therefore derives titled groups and row state
//! emphasis here, leaving page builders' flat control order and business
//! semantics untouched.

use luwe_sdk_controls::{Availability, BusinessStatus, ControlModel};

use crate::model::{PageId, RowOutcome, RowOutcomeKind};
use crate::preferences::keys;

pub const GROUP_GAP: i32 = 16;
pub const GROUP_HEADING_GAP: i32 = 8;
pub const ROW_MIN_HEIGHT: i32 = 48;
pub const ROW_HORIZONTAL_SPACING: i32 = 12;
pub const ROW_VERTICAL_SPACING: i32 = 8;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RowLayout {
    SplitAction,
    Property,
    Control,
    Notice,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RowVisualState {
    Default,
    Disabled,
    ReadOnly,
    Waiting,
    Rejected,
    PartialFailure,
    Failed,
    Unknown,
    Success,
}

impl RowVisualState {
    pub fn css_class(self) -> Option<&'static str> {
        match self {
            RowVisualState::Default => None,
            RowVisualState::Disabled => Some("settings-row-disabled"),
            RowVisualState::ReadOnly => Some("settings-row-readonly"),
            RowVisualState::Waiting => Some("settings-row-waiting"),
            RowVisualState::Rejected => Some("settings-row-rejected"),
            RowVisualState::PartialFailure => Some("settings-row-partial"),
            RowVisualState::Failed => Some("settings-row-failed"),
            RowVisualState::Unknown => Some("settings-row-unknown"),
            RowVisualState::Success => Some("settings-row-success"),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SettingRow {
    pub control_id: String,
    pub control: ControlModel,
    pub layout: RowLayout,
    pub outcome: Option<RowOutcome>,
    pub state: RowVisualState,
    pub state_text: Option<&'static str>,
    pub title: Option<String>,
    pub scope: Option<String>,
    pub detail: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SettingGroup {
    pub key: String,
    pub title: String,
    pub rows: Vec<SettingRow>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct PageSections {
    pub groups: Vec<SettingGroup>,
    pub dialog: Option<ControlModel>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct GroupRef {
    key: String,
    title: String,
}

impl GroupRef {
    fn new(key: impl Into<String>, title: impl Into<String>) -> Self {
        Self {
            key: key.into(),
            title: title.into(),
        }
    }
}

pub fn page_sections(page: PageId, controls: &[ControlModel]) -> PageSections {
    page_sections_with_outcomes(page, controls, &Default::default())
}

pub fn page_sections_for_view(view: &crate::model::PageView) -> PageSections {
    page_sections_with_outcomes(view.page, &view.controls, &view.row_outcomes)
}

pub fn page_sections_with_outcomes(
    page: PageId,
    controls: &[ControlModel],
    outcomes: &std::collections::BTreeMap<String, RowOutcome>,
) -> PageSections {
    let mut sections = PageSections::default();
    let mut current: Option<GroupRef> = None;

    for control in controls {
        if matches!(control, ControlModel::ConfirmationDialog(_)) {
            if sections.dialog.is_none() {
                sections.dialog = Some(control.clone());
            }
            continue;
        }
        let group = assign_group(page, control, &mut current);
        current = Some(group.clone());
        if sections
            .groups
            .last()
            .is_none_or(|existing| existing.key != group.key)
        {
            sections.groups.push(SettingGroup {
                key: group.key,
                title: group.title,
                rows: Vec::new(),
            });
        }
        let (layout, title, scope) = row_layout(control);
        let control_id = control.control_id().as_str().to_string();
        let outcome = outcomes
            .get(&control_id)
            .filter(|outcome| outcome.target == control_id)
            .cloned();
        let (state, state_text) = row_visual_state(control, outcome.as_ref());
        let detail = row_detail(control, state_text, scope.as_deref(), title.as_deref());
        sections
            .groups
            .last_mut()
            .expect("group was just pushed")
            .rows
            .push(SettingRow {
                control_id,
                control: control.clone(),
                layout,
                outcome,
                state,
                state_text,
                title,
                scope,
                detail,
            });
    }
    sections
}

/// The SDK control surface repeats availability, helper and status text in the
/// action column. Host rows carry that text once in the left column, so gather
/// the unique parts here and leave the duplicated nodes hidden.
fn row_detail(
    control: &ControlModel,
    state_text: Option<&'static str>,
    scope: Option<&str>,
    title: Option<&str>,
) -> Option<String> {
    let mut parts: Vec<&str> = Vec::new();
    match control {
        ControlModel::Button(button) => {
            push_detail_part(
                &mut parts,
                availability_reason(&button.availability),
                state_text,
                scope,
                title,
            );
            if let BusinessStatus::Failed { reason } = &button.status {
                push_detail_part(&mut parts, Some(reason), state_text, scope, title);
            }
            push_detail_part(
                &mut parts,
                button.helper_text.as_deref(),
                state_text,
                scope,
                title,
            );
        }
        ControlModel::Field(field) => {
            push_detail_part(
                &mut parts,
                availability_reason(&field.availability),
                state_text,
                scope,
                title,
            );
            push_detail_part(
                &mut parts,
                field.helper_text.as_deref(),
                state_text,
                scope,
                title,
            );
        }
        ControlModel::SelectionList(list) => {
            push_detail_part(
                &mut parts,
                availability_reason(&list.availability),
                state_text,
                scope,
                title,
            );
            push_detail_part(
                &mut parts,
                list.helper_text.as_deref(),
                state_text,
                scope,
                title,
            );
        }
        ControlModel::Switch(switch) => {
            push_detail_part(
                &mut parts,
                availability_reason(&switch.availability),
                state_text,
                scope,
                title,
            );
            if let BusinessStatus::Failed { reason } = &switch.status {
                push_detail_part(&mut parts, Some(reason), state_text, scope, title);
            }
            push_detail_part(
                &mut parts,
                switch.helper_text.as_deref(),
                state_text,
                scope,
                title,
            );
        }
        ControlModel::NavigationGroup(_)
        | ControlModel::MessageBar(_)
        | ControlModel::ConfirmationDialog(_) => {}
    }
    (!parts.is_empty()).then(|| parts.join(" · "))
}

fn availability_reason(availability: &Availability) -> Option<&str> {
    match availability {
        Availability::Enabled => None,
        Availability::Disabled { reason } | Availability::ReadOnly { reason } => Some(reason),
    }
}

fn push_detail_part<'a>(
    parts: &mut Vec<&'a str>,
    value: Option<&'a str>,
    state_text: Option<&str>,
    scope: Option<&str>,
    title: Option<&str>,
) {
    let Some(raw) = value else {
        return;
    };
    let trimmed = raw.trim();
    let text = trimmed
        .strip_prefix("Read-only:")
        .map(str::trim)
        .unwrap_or(trimmed);
    if text.is_empty()
        || state_text.is_some_and(|state| state == text)
        || scope.is_some_and(|value| value == text)
        || title.is_some_and(|value| value == text)
        || parts.iter().any(|existing| existing.contains(text))
    {
        return;
    }
    parts.retain(|existing| !text.contains(*existing));
    parts.push(text);
}

pub fn row_layout(control: &ControlModel) -> (RowLayout, Option<String>, Option<String>) {
    match control {
        ControlModel::Button(button) => match button_row_copy(button.control_id.as_str()) {
            Some((title, scope)) => (RowLayout::SplitAction, Some(title), Some(scope)),
            None => (RowLayout::Control, None, None),
        },
        ControlModel::MessageBar(_) => (RowLayout::Notice, None, None),
        ControlModel::Field(field) => {
            let mut title = field.name.clone();
            if let Some(unit) = &field.unit {
                title.push_str(&format!(" ({unit})"));
            }
            (RowLayout::Property, Some(title), field.scope.clone())
        }
        ControlModel::SelectionList(list) => (RowLayout::Property, Some(list.name.clone()), None),
        ControlModel::NavigationGroup(_)
        | ControlModel::Switch(_)
        | ControlModel::ConfirmationDialog(_) => (RowLayout::Control, None, None),
    }
}

pub fn row_visual_state(
    control: &ControlModel,
    outcome: Option<&RowOutcome>,
) -> (RowVisualState, Option<&'static str>) {
    if matches!(
        control,
        ControlModel::MessageBar(_) | ControlModel::ConfirmationDialog(_)
    ) {
        return (RowVisualState::Default, None);
    }

    if let Some(outcome) = outcome {
        return match outcome.kind {
            RowOutcomeKind::Loading => (RowVisualState::Waiting, Some("正在读取")),
            RowOutcomeKind::Submitting => (RowVisualState::Waiting, Some("正在提交")),
            RowOutcomeKind::AwaitingReadback => (RowVisualState::Waiting, Some("正在等待回读")),
            RowOutcomeKind::Confirmed => (RowVisualState::Success, Some("已生效")),
            RowOutcomeKind::Saved | RowOutcomeKind::Cleared => {
                (RowVisualState::Success, Some("已保存"))
            }
            RowOutcomeKind::Rejected => (RowVisualState::Rejected, Some("已拒绝")),
            RowOutcomeKind::Failed => (RowVisualState::Failed, Some("未生效")),
            RowOutcomeKind::Unknown => (RowVisualState::Unknown, Some("结果不明")),
            RowOutcomeKind::PartialFailure => (RowVisualState::PartialFailure, Some("部分失败")),
        };
    }

    match control_status(control) {
        Some(BusinessStatus::Loading) => {
            return (RowVisualState::Waiting, Some("正在读取"));
        }
        Some(BusinessStatus::Submitting) => {
            return (RowVisualState::Waiting, Some("正在提交"));
        }
        Some(BusinessStatus::AwaitingReadback) => {
            return (RowVisualState::Waiting, Some("正在等待回读"));
        }
        Some(BusinessStatus::Failed { .. }) => {
            return (RowVisualState::Failed, Some("未生效"));
        }
        Some(BusinessStatus::Confirmed) => return (RowVisualState::Success, Some("已生效")),
        _ => {}
    }
    match control_availability(control) {
        Some(Availability::Disabled { .. }) => (RowVisualState::Disabled, Some("不可用")),
        Some(Availability::ReadOnly { .. }) => (RowVisualState::ReadOnly, Some("只读")),
        _ => (RowVisualState::Default, None),
    }
}

fn assign_group(page: PageId, control: &ControlModel, current: &mut Option<GroupRef>) -> GroupRef {
    let id = control.control_id().as_str();
    if id.starts_with("notice.") {
        return GroupRef::new("notice", "当前状态");
    }

    match page {
        PageId::AccountSeats => {
            if id == "account.password" || id == "account.auto_login" {
                GroupRef::new("account.security", "登录与安全")
            } else if id == "account.preferred_seat" || id.starts_with("account.seat.") {
                GroupRef::new("account.seats", "席位与下次登录")
            } else {
                GroupRef::new("account.profile", "账号资料")
            }
        }
        PageId::Overview => {
            if id == "overview.deferred" {
                GroupRef::new("overview.deferred", "暂未开放")
            } else {
                GroupRef::new("overview.common", "常用分类")
            }
        }
        PageId::DisplayLayout => {
            if id == "display.apply" || id == "display.preview" {
                GroupRef::new("display.candidates", "布局候选")
            } else if id == "message.display_brightness"
                || id.starts_with("display.outputs.")
                || id.starts_with("display.brightness.")
            {
                GroupRef::new("display.brightness", "显示背光")
            } else {
                GroupRef::new("display.layout", "布局与试用")
            }
        }
        PageId::Network => {
            if id.starts_with("network.disconnect.") {
                GroupRef::new("network.active", "活动连接")
            } else if id.starts_with("network.activate.") {
                GroupRef::new("network.profiles", "已保存配置")
            } else {
                GroupRef::new("network.devices", "网络设备")
            }
        }
        PageId::Sound => {
            if id == "sound.apps.empty" {
                GroupRef::new("sound.apps", "应用音量")
            } else if id.starts_with("sound.device.volume.") {
                GroupRef::new("sound.device_volume", "设备主音量")
            } else if id.starts_with("sound.stream.unattributed.") {
                GroupRef::new("sound.unattributed", "未归属音频流")
            } else if let Some(group_key) = id.strip_prefix("sound.app.volume.") {
                let key = format!("sound.app.{group_key}");
                let title =
                    app_volume_group_title(control).unwrap_or_else(|| "应用音量".to_string());
                GroupRef::new(key, title)
            } else if id.starts_with("sound.stream.volume.") || id.starts_with("sound.stream.mute.")
            {
                current
                    .as_ref()
                    .filter(|group| group.key.starts_with("sound.app."))
                    .cloned()
                    .unwrap_or_else(|| GroupRef::new("sound.apps", "应用音量"))
            } else {
                GroupRef::new("sound.routes", "路由选择")
            }
        }
        PageId::Bluetooth => {
            if id == "bluetooth.devices.empty"
                || id.starts_with("bluetooth.device.")
                || id.starts_with("bluetooth.pair.")
                || id.starts_with("bluetooth.unpair.")
                || id.starts_with("bluetooth.challenge.")
            {
                GroupRef::new("bluetooth.devices", "蓝牙设备")
            } else {
                GroupRef::new("bluetooth.adapters", "适配器")
            }
        }
        PageId::Input => {
            if id == "input.authority"
                || id == "message.keyboard_layout"
                || id.starts_with("input.system_layout")
                || id.starts_with("input.seat_layout")
            {
                GroupRef::new("input.layout", "键盘布局")
            } else if id == "input.devices.empty" || id.starts_with("input.device.") {
                GroupRef::new("input.devices", "设备偏好")
            } else {
                GroupRef::new("input.controls", "快捷键与输入法")
            }
        }
        PageId::PowerStorage => {
            if id.starts_with("power.timeout.") {
                GroupRef::new("power.timeouts", "超时")
            } else if id == "message.power_profile" || id == "power.profile" {
                GroupRef::new("power.profiles", "节能档位")
            } else if id == "message.power_action" || id == "power.suspend" {
                GroupRef::new("power.suspend", "挂起")
            } else if id == "message.volume" || id.starts_with("volume.") {
                GroupRef::new("power.volumes", "存储卷")
            } else {
                GroupRef::new("power.supply", "供电与电池")
            }
        }
        PageId::Appearance => {
            if id.starts_with("appearance.save.") {
                GroupRef::new("appearance.save", "保存范围")
            } else if id.starts_with("appearance.effective.") {
                GroupRef::new("appearance.effective", "本登录生效值")
            } else if id == "appearance.preview.changed" || id == "appearance.sample" {
                GroupRef::new("appearance.preview", "预览")
            } else {
                GroupRef::new("appearance.theme", "主题与壁纸")
            }
        }
        PageId::NotificationsPrivacy => {
            if id == "dnd.manual" {
                GroupRef::new("notifications.dnd_manual", "手动勿扰")
            } else if id.starts_with("notifications.lock_timeout") {
                GroupRef::new("notifications.lock", "锁屏")
            } else if id.starts_with("notifications.clear_history") {
                GroupRef::new("notifications.history", "最近文件历史")
            } else if id.starts_with("notifications.banners") {
                GroupRef::new("notifications.banners", "通知偏好")
            } else {
                GroupRef::new("notifications.dnd", "勿扰计划")
            }
        }
        PageId::DefaultApps => GroupRef::new("defaults.associations", "默认关联"),
        PageId::RemoteDesktop => GroupRef::new("remote.policy", "远程策略"),
        PageId::LanguageTime => {
            if id.starts_with("language.system")
                || id == "message.time_zone"
                || id == "message.keyboard_layout"
            {
                GroupRef::new("language.system", "整机设置")
            } else {
                GroupRef::new("language.personal", "个人区域偏好")
            }
        }
        PageId::Accessibility => {
            if id == "accessibility.capabilities"
                || id == "accessibility.zoom"
                || id == "accessibility.screen_reader"
            {
                GroupRef::new("accessibility.services", "放大与屏幕阅读器")
            } else {
                GroupRef::new("accessibility.visual", "视觉偏好")
            }
        }
    }
}

fn app_volume_group_title(control: &ControlModel) -> Option<String> {
    let ControlModel::Field(field) = control else {
        return None;
    };
    let rest = field.name.strip_prefix("应用音量 · ")?;
    let (app, details) = match rest.split_once('（') {
        Some((app, details)) => (app.trim(), Some(details.trim_end_matches('）'))),
        None => (rest.trim(), None),
    };
    if app.is_empty() {
        return None;
    }
    if let Some(details) = details {
        if let Some(pid) = details
            .strip_prefix("PID ")
            .and_then(|value| value.split(['，', '）']).next())
        {
            return Some(format!("应用音量 · {app}（PID {pid}）"));
        }
    }
    Some(format!("应用音量 · {app}"))
}

fn button_row_copy(id: &str) -> Option<(String, String)> {
    let pair = match id {
        "account.password" => ("密码", "账号安全"),
        "account.seat.new" => ("新建席位", "本席授权"),
        "account.seat.assign" => ("设备分配", "从获准空闲设备组选择"),
        "account.seat.release" => ("归还设备", "保留席位"),
        "account.seat.remove" => ("移除席位", "仅可管理的空闲席"),
        "display.apply" => ("布局候选", "应用布局候选"),
        "display.preview" => ("布局预览", "预览不写设备"),
        "display.keep" => ("保留试用", "15 秒窗口内确认"),
        "display.restore" => ("恢复布局", "整组恢复原布局"),
        "sound.route.confirm.output" => ("确认输出路由", "本席设备选择"),
        "sound.route.confirm.input" => ("确认输入路由", "本席设备选择"),
        "sound.route.cancel.output" => ("取消输出路由草稿", "不提交写入"),
        "sound.route.cancel.input" => ("取消输入路由草稿", "不提交写入"),
        "input.seat_layout.apply" => ("本席键盘布局", "应用到本席"),
        "input.shortcuts" => ("快捷键", "本席桌面动作"),
        "input.method" => ("输入法", "本登录"),
        "input.device.preferences" => ("设备偏好", "本席获准输入设备"),
        "power.suspend" => ("挂起", "影响所有席与远程登录"),
        "appearance.save.login" => ("本登录外观", "保存范围"),
        "appearance.save.default" => ("以后登录默认外观", "保存范围"),
        "dnd.save.login" => ("本登录勿扰计划", "保存范围"),
        "dnd.save.default" => ("以后登录默认勿扰计划", "保存范围"),
        "dnd.clear.login" => ("清除本登录勿扰计划", "清除范围"),
        "dnd.clear.default" => ("清除默认勿扰计划", "清除范围"),
        "notifications.clear_history" => ("清理历史", "不删除实际文件或回收站内容"),
        "language.preview" => ("区域样例", "仅预览，不保存"),
        "language.save.login" => ("本登录语言与时间", "保存范围"),
        "language.save.default" => ("以后登录默认语言与时间", "保存范围"),
        _ => {
            if id.starts_with("network.disconnect.button.") {
                ("活动连接", "影响整机共享接口")
            } else if id.starts_with("network.activate.button.") {
                ("已保存配置", "申请前核对整机影响")
            } else if id.starts_with("bluetooth.pair.button.") {
                ("配对设备", "不附带输入或音频权限")
            } else if id.starts_with("bluetooth.unpair.button.") {
                ("解除配对", "保留其他设备与适配器")
            } else if id.starts_with("bluetooth.challenge.confirm.") {
                ("配对挑战", "仅本次授权")
            } else if id.starts_with("bluetooth.challenge.cancel.") {
                ("取消配对挑战", "不发送迟到确认")
            } else if id.starts_with("volume.mount.button.") {
                ("挂载卷", "整机存储")
            } else if id.starts_with("volume.unmount.button.") {
                ("卸载卷", "整机存储")
            } else {
                let rest = id.strip_prefix("accessibility.apply.")?;
                let (key, scope) = rest.rsplit_once('.')?;
                let title = accessibility_label(key)?;
                let scope = match scope {
                    "login" => "仅此登录应用",
                    "default" => "以后登录默认应用",
                    _ => return None,
                };
                return Some((title.to_string(), scope.to_string()));
            }
        }
    };
    Some((pair.0.to_string(), pair.1.to_string()))
}

fn accessibility_label(key: &str) -> Option<&'static str> {
    match key {
        keys::LARGE_TEXT => Some("大文本"),
        keys::HIGH_CONTRAST => Some("高对比"),
        keys::REDUCE_TRANSPARENCY => Some("减少透明"),
        keys::REDUCE_MOTION => Some("减少动画"),
        _ => None,
    }
}

fn control_availability(control: &ControlModel) -> Option<&Availability> {
    match control {
        ControlModel::Button(button) => Some(&button.availability),
        ControlModel::SelectionList(list) => Some(&list.availability),
        ControlModel::Switch(switch) => Some(&switch.availability),
        ControlModel::Field(field) => Some(&field.availability),
        ControlModel::MessageBar(_)
        | ControlModel::NavigationGroup(_)
        | ControlModel::ConfirmationDialog(_) => None,
    }
}

fn control_status(control: &ControlModel) -> Option<&BusinessStatus> {
    match control {
        ControlModel::Button(button) => Some(&button.status),
        ControlModel::Switch(switch) => Some(&switch.status),
        _ => None,
    }
}
