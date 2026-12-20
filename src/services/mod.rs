//! The only path to system facts and writes: `org.luwe.Services1`.
//!
//! The adapter keeps the `luwe-services` client state machine authoritative for
//! revisions, generations and heartbeat timeouts. Settings never fabricates a
//! capability: shared writes stay closed unless Services publishes them.

pub mod fake;
pub mod live;
pub mod wire;

use std::collections::BTreeMap;

use luwe_services::adapters::bus::{map_text, map_unsigned};
use luwe_services::client::{ApplyOutcome, OwnedMap, SubscriptionState};
use luwe_services::util::monotonic_ns;
use serde_json::Value as Json;

use crate::model::{ActionResult, ActionSubmission, Health};

pub use fake::{FakeServices, OfflineServices};
pub use live::LiveServices;

#[derive(Debug, Clone)]
pub struct DomainState {
    pub subscription: SubscriptionState,
    pub login_id: Option<String>,
    pub needs_reload: bool,
    pub last_error: Option<String>,
    /// Service-process monotonic timestamp of the projection this state came from.
    pub observed_at_ns: Option<u64>,
    /// Local monotonic timestamp when that projection reached Settings.
    pub received_at_local_ns: u64,
}

impl DomainState {
    pub fn from_snapshot_map(map: &OwnedMap) -> Option<Self> {
        let subscription = SubscriptionState::from_snapshot(map)?;
        let login_id = map_text(map, "login_id");
        Some(Self {
            subscription,
            login_id,
            needs_reload: false,
            last_error: None,
            observed_at_ns: map_unsigned(map, "observed_at"),
            received_at_local_ns: monotonic_ns(),
        })
    }

    /// A domain whose backend has not been read yet or whose service is gone.
    pub fn unavailable(domain: &str, backend: &str, reason: &str) -> Self {
        Self {
            subscription: SubscriptionState {
                domain: domain.to_string(),
                backend_id: backend.to_string(),
                login_generation: String::new(),
                source_generation: String::new(),
                revision: 0,
                health: Health::Offline.as_str().to_string(),
                cursor: String::new(),
                last_heartbeat_ns: 0,
                unavailable: true,
                subscription_id: None,
                resources: BTreeMap::new(),
                capabilities: BTreeMap::new(),
            },
            login_id: None,
            needs_reload: true,
            last_error: Some(reason.to_string()),
            observed_at_ns: None,
            received_at_local_ns: 0,
        }
    }

    pub fn health(&self) -> Health {
        if self.needs_reload && self.subscription.health == "online" {
            Health::Stale
        } else {
            Health::parse(&self.subscription.health)
        }
    }

    pub fn is_online(&self) -> bool {
        !self.needs_reload && !self.subscription.unavailable && self.health() == Health::Online
    }

    fn raw_capability(&self, key: &str) -> bool {
        self.subscription
            .capabilities
            .get(key)
            .and_then(Json::as_bool)
            .unwrap_or(false)
    }

    /// A read capability reported by Services, even while values are stale.
    pub fn read_capability(&self, key: &str) -> bool {
        self.raw_capability(key)
    }

    /// A write capability is usable only when Services reports it open and the
    /// domain is currently online with fresh values (C-95, C-122).
    pub fn write_capability(&self, key: &str) -> bool {
        self.is_online() && self.raw_capability(key)
    }

    pub fn resource(&self, kind: &str, id: &str) -> Option<&Json> {
        self.subscription
            .resources
            .get(&(kind.to_string(), id.to_string()))
    }

    pub fn resources_of_kind(&self, kind: &str) -> Vec<&Json> {
        self.subscription
            .resources
            .iter()
            .filter(|((candidate, _), _)| candidate == kind)
            .map(|(_, value)| value)
            .collect()
    }

