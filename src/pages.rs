//! Host-owned page skeletons for the settings center.
//!
//! Every control is a `luwe-sdk-controls` model; this module never adds a
//! second control vocabulary. Pages whose backend or authorization path is not
//! confirmed keep their readable facts and disable the write with a reason.

use std::collections::BTreeMap;

use luwe_sdk_controls::{
    AccessibilityPreferences, ActionId, ActionSpec, Availability, BusinessStatus,
    ConfirmationDialog, ControlId, ControlModel, Direction, MessageSeverity, SelectionOption,
};
use serde_json::Value as Json;

use crate::controller::{
    encode_challenge_action, format_brightness, format_minutes, DndEffective, SettingsController,
};
use crate::display::TrialPhase;
use crate::model::{
    action_id, button_control, combined_row_outcome, disabled, field_control, message_action,
    message_control, read_only, selection_control, selection_option, switch_control, PageId,
    PageView, RowOutcome, RowStatus,
};
use crate::preferences::keys;
use crate::services::wire::{
    AccountFacts, AudioFacts, BluetoothFacts, BrightnessFacts, NetworkFacts, PowerActionFacts,
    PowerFacts, PowerProfileFacts, SystemLayoutFacts, SystemTimezoneFacts, VolumeFacts,
};

#[derive(Default)]
struct PageDraft {
    controls: Vec<ControlModel>,
    outcomes: BTreeMap<String, RowOutcome>,
}

impl PageDraft {
    fn push(&mut self, control: ControlModel) {
        self.controls.push(control);
    }

    fn result(
        &mut self,
        control: ControlModel,
        controller: &SettingsController,
        row_key: &str,
        scope: &str,
    ) {
        let id = control.control_id().as_str().to_string();
        if let Some(outcome) = RowOutcome::from_status(&id, scope, &controller.row(row_key).status)
        {
            self.outcomes.insert(id, outcome);
        }
        self.controls.push(control);
    }

    fn with_outcome(&mut self, control: ControlModel, outcome: Option<RowOutcome>) {
        if let Some(outcome) = outcome {
            self.outcomes
                .insert(control.control_id().as_str().to_string(), outcome);
        }
        self.controls.push(control);
    }

    /// Clears are receipts for an explicit null write; the controller stores
    /// them as `Saved`, so the typed outcome distinguishes the clear.
    fn cleared(
        &mut self,
        control: ControlModel,
        controller: &SettingsController,
        row_key: &str,
        scope: &str,
    ) {
        let id = control.control_id().as_str().to_string();
        let status = controller.row(row_key).status;
        let outcome = match status {
            RowStatus::Saved { .. } => Some(RowOutcome::cleared(&id, scope)),
            _ => RowOutcome::from_status(&id, scope, &status),
        };
        self.with_outcome(control, outcome);
    }
}

impl Extend<ControlModel> for PageDraft {
    fn extend<T: IntoIterator<Item = ControlModel>>(&mut self, iter: T) {
        self.controls.extend(iter);
    }
}

pub fn render(controller: &SettingsController) -> PageView {
    if controller.narrow && controller.categories_open {
        return categories_view(controller);
    }
    let page = controller.page();
    let mut controls = PageDraft::default();
    controls.extend(common_notices(controller));
    match page {
        PageId::AccountSeats => account_seats(controller, &mut controls),
        PageId::Overview => overview(controller, &mut controls),
        PageId::DisplayLayout => display_layout(controller, &mut controls),
        PageId::Network => network(controller, &mut controls),
        PageId::Sound => sound(controller, &mut controls),
        PageId::Bluetooth => bluetooth(controller, &mut controls),
        PageId::Input => input(controller, &mut controls),
        PageId::PowerStorage => power_storage(controller, &mut controls),
        PageId::Appearance => appearance(controller, &mut controls),
        PageId::NotificationsPrivacy => notifications_privacy(controller, &mut controls),
        PageId::DefaultApps => default_apps(controller, &mut controls),
        PageId::RemoteDesktop => remote_desktop(controller, &mut controls),
        PageId::LanguageTime => language_time(controller, &mut controls),
        PageId::Accessibility => accessibility(controller, &mut controls),
    }
    if let Some(confirmation) = &controller.pending_confirmation {
        controls.push(ControlModel::ConfirmationDialog(ConfirmationDialog {
            control_id: ControlId::new("confirmation.dialog"),
            title: confirmation.title.clone(),
            body: confirmation.body.clone(),
            confirm_action: ActionSpec {
                id: ActionId::new(format!("confirm:{}", confirmation.token)),
                label: "确认提交".into(),
                primary: true,
                availability: Availability::Enabled,
            },
            cancel_action: ActionSpec {
                id: ActionId::new(format!("cancel:{}", confirmation.token)),
                label: "取消".into(),
                primary: false,
                availability: Availability::Enabled,
            },
            confirm_enabled: true,
            direction: Direction::Ltr,
        }));
    }
    let PageDraft { controls, outcomes } = controls;
    PageView {
        page,
        title: page.title().to_string(),
        scope: page.scope_label().to_string(),
        controls,
        row_outcomes: outcomes,
    }
}

fn categories_view(controller: &SettingsController) -> PageView {
    PageView {
        page: PageId::Overview,
        title: "分类".to_string(),
        scope: "搜索或选择分类；返回后恢复当前页".to_string(),
        controls: controller.categories_controls(),
        row_outcomes: BTreeMap::new(),
    }
}

// -- shared helpers --------------------------------------------------------

fn common_notices(controller: &SettingsController) -> Vec<ControlModel> {
    let mut controls = Vec::new();
    if let Some(reason) = &controller.service_unavailable {
        controls.push(message_control(
            "notice.service",
            "后台服务不可用",
            reason,
            MessageSeverity::Error,
            Some(message_action(
                "reload:all",
                "重新读取全部",
                Availability::Enabled,
            )),
        ));
    }
    if let Some(notice) = &controller.notice {
        controls.push(message_control(
            "notice.action",
            "操作未发送",
            notice,
            MessageSeverity::Warning,
            None,
        ));
    }
    controls
}

fn row_busy(controller: &SettingsController, key: &str) -> bool {
    matches!(
        controller.row(key).status,
        RowStatus::Submitting { .. } | RowStatus::AwaitingReadback { .. }
    )
}

fn row_status(controller: &SettingsController, key: &str) -> BusinessStatus {
    controller.row(key).status.business_status()
}

fn row_feedback(controller: &SettingsController, key: &str) -> Option<String> {
    let row = controller.row(key);
    row.status.feedback_text(row.last_confirmed.as_deref())
}

fn row_validation_hint(controller: &SettingsController, key: &str) -> Option<String> {
    controller
        .row(key)
        .validation_error
        .map(|detail| format!("输入有误：{detail}"))
}

fn merge_helper(base: Option<String>, feedback: Option<String>) -> Option<String> {
    match (base, feedback) {
        (Some(base), Some(feedback)) => Some(format!("{base} · {feedback}")),
        (Some(base), None) => Some(base),
        (None, feedback) => feedback,
    }
}

fn gate(controller: &SettingsController, key: &str, base: Availability) -> Availability {
    if row_busy(controller, key) && matches!(base, Availability::Enabled) {
        disabled("正在等待本次请求结果")
    } else {
        base
    }
}

/// Login-only preferences are owned by the Session. When that formal client
/// is missing, writes are presented as unavailable with the reason instead of
/// silently failing or claiming a saved value took effect.
fn login_scope_availability(controller: &SettingsController) -> Availability {
    match controller.login_context_unavailable() {
        Some(reason) => disabled(format!(
            "{reason}；仅此登录偏好不可用，可保存以后登录的默认"
        )),
        None => Availability::Enabled,
    }
}

/// Keeps a login-effective readout from presenting "unset" while the Session
/// context itself is unavailable.
fn login_effective_text(controller: &SettingsController, value: Option<String>) -> Option<String> {
    match controller.login_context_unavailable() {
        Some(reason) => Some(format!("未确认（{reason}）")),
        None => value,
    }
}

fn offline_reason(controller: &SettingsController, domain: &str) -> Option<String> {
    let state = controller.domain(domain)?;
    if state.is_online() {
        return None;
    }
    let detail = state
        .last_error
        .clone()
        .unwrap_or_else(|| state.health().label().to_string());
    Some(format!(
        "{}：{detail}；可重新读取，不显示为当前事实",
        state.health().label()
    ))
}

fn domain_notice(
    controller: &SettingsController,
    domain: &str,
    label: &str,
) -> Option<ControlModel> {
    let state = controller.domain(domain)?;
    if state.is_online() && !state.needs_reload {
        return None;
    }
    let detail = state
        .last_error
        .clone()
        .unwrap_or_else(|| state.health().label().to_string());
    let title = if state.health().is_online() {
        "需要重新读取"
    } else {
        "后台不可用"
    };
    Some(message_control(
        &format!("message.{domain}"),
        title,
        &format!("{label}：{detail}。已显示的读值可能过期，请重新读取。"),
        MessageSeverity::Warning,
        Some(message_action(
            &format!("reload:{domain}"),
            "重新读取",
            Availability::Enabled,
        )),
    ))
}

fn availability_for_write(
    controller: &SettingsController,
    domain: &str,
    capability: bool,
    closed_reason: &str,
) -> Availability {
    if let Some(reason) = offline_reason(controller, domain) {
        return disabled(reason);
    }
    if !capability {
        return disabled(closed_reason);
    }
    Availability::Enabled
}

fn read_field(
    control: &str,
    name: &str,
    value: Option<String>,
    scope: Option<&str>,
    helper: Option<String>,
) -> ControlModel {
    field_control(
        control,
        &format!("readonly:{control}"),
        name,
        None,
        scope,
        value.as_deref(),
        read_only("只读"),
        helper,
    )
}

fn text_value(value: Option<&Json>) -> Option<String> {
    match value {
        Some(Json::String(text)) => Some(text.clone()),
        Some(Json::Bool(flag)) => Some(if *flag { "是" } else { "否" }.into()),
        Some(Json::Number(number)) => Some(number.to_string()),
        Some(Json::Null) | None => None,
        Some(other) => Some(other.to_string()),
    }
}

fn missing_note(missing: &[String]) -> Option<String> {
    if missing.is_empty() {
        None
    } else {
        Some(format!("Services 未观察到：{}", missing.join("、")))
    }
}

