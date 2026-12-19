//! In-memory services port used by unit tests and the headless self-check.

use std::collections::{BTreeMap, VecDeque};

use luwe_services::client::OwnedMap;
use luwe_services::model::json_to_value;
use serde_json::{json, Value as Json};
use zbus::zvariant::OwnedValue;

use crate::model::{ActionResult, ActionSubmission};
use crate::services::{
    backend_for, domains, DomainState, ServicesError, ServicesEvent, ServicesPort,
};

pub fn owned_map(entries: BTreeMap<String, Json>) -> OwnedMap {
    entries
        .into_iter()
        .filter_map(|(key, value)| {
            json_to_value(&value).map(|value| {
                (
                    key,
                    OwnedValue::try_from(value).expect("test value is owned"),
                )
            })
        })
        .collect()
}

/// Build a Services snapshot map for tests. Resource entries follow the wire
/// shape `{id, generation, kind, scope, fields, missing_fields}`.
#[allow(clippy::too_many_arguments)]
pub fn snapshot_map(
    domain: &str,
    health: &str,
    revision: u64,
    capabilities: Json,
    resources: Vec<Json>,
    login_generation: &str,
    source_generation: &str,
) -> OwnedMap {
    let mut map = BTreeMap::new();
    map.insert("protocol_major".into(), json!(1));
    map.insert("protocol_minor".into(), json!(0));
    map.insert("login_id".into(), json!("login-1"));
    map.insert("login_generation".into(), json!(login_generation));
    map.insert("domain".into(), json!(domain));
    map.insert("backend_id".into(), json!(backend_for(domain)));
    map.insert("source_generation".into(), json!(source_generation));
    map.insert("revision".into(), json!(revision));
    map.insert("observed_at".into(), json!(1_000_000_000u64));
    map.insert("health".into(), json!(health));
    map.insert("capabilities".into(), capabilities);
    map.insert("resources".into(), json!(resources));
    map.insert(
        "cursor".into(),
        json!(format!(
            "v1:{login_generation}:{}:{source_generation}:{revision}",
            backend_for(domain)
        )),
    );
    owned_map(map)
}

pub fn resource(id: &str, kind: &str, scope: &str, fields: Json, missing: &[&str]) -> Json {
    json!({
        "id": id,
        "generation": format!("{id}-1"),
        "kind": kind,
        "scope": scope,
        "fields": fields,
        "missing_fields": missing,
    })
}

pub fn domain_state(map: &OwnedMap) -> DomainState {
    DomainState::from_snapshot_map(map).expect("valid snapshot fixture")
}

pub struct FakeServices {
    states: BTreeMap<String, DomainState>,
    submissions: Vec<ActionSubmission>,
    reloads: Vec<String>,
    events: VecDeque<ServicesEvent>,
    fail_submit: Option<ServicesError>,
    fail_reload: Option<ServicesError>,
}

impl Default for FakeServices {
    fn default() -> Self {
        Self::new()
    }
}

impl FakeServices {
    pub fn new() -> Self {
        let states = domains()
            .into_iter()
            .map(|domain| {
                (
                    domain.to_string(),
                    DomainState::unavailable(domain, backend_for(domain), "not loaded"),
                )
            })
            .collect();
        Self {
            states,
            submissions: Vec::new(),
            reloads: Vec::new(),
            events: VecDeque::new(),
            fail_submit: None,
            fail_reload: None,
        }
    }

    pub fn with_state(mut self, state: DomainState) -> Self {
        self.states.insert(state.subscription.domain.clone(), state);
        self
    }

    pub fn set_domain(&mut self, state: DomainState) {
        let domain = state.subscription.domain.clone();
        self.states.insert(domain.clone(), state.clone());
        self.events.push_back(ServicesEvent::DomainChanged {
            domain,
            state: Box::new(state),
        });
    }

    pub fn push_action(&mut self, result: ActionResult) {
        self.events
            .push_back(ServicesEvent::ActionFinished { result });
    }

    pub fn push_service_unavailable(&mut self, reason: &str) {
        self.events.push_back(ServicesEvent::ServiceUnavailable {
            reason: reason.to_string(),
        });
    }

    pub fn fail_submit(&mut self, error: Option<ServicesError>) {
        self.fail_submit = error;
    }

    pub fn fail_reload(&mut self, error: Option<ServicesError>) {
        self.fail_reload = error;
    }

    pub fn submissions(&self) -> &[ActionSubmission] {
        &self.submissions
    }

    pub fn reloads(&self) -> &[String] {
        &self.reloads
    }
}

impl ServicesPort for FakeServices {
    fn domain(&self, domain: &str) -> Option<DomainState> {
        self.states.get(domain).cloned()
    }

    fn submit(&mut self, submission: ActionSubmission) -> Result<(), ServicesError> {
        if let Some(error) = &self.fail_submit {
            return Err(error.clone());
        }
        self.submissions.push(submission);
        Ok(())
    }

    fn reload(&mut self, domain: &str) -> Result<(), ServicesError> {
        if let Some(error) = &self.fail_reload {
            return Err(error.clone());
        }
        self.reloads.push(domain.to_string());
        Ok(())
    }

    fn reload_all(&mut self) -> Result<(), ServicesError> {
        if let Some(error) = &self.fail_reload {
            return Err(error.clone());
        }
        for domain in domains() {
            self.reloads.push(domain.to_string());
        }
        Ok(())
    }

    fn drain_events(&mut self) -> Vec<ServicesEvent> {
        self.events.drain(..).collect()
    }
}

/// Port used when the session bus or Services is unavailable: every page keeps
/// its skeleton, shows the reason and offers no write.
pub struct OfflineServices {
    reason: String,
    states: BTreeMap<String, DomainState>,
}

impl OfflineServices {
    pub fn new(reason: impl Into<String>) -> Self {
        let reason = reason.into();
        let states = domains()
            .into_iter()
            .map(|domain| {
                (
                    domain.to_string(),
                    DomainState::unavailable(domain, backend_for(domain), &reason),
                )
            })
            .collect();
        Self { reason, states }
    }

    pub fn reason(&self) -> &str {
        &self.reason
    }
}

impl ServicesPort for OfflineServices {
    fn domain(&self, domain: &str) -> Option<DomainState> {
        self.states.get(domain).cloned()
    }

    fn submit(&mut self, _submission: ActionSubmission) -> Result<(), ServicesError> {
        Err(ServicesError::Unavailable(self.reason.clone()))
    }

    fn reload(&mut self, _domain: &str) -> Result<(), ServicesError> {
        Ok(())
    }

    fn reload_all(&mut self) -> Result<(), ServicesError> {
        Ok(())
    }

    fn drain_events(&mut self) -> Vec<ServicesEvent> {
        Vec::new()
    }
}