    pub fn apply_delta(&mut self, delta: &OwnedMap) -> ApplyOutcome {
        if let Some(login_id) = map_text(delta, "login_id") {
            self.login_id = Some(login_id);
        }
        let outcome = self.subscription.apply_delta(delta);
        match &outcome {
            ApplyOutcome::Applied => {
                self.needs_reload = false;
                self.last_error = None;
                if let Some(observed_at) = map_unsigned(delta, "observed_at") {
                    self.observed_at_ns = Some(observed_at);
                    self.received_at_local_ns = monotonic_ns();
                }
            }
            ApplyOutcome::Duplicate => {}
            ApplyOutcome::Resync(reason) => {
                self.subscription.on_resync();
                self.needs_reload = true;
                self.last_error = Some((*reason).to_string());
                self.subscription.health = Health::Stale.as_str().to_string();
                self.observed_at_ns = None;
                self.received_at_local_ns = 0;
            }
        }
        outcome
    }

    pub fn mark_resync(&mut self, detail: &str) {
        // The previous projection and its capabilities are no longer known to
        // apply to the current audience; drop them instead of rendering them.
        self.subscription.on_resync();
        self.needs_reload = true;
        self.last_error = Some(detail.to_string());
        self.subscription.health = Health::Stale.as_str().to_string();
        self.observed_at_ns = None;
        self.received_at_local_ns = 0;
    }

    /// The signal stream ended or the connection was lost. Keep the last
    /// authorized facts for attribution, but mark them unavailable so no page
    /// presents them as current and pending requests become unknown.
    pub fn mark_unavailable(&mut self, detail: &str) {
        self.subscription.unavailable = true;
        self.subscription.health = Health::Offline.as_str().to_string();
        self.needs_reload = true;
        self.last_error = Some(detail.to_string());
        self.observed_at_ns = None;
        self.received_at_local_ns = 0;
    }

    pub fn on_heartbeat(&mut self, now_ns: u64) {
        self.subscription.on_heartbeat(now_ns);
    }

    pub fn check_heartbeat(&mut self, now_ns: u64) -> bool {
        let newly_unavailable =
            !self.subscription.unavailable && self.subscription.check_heartbeat(now_ns);
        if newly_unavailable {
            self.subscription.on_resync();
            self.needs_reload = true;
            self.last_error = Some("heartbeat_timeout".into());
            self.subscription.health = Health::Offline.as_str().to_string();
            self.observed_at_ns = None;
            self.received_at_local_ns = 0;
        }
        newly_unavailable
    }

    /// Remaining lifetime of a deadline stamped in the services process's
    /// monotonic clock. `observed_at` establishes the shared offset at receipt,
    /// so the local clock only measures elapsed time since that observation.
    /// Without `observed_at` the deadline cannot be compared and is unusable.
    pub fn service_deadline_remaining_ns(&self, expires_ns: u64) -> Option<u64> {
        let observed = self.observed_at_ns?;
        if self.received_at_local_ns == 0 {
            return None;
        }
        if expires_ns <= observed {
            return Some(0);
        }
        let budget = expires_ns - observed;
        let elapsed = monotonic_ns().saturating_sub(self.received_at_local_ns);
        Some(budget.saturating_sub(elapsed))
    }

    pub fn revision(&self) -> u64 {
        self.subscription.revision
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ServicesError {
    Unavailable(String),
    Rejected {
        code: String,
        detail: Option<String>,
    },
    Invalid(String),
}

#[derive(Debug, Clone)]
pub enum ServicesEvent {
    DomainChanged {
        domain: String,
        state: Box<DomainState>,
    },
    ActionFinished {
        result: ActionResult,
    },
    ServiceUnavailable {
        reason: String,
    },
}

/// Host-facing port over the `luwe-services` client. Live implementations run
/// on a background runtime and push events; tests drive a fake directly.
pub trait ServicesPort: Send {
    fn domain(&self, domain: &str) -> Option<DomainState>;
    fn submit(&mut self, submission: ActionSubmission) -> Result<(), ServicesError>;
    fn reload(&mut self, domain: &str) -> Result<(), ServicesError>;
    fn reload_all(&mut self) -> Result<(), ServicesError>;
    fn drain_events(&mut self) -> Vec<ServicesEvent>;
}

pub fn domains() -> Vec<&'static str> {
    luwe_services::protocol::domains()
}

pub fn backend_for(domain: &str) -> &'static str {
    luwe_services::protocol::backend_for_domain(domain).unwrap_or("unknown")
}

pub fn unsigned_field(map: &OwnedMap, key: &str) -> Option<u64> {
    map_unsigned(map, key)
}