// -- 1. Account and seats --------------------------------------------------

fn account_seats(controller: &SettingsController, controls: &mut PageDraft) {
    controls.extend(domain_notice(controller, "account_profile", "账号资料"));
    if let Some(state) = controller.domain("account_profile") {
        if state.is_online() {
            let facts = AccountFacts::from_domain(&state);
            if let Some(profile) = &facts.profile {
                controls.push(read_field(
                    "account.user_name",
                    "用户名",
                    profile.user_name.clone(),
                    Some("本登录 · 账号资料"),
                    None,
                ));
                controls.push(read_field(
                    "account.real_name",
                    "显示名称",
                    profile.real_name.clone(),
                    Some("本登录 · 账号资料"),
                    None,
                ));
                controls.push(read_field(
                    "account.avatar",
                    "头像",
                    if profile.avatar_is_default == Some(true) {
                        Some("默认头像".into())
                    } else {
                        profile.avatar_path.clone()
                    },
                    Some("本登录 · 账号资料"),
                    if facts.can_set_avatar {
                        None
                    } else {
                        Some("Services 未开放头像写入；只显示当前账号资料".into())
                    },
                ));
            } else {
                controls.push(message_control(
                    "account.empty",
                    "没有可显示的账号资料",
                    "Services 未发布当前登录的账号资源。",
                    MessageSeverity::Info,
                    None,
                ));
            }
        }
    }

    controls.result(
        button_control(
            "account.password",
            "account.password",
            "更改密码",
            disabled("密码变更需系统可信对话；Settings 不接收或保存凭据"),
            row_status(controller, "account.password"),
            row_feedback(controller, "account.password"),
        ),
        controller,
        "account.password",
        "账号安全",
    );
    controls.push(switch_control(
        "account.auto_login",
        "account.auto_login",
        "自动登录（整机登录策略）",
        false,
        read_only("尚无可信登录策略客户端；不替代可信登录结果"),
        BusinessStatus::Idle,
        None,
    ));

    let preferred = controller
        .preferences
        .effective(keys::NEXT_LOGIN_SEAT)
        .and_then(|value| text_value(Some(&value)));
    controls.push(read_field(
        "account.preferred_seat",
        "下次登录首选",
        preferred.or_else(|| Some("未设置".into())),
        Some("本登录偏好"),
        Some("席位名字只用于辨识与选择，不代表当前归属；尚无 Seat 管理客户端".into()),
    ));
    controls.result(
        button_control(
            "account.seat.new",
            "account.seat.new",
            "新建空席",
            disabled("尚无 Seat 管理客户端与授权路径；不直接访问输入或显示设备"),
            row_status(controller, "account.seat"),
            row_feedback(controller, "account.seat"),
        ),
        controller,
        "account.seat",
        "本席授权",
    );
    controls.result(
        button_control(
            "account.seat.assign",
            "account.seat.assign",
            "分配设备",
            disabled("尚无 Seat 管理客户端与授权路径；不能从在用席强取设备"),
            row_status(controller, "account.seat"),
            row_feedback(controller, "account.seat"),
        ),
        controller,
        "account.seat",
        "从获准空闲设备组选择",
    );
    controls.result(
        button_control(
            "account.seat.release",
            "account.seat.release",
            "释放设备",
            disabled("尚无 Seat 管理客户端与授权路径"),
            row_status(controller, "account.seat"),
            row_feedback(controller, "account.seat"),
        ),
        controller,
        "account.seat",
        "保留席位",
    );
    controls.result(
        button_control(
            "account.seat.remove",
            "account.seat.remove",
            "移除空闲席",
            disabled("尚无 Seat 管理客户端与授权路径；在用席不能移除"),
            row_status(controller, "account.seat"),
            row_feedback(controller, "account.seat"),
        ),
        controller,
        "account.seat",
        "仅可管理的空闲席",
    );
}

// -- 2. Overview -----------------------------------------------------------

fn overview(controller: &SettingsController, controls: &mut PageDraft) {
    for page in controller.visible_pages() {
        if page == PageId::Overview {
            continue;
        }
        controls.push(button_control(
            &format!("overview.open.{}", page.id()),
            &format!("nav:{}", page.id()),
            page.title(),
            Availability::Enabled,
            BusinessStatus::Idle,
            None,
        ));
    }
    controls.push(message_control(
        "overview.deferred",
        "延后项没有可执行入口",
        "VPN、代理、热点、打印、ICC 与窗口效果不因后端已安装而在此开放。",
        MessageSeverity::Info,
        None,
    ));
}

// -- 3. Display and layout -------------------------------------------------

fn display_layout(controller: &SettingsController, controls: &mut PageDraft) {
    controls.push(message_control(
        "display.authority",
        "布局与缩放需 Seatloom 授权",
        "当前没有获准的 Seatloom 显示布局客户端与呈现回读；设置不直接访问 DRM 或硬件。",
        MessageSeverity::Info,
        None,
    ));
    display_trial_state(controller, controls);

    controls.extend(domain_notice(controller, "display_brightness", "显示背光"));
    if let Some(state) = controller.domain("display_brightness") {
        if state.is_online() {
            let facts = BrightnessFacts::from_domain(&state);
            if !facts.can_read {
                controls.push(message_control(
                    "display.outputs.unreadable",
                    "背光读取许可已撤回",
                    "不显示已撤回的输出背光值，也不提供写入；重新读取获准投影后恢复。",
                    MessageSeverity::Warning,
                    Some(message_action(
                        "reload:display_brightness",
                        "重新读取",
                        Availability::Enabled,
                    )),
                ));
            } else if facts.levels.is_empty() {
                controls.push(message_control(
                    "display.outputs.empty",
                    "没有获准的显示输出",
                    "Seatloom 尚未发布本席获准输出或背光读值；没有可编辑的布局与缩放控件。",
                    MessageSeverity::Info,
                    None,
                ));
            } else {
                for level in facts.levels {
                    let row_key = format!("display.brightness:{}", level.id);
                    let value = level.brightness.map(format_brightness);
                    let writable =
                        facts.can_set && level.write_capable && level.brightness.is_some();
                    let availability = if writable {
                        Availability::Enabled
                    } else if !facts.can_set {
                        read_only("尚无 Seatloom 背光写能力；只显示获准读值")
                    } else if !level.write_capable {
                        read_only("该输出只读背光；读值不授予写入")
                    } else {
                        read_only("未读取到亮度；不推断为 0")
                    };
                    let max_note = match level.max {
                        Some(max) => format!("最大 {}", format_brightness(max)),
                        None => "最大亮度未读取".into(),
                    };
                    controls.result(
                        field_control(
                            &format!("display.brightness.{}", level.id),
                            &row_key,
                            &format!("背光 · {}", level.id),
                            Some("%"),
                            Some("本席 · 该输出"),
                            value.as_deref(),
                            gate(controller, &row_key, availability),
                            merge_helper(
                                Some(format!(
                                    "{max_note}；读值与目标分开；只提交所选输出的变更意愿"
                                )),
                                row_feedback(controller, &row_key),
                            ),
                        ),
                        controller,
                        &row_key,
                        "本席 · 该输出",
                    );
                }
            }
        }
    }

    controls.result(
        button_control(
            "display.apply",
            "display.trial",
            "应用布局候选",
            disabled("尚无 Seatloom 显示布局客户端与授权路径；预览不写设备"),
            row_status(controller, "display.trial"),
            row_feedback(controller, "display.trial"),
        ),
        controller,
        "display.trial",
        "布局候选",
    );
    controls.push(button_control(
        "display.preview",
        "display.preview",
        "预览布局",
        disabled("尚无 Seatloom 显示布局客户端与授权路径"),
        BusinessStatus::Idle,
        None,
    ));
}

fn display_trial_state(controller: &SettingsController, controls: &mut PageDraft) {
    let phase = controller.display_trial.phase();
    match phase {
        TrialPhase::Idle => {}
        TrialPhase::Preview { candidate, .. } => {
            controls.push(message_control(
                "display.trial.preview",
                "布局候选已校验，尚未写入设备",
                &format!(
                    "{} 个输出；预览不改变当前呈现。",
                    candidate.placements.len()
                ),
                MessageSeverity::Info,
                None,
            ));
        }
        TrialPhase::Active {
            deadline_ms,
            started_ms,
            rescue,
            ..
        } => {
            controls.push(message_control(
                "display.trial.active",
                "显示试用进行中",
                &format!(
                    "15 秒保留窗口（包含挂起时间），计时 {}–{} ms；到期、关闭或掉线请求整组恢复。救援入口：{}（{}）。",
                    started_ms, deadline_ms, rescue.label, rescue.entry
                ),
                MessageSeverity::Warning,
                None,
            ));
            controls.result(
                button_control(
                    "display.keep",
                    "display.keep",
                    "保留",
                    disabled("尚无 Seatloom 显示布局客户端与授权路径"),
                    row_status(controller, "display.trial"),
                    row_feedback(controller, "display.trial"),
                ),
                controller,
                "display.trial",
                "15 秒窗口内确认",
            );
            controls.result(
                button_control(
                    "display.restore",
                    "display.restore",
                    "恢复",
                    disabled("尚无 Seatloom 显示布局客户端与授权路径"),
                    row_status(controller, "display.trial"),
                    row_feedback(controller, "display.trial"),
                ),
                controller,
                "display.trial",
                "整组恢复原布局",
            );
        }
        TrialPhase::Kept {
            expected, actual, ..
        } => {
            let matched = actual.as_ref().is_some_and(|snapshot| {
                crate::display::placements_match(&snapshot.placements, expected)
            });
            controls.push(message_control(
                "display.trial.kept",
                if matched {
                    "布局已保留并回读一致"
                } else if actual.is_some() {
                    "保留后的回读与候选不一致"
                } else {
                    "已请求保留，尚未取得呈现回读"
                },
                "只有与候选匹配的新呈现读值才证明保留结果。",
                if matched {
                    MessageSeverity::Success
                } else {
                    MessageSeverity::Warning
                },
                None,
            ));
        }
        TrialPhase::Restoring {
            reason,
            started_ms,
            rescue,
            ..
        } => {
            controls.push(message_control(
                "display.trial.restoring",
                "正在请求整组恢复",
                &format!(
                    "{}；等待 {} ms 之后的新呈现证据。救援入口：{}（{}）。",
                    reason.label(),
                    started_ms,
                    rescue.label,
                    rescue.entry
                ),
                MessageSeverity::Warning,
                None,
            ));
        }
        TrialPhase::Restored { evidence, .. } => {
            controls.push(message_control(
                "display.trial.restored",
                "已恢复",
                &format!(
                    "恢复之后的新呈现证据匹配试用前整组布局（observed_at {} ms）。",
                    evidence.observed_at_ms
                ),
                MessageSeverity::Success,
                None,
            ));
        }
        TrialPhase::RestoreUnproven {
            reason,
            rescue,
            detail,
        } => {
            controls.push(message_control(
                "display.trial.unproven",
                "恢复未证实",
                &format!(
                    "{}；{detail}。不把候选标成已生效，不改投其他输出。独立救援入口：{}（{}）。",
                    reason.label(),
                    rescue.label,
                    rescue.entry
                ),
                MessageSeverity::Error,
                None,
            ));
        }
    }
}

