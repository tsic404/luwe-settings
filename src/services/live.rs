//! Live `luwe-services` client runtime.
//!
//! One background Tokio runtime owns the D-Bus connection, per-domain
//! subscriptions, the signal stream and heartbeat checks. The GTK thread reads
//! shared snapshots and queues commands without blocking on D-Bus.

use std::collections::{BTreeMap, VecDeque};
use std::sync::mpsc;
use std::sync::{Arc, Mutex};
use std::thread;

use futures_util::StreamExt;
use luwe_services::adapters::bus::{map_text, map_unsigned};
use luwe_services::client::{action_request_map, OwnedMap, ServicesClient};
use luwe_services::daemon::INTERFACE;
use luwe_services::model::json_to_value;
use luwe_services::util::monotonic_ns;
use serde_json::Value as Json;
use tokio::sync::mpsc as tokio_mpsc;

use crate::model::{ActionResult, ActionSubmission};
use crate::services::{
    backend_for, domains, DomainState, ServicesError, ServicesEvent, ServicesPort,
};

pub const ACTION_POLL_INTERVAL_MS: u64 = 200;
pub const ACTION_TERMINAL_TIMEOUT_MS: u64 = 30_000;

enum Command {
    Submit(Box<ActionSubmission>),
    Reload(String),
    ReloadAll,
    Shutdown,
}

pub struct LiveServices {
    shared: Arc<Mutex<BTreeMap<String, DomainState>>>,
    events: Arc<Mutex<VecDeque<ServicesEvent>>>,
    commands: tokio_mpsc::UnboundedSender<Command>,
    thread: Option<thread::JoinHandle<()>>,
}

impl LiveServices {
    pub fn connect() -> Result<Self, String> {
        let shared: Arc<Mutex<BTreeMap<String, DomainState>>> = Arc::new(Mutex::new(
            domains()
                .into_iter()
                .map(|domain| {
                    (
                        domain.to_string(),
                        DomainState::unavailable(domain, backend_for(domain), "connecting"),
                    )
                })
                .collect(),
        ));
        let events: Arc<Mutex<VecDeque<ServicesEvent>>> = Arc::new(Mutex::new(VecDeque::new()));
        let (commands, command_rx) = tokio_mpsc::unbounded_channel();
        let (ready_tx, ready_rx) = mpsc::channel::<Result<(), String>>();

        let thread_shared = Arc::clone(&shared);
        let thread_events = Arc::clone(&events);
        let thread = thread::Builder::new()
            .name("luwe-settings-services".into())
            .spawn(move || {
                let runtime = match tokio::runtime::Builder::new_multi_thread()
                    .enable_all()
                    .build()
                {
                    Ok(runtime) => runtime,
                    Err(error) => {
                        let _ = ready_tx.send(Err(format!("tokio runtime: {error}")));
                        return;
                    }
                };
                runtime.block_on(async move {
                    let client = match ServicesClient::connect().await {
                        Ok(client) => Arc::new(client),
                        Err(error) => {
                            let _ = ready_tx.send(Err(format!("{error}")));
                            return;
                        }
                    };
                    for domain in domains() {
                        match fetch_domain(&client, domain).await {
                            Ok(state) => {
                                thread_shared
                                    .lock()
                                    .expect("services lock")
                                    .insert(domain.to_string(), state.clone());
                                push_event(
                                    &thread_events,
                                    ServicesEvent::DomainChanged {
                                        domain: domain.to_string(),
                                        state: Box::new(state),
                                    },
                                );
                            }
                            Err(error) => {
                                let state = DomainState::unavailable(
                                    domain,
                                    backend_for(domain),
                                    &error.to_string(),
                                );
                                thread_shared
                                    .lock()
                                    .expect("services lock")
                                    .insert(domain.to_string(), state.clone());
                                push_event(
                                    &thread_events,
                                    ServicesEvent::DomainChanged {
                                        domain: domain.to_string(),
                                        state: Box::new(state),
                                    },
                                );
                            }
                        }
                    }
                    let _ = ready_tx.send(Ok(()));
                    run_loop(client, command_rx, thread_shared, thread_events).await;
                });
            })
            .map_err(|error| format!("spawn services thread: {error}"))?;

        match ready_rx.recv() {
            Ok(Ok(())) => Ok(Self {
                shared,
                events,
                commands,
                thread: Some(thread),
            }),
            Ok(Err(reason)) => Err(reason),
            Err(_) => Err("services thread stopped during connect".into()),
        }
    }
}