// -- 4. Network ------------------------------------------------------------

fn network(controller: &SettingsController, controls: &mut PageDraft) {
    controls.extend(domain_notice(controller, "network", "网络"));
    let Some(state) = controller.domain("network") else {
        return;
    };
    if !state.is_online() {
        return;
    }
    let facts = NetworkFacts::from_domain(&state);
    if facts.devices.is_empty() && facts.profiles.is_empty() && facts.active_connections.is_empty()
    {
        controls.push(message_control(
            "network.empty",
            "没有网络设备或配置",
            "Services 未报告 NetworkManager 设备、活动连接或已保存配置。",
            MessageSeverity::Info,
            None,
        ));
    }
    for device in &facts.devices {
        controls.push(read_field(
            &format!("network.device.{}", device.id),
            &format!(
                "设备 · {}",
                device.name.clone().unwrap_or_else(|| device.id.clone())
            ),
            device.state.clone().or_else(|| Some("状态未读取".into())),
            Some("整机共享网络"),
            merge_helper(
                Some(format!(
                    "类型 {}；受管 {}",
                    device.device_type.as_deref().unwrap_or("未读取"),
                    match device.managed {
                        Some(true) => "是",
                        Some(false) => "否",
                        None => "未读取",
                    }
                )),
                None,
            ),
        ));
    }
    for connection in &facts.active_connections {
        let row_key = format!("network.disconnect:{}", connection.id);
        let availability = availability_for_write(
            controller,
            "network",
            facts.can_disconnect,
            "共享网络写能力未开放（需后端授权）",
        );
        controls.result(
            button_control(
                &format!("network.disconnect.button.{}", connection.id),
                &row_key,
                &format!("断开 {}", connection.id),
                gate(controller, &row_key, availability),
                row_status(controller, &row_key),
                merge_helper(
                    Some(format!(
                        "当前状态 {}；影响整机共享接口",
                        connection_state_label(connection.state.as_deref())
                    )),
                    row_feedback(controller, &row_key),
                ),
            ),
            controller,
            &row_key,
            "整机共享网络",
        );
    }
    for profile in &facts.profiles {
        let row_key = format!("network.activate:{}", profile.id);
        let availability = if !facts.can_activate {
            disabled("共享网络写能力未开放（需后端授权）")
        } else if !facts.activation_profile_evidence() {
            disabled("Services 未发布活动连接的 profile 关联，无法确认所选配置")
        } else {
            Availability::Enabled
        };
        controls.result(
            button_control(
                &format!("network.activate.button.{}", profile.id),
                &row_key,
                &format!(
                    "连接 {}",
                    profile.name.clone().unwrap_or_else(|| profile.id.clone())
                ),
                gate(controller, &row_key, availability),
                row_status(controller, &row_key),
                merge_helper(
                    Some(format!(
                        "类型 {}；申请前核对整机影响",
                        profile.connection_type.as_deref().unwrap_or("未读取")
                    )),
                    row_feedback(controller, &row_key),
                ),
            ),
            controller,
            &row_key,
            "整机共享网络",
        );
    }
}

fn connection_state_label(state: Option<&str>) -> String {
    match state {
        Some("activated") => "已激活".into(),
        Some("activating") => "激活中".into(),
        Some("deactivating") => "停用中".into(),
        Some("deactivated") => "已停用".into(),
        Some("unknown") => "状态未知".into(),
        Some(other) => other.to_string(),
        None => "未读取".into(),
    }
}

// -- 5. Sound --------------------------------------------------------------

fn sound(controller: &SettingsController, controls: &mut PageDraft) {
    controls.extend(domain_notice(controller, "audio", "声音"));
    let Some(state) = controller.domain("audio") else {
        return;
    };
    if !state.is_online() {
        return;
    }
    let facts = AudioFacts::from_domain(&state);
    if !facts.can_read {
        controls.push(message_control(
            "sound.read.revoked",
            "音频读取许可已撤回",
            "不显示已撤回的设备与音频流详情，也不提供写入；重新读取获准投影后恢复。",
            MessageSeverity::Warning,
            Some(message_action(
                "reload:audio",
                "重新读取",
                Availability::Enabled,
            )),
        ));
        return;
    }

    for direction in ["output", "input"] {
        let devices: Vec<&crate::services::wire::AudioNode> = if direction == "input" {
            facts.input_devices().collect()
        } else {
            facts.output_devices().collect()
        };
        let label = if direction == "input" {
            "输入"
        } else {
            "输出"
        };
        let actual = facts.current_route(direction);
        controls.push(read_field(
            &format!("sound.route.actual.{direction}"),
            &format!("实际{label}路由（Services 回读）"),
            Some(
                actual
                    .map(|node| node.id.clone())
                    .unwrap_or_else(|| "Services 未发布实际路由（以回读为准）".into()),
            ),
            Some("以 Services 实际路由为准"),
            None,
        ));
        let row_key = format!("audio.route.{direction}");
        let availability = if devices.is_empty() {
            disabled(if direction == "input" {
                "没有获准的输入设备；输入无许可时不提供可执行控件"
            } else {
                "没有可用的输出设备"
            })
        } else if !facts.can_set_route {
            read_only("共享路由写能力未开放（需后端授权）")
        } else {
            Availability::Enabled
        };
        let mut options: Vec<SelectionOption> = devices
            .iter()
            .map(|node| {
                selection_option(
                    &node.id,
                    &node
                        .owner_application
                        .clone()
                        .unwrap_or_else(|| node.id.clone()),
                )
            })
            .collect();
        if devices.is_empty() {
            options.push(SelectionOption {
                value: "none".into(),
                label: "没有可用设备".into(),
                disabled_reason: Some("设备未连接或未获许可".into()),
            });
        }
        let selected = controller
            .route_drafts
            .get(direction)
            .filter(|(id, generation)| {
                devices
                    .iter()
                    .any(|node| node.id == *id && node.generation == *generation)
            })
            .map(|(id, _)| id.clone())
            .or_else(|| actual.map(|node| node.id.clone()));
        controls.result(
            selection_control(
                &format!("sound.route.{direction}"),
                &format!("sound.route:{direction}"),
                &format!("{label}设备候选（选择只改草稿）"),
                options,
                selected.as_deref(),
                gate(controller, &row_key, availability),
                merge_helper(
                    Some("候选选择不提交；确认后显示目标与范围，再经 Services 回读".into()),
                    row_feedback(controller, &row_key),
                ),
            ),
            controller,
            &row_key,
            "本席设备选择",
        );
        let has_draft = controller
            .route_drafts
            .get(direction)
            .is_some_and(|(id, generation)| {
                devices
                    .iter()
                    .any(|node| node.id == *id && node.generation == *generation)
            });
        let confirm_availability = if !facts.can_set_route {
            disabled("共享路由写能力未开放（需后端授权）")
        } else if devices.is_empty() {
            disabled("没有可用设备")
        } else if !has_draft {
            disabled("先选择候选设备；选择本身不提交")
        } else {
            Availability::Enabled
        };
        controls.result(
            button_control(
                &format!("sound.route.confirm.{}", direction),
                &format!("sound.route.confirm:{direction}"),
                &format!("确认{label}设备选择"),
                gate(controller, &row_key, confirm_availability),
                row_status(controller, &row_key),
                row_feedback(controller, &row_key),
            ),
            controller,
            &row_key,
            "本席设备选择",
        );
        controls.result(
            button_control(
                &format!("sound.route.cancel.{}", direction),
                &format!("sound.route.cancel:{direction}"),
                "取消路由选择",
                if has_draft {
                    Availability::Enabled
                } else {
                    disabled("没有待确认的路由选择")
                },
                row_status(controller, &row_key),
                row_feedback(controller, &row_key),
            ),
            controller,
            &row_key,
            "不提交写入",
        );
    }

    for node in &facts.nodes {
        if node.is_stream {
            continue;
        }
        let row_key = format!("audio.device.volume:{}", node.id);
        let availability = if node.volume_percent.is_none() {
            read_only("未读取到设备音量；不显示数值也不提供写入")
        } else if facts.device_volume_writable(node) {
            Availability::Enabled
        } else {
            read_only("设备主音量写能力未开放（需后端授权）")
        };
        controls.result(
            field_control(
                &format!("sound.device.volume.{}", node.id),
                action_id("sound.device.volume", &node.id).as_str(),
                &format!(
                    "设备音量 · {}",
                    node.owner_application
                        .clone()
                        .unwrap_or_else(|| node.id.clone())
                ),
                Some("%"),
                Some("共享设备 · 整机"),
                node.volume_percent
                    .map(|value| value.to_string())
                    .as_deref(),
                gate(controller, &row_key, availability),
                merge_helper(
                    node.mute.map(|mute| {
                        if mute {
                            "当前静音".into()
                        } else {
                            "当前未静音".into()
                        }
                    }),
                    row_feedback(controller, &row_key),
                ),
            ),
            controller,
            &row_key,
            "共享设备 · 整机",
        );
    }

    let groups = facts.app_groups();
    if groups.is_empty() {
        controls.push(message_control(
            "sound.apps.empty",
            "当前没有可见的音频流",
            "启动会播放声音的应用后会在这里按应用列出；不显示其他登录的私有流。",
            MessageSeverity::Info,
            None,
        ));
    }
    for group in groups {
        let group_key = format!("audio.app.volume:{}", group.key);
        let writable_count = group
            .streams
            .iter()
            .filter(|stream| {
                facts.stream_volume_writable(stream) && stream.volume_percent.is_some()
            })
            .count();
        let busy = group
            .streams
            .iter()
            .any(|stream| row_busy(controller, &format!("audio.stream.volume:{}", stream.id)));
        let group_availability = if writable_count == 0 {
            read_only("该应用没有本登录当前可写的音频流")
        } else if busy {
            disabled("有音频流正在等待结果")
        } else {
            Availability::Enabled
        };
        let volumes: Vec<Option<i64>> = group
            .streams
            .iter()
            .map(|stream| stream.volume_percent)
            .collect();
        let same_volume = volumes
            .first()
            .copied()
            .flatten()
            .filter(|first| volumes.iter().all(|value| value == &Some(*first)));
        let values_text = group
            .streams
            .iter()
            .map(|stream| {
                format!(
                    "{}: {}",
                    stream.id,
                    stream
                        .volume_percent
                        .map(|value| format!("{value}%"))
                        .unwrap_or_else(|| "未读取".into())
                )
            })
            .collect::<Vec<_>>()
            .join("、");
        let stream_feedback = group
            .streams
            .iter()
            .filter_map(|stream| {
                let key = format!("audio.stream.volume:{}", stream.id);
                row_feedback(controller, &key).map(|feedback| format!("{} {feedback}", stream.id))
            })
            .collect::<Vec<_>>()
            .join("；");
        let group_helper = merge_helper(
            Some(format!(
                "仅此登录 · PID {} · {} 条流（可写 {}）；各流实际值：{}；一次调节只投本行当前可写流，设备主音量不变{}",
                group.owner_pid,
                group.streams.len(),
                writable_count,
                values_text,
                if stream_feedback.is_empty() {
                    String::new()
                } else {
                    format!("；{stream_feedback}")
                }
            )),
            row_feedback(controller, &group_key),
        );
        let group_control_id = format!("sound.app.volume.{}", group.key);
        let group_scope = "仅此登录 · 整组应用音量";
        let group_own_status = controller.row(&group_key).status;
        let group_request = controller.row(&group_key).group_request;
        let group_targets = controller.row(&group_key).group_targets;
        // The whole-group badge folds only streams submitted by the same
        // whole-group request, and keeps the target set captured at submit
        // time. An independent stream write clears its tag, and revoking a
        // failed stream's write capability must not shrink the folded set and
        // upgrade the request to success (AC-37).
        let group_covers_streams = group_request.as_ref().is_some_and(|request| {
            !group_targets.is_empty()
                && group_targets.iter().all(|stream_key| {
                    controller.row(stream_key).group_request.as_ref() == Some(request)
                })
        });
        let child_statuses: Vec<RowStatus> = if group_covers_streams {
            group_targets
                .iter()
                .map(|stream_key| controller.row(stream_key).status)
                .collect()
        } else {
            Vec::new()
        };
        let group_outcome = if matches!(group_own_status, RowStatus::Idle) {
            let child_refs: Vec<&RowStatus> = child_statuses.iter().collect();
            combined_row_outcome(&group_control_id, group_scope, &child_refs)
        } else {
            RowOutcome::from_status(&group_control_id, group_scope, &group_own_status)
        };
        controls.with_outcome(
            field_control(
                &group_control_id,
                action_id("sound.app.volume", &group.key).as_str(),
                &format!(
                    "应用音量 · {}（PID {}，{} 条流）",
                    group.application,
                    group.owner_pid,
                    group.streams.len()
                ),
                Some("%"),
                Some(group_scope),
                same_volume.map(|value| value.to_string()).as_deref(),
                gate(controller, &group_key, group_availability),
                group_helper,
            ),
            group_outcome,
        );
        for stream in group.streams {
            let volume_key = format!("audio.stream.volume:{}", stream.id);
            let volume_writable = facts.stream_volume_writable(&stream);
            let volume_availability = if stream.volume_percent.is_none() {
                read_only("未读取到该流音量")
            } else if volume_writable {
                Availability::Enabled
            } else {
                read_only("本登录音频流写能力未开放")
            };
            controls.result(
                field_control(
                    &format!("sound.stream.volume.{}", stream.id),
                    action_id("sound.stream.volume", &stream.id).as_str(),
                    &format!("{} · 流 {}", group.application, stream.id),
                    Some("%"),
                    Some("仅此登录 · 应用音量"),
                    stream
                        .volume_percent
                        .map(|value| value.to_string())
                        .as_deref(),
                    gate(controller, &volume_key, volume_availability),
                    merge_helper(
                        merge_helper(
                            Some(format!(
                                "PID {}；仅此登录 · 不修改设备主音量；实际值由 Services 回读",
                                stream
                                    .owner_pid
                                    .map(|pid| pid.to_string())
                                    .unwrap_or_else(|| "未读取".into())
                            )),
                            row_validation_hint(controller, &volume_key),
                        ),
                        row_feedback(controller, &volume_key),
                    ),
                ),
                controller,
                &volume_key,
                "仅此登录 · 应用音量",
            );
            let mute_key = format!("audio.stream.mute:{}", stream.id);
            let mute_writable = facts.stream_mute_writable(&stream);
            let mute_availability = if stream.mute.is_none() {
                read_only("未读取到静音状态；不推断为未静音")
            } else if mute_writable {
                Availability::Enabled
            } else {
                read_only("本登录音频流写能力未开放")
            };
            controls.result(
                switch_control(
                    &format!("sound.stream.mute.{}", stream.id),
                    action_id("sound.stream.mute", &stream.id).as_str(),
                    &format!("{} · 静音（流 {}）", group.application, stream.id),
                    stream.mute.unwrap_or(false),
                    gate(controller, &mute_key, mute_availability),
                    row_status(controller, &mute_key),
                    merge_helper(
                        Some("仅此登录 · 逐流确认，部分失败不合并为同一值".into()),
                        row_feedback(controller, &mute_key),
                    ),
                ),
                controller,
                &mute_key,
                "仅此登录 · 逐流静音",
            );
        }
    }
    for stream in facts.unattributed_streams() {
        controls.push(read_field(
            &format!("sound.stream.unattributed.{}", stream.id),
            &format!("未归属音频流 · {}", stream.id),
            stream
                .volume_percent
                .map(|value| format!("{value}%"))
                .or_else(|| Some("音量未读取".into())),
            Some("仅此登录 · 只读"),
            Some("归属未确认的流不提供应用音量写入".into()),
        ));
    }
}

// -- 6. Bluetooth ----------------------------------------------------------

fn bluetooth(controller: &SettingsController, controls: &mut PageDraft) {
    controls.extend(domain_notice(controller, "bluetooth", "蓝牙"));
    let Some(state) = controller.domain("bluetooth") else {
        return;
    };
    if !state.is_online() {
        return;
    }
    let facts = BluetoothFacts::from_domain(&state);
    if facts.adapters.is_empty() {
        controls.push(message_control(
            "bluetooth.empty",
            "没有蓝牙适配器",
            "Services 未报告获准的蓝牙适配器；不显示配对或电源写入。",
            MessageSeverity::Info,
            None,
        ));
    }
    for adapter in &facts.adapters {
        let row_key = format!("bluetooth.adapter.powered:{}", adapter.id);
        let availability = if let Some(reason) = offline_reason(controller, "bluetooth") {
            disabled(reason)
        } else if adapter.powered.is_none() {
            read_only("未读取到适配器电源状态")
        } else if facts.can_set_powered {
            Availability::Enabled
        } else {
            read_only("适配器写能力未开放（需后端授权）")
        };
        controls.result(
            switch_control(
                &format!("bluetooth.adapter.powered.{}", adapter.id),
                &row_key,
                &format!(
                    "适配器 {}",
                    adapter.name.clone().unwrap_or_else(|| adapter.id.clone())
                ),
                adapter.powered.unwrap_or(false),
                gate(controller, &row_key, availability),
                row_status(controller, &row_key),
                merge_helper(adapter.address.clone(), row_feedback(controller, &row_key)),
            ),
            controller,
            &row_key,
            "整机适配器",
        );
    }
    if facts.adapters.is_empty() {
        return;
    }
    controls.push(message_control(
        "bluetooth.permissions",
        "配对不附带输入或音频权限",
        "配对后不新增麦克风、音频路由或 Seat 输入权限；只有与本次请求相符的新设备状态才显示成功。",
        MessageSeverity::Info,
        None,
    ));
    if !facts.can_read_devices {
        controls.push(message_control(
            "bluetooth.readonly",
            "蓝牙设备清单只读",
            "Services 未开放设备读取或配对能力；只显示获准摘要。",
            MessageSeverity::Info,
            Some(message_action(
                "reload:bluetooth",
                "重新读取",
                Availability::Enabled,
            )),
        ));
        return;
    }
    if facts.devices.is_empty() {
        controls.push(message_control(
            "bluetooth.devices.empty",
            "没有蓝牙设备",
            "未发现获准显示的已配对或待配对设备。",
            MessageSeverity::Info,
            None,
        ));
        return;
    }
    for device in &facts.devices {
        let name = device.name.clone().unwrap_or_else(|| device.id.clone());
        controls.push(read_field(
            &format!("bluetooth.device.{}", device.id),
            &format!("设备 · {name}"),
            Some(format!(
                "配对 {}；连接 {}",
                match device.paired {
                    Some(true) => "是",
                    Some(false) => "否",
                    None => "未读取",
                },
                match device.connected {
                    Some(true) => "是",
                    Some(false) => "否",
                    None => "未读取",
                }
            )),
            Some("整机适配器 · 本席设备"),
            device.address.clone(),
        ));
        let pair_key = format!("bluetooth.pair:{}", device.id);
        let pair_availability = if let Some(reason) = offline_reason(controller, "bluetooth") {
            disabled(reason)
        } else if !facts.can_pair {
            disabled("蓝牙配对写能力未开放（需后端授权）")
        } else if device.paired.is_none() {
            read_only("配对状态未读取")
        } else if device.paired == Some(true) {
            disabled("设备已配对")
        } else {
            Availability::Enabled
        };
        controls.result(
            button_control(
                &format!("bluetooth.pair.button.{}", device.id),
                &pair_key,
                &format!("申请配对 {name}"),
                gate(controller, &pair_key, pair_availability),
                row_status(controller, &pair_key),
                row_feedback(controller, &pair_key),
            ),
            controller,
            &pair_key,
            "不附带输入或音频权限",
        );
        let unpair_key = format!("bluetooth.unpair:{}", device.id);
        let unpair_availability = if let Some(reason) = offline_reason(controller, "bluetooth") {
            disabled(reason)
        } else if !facts.can_unpair {
            disabled("蓝牙解除配对写能力未开放（需后端授权）")
        } else if device.paired.is_none() {
            read_only("配对状态未读取")
        } else if device.paired == Some(false) {
            disabled("设备未配对")
        } else {
            Availability::Enabled
        };
        controls.result(
            button_control(
                &format!("bluetooth.unpair.button.{}", device.id),
                &unpair_key,
                &format!("解除配对 {name}"),
                gate(controller, &unpair_key, unpair_availability),
                row_status(controller, &unpair_key),
                row_feedback(controller, &unpair_key),
            ),
            controller,
            &unpair_key,
            "保留其他设备与适配器",
        );
        if let Some(challenge) = &device.challenge {
            let remaining = state.service_deadline_remaining_ns(challenge.expires_at_monotonic_ns);
            let expired = remaining == Some(0);
            let challenge_key = format!("bluetooth.challenge:{}", device.id);
            let code = challenge
                .comparison_code
                .clone()
                .unwrap_or_else(|| "无比较码".into());
            controls.push(read_field(
                &format!("bluetooth.challenge.prompt.{}", device.id),
                &format!("当前配对挑战 · {name}"),
                Some(format!(
                    "{}；比较码 {code}；{}；挑战 {}",
                    challenge.prompt_kind,
                    match remaining {
                        Some(ns) => format!("剩余约 {} ms", ns / 1_000_000),
                        None => "期限无法判定".into(),
                    },
                    challenge.challenge_id
                )),
                Some("整机适配器 · 本次授权"),
                Some("只确认当前挑战；过期、取消或设备失效后不发送迟到的确认".into()),
            ));
            let availability = if expired {
                disabled("挑战已过期；需重新发起配对")
            } else if remaining.is_none() {
                disabled("无法判定服务挑战期限；保持不可操作")
            } else if facts.can_respond_challenge {
                Availability::Enabled
            } else {
                disabled("蓝牙挑战确认写能力未开放")
            };
            controls.result(
                button_control(
                    &format!("bluetooth.challenge.confirm.{}", device.id),
                    &encode_challenge_action(
                        &device.id,
                        &device.generation,
                        &challenge.challenge_id,
                        "confirm",
                    ),
                    "确认当前挑战",
                    availability.clone(),
                    row_status(controller, &challenge_key),
                    row_feedback(controller, &challenge_key),
                ),
                controller,
                &challenge_key,
                "仅本次授权",
            );
            controls.result(
                button_control(
                    &format!("bluetooth.challenge.cancel.{}", device.id),
                    &encode_challenge_action(
                        &device.id,
                        &device.generation,
                        &challenge.challenge_id,
                        "cancel",
                    ),
                    "取消当前挑战",
                    availability,
                    row_status(controller, &challenge_key),
                    row_feedback(controller, &challenge_key),
                ),
                controller,
                &challenge_key,
                "不发送迟到确认",
            );
        }
    }
}