impl Drop for LiveServices {
    fn drop(&mut self) {
        let _ = self.commands.send(Command::Shutdown);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

impl ServicesPort for LiveServices {
    fn domain(&self, domain: &str) -> Option<DomainState> {
        self.shared
            .lock()
            .expect("services lock")
            .get(domain)
            .cloned()
    }

    fn submit(&mut self, submission: ActionSubmission) -> Result<(), ServicesError> {
        self.commands
            .send(Command::Submit(Box::new(submission)))
            .map_err(|_| ServicesError::Unavailable("services runtime stopped".into()))
    }

    fn reload(&mut self, domain: &str) -> Result<(), ServicesError> {
        self.commands
            .send(Command::Reload(domain.to_string()))
            .map_err(|_| ServicesError::Unavailable("services runtime stopped".into()))
    }

    fn reload_all(&mut self) -> Result<(), ServicesError> {
        self.commands
            .send(Command::ReloadAll)
            .map_err(|_| ServicesError::Unavailable("services runtime stopped".into()))
    }

    fn drain_events(&mut self) -> Vec<ServicesEvent> {
        let mut events = self.events.lock().expect("events lock");
        events.drain(..).collect()
    }
}

fn push_event(events: &Arc<Mutex<VecDeque<ServicesEvent>>>, event: ServicesEvent) {
    events.lock().expect("events lock").push_back(event);
}

async fn fetch_domain(client: &ServicesClient, domain: &str) -> Result<DomainState, zbus::Error> {
    let snapshot = client.get_snapshot(domain).await?;
    let cursor = map_text(&snapshot, "cursor").unwrap_or_default();
    let mut state = DomainState::from_snapshot_map(&snapshot)
        .ok_or_else(|| zbus::Error::Failure("snapshot lacks contract fields".into()))?;
    let reply = client.subscribe(domain, &cursor).await?;
    state.subscription.subscription_id = map_text(&reply, "subscription_id");
    Ok(state)
}

async fn run_loop(
    client: Arc<ServicesClient>,
    mut commands: tokio_mpsc::UnboundedReceiver<Command>,
    shared: Arc<Mutex<BTreeMap<String, DomainState>>>,
    events: Arc<Mutex<VecDeque<ServicesEvent>>>,
) {
    let mut signals = client.signal_stream();
    let mut heartbeat = tokio::time::interval(std::time::Duration::from_secs(1));
    loop {
        tokio::select! {
            command = commands.recv() => {
                let Some(command) = command else { break; };
                match command {
                    Command::Shutdown => break,
                    Command::Submit(submission) => {
                        let submission = *submission;
                        let client = Arc::clone(&client);
                        let events = Arc::clone(&events);
                        tokio::spawn(async move {
                            let result = submit_live(&client, &submission).await;
                            push_event(&events, ServicesEvent::ActionFinished { result });
                        });
                    }
                    Command::Reload(domain) => {
                        let client = Arc::clone(&client);
                        let shared = Arc::clone(&shared);
                        let events = Arc::clone(&events);
                        tokio::spawn(async move {
                            reload_live(&client, &domain, &shared, &events).await;
                        });
                    }
                    Command::ReloadAll => {
                        for domain in domains() {
                            let client = Arc::clone(&client);
                            let shared = Arc::clone(&shared);
                            let events = Arc::clone(&events);
                            let domain = domain.to_string();
                            tokio::spawn(async move {
                                reload_live(&client, &domain, &shared, &events).await;
                            });
                        }
                    }
                }
            }
            message = signals.next() => {
                match message {
                    Some(Ok(message)) => handle_signal(message, &shared, &events),
                    Some(Err(_)) | None => {
                        mark_all_unavailable(&shared, &events, "services_disconnected");
                        break;
                    }
                }
            }
            _ = heartbeat.tick() => {
                let now = monotonic_ns();
                let mut changed = Vec::new();
                {
                    let mut states = shared.lock().expect("services lock");
                    for (domain, state) in states.iter_mut() {
                        if state.check_heartbeat(now) {
                            changed.push((domain.clone(), state.clone()));
                        }
                    }
                }
                for (domain, state) in changed {
                    push_event(
                        &events,
                        ServicesEvent::DomainChanged {
                            domain,
                            state: Box::new(state),
                        },
                    );
                }
            }
        }
    }
}

fn handle_signal(
    message: zbus::Message,
    shared: &Arc<Mutex<BTreeMap<String, DomainState>>>,
    events: &Arc<Mutex<VecDeque<ServicesEvent>>>,
) {
    let header = message.header();
    let Some(interface) = header.interface().map(|name| name.as_str().to_string()) else {
        return;
    };
    if interface != INTERFACE {
        return;
    }
    let Some(member) = header.member().map(|name| name.as_str().to_string()) else {
        return;
    };
    let body: OwnedMap = match message.body().deserialize() {
        Ok(body) => body,
        Err(_) => return,
    };
    match member.as_str() {
        "Delta" => {
            let Some(domain) = map_text(&body, "domain") else {
                return;
            };
            let updated = {
                let mut states = shared.lock().expect("services lock");
                let Some(state) = states.get_mut(&domain) else {
                    return;
                };
                state.apply_delta(&body);
                state.clone()
            };
            push_event(
                events,
                ServicesEvent::DomainChanged {
                    domain,
                    state: Box::new(updated),
                },
            );
        }
        "ResyncRequired" => {
            let Some(domain) = map_text(&body, "domain") else {
                return;
            };
            let detail = map_text(&body, "reason_detail").unwrap_or_else(|| "resync".into());
            let updated = {
                let mut states = shared.lock().expect("services lock");
                let Some(state) = states.get_mut(&domain) else {
                    return;
                };
                state.mark_resync(&detail);
                state.clone()
            };
            push_event(
                events,
                ServicesEvent::DomainChanged {
                    domain,
                    state: Box::new(updated),
                },
            );
        }
        "Heartbeat" => {
            let now = monotonic_ns();
            let mut states = shared.lock().expect("services lock");
            for state in states.values_mut() {
                state.on_heartbeat(now);
            }
        }
        _ => {}
    }
}

/// Decide whether an accepted action has reached a terminal result, including
/// the terminal timeout that must never be mistaken for success.
pub fn followup_decision(
    initial: &ActionResult,
    queried: Option<&ActionResult>,
    elapsed_ms: u64,
) -> Option<ActionResult> {
    if initial.is_terminal() {
        return Some(initial.clone());
    }
    if let Some(result) = queried {
        if result.is_terminal() {
            return Some(result.clone());
        }
    }
    if elapsed_ms >= ACTION_TERMINAL_TIMEOUT_MS {
        return Some(unknown_with_metadata(
            initial,
            "terminal_timeout",
            Some("未在期限内收到权威终态"),
        ));
    }
    None
}

fn unknown_with_metadata(initial: &ActionResult, code: &str, detail: Option<&str>) -> ActionResult {
    ActionResult {
        request_id: initial.request_id.clone(),
        state: "unknown".into(),
        reason_code: Some(code.to_string()),
        reason_detail: detail.map(str::to_string),
        revision: initial.revision,
        action: initial.action.clone(),
        domain: initial.domain.clone(),
        login_generation: initial.login_generation.clone(),
        source_generation: initial.source_generation.clone(),
    }
}

pub fn followup_error_result(initial: &ActionResult, error: &zbus::Error) -> ActionResult {
    match error {
        zbus::Error::MethodError(name, detail, _) => {
            followup_error_from_name(initial, Some(name.as_str()), detail.as_deref())
        }
        other => {
            let detail = other.to_string();
            followup_error_from_name(initial, None, Some(&detail))
        }
    }
}

fn followup_error_from_name(
    initial: &ActionResult,
    name: Option<&str>,
    detail: Option<&str>,
) -> ActionResult {
    if name.is_some_and(|name| name.ends_with("request_expired")) {
        unknown_with_metadata(initial, "request_expired", Some("服务已无该请求记录"))
    } else {
        unknown_with_metadata(initial, "service_unavailable", detail)
    }
}

fn mark_all_unavailable(
    shared: &Arc<Mutex<BTreeMap<String, DomainState>>>,
    events: &Arc<Mutex<VecDeque<ServicesEvent>>>,
    reason: &str,
) {
    let mut changed = Vec::new();
    {
        let mut states = shared.lock().expect("services lock");
        for (domain, state) in states.iter_mut() {
            state.mark_unavailable(reason);
            changed.push((domain.clone(), state.clone()));
        }
    }
    for (domain, state) in changed {
        push_event(
            events,
            ServicesEvent::DomainChanged {
                domain,
                state: Box::new(state),
            },
        );
    }
    push_event(
        events,
        ServicesEvent::ServiceUnavailable {
            reason: reason.to_string(),
        },
    );
}

async fn reload_live(
    client: &ServicesClient,
    domain: &str,
    shared: &Arc<Mutex<BTreeMap<String, DomainState>>>,
    events: &Arc<Mutex<VecDeque<ServicesEvent>>>,
) {
    let previous_subscription = shared
        .lock()
        .expect("services lock")
        .get(domain)
        .and_then(|state| state.subscription.subscription_id.clone());
    if let Some(subscription_id) = previous_subscription {
        let _ = client.unsubscribe(&subscription_id).await;
    }
    let updated = match fetch_domain(client, domain).await {
        Ok(state) => state,
        Err(error) => {
            let mut state =
                DomainState::unavailable(domain, backend_for(domain), &error.to_string());
            if let Some(previous) = shared.lock().expect("services lock").get(domain) {
                state.login_id = previous.login_id.clone();
            }
            state
        }
    };
    shared
        .lock()
        .expect("services lock")
        .insert(domain.to_string(), updated.clone());
    push_event(
        events,
        ServicesEvent::DomainChanged {
            domain: domain.to_string(),
            state: Box::new(updated),
        },
    );
}

async fn submit_live(client: &ServicesClient, submission: &ActionSubmission) -> ActionResult {
    let targets: Vec<(String, String, String)> = submission
        .targets
        .iter()
        .map(|target| {
            (
                target.kind.clone(),
                target.id.clone(),
                target.generation.clone(),
            )
        })
        .collect();
    let mut values = std::collections::HashMap::new();
    for (key, value) in &submission.values {
        if let Some(converted) = json_to_value(value) {
            values.insert(key.clone(), converted);
        }
    }
    let request = action_request_map(
        &submission.request_id,
        &submission.action,
        &submission.purpose,
        &submission.scope,
        &submission.login_id,
        &submission.login_generation,
        &submission.source_generation,
        submission.expected_revision,
        &targets,
        values,
    );
    let initial = match client.submit_action(request).await {
        Ok(reply) => with_submission_metadata(
            parse_action_result(&submission.request_id, &reply),
            submission,
        ),
        Err(error) => {
            with_submission_metadata(error_result(&submission.request_id, &error), submission)
        }
    };
    if initial.is_terminal() {
        return initial;
    }
    let started = tokio::time::Instant::now();
    let deadline = started + std::time::Duration::from_millis(ACTION_TERMINAL_TIMEOUT_MS);
    loop {
        let now = tokio::time::Instant::now();
        if now >= deadline {
            return match client.get_action(&initial.request_id).await {
                Ok(map) => {
                    let queried = with_submission_metadata(
                        parse_action_result(&initial.request_id, &map),
                        submission,
                    );
                    followup_decision(&initial, Some(&queried), ACTION_TERMINAL_TIMEOUT_MS)
                        .unwrap_or_else(|| {
                            followup_decision(&initial, None, u64::MAX)
                                .expect("timeout yields a result")
                        })
                }
                Err(error) => followup_error_result(&initial, &error),
            };
        }
        let remaining = deadline.saturating_duration_since(now);
        let wait = std::time::Duration::from_millis(ACTION_POLL_INTERVAL_MS).min(remaining);
        tokio::time::sleep(wait).await;
        let elapsed_ms = started.elapsed().as_millis().min(u64::MAX as u128) as u64;
        match client.get_action(&initial.request_id).await {
            Ok(map) => {
                let queried = with_submission_metadata(
                    parse_action_result(&initial.request_id, &map),
                    submission,
                );
                if let Some(result) = followup_decision(&initial, Some(&queried), elapsed_ms) {
                    return result;
                }
            }
            Err(error) => return followup_error_result(&initial, &error),
        }
    }
}

fn parse_action_result(fallback_request_id: &str, map: &OwnedMap) -> ActionResult {
    ActionResult {
        request_id: map_text(map, "request_id").unwrap_or_else(|| fallback_request_id.to_string()),
        state: map_text(map, "state").unwrap_or_else(|| "unknown".into()),
        reason_code: map_text(map, "reason_code"),
        reason_detail: map_text(map, "reason_detail"),
        revision: map_unsigned(map, "revision"),
        action: map_text(map, "action"),
        domain: map_text(map, "domain"),
        login_generation: map_text(map, "login_generation"),
        source_generation: map_text(map, "source_generation"),
    }
}

fn with_submission_metadata(
    mut result: ActionResult,
    submission: &ActionSubmission,
) -> ActionResult {
    if result.action.is_none() {
        result.action = Some(submission.action.clone());
    }
    if result.domain.is_none() {
        result.domain = Some(submission.domain.clone());
    }
    if result.login_generation.is_none() {
        result.login_generation = Some(submission.login_generation.clone());
    }
    if result.source_generation.is_none() {
        result.source_generation = Some(submission.source_generation.clone());
    }
    result
}

fn error_result(request_id: &str, error: &zbus::Error) -> ActionResult {
    if let zbus::Error::MethodError(name, detail, _) = error {
        let full = name.as_str();
        let code = full
            .strip_prefix("org.luwe.Services.Error.")
            .unwrap_or("failed");
        let detail = detail
            .as_deref()
            .and_then(|body| serde_json::from_str::<Json>(body).ok())
            .and_then(|body| {
                body.get("reason_detail")
                    .and_then(Json::as_str)
                    .map(str::to_string)
            });
        let state = match code {
            "not_authorized"
            | "authorization_unavailable"
            | "unsupported"
            | "invalid_purpose"
            | "stale_revision"
            | "target_gone"
            | "challenge_expired"
            | "busy"
            | "resource_limit"
            | "backend_unavailable"
            | "backend_incompatible"
            | "credentials_required"
            | "unauthenticated"
            | "protocol_mismatch"
            | "resync_required" => "rejected",
            _ => "failed",
        };
        ActionResult {
            request_id: request_id.to_string(),
            state: state.to_string(),
            reason_code: Some(code.to_string()),
            reason_detail: detail,
            revision: None,
            action: None,
            domain: None,
            login_generation: None,
            source_generation: None,
        }
    } else {
        ActionResult {
            request_id: request_id.to_string(),
            state: "unknown".into(),
            reason_code: Some("service_unavailable".into()),
            reason_detail: Some(error.to_string()),
            revision: None,
            action: None,
            domain: None,
            login_generation: None,
            source_generation: None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::ActionSubmission;
    use crate::services::fake::{domain_state, snapshot_map};
    use std::collections::BTreeMap;
    use std::sync::{Arc, Mutex};

    fn initial_accepted() -> ActionResult {
        ActionResult {
            request_id: "req-1".into(),
            state: "accepted".into(),
            reason_code: None,
            reason_detail: None,
            revision: Some(3),
            action: Some("power.suspend".into()),
            domain: Some("power_action".into()),
            login_generation: Some("login-gen-1".into()),
            source_generation: Some("source-gen-1".into()),
        }
    }

    #[test]
    fn followup_waits_then_consumes_terminal_or_timeout_unknown() {
        let initial = initial_accepted();
        let mut queried = initial.clone();
        queried.state = "accepted".into();
        assert_eq!(
            followup_decision(&initial, Some(&queried), ACTION_TERMINAL_TIMEOUT_MS - 1),
            None
        );
        assert_eq!(
            followup_decision(&initial, Some(&queried), ACTION_TERMINAL_TIMEOUT_MS),
            Some(unknown_with_metadata(
                &initial,
                "terminal_timeout",
                Some("未在期限内收到权威终态")
            ))
        );

        let mut applied = initial.clone();
        applied.state = "applied".into();
        applied.revision = Some(4);
        assert_eq!(
            followup_decision(&initial, Some(&applied), ACTION_POLL_INTERVAL_MS),
            Some(applied.clone())
        );

        let mut terminal_initial = applied.clone();
        terminal_initial.request_id = "req-2".into();
        assert_eq!(
            followup_decision(&terminal_initial, None, 0),
            Some(terminal_initial)
        );
    }

    #[test]
    fn followup_error_maps_expired_and_transport_to_unknown() {
        let initial = initial_accepted();
        let expired = followup_error_from_name(
            &initial,
            Some("org.luwe.Services.Error.request_expired"),
            None,
        );
        assert_eq!(expired.state, "unknown");
        assert_eq!(expired.reason_code.as_deref(), Some("request_expired"));
        assert_eq!(expired.request_id, "req-1");
        assert_eq!(expired.login_generation.as_deref(), Some("login-gen-1"));

        let transport = followup_error_from_name(&initial, None, Some("connection reset"));
        assert_eq!(transport.state, "unknown");
        assert_eq!(
            transport.reason_code.as_deref(),
            Some("service_unavailable")
        );
        assert_eq!(transport.reason_detail.as_deref(), Some("connection reset"));
    }

    #[test]
    fn reply_map_parses_metadata_and_fills_missing_submission_identity() {
        let reply = crate::services::fake::owned_map(BTreeMap::from([
            ("request_id".into(), Json::String("req-9".into())),
            ("state".into(), Json::String("applied".into())),
            ("revision".into(), Json::from(7u64)),
            ("action".into(), Json::String("power.suspend".into())),
            ("domain".into(), Json::String("power_action".into())),
            (
                "login_generation".into(),
                Json::String("login-gen-1".into()),
            ),
            (
                "source_generation".into(),
                Json::String("source-gen-1".into()),
            ),
        ]));
        let parsed = parse_action_result("fallback", &reply);
        assert_eq!(parsed.request_id, "req-9");
        assert_eq!(parsed.revision, Some(7));
        assert_eq!(parsed.action.as_deref(), Some("power.suspend"));

        let submission = ActionSubmission {
            request_id: "req-10".into(),
            action: "display.propose_brightness".into(),
            purpose: "settings_change".into(),
            scope: "system".into(),
            domain: "display_brightness".into(),
            targets: Vec::new(),
            values: BTreeMap::new(),
            expected_revision: 2,
            login_id: "login-1".into(),
            login_generation: "login-gen-1".into(),
            source_generation: "source-gen-1".into(),
            row_key: "display.brightness:out-1".into(),
        };
        let filled = with_submission_metadata(
            ActionResult {
                request_id: "req-10".into(),
                state: "accepted".into(),
                reason_code: None,
                reason_detail: None,
                revision: Some(2),
                action: None,
                domain: None,
                login_generation: None,
                source_generation: None,
            },
            &submission,
        );
        assert_eq!(filled.action.as_deref(), Some("display.propose_brightness"));
        assert_eq!(filled.domain.as_deref(), Some("display_brightness"));
        assert_eq!(filled.login_generation.as_deref(), Some("login-gen-1"));
        assert_eq!(filled.source_generation.as_deref(), Some("source-gen-1"));
    }

    #[test]
    fn signal_disconnect_marks_every_domain_unavailable_without_claiming_success() {
        let shared = Arc::new(Mutex::new(BTreeMap::from([
            (
                "audio".to_string(),
                domain_state(&snapshot_map(
                    "audio",
                    "online",
                    1,
                    serde_json::json!({"read": true, "set_stream_volume": true}),
                    vec![crate::services::fake::resource(
                        "s1",
                        "node",
                        "login",
                        serde_json::json!({
                            "is_stream": true,
                            "owner_pid": 101,
                            "owner_application": "Player",
                            "volume_percent": 50
                        }),
                        &[],
                    )],
                    "login-gen-1",
                    "source-gen-1",
                )),
            ),
            (
                "bluetooth".to_string(),
                domain_state(&snapshot_map(
                    "bluetooth",
                    "online",
                    1,
                    serde_json::json!({"pair": true}),
                    Vec::new(),
                    "login-gen-1",
                    "source-gen-1",
                )),
            ),
        ])));
        let events = Arc::new(Mutex::new(VecDeque::new()));
        mark_all_unavailable(&shared, &events, "services_disconnected");
        let states = shared.lock().unwrap();
        for state in states.values() {
            assert!(!state.is_online());
            assert!(!state.write_capability("set_stream_volume"));
            assert!(!state.write_capability("pair"));
            assert_eq!(state.last_error.as_deref(), Some("services_disconnected"));
        }
        drop(states);
        let events = events.lock().unwrap();
        let changed = events
            .iter()
            .filter(|event| matches!(event, ServicesEvent::DomainChanged { .. }))
            .count();
        assert_eq!(changed, 2);
        assert!(events
            .iter()
            .any(|event| matches!(event, ServicesEvent::ServiceUnavailable { .. })));
    }
}