// -- 7. Input and keyboard -------------------------------------------------

fn input(controller: &SettingsController, controls: &mut PageDraft) {
    controls.push(message_control(
        "input.authority",
        "输入仲裁需 Seatloom 授权",
        "尚无 Seatloom 输入仲裁与输入法服务客户端；设置不直接访问 evdev 或硬件，键盘布局、快捷键与输入法只读或禁用。",
        MessageSeverity::Info,
        None,
    ));
    controls.extend(domain_notice(controller, "keyboard_layout", "系统默认键盘"));
    if let Some(state) = controller.domain("keyboard_layout") {
        if state.is_online() {
            let facts = SystemLayoutFacts::from_domain(&state);
            let row_key = "system.layout";
            let availability = if facts.can_set {
                Availability::Enabled
            } else {
                read_only("localed 无写权限或授权路径未确认")
            };
            controls.result(
                field_control(
                    "input.system_layout",
                    row_key,
                    "系统默认键盘（整机）",
                    None,
                    Some("整机 · 需授权"),
                    facts.layout.as_deref(),
                    gate(controller, row_key, availability),
                    merge_helper(
                        facts
                            .variant
                            .clone()
                            .map(|variant| format!("变体 {variant}")),
                        row_feedback(controller, row_key),
                    ),
                ),
                controller,
                row_key,
                "整机 · 需授权",
            );
        }
    }
    controls.push(field_control(
        "input.seat_layout",
        "readonly:input.layout",
        "本席当前键盘布局",
        None,
        Some("本席"),
        None,
        read_only("尚无 Seatloom 输入仲裁客户端；不显示未确认键图"),
        None,
    ));
    controls.result(
        button_control(
            "input.seat_layout.apply",
            "input.layout",
            "应用于本席",
            disabled("尚无 Seatloom 输入仲裁客户端与授权路径"),
            row_status(controller, "input.controls"),
            row_feedback(controller, "input.controls"),
        ),
        controller,
        "input.controls",
        "本席",
    );
    controls.result(
        button_control(
            "input.shortcuts",
            "input.shortcut",
            "修改快捷键",
            disabled("尚无 Seatloom 输入仲裁客户端与授权路径"),
            row_status(controller, "input.controls"),
            row_feedback(controller, "input.controls"),
        ),
        controller,
        "input.controls",
        "本席桌面动作",
    );
    controls.result(
        button_control(
            "input.method",
            "input.method",
            "添加输入法",
            disabled("尚无输入法服务客户端；不从 Settings 安装或代启"),
            row_status(controller, "input.controls"),
            row_feedback(controller, "input.controls"),
        ),
        controller,
        "input.controls",
        "本登录",
    );
    controls.push(message_control(
        "input.devices.empty",
        "没有获准的输入设备",
        "Seatloom 尚未发布本席获准的键盘、鼠标或触控板；设备偏好只读。",
        MessageSeverity::Info,
        None,
    ));
    controls.result(
        button_control(
            "input.device.preferences",
            "input.device",
            "调整设备偏好",
            disabled("尚无 Seatloom 输入设备授权与回读路径"),
            row_status(controller, "input.controls"),
            row_feedback(controller, "input.controls"),
        ),
        controller,
        "input.controls",
        "本席获准输入设备",
    );
}

// -- 8. Power and storage --------------------------------------------------

fn power_storage(controller: &SettingsController, controls: &mut PageDraft) {
    controls.extend(domain_notice(controller, "upower", "供电与电池"));
    if let Some(state) = controller.domain("upower") {
        if state.is_online() {
            let facts = PowerFacts::from_domain(&state);
            if let Some(summary) = &facts.summary {
                controls.push(read_field(
                    "power.summary",
                    "供电摘要",
                    Some(format!(
                        "电池供电 {}；盒盖关闭 {}；检测到盒盖 {}",
                        flag_text(summary.on_battery),
                        flag_text(summary.lid_closed),
                        flag_text(summary.lid_present)
                    )),
                    Some("整机供电事实"),
                    None,
                ));
            }
            for battery in &facts.batteries {
                controls.push(read_field(
                    &format!("power.battery.{}", battery.id),
                    &format!("电池 · {}", battery.id),
                    battery
                        .percentage
                        .map(|value| format!("{value:.0}%"))
                        .or_else(|| battery.state.clone()),
                    Some("整机供电事实"),
                    missing_note(&[]),
                ));
            }
            for line in &facts.line_powers {
                controls.push(read_field(
                    &format!("power.line.{}", line.id),
                    &format!("电源线 · {}", line.id),
                    line.online
                        .map(|online| if online { "已连接" } else { "未连接" }.into()),
                    Some("整机供电事实"),
                    None,
                ));
            }
            if facts.summary.is_none() && facts.batteries.is_empty() && facts.line_powers.is_empty()
            {
                controls.push(message_control(
                    "power.empty",
                    "没有供电摘要",
                    "Services 未发布电池或电源线事实；仍可查看其他可读分区。",
                    MessageSeverity::Info,
                    None,
                ));
            }
        }
    }

    controls.result(
        field_control(
            "power.timeout.screen_blank",
            "power.timeout:screen_blank",
            "本席屏幕熄灭超时",
            None,
            Some("本席 · Seatloom"),
            None,
            disabled("尚无 Seatloom 熄屏策略客户端与授权路径"),
            row_feedback(controller, "power.screen_blank"),
        ),
        controller,
        "power.screen_blank",
        "本席 · Seatloom",
    );
    controls.result(
        field_control(
            "power.timeout.idle_suspend",
            "power.timeout:idle_suspend",
            "整机空闲挂起超时",
            None,
            Some("整机 · 会影响所有登录"),
            None,
            disabled("尚无整机挂起策略与授权路径"),
            row_feedback(controller, "power.idle_suspend"),
        ),
        controller,
        "power.idle_suspend",
        "整机 · 会影响所有登录",
    );

    controls.extend(domain_notice(controller, "power_profile", "节能档位"));
    if let Some(state) = controller.domain("power_profile") {
        if state.is_online() {
            let facts = PowerProfileFacts::from_domain(&state);
            if !facts.available.is_empty() {
                let options = facts
                    .available
                    .iter()
                    .map(|profile| selection_option(profile, &profile_label(profile)))
                    .collect();
                let availability = if facts.write_capable {
                    Availability::Enabled
                } else {
                    read_only("Services 未提供档位切换路径；只显示系统实际档位")
                };
                controls.result(
                    selection_control(
                        "power.profile",
                        "power.profile",
                        "节能档位（整机）",
                        options,
                        facts.current.as_deref(),
                        gate(controller, "power.profile", availability),
                        merge_helper(
                            Some("切换后须有相符的新读值才显示实际档位".into()),
                            row_feedback(controller, "power.profile"),
                        ),
                    ),
                    controller,
                    "power.profile",
                    "整机 · 节能档位",
                );
            }
        }
    }

    controls.extend(domain_notice(controller, "power_action", "挂起"));
    if let Some(state) = controller.domain("power_action") {
        if state.is_online() {
            let facts = PowerActionFacts::from_domain(&state);
            let capability = facts.availability.get("suspend").map(String::as_str) == Some("yes");
            let availability = if facts.can_suspend && capability {
                Availability::Enabled
            } else {
                disabled("无经证实的整机挂起能力与授权路径")
            };
            let inhibitor_note = if facts.inhibitors.is_empty() {
                None
            } else {
                Some(format!(
                    "{} 项休眠抑制；{} 可用",
                    facts.inhibitors.len(),
                    facts
                        .availability
                        .iter()
                        .map(|(key, value)| format!("{key}={value}"))
                        .collect::<Vec<_>>()
                        .join("、")
                ))
            };
            controls.result(
                button_control(
                    "power.suspend",
                    "power.suspend",
                    "申请挂起整机",
                    gate(controller, "power.suspend", availability),
                    row_status(controller, "power.suspend"),
                    merge_helper(
                        Some(
                            "会影响所有席与远程登录；先显示目标/范围/授权确认，取消不提交；只受理不报已挂起"
                                .into(),
                        ),
                        inhibitor_note.or_else(|| row_feedback(controller, "power.suspend")),
                    ),
                ),
                controller,
                "power.suspend",
                "影响所有席与远程登录",
            );
        }
    }

    controls.extend(domain_notice(controller, "volume", "存储卷"));
    if let Some(state) = controller.domain("volume") {
        if state.is_online() {
            let facts = VolumeFacts::from_domain(&state);
            if facts.blocks.is_empty() {
                controls.push(message_control(
                    "volume.empty",
                    "没有可见存储卷",
                    "Services 未报告可显示的块设备或卷；不提供文件访问入口。",
                    MessageSeverity::Info,
                    None,
                ));
            }
            for block in &facts.blocks {
                let label = block.label.clone().unwrap_or_else(|| block.id.clone());
                controls.push(read_field(
                    &format!("volume.info.{}", block.id),
                    &format!("卷 · {label}"),
                    Some(format!(
                        "已挂载 {}；只读 {}；加密 {}；文件访问 {}",
                        flag_text(block.mounted),
                        flag_text(block.read_only),
                        if block.encrypted { "是" } else { "否" },
                        if block.file_access_granted {
                            "已授权"
                        } else {
                            "未授权"
                        }
                    )),
                    Some("整机存储 · 卷入口不授文件访问"),
                    merge_helper(
                        block
                            .mount_points
                            .clone()
                            .filter(|points| !points.is_empty())
                            .map(|points| format!("挂载点 {}", points.join("、"))),
                        None,
                    ),
                ));
                let mount_key = format!("volume.mount:{}", block.id);
                let mount_availability = availability_for_write(
                    controller,
                    "volume",
                    facts.can_mount && block.write_capable,
                    "卷挂载写能力未开放（需后端授权）",
                );
                controls.result(
                    button_control(
                        &format!("volume.mount.button.{}", block.id),
                        &mount_key,
                        &format!("挂载 {label}"),
                        gate(controller, &mount_key, mount_availability),
                        row_status(controller, &mount_key),
                        row_feedback(controller, &mount_key),
                    ),
                    controller,
                    &mount_key,
                    "整机存储",
                );
                let unmount_key = format!("volume.unmount:{}", block.id);
                let unmount_availability = availability_for_write(
                    controller,
                    "volume",
                    facts.can_unmount && block.unmount_capable,
                    "卷卸载写能力未开放（需后端授权）",
                );
                controls.result(
                    button_control(
                        &format!("volume.unmount.button.{}", block.id),
                        &unmount_key,
                        &format!("卸载 {label}"),
                        gate(controller, &unmount_key, unmount_availability),
                        row_status(controller, &unmount_key),
                        row_feedback(controller, &unmount_key),
                    ),
                    controller,
                    &unmount_key,
                    "整机存储",
                );
            }
        }
    }
}

fn flag_text(value: Option<bool>) -> &'static str {
    match value {
        Some(true) => "是",
        Some(false) => "否",
        None => "未读取",
    }
}

fn profile_label(profile: &str) -> String {
    match profile {
        "power-saver" => "节能".into(),
        "balanced" => "均衡".into(),
        "performance" => "性能".into(),
        other => other.to_string(),
    }
}

// -- 9. Appearance ---------------------------------------------------------

fn appearance(controller: &SettingsController, controls: &mut PageDraft) {
    controls.push(message_control(
        "appearance.preview",
        "预览只改样例，不写系统设置",
        "保存范围决定只影响本登录还是以后登录的默认；另一已登录实例不会因保存默认而重载。",
        MessageSeverity::Info,
        None,
    ));
    if controller.appearance_wallpaper_lost() {
        controls.push(message_control(
            "appearance.wallpaper.lost",
            "壁纸不可用",
            "已保存的壁纸文件不可读；桌面使用主题背景色，不把回退显示成所选壁纸。",
            MessageSeverity::Warning,
            None,
        ));
    }
    let theme_options = vec![
        selection_option("light", "浅色"),
        selection_option("dark", "深色"),
    ];
    controls.push(selection_control(
        "appearance.theme",
        "appearance.theme",
        "主题",
        theme_options,
        Some(controller.appearance.theme.as_str()),
        Availability::Enabled,
        Some("仅此登录与以后默认分别保存；预览阶段只改样例".into()),
    ));
    let accent_options = vec![
        selection_option("blue", "蓝色"),
        selection_option("teal", "青色"),
        selection_option("purple", "紫色"),
        selection_option("orange", "橙色"),
    ];
    controls.push(selection_control(
        "appearance.accent",
        "appearance.accent",
        "强调色",
        accent_options,
        Some(controller.appearance.accent.as_str()),
        Availability::Enabled,
        None,
    ));
    let wallpaper_helper = controller.appearance.wallpaper_error.clone().or_else(|| {
        if controller.appearance.wallpaper.is_empty() {
            Some("未选择壁纸；桌面使用主题背景色".into())
        } else {
            Some("壁纸文件可读；提交时再核对可读性".into())
        }
    });
    controls.push(field_control(
        "appearance.wallpaper",
        "appearance.wallpaper",
        "壁纸文件",
        None,
        Some("仅此登录外观偏好"),
        Some(controller.appearance.wallpaper.as_str()),
        Availability::Enabled,
        wallpaper_helper,
    ));
    if controller.appearance.previewing {
        controls.push(message_control(
            "appearance.preview.changed",
            "预览已更新，尚未保存",
            "样例变化不等于已生效；请选择保存范围。",
            MessageSeverity::Warning,
            None,
        ));
    }
    let sample = controller.sample_preview();
    let sample_theme = match sample.display_tokens.theme {
        luwe_sdk_controls::Theme::Light => "浅色",
        luwe_sdk_controls::Theme::Dark => "深色",
        luwe_sdk_controls::Theme::HighContrast => "高对比",
    };
    controls.push(read_field(
        "appearance.sample",
        "样例预览（仅样例）",
        Some(format!(
            "主题 {sample_theme}；强调色 {}；壁纸 {}；大文本 {}；高对比 {}；减少透明 {}；减少动画 {}",
            sample.accent,
            sample.wallpaper.as_deref().unwrap_or("主题背景色"),
            if sample.large_text { "开" } else { "关" },
            if sample.high_contrast { "开" } else { "关" },
            if sample.reduce_transparency { "开" } else { "关" },
            if sample.reduce_motion { "开" } else { "关" },
        )),
        Some("仅样例，不改当前登录或桌面"),
        sample.fallback_reason.clone(),
    ));
    controls.result(
        button_control(
            "appearance.save.login",
            "appearance.save:login",
            "保存为仅此登录",
            login_scope_availability(controller),
            row_status(controller, "appearance.save.login"),
            row_feedback(controller, "appearance.save.login"),
        ),
        controller,
        "appearance.save.login",
        "仅此登录",
    );
    controls.result(
        button_control(
            "appearance.save.default",
            "appearance.save:default",
            "保存为以后登录的默认",
            Availability::Enabled,
            row_status(controller, "appearance.save.default"),
            row_feedback(controller, "appearance.save.default"),
        ),
        controller,
        "appearance.save.default",
        "以后登录的默认",
    );
    controls.push(read_field(
        "appearance.effective.theme",
        "本登录生效主题",
        login_effective_text(
            controller,
            controller
                .preferences
                .effective(keys::THEME)
                .and_then(|value| value.as_str().map(str::to_string)),
        ),
        Some("本登录有效值"),
        None,
    ));
    controls.push(read_field(
        "appearance.effective.accent",
        "本登录生效强调色",
        login_effective_text(
            controller,
            controller
                .preferences
                .effective(keys::ACCENT_COLOR)
                .and_then(|value| value.as_str().map(str::to_string)),
        ),
        Some("本登录有效值"),
        None,
    ));
}

// -- 10. Notifications and privacy -----------------------------------------

fn notifications_privacy(controller: &SettingsController, controls: &mut PageDraft) {
    controls.push(message_control(
        "dnd.scope.note",
        "勿扰计划由 Settings 与 Shell 共用",
        "无计划为 null；已保存偏好不等于 Shell 确认的实际勿扰。未知状态不当作关闭。",
        MessageSeverity::Info,
        None,
    ));
    controls.push(read_field(
        "dnd.saved.login",
        "已保存计划（仅此登录）",
        Some(saved_dnd_plan_text(
            controller,
            crate::model::SaveScope::LoginOnly,
        )),
        Some("仅此登录"),
        None,
    ));
    controls.push(read_field(
        "dnd.saved.default",
        "已保存计划（以后登录的默认）",
        Some(saved_dnd_plan_text(
            controller,
            crate::model::SaveScope::Default,
        )),
        Some("以后登录的默认"),
        None,
    ));
    match controller.dnd_effective() {
        DndEffective::Confirmed {
            plan,
            manual,
            reason,
        } => {
            controls.push(read_field(
                "dnd.effective",
                "当前实际勿扰（Shell 回读已确认）",
                Some(format!(
                    "{}；手动勿扰 {}；计划 {}",
                    reason.label(),
                    if manual { "开" } else { "关" },
                    plan_summary(plan.as_ref())
                )),
                Some("本登录"),
                Some("Shell 已确认当前修订".into()),
            ));
        }
        DndEffective::Unconfirmed { last_confirmed } => {
            let last = match last_confirmed {
                Some(shell) => format!(
                    "上次确认修订 {}：{}；手动勿扰 {}；计划 {}",
                    shell.revision,
                    shell.reason.label(),
                    if shell.manual { "开" } else { "关" },
                    plan_summary(shell.plan.as_ref())
                ),
                None => "尚无上次确认值；不推断为关闭或未启用".into(),
            };
            controls.push(message_control(
                "dnd.effective.unconfirmed",
                "实际勿扰未确认",
                &format!("{last}。恢复 Shell 当前修订回读后再显示实际值，不重放写入。"),
                MessageSeverity::Warning,
                None,
            ));
        }
    }

    controls.push(switch_control(
        "dnd.enabled",
        "notifications.dnd.enabled",
        "启用每周勿扰计划",
        controller.dnd.enabled,
        Availability::Enabled,
        BusinessStatus::Idle,
        None,
    ));
    for weekday in 1..=7u8 {
        controls.push(switch_control(
            &format!("dnd.weekday.{weekday}"),
            &format!("notifications.dnd.weekday:{weekday}"),
            weekday_label(weekday),
            controller.dnd.weekdays.contains(&weekday),
            Availability::Enabled,
            BusinessStatus::Idle,
            if controller.dnd.enabled && controller.dnd.weekdays.is_empty() {
                Some("启用时至少选择一个起始星期".into())
            } else {
                None
            },
        ));
    }
    controls.push(field_control(
        "dnd.start",
        "notifications.dnd.start",
        "开始时间（HH:MM）",
        None,
        Some("本地时间 · 不存时区"),
        Some(controller.dnd.start_input.as_str()),
        Availability::Enabled,
        controller.dnd.validation_error.clone(),
    ));
    controls.push(field_control(
        "dnd.end",
        "notifications.dnd.end",
        "结束时间（HH:MM）",
        None,
        Some("本地时间 · 跨午夜按开始日归属"),
        Some(controller.dnd.end_input.as_str()),
        Availability::Enabled,
        controller.dnd.validation_error.clone(),
    ));
    controls.result(
        button_control(
            "dnd.save.login",
            "notifications.dnd.save:login",
            "保存计划（仅此登录）",
            login_scope_availability(controller),
            row_status(controller, "dnd.save.login"),
            row_feedback(controller, "dnd.save.login"),
        ),
        controller,
        "dnd.save.login",
        "仅此登录",
    );
    controls.result(
        button_control(
            "dnd.save.default",
            "notifications.dnd.save:default",
            "保存计划（以后登录的默认）",
            Availability::Enabled,
            row_status(controller, "dnd.save.default"),
            row_feedback(controller, "dnd.save.default"),
        ),
        controller,
        "dnd.save.default",
        "以后登录的默认",
    );
    controls.cleared(
        button_control(
            "dnd.clear.login",
            "notifications.dnd.clear:login",
            "清除计划（仅此登录）",
            login_scope_availability(controller),
            row_status(controller, "dnd.clear.login"),
            row_feedback(controller, "dnd.clear.login"),
        ),
        controller,
        "dnd.clear.login",
        "仅此登录",
    );
    controls.cleared(
        button_control(
            "dnd.clear.default",
            "notifications.dnd.clear:default",
            "清除计划（以后登录的默认）",
            Availability::Enabled,
            row_status(controller, "dnd.clear.default"),
            row_feedback(controller, "dnd.clear.default"),
        ),
        controller,
        "dnd.clear.default",
        "以后登录的默认",
    );
    controls.result(
        switch_control(
            "dnd.manual",
            "notifications.dnd.manual",
            "手动勿扰（由 Shell 确认）",
            false,
            disabled("手动勿扰需由 Shell 确认；Settings 不保存手动状态"),
            row_status(controller, "dnd.manual"),
            row_feedback(controller, "dnd.manual"),
        ),
        controller,
        "dnd.manual",
        "由 Shell 确认",
    );

    controls.result(
        field_control(
            "notifications.lock_timeout",
            "notifications.lock_timeout",
            "自动锁屏超时",
            None,
            Some("本席 · Seatloom"),
            None,
            disabled("尚无 Seatloom 锁屏策略客户端；熄屏不等于锁屏"),
            row_feedback(controller, "notifications.lock_timeout"),
        ),
        controller,
        "notifications.lock_timeout",
        "本席 · Seatloom",
    );
    controls.result(
        button_control(
            "notifications.clear_history",
            "notifications.clear_history",
            "清理最近文件历史",
            disabled("尚无 Files 历史客户端；不删除实际文件或回收站内容"),
            row_status(controller, "notifications.clear_history"),
            row_feedback(controller, "notifications.clear_history"),
        ),
        controller,
        "notifications.clear_history",
        "不删除实际文件或回收站内容",
    );
    controls.push(message_control(
        "notifications.banners.unavailable",
        "应用横幅列表不可用",
        "尚无 Shell 通知客户端，无法按可核实的应用身份列出本登录横幅开关。",
        MessageSeverity::Info,
        None,
    ));
}

fn weekday_label(weekday: u8) -> &'static str {
    match weekday {
        1 => "周一",
        2 => "周二",
        3 => "周三",
        4 => "周四",
        5 => "周五",
        6 => "周六",
        7 => "周日",
        _ => "未知星期",
    }
}

fn plan_summary(plan: Option<&crate::dnd::DndPlan>) -> String {
    match plan {
        None => "无计划（null）".into(),
        Some(plan) => {
            let weekdays = plan
                .start_weekdays
                .iter()
                .map(|weekday| weekday_label(*weekday))
                .collect::<Vec<_>>()
                .join("、");
            format!(
                "{}；起始星期 {}；{}–{}",
                if plan.enabled {
                    "已启用"
                } else {
                    "已禁用"
                },
                if weekdays.is_empty() {
                    "未选择".into()
                } else {
                    weekdays
                },
                format_minutes(plan.start_minute),
                format_minutes(plan.end_minute)
            )
        }
    }
}

/// A missing Session client or missing Session plan stays unconfirmed so it is
/// never presented as the explicit `null` (no plan) value.
fn saved_dnd_plan_text(controller: &SettingsController, scope: crate::model::SaveScope) -> String {
    if scope == crate::model::SaveScope::LoginOnly {
        if let Some(reason) = controller.login_context_unavailable() {
            return format!("未确认（{reason}）");
        }
        return match controller.preferences.get(scope, keys::DND_PLAN) {
            Some(value) => match crate::dnd::DndPlan::from_json(&value) {
                Ok(plan) => plan_summary(plan.as_ref()),
                Err(_) => "未确认（已保存的勿扰计划无法解析）".into(),
            },
            None => "未确认（Session 未提供本登录勿扰计划）".into(),
        };
    }
    plan_summary(controller.saved_dnd_plan(scope).as_ref())
}

// -- 11. Default apps ------------------------------------------------------

fn default_apps(controller: &SettingsController, controls: &mut PageDraft) {
    controls.push(message_control(
        "defaults.authority",
        "尚无正式默认应用解析客户端",
        "不维护可替代 MIME 关联与实际解析结果的清单；五类关联只读/禁用。",
        MessageSeverity::Info,
        None,
    ));
    for (category, title, covers) in [
        ("web", "网页", "HTTP 与 HTTPS"),
        ("mail", "邮件", "mailto"),
        ("music", "音乐", "已识别音频类型"),
        ("video", "视频", "已识别视频类型"),
        ("image", "图片", "已识别图片类型"),
    ] {
        let row_key = format!("defaults.{category}");
        controls.result(
            selection_control(
                &format!("defaults.{category}"),
                &format!("defaults.select:{category}"),
                &format!("{title}（{covers}）"),
                Vec::new(),
                None,
                disabled("尚无正式默认应用解析客户端；没有候选时不代选新应用"),
                merge_helper(
                    Some("只改变当前用户对应关联".into()),
                    row_feedback(controller, &row_key),
                ),
            ),
            controller,
            &row_key,
            "只改变当前用户对应关联",
        );
    }
}

// -- 12. Remote desktop ----------------------------------------------------

fn remote_desktop(controller: &SettingsController, controls: &mut PageDraft) {
    controls.push(message_control(
        "remote.authority",
        "尚无 luwe-remote 策略客户端",
        "远程登录与共享策略只读/禁用；不接管远端认证、换席或本机逐次同意，也不停止独立门户请求。",
        MessageSeverity::Info,
        None,
    ));
    for (key, label) in [
        ("remote_login", "允许远程登录"),
        ("remote_share", "允许远程共享"),
    ] {
        controls.result(
            switch_control(
                &format!("remote.{key}"),
                &format!("remote.policy:{key}"),
                label,
                false,
                disabled("尚无 luwe-remote 策略客户端与授权路径"),
                row_status(controller, "remote.policy"),
                row_feedback(controller, "remote.policy"),
            ),
            controller,
            "remote.policy",
            "远程策略",
        );
    }
}

// -- 13. Language and time -------------------------------------------------

fn language_time(controller: &SettingsController, controls: &mut PageDraft) {
    controls.push(message_control(
        "language.scope.note",
        "个人区域偏好不写入整机",
        "预览只改样例；显示时区、语言与日期格式不改系统时钟或另一登录。整机项独立申请并核对回读。",
        MessageSeverity::Info,
        None,
    ));
    let language_options = vec![
        selection_option("zh-Hans", "简体中文"),
        selection_option("en-US", "English (US)"),
        selection_option("ja-JP", "日本語"),
    ];
    controls.push(selection_control(
        "language.language",
        "language.field:language",
        "显示语言",
        language_options,
        controller.regional.languages.first().map(String::as_str),
        Availability::Enabled,
        Some("仅此登录 / 以后登录的默认".into()),
    ));
    let region_options = vec![
        selection_option("CN", "中国 (CN)"),
        selection_option("US", "美国 (US)"),
        selection_option("JP", "日本 (JP)"),
    ];
    controls.push(selection_control(
        "language.region",
        "language.field:region",
        "区域格式",
        region_options,
        Some(controller.regional.region.as_str()),
        Availability::Enabled,
        None,
    ));
    controls.push(field_control(
        "language.time_zone",
        "language.field:time_zone",
        "显示时区",
        None,
        Some("仅此登录 · 显示格式"),
        Some(controller.regional.time_zone.as_str()),
        Availability::Enabled,
        Some("未知时区会被拒绝；不写入系统时区或时钟".into()),
    ));
    let date_options = vec![
        selection_option("short", "短"),
        selection_option("medium", "中"),
        selection_option("long", "长"),
        selection_option("full", "完整"),
    ];
    controls.push(selection_control(
        "language.date_format",
        "language.field:date_format",
        "日期格式",
        date_options,
        Some(controller.regional.date_style.as_str()),
        Availability::Enabled,
        None,
    ));
    controls.push(button_control(
        "language.preview",
        "language.preview",
        "预览样例",
        Availability::Enabled,
        BusinessStatus::Idle,
        Some("预览不保存偏好，也不写系统设置".into()),
    ));
    let (sample_value, sample_helper) = match (
        &controller.regional.preview,
        &controller.regional.preview_error,
    ) {
        (Some(sample), _) => (
            Some(format!(
                "数字 {}；时间 {}；语言 {}",
                sample.number, sample.date_time, sample.language
            )),
            Some(format!("固定基准时间 {SAMPLE_INSTANT}")),
        ),
        (None, Some(error)) => (None, Some(error.clone())),
        (None, None) => (None, Some("点击预览查看给定时间点与上下文的样例".into())),
    };
    controls.push(read_field(
        "language.sample",
        "区域样例",
        sample_value,
        Some("预览"),
        sample_helper,
    ));
    controls.result(
        button_control(
            "language.save.login",
            "language.save:login",
            "保存为仅此登录",
            login_scope_availability(controller),
            row_status(controller, "language.save.login"),
            row_feedback(controller, "language.save.login"),
        ),
        controller,
        "language.save.login",
        "仅此登录",
    );
    controls.result(
        button_control(
            "language.save.default",
            "language.save:default",
            "保存为以后登录的默认",
            Availability::Enabled,
            row_status(controller, "language.save.default"),
            row_feedback(controller, "language.save.default"),
        ),
        controller,
        "language.save.default",
        "以后登录的默认",
    );

    controls.push(read_field(
        "language.effective.login",
        "本登录生效语言与显示时区",
        login_effective_text(
            controller,
            Some(format!(
                "{} / {} / {}",
                controller
                    .preferences
                    .effective(keys::LANGUAGE)
                    .and_then(|value| value.as_str().map(str::to_string))
                    .unwrap_or_else(|| "未设置".into()),
                controller
                    .preferences
                    .effective(keys::REGION)
                    .and_then(|value| value.as_str().map(str::to_string))
                    .unwrap_or_else(|| "未设置".into()),
                controller
                    .preferences
                    .effective(keys::DISPLAY_TIME_ZONE)
                    .and_then(|value| value.as_str().map(str::to_string))
                    .unwrap_or_else(|| "未设置".into())
            )),
        ),
        Some("本登录有效值"),
        None,
    ));

    controls.push(message_control(
        "language.system.note",
        "整机设置需独立授权",
        "整机语言、默认键盘与系统时区不以个人预览或面板显示为证据；无授权路径时保持只读。",
        MessageSeverity::Info,
        None,
    ));
    controls.push(read_field(
        "language.system_language",
        "整机语言",
        None,
        Some("整机 · 需授权"),
        Some("Services 未提供整机语言协议；不直接写入 localed".into()),
    ));
    controls.extend(domain_notice(controller, "time_zone", "系统时区"));
    if let Some(state) = controller.domain("time_zone") {
        if state.is_online() {
            let facts = SystemTimezoneFacts::from_domain(&state);
            let availability = if facts.can_set {
                Availability::Enabled
            } else {
                read_only("timedated 无写权限或授权路径未确认")
            };
            controls.result(
                field_control(
                    "language.system_time_zone",
                    "system.timezone",
                    "系统时区（整机）",
                    None,
                    Some("整机 · timedated"),
                    facts.timezone.as_deref(),
                    gate(controller, "system.timezone", availability),
                    merge_helper(
                        facts
                            .ntp
                            .map(|ntp| format!("NTP {}", if ntp { "开启" } else { "关闭" })),
                        row_feedback(controller, "system.timezone"),
                    ),
                ),
                controller,
                "system.timezone",
                "整机 · timedated",
            );
        }
    }
    controls.extend(domain_notice(controller, "keyboard_layout", "系统默认键盘"));
    if let Some(state) = controller.domain("keyboard_layout") {
        if state.is_online() {
            let facts = SystemLayoutFacts::from_domain(&state);
            let availability = if facts.can_set {
                Availability::Enabled
            } else {
                read_only("localed 无写权限或授权路径未确认")
            };
            controls.result(
                field_control(
                    "language.system_layout",
                    "system.layout",
                    "系统默认键盘（整机）",
                    None,
                    Some("整机 · localed"),
                    facts.layout.as_deref(),
                    gate(controller, "system.layout", availability),
                    merge_helper(
                        facts
                            .variant
                            .clone()
                            .map(|variant| format!("变体 {variant}")),
                        row_feedback(controller, "system.layout"),
                    ),
                ),
                controller,
                "system.layout",
                "整机 · localed",
            );
        }
    }
}

const SAMPLE_INSTANT: &str = crate::controller::SAMPLE_INSTANT;

// -- 14. Accessibility -----------------------------------------------------

fn accessibility(controller: &SettingsController, controls: &mut PageDraft) {
    let sample = controller.sample_preview();
    controls.push(read_field(
        "accessibility.sample",
        "辅助功能样例预览（仅样例）",
        Some(format!(
            "大文本 {}；高对比 {}；减少透明 {}；减少动画 {}",
            if sample.large_text { "开" } else { "关" },
            if sample.high_contrast { "开" } else { "关" },
            if sample.reduce_transparency {
                "开"
            } else {
                "关"
            },
            if sample.reduce_motion { "开" } else { "关" },
        )),
        Some("仅样例，不改当前登录或桌面"),
        None,
    ));
    for (key, label) in [
        (keys::LARGE_TEXT, "大文本"),
        (keys::HIGH_CONTRAST, "高对比"),
        (keys::REDUCE_TRANSPARENCY, "减少透明"),
        (keys::REDUCE_MOTION, "减少动画"),
    ] {
        let preview = controller.accessibility.get(key).copied().unwrap_or(false);
        let effective = controller
            .preferences
            .effective(key)
            .and_then(|value| value.as_bool());
        let effective_text = match controller.login_context_unavailable() {
            Some(reason) => format!("未确认（{reason}）"),
            None => {
                if effective.unwrap_or(false) {
                    "开启".to_string()
                } else {
                    "关闭".to_string()
                }
            }
        };
        controls.push(switch_control(
            &format!("accessibility.toggle.{key}"),
            &format!("accessibility.toggle:{key}"),
            label,
            preview,
            Availability::Enabled,
            BusinessStatus::Idle,
            Some(format!(
                "预览{}；本登录生效 {effective_text}；保存范围另行选择",
                if preview { "开启" } else { "关闭" },
            )),
        ));
        let login_key = format!("accessibility.{key}.login");
        controls.result(
            button_control(
                &format!("accessibility.apply.{key}.login"),
                &format!("accessibility.apply:{key}|login"),
                &format!("应用{label}（仅此登录）"),
                login_scope_availability(controller),
                row_status(controller, &login_key),
                row_feedback(controller, &login_key),
            ),
            controller,
            &login_key,
            "仅此登录",
        );
        let default_key = format!("accessibility.{key}.default");
        controls.result(
            button_control(
                &format!("accessibility.apply.{key}.default"),
                &format!("accessibility.apply:{key}|default"),
                &format!("应用{label}（以后登录的默认）"),
                Availability::Enabled,
                row_status(controller, &default_key),
                row_feedback(controller, &default_key),
            ),
            controller,
            &default_key,
            "以后登录的默认",
        );
    }
    controls.push(message_control(
        "accessibility.capabilities",
        "画面放大与屏幕阅读器",
        "仅有本席获准的呈现或辅助服务确认能力时才能申请；当前无对应客户端，因此只禁用这两项，不赋予输入、捕获或跨席读取权限。",
        MessageSeverity::Info,
        None,
    ));
    controls.push(switch_control(
        "accessibility.zoom",
        "accessibility.zoom",
        "画面放大",
        false,
        disabled("尚无 Seatloom 呈现或辅助服务授权路径"),
        BusinessStatus::Idle,
        None,
    ));
    controls.push(switch_control(
        "accessibility.screen_reader",
        "accessibility.screen_reader",
        "屏幕阅读器",
        false,
        disabled("尚无辅助服务授权路径；不捕获输入或跨席读取"),
        BusinessStatus::Idle,
        None,
    ));
}

/// Expose the SDK tokens the page skeleton expects so the GTK host and tests
/// build them from the same preferences.
pub fn display_tokens(controller: &SettingsController) -> luwe_sdk_controls::DisplayTokens {
    controller.display_tokens()
}

pub fn accessibility_preferences(controller: &SettingsController) -> AccessibilityPreferences {
    controller.accessibility_preferences()
}

/// Full effective accessibility set for the host to render applied state for
/// large text and reduce transparency as well as the SDK-typed flags.
pub fn effective_accessibility(
    controller: &SettingsController,
) -> crate::controller::EffectiveAccessibilityPreferences {
    controller.effective_accessibility()
}

/// Deterministic ordering helper used by tests and the GTK host when mapping
/// stream rows to controls.
pub fn control_ids(controls: &[ControlModel]) -> Vec<String> {
    controls
        .iter()
        .map(|control| control.control_id().as_str().to_string())
        .collect()
}

/// Counts controls by availability so the host can report what stays readable
/// on an offline deployment.
pub fn availability_counts(controls: &[ControlModel]) -> BTreeMap<&'static str, usize> {
    let mut counts = BTreeMap::new();
    for control in controls {
        let key = match control {
            ControlModel::Button(button) => match &button.availability {
                Availability::Enabled => "enabled",
                Availability::Disabled { .. } => "disabled",
                Availability::ReadOnly { .. } => "read_only",
            },
            ControlModel::Switch(switch) => match &switch.availability {
                Availability::Enabled => "enabled",
                Availability::Disabled { .. } => "disabled",
                Availability::ReadOnly { .. } => "read_only",
            },
            ControlModel::Field(field) => match &field.availability {
                Availability::Enabled => "enabled",
                Availability::Disabled { .. } => "disabled",
                Availability::ReadOnly { .. } => "read_only",
            },
            ControlModel::SelectionList(list) => match &list.availability {
                Availability::Enabled => "enabled",
                Availability::Disabled { .. } => "disabled",
                Availability::ReadOnly { .. } => "read_only",
            },
            ControlModel::MessageBar(_) | ControlModel::NavigationGroup(_) => continue,
            ControlModel::ConfirmationDialog(_) => continue,
        };
        *counts.entry(key).or_insert(0) += 1;
    }
    counts
}
