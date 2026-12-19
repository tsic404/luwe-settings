//! Typed views over Services snapshot resources.
//!
//! Services omits a field it did not observe and lists it in `missing_fields`;
//! every parser keeps that as `None` rather than substituting zero or false.

use std::collections::BTreeMap;

use serde_json::Value as Json;

use crate::model::Health;
use crate::services::DomainState;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResourceMeta {
    pub id: String,
    pub generation: String,
    pub kind: String,
    pub scope: String,
}

pub fn resource_meta(resource: &Json) -> Option<ResourceMeta> {
    Some(ResourceMeta {
        id: resource.get("id")?.as_str()?.to_string(),
        generation: resource.get("generation")?.as_str()?.to_string(),
        kind: resource.get("kind")?.as_str()?.to_string(),
        scope: resource.get("scope")?.as_str()?.to_string(),
    })
}

pub fn field<'a>(resource: &'a Json, name: &str) -> Option<&'a Json> {
    let value = resource.get("fields")?.get(name)?;
    if value.is_null() {
        None
    } else {
        Some(value)
    }
}

pub fn field_str(resource: &Json, name: &str) -> Option<String> {
    field(resource, name)
        .and_then(Json::as_str)
        .map(str::to_string)
}

pub fn field_bool(resource: &Json, name: &str) -> Option<bool> {
    field(resource, name).and_then(Json::as_bool)
}

pub fn field_i64(resource: &Json, name: &str) -> Option<i64> {
    field(resource, name).and_then(Json::as_i64)
}

pub fn field_u64(resource: &Json, name: &str) -> Option<u64> {
    field(resource, name).and_then(Json::as_u64)
}

pub fn field_f64(resource: &Json, name: &str) -> Option<f64> {
    field(resource, name).and_then(Json::as_f64)
}

pub fn field_str_list(resource: &Json, name: &str) -> Option<Vec<String>> {
    field(resource, name)
        .and_then(|value| value.as_array())
        .map(|items| {
            items
                .iter()
                .filter_map(Json::as_str)
                .map(str::to_string)
                .collect()
        })
}

pub fn missing_fields(resource: &Json) -> Vec<String> {
    resource
        .get("missing_fields")
        .and_then(Json::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(Json::as_str)
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default()
}

fn sorted_resources<'a>(domain: &'a DomainState, kind: &str) -> Vec<&'a Json> {
    let mut resources = domain.resources_of_kind(kind);
    resources.sort_by_key(|resource| {
        resource
            .get("id")
            .and_then(Json::as_str)
            .unwrap_or("")
            .to_string()
    });
    resources
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NetworkDevice {
    pub id: String,
    pub generation: String,
    pub name: Option<String>,
    pub device_type: Option<String>,
    pub state: Option<String>,
    pub managed: Option<bool>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NetworkProfile {
    pub id: String,
    pub generation: String,
    pub name: Option<String>,
    pub connection_type: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ActiveConnection {
    pub id: String,
    pub generation: String,
    pub state: Option<String>,
    pub device: Option<String>,
    pub devices: Option<Vec<String>>,
    pub profile: Option<String>,
}

impl ActiveConnection {
    /// NetworkManager publishes the connection state as a numeric
    /// `NMActiveConnectionState` value; some adapters use the text form.
    /// Only `activated` is a final state for confirmation.
    pub fn is_activated(&self) -> bool {
        self.state.as_deref() == Some("activated")
    }
}

fn parse_active_state(resource: &Json) -> Option<String> {
    match field(resource, "state")? {
        Json::String(text) => Some(text.clone()),
        Json::Number(number) => number.as_i64().map(|code| match code {
            0 => "unknown".to_string(),
            1 => "activating".to_string(),
            2 => "activated".to_string(),
            3 => "deactivating".to_string(),
            4 => "deactivated".to_string(),
            other => other.to_string(),
        }),
        _ => None,
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NetworkFacts {
    pub health: Health,
    pub devices: Vec<NetworkDevice>,
    pub profiles: Vec<NetworkProfile>,
    pub active_connections: Vec<ActiveConnection>,
    pub can_activate: bool,
    pub can_disconnect: bool,
}

impl NetworkFacts {
    pub fn from_domain(domain: &DomainState) -> Self {
        let meta = |resource: &Json| resource_meta(resource);
        Self {
            health: domain.health(),
            devices: sorted_resources(domain, "device")
                .into_iter()
                .filter_map(|resource| {
                    let meta = meta(resource)?;
                    Some(NetworkDevice {
                        id: meta.id,
                        generation: meta.generation,
                        name: field_str(resource, "name"),
                        device_type: field_str(resource, "device_type"),
                        state: field_str(resource, "state"),
                        managed: field_bool(resource, "managed"),
                    })
                })
                .collect(),
            profiles: sorted_resources(domain, "profile")
                .into_iter()
                .filter_map(|resource| {
                    let meta = meta(resource)?;
                    Some(NetworkProfile {
                        id: meta.id,
                        generation: meta.generation,
                        name: field_str(resource, "name"),
                        connection_type: field_str(resource, "type"),
                    })
                })
                .collect(),
            active_connections: sorted_resources(domain, "active_connection")
                .into_iter()
                .filter_map(|resource| {
                    let meta = meta(resource)?;
                    Some(ActiveConnection {
                        id: meta.id,
                        generation: meta.generation,
                        state: parse_active_state(resource),
                        device: field_str(resource, "device"),
                        devices: field_str_list(resource, "devices"),
                        profile: field_str(resource, "profile")
                            .or_else(|| field_str(resource, "profile_id")),
                    })
                })
                .collect(),
            can_activate: domain.write_capability("activate"),
            can_disconnect: domain.write_capability("disconnect"),
        }
    }

    /// Whether the projection can attribute an activated connection to the
    /// requested profile. Only an observed profile association on an active
    /// connection proves the backend publishes that attribution. An empty
    /// list proves nothing, and the fixed Services contract does not provide
    /// it, so both cases keep the write path closed.
    pub fn activation_profile_evidence(&self) -> bool {
        !self.active_connections.is_empty()
            && self
                .active_connections
                .iter()
                .any(|connection| connection.profile.is_some())
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AudioNode {
    pub id: String,
    pub generation: String,
    pub scope: String,
    pub is_stream: bool,
    pub direction: Option<String>,
    pub is_default: Option<bool>,
    pub volume_percent: Option<i64>,
    pub mute: Option<bool>,
    pub write_capable: bool,
    pub owner_pid: Option<u64>,
    pub owner_application: Option<String>,
}

impl AudioNode {
    /// C-103: app-volume grouping needs an authoritative login-scoped stream
    /// identity, not just a display name.
    pub fn attributed_application(&self) -> Option<&str> {
        if self.scope != "login" || self.owner_pid.is_none() {
            return None;
        }
        self.owner_application
            .as_deref()
            .filter(|name| !name.is_empty())
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AppVolumeGroup {
    pub key: String,
    pub application: String,
    pub owner_pid: u64,
    pub streams: Vec<AudioNode>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AudioFacts {
    pub health: Health,
    pub nodes: Vec<AudioNode>,
    pub can_read: bool,
    pub can_set_stream_volume: bool,
    pub can_set_stream_mute: bool,
    pub can_set_route: bool,
    pub can_set_device_volume: bool,
}

impl AudioFacts {
    pub fn from_domain(domain: &DomainState) -> Self {
        let nodes = sorted_resources(domain, "node")
            .into_iter()
            .filter_map(|resource| {
                let meta = resource_meta(resource)?;
                let is_stream = field_bool(resource, "is_stream").unwrap_or(false);
                if is_stream != (meta.scope == "login") {
                    return None;
                }
                Some(AudioNode {
                    id: meta.id,
                    generation: meta.generation,
                    scope: meta.scope,
                    is_stream,
                    direction: field_str(resource, "direction"),
                    is_default: field_bool(resource, "is_default"),
                    volume_percent: field_i64(resource, "volume_percent"),
                    mute: field_bool(resource, "mute"),
                    write_capable: field_bool(resource, "write_capable").unwrap_or(false),
                    owner_pid: field_u64(resource, "owner_pid"),
                    owner_application: field_str(resource, "owner_application"),
                })
            })
            .collect();
        Self {
            health: domain.health(),
            nodes,
            can_read: domain.read_capability("read"),
            can_set_stream_volume: domain.write_capability("set_stream_volume"),
            can_set_stream_mute: domain.write_capability("set_stream_mute"),
            can_set_route: domain.write_capability("set_route"),
            can_set_device_volume: domain.write_capability("set_device_volume"),
        }
    }

    pub fn streams(&self) -> impl Iterator<Item = &AudioNode> {
        self.nodes.iter().filter(|node| node.is_stream)
    }

    pub fn devices(&self) -> impl Iterator<Item = &AudioNode> {
        self.nodes.iter().filter(|node| !node.is_stream)
    }

    pub fn output_devices(&self) -> impl Iterator<Item = &AudioNode> {
        self.devices()
            .filter(|node| node.direction.as_deref() == Some("output"))
    }

    pub fn input_devices(&self) -> impl Iterator<Item = &AudioNode> {
        self.devices()
            .filter(|node| node.direction.as_deref() == Some("input"))
    }

    /// The actual default route is only shown when Services publishes it.
    pub fn current_route(&self, direction: &str) -> Option<&AudioNode> {
        if !self.can_read {
            return None;
        }
        self.devices().find(|node| {
            node.direction.as_deref() == Some(direction) && node.is_default == Some(true)
        })
    }

    pub fn app_groups(&self) -> Vec<AppVolumeGroup> {
        if !self.can_read {
            return Vec::new();
        }
        let mut groups: BTreeMap<(u64, String), Vec<AudioNode>> = BTreeMap::new();
        for stream in self.streams() {
            if let (Some(owner_pid), Some(application)) =
                (stream.owner_pid, stream.attributed_application())
            {
                groups
                    .entry((owner_pid, application.to_string()))
                    .or_default()
                    .push(stream.clone());
            }
        }
        groups
            .into_iter()
            .map(|((owner_pid, application), streams)| AppVolumeGroup {
                key: format!("{owner_pid}:{application}"),
                application,
                owner_pid,
                streams,
            })
            .collect()
    }

    pub fn unattributed_streams(&self) -> Vec<&AudioNode> {
        if !self.can_read {
            return Vec::new();
        }
        self.streams()
            .filter(|stream| stream.attributed_application().is_none())
            .collect()
    }

    /// Login-owned stream writes are the only shared-write exception Services
    /// executes itself, and only for a stream attributed to an application.
    pub fn stream_volume_writable(&self, node: &AudioNode) -> bool {
        self.can_read
            && self.can_set_stream_volume
            && node.is_stream
            && node.write_capable
            && node.attributed_application().is_some()
    }

    pub fn stream_mute_writable(&self, node: &AudioNode) -> bool {
        self.can_read
            && self.can_set_stream_mute
            && node.is_stream
            && node.write_capable
            && node.attributed_application().is_some()
    }

    pub fn device_volume_writable(&self, node: &AudioNode) -> bool {
        self.can_read && self.can_set_device_volume && !node.is_stream
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct PowerSummary {
    pub on_battery: Option<bool>,
    pub lid_closed: Option<bool>,
    pub lid_present: Option<bool>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Battery {
    pub id: String,
    pub generation: String,
    pub percentage: Option<f64>,
    pub present: Option<bool>,
    pub state: Option<String>,
    pub time_to_empty_s: Option<i64>,
    pub time_to_full_s: Option<i64>,
    pub energy_full: Option<i64>,
    pub power_supply: Option<bool>,
    pub write_capable: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LinePower {
    pub id: String,
    pub generation: String,
    pub online: Option<bool>,
    pub power_supply: Option<bool>,
    pub write_capable: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct PowerFacts {
    pub health: Health,
    pub summary: Option<PowerSummary>,
    pub batteries: Vec<Battery>,
    pub line_powers: Vec<LinePower>,
}

impl PowerFacts {
    pub fn from_domain(domain: &DomainState) -> Self {
        let summary = sorted_resources(domain, "power_summary")
            .into_iter()
            .next()
            .map(|resource| PowerSummary {
                on_battery: field_bool(resource, "on_battery"),
                lid_closed: field_bool(resource, "lid_closed"),
                lid_present: field_bool(resource, "lid_present"),
            });
        let batteries = sorted_resources(domain, "battery")
            .into_iter()
            .filter_map(|resource| {
                let meta = resource_meta(resource)?;
                Some(Battery {
                    id: meta.id,
                    generation: meta.generation,
                    percentage: field_f64(resource, "percentage"),
                    present: field_bool(resource, "present"),
                    state: field_str(resource, "state"),
                    time_to_empty_s: field_i64(resource, "time_to_empty_s"),
                    time_to_full_s: field_i64(resource, "time_to_full_s"),
                    energy_full: field_i64(resource, "energy_full"),
                    power_supply: field_bool(resource, "power_supply"),
                    write_capable: field_bool(resource, "write_capable").unwrap_or(false),
                })
            })
            .collect();
        let line_powers = sorted_resources(domain, "line_power")
            .into_iter()
            .filter_map(|resource| {
                let meta = resource_meta(resource)?;
                Some(LinePower {
                    id: meta.id,
                    generation: meta.generation,
                    online: field_bool(resource, "online"),
                    power_supply: field_bool(resource, "power_supply"),
                    write_capable: field_bool(resource, "write_capable").unwrap_or(false),
                })
            })
            .collect();
        Self {
            health: domain.health(),
            summary,
            batteries,
            line_powers,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PowerProfileFacts {
    pub health: Health,
    pub current: Option<String>,
    pub available: Vec<String>,
    pub write_capable: bool,
}

impl PowerProfileFacts {
    pub fn from_domain(domain: &DomainState) -> Self {
        let resource = sorted_resources(domain, "profile").into_iter().next();
        Self {
            health: domain.health(),
            current: resource.and_then(|resource| field_str(resource, "current")),
            available: resource
                .and_then(|resource| field_str_list(resource, "available"))
                .unwrap_or_default(),
            // Services exposes no profile switch action; a field claiming
            // write capability is not enough without a dispatch path.
            write_capable: resource
                .and_then(|resource| field_bool(resource, "write_capable"))
                .unwrap_or(false)
                && domain.write_capability("set_profile"),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Inhibitor {
    pub what: String,
    pub who: String,
    pub why: String,
    pub mode: String,
    pub uid: u64,
    pub pid: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PowerActionFacts {
    pub health: Health,
    pub availability: BTreeMap<String, String>,
    pub inhibitors: Vec<Inhibitor>,
    pub can_suspend: bool,
    pub can_hibernate: bool,
    pub can_reboot: bool,
    pub can_poweroff: bool,
}

impl PowerActionFacts {
    pub fn from_domain(domain: &DomainState) -> Self {
        let resource = sorted_resources(domain, "power_actions").into_iter().next();
        let availability = resource
            .and_then(|resource| field(resource, "availability"))
            .and_then(Json::as_object)
            .map(|map| {
                map.iter()
                    .filter_map(|(key, value)| {
                        value.as_str().map(|value| (key.clone(), value.to_string()))
                    })
                    .collect()
            })
            .unwrap_or_default();
        let inhibitors = resource
            .and_then(|resource| field(resource, "inhibitors"))
            .and_then(Json::as_array)
            .map(|items| {
                items
                    .iter()
                    .filter_map(|item| {
                        Some(Inhibitor {
                            what: item.get("what")?.as_str()?.to_string(),
                            who: item.get("who")?.as_str()?.to_string(),
                            why: item.get("why")?.as_str()?.to_string(),
                            mode: item.get("mode")?.as_str()?.to_string(),
                            uid: item.get("uid")?.as_u64()?,
                            pid: item.get("pid")?.as_u64()?,
                        })
                    })
                    .collect()
            })
            .unwrap_or_default();
        Self {
            health: domain.health(),
            availability,
            inhibitors,
            can_suspend: domain.write_capability("suspend"),
            can_hibernate: domain.write_capability("hibernate"),
            can_reboot: domain.write_capability("reboot"),
            can_poweroff: domain.write_capability("poweroff"),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VolumeBlock {
    pub id: String,
    pub generation: String,
    pub label: Option<String>,
    pub fs_type: Option<String>,
    pub size: Option<u64>,
    pub mounted: Option<bool>,
    pub mount_points: Option<Vec<String>>,
    pub read_only: Option<bool>,
    pub encrypted: bool,
    pub write_capable: bool,
    pub unmount_capable: bool,
    pub file_access_granted: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VolumeFacts {
    pub health: Health,
    pub blocks: Vec<VolumeBlock>,
    pub can_mount: bool,
    pub can_unmount: bool,
}

impl VolumeFacts {
    pub fn from_domain(domain: &DomainState) -> Self {
        let blocks = sorted_resources(domain, "block")
            .into_iter()
            .filter_map(|resource| {
                let meta = resource_meta(resource)?;
                Some(VolumeBlock {
                    id: meta.id,
                    generation: meta.generation,
                    label: field_str(resource, "label"),
                    fs_type: field_str(resource, "fs_type"),
                    size: field_u64(resource, "size"),
                    mounted: field_bool(resource, "mounted"),
                    mount_points: field_str_list(resource, "mount_points"),
                    read_only: field_bool(resource, "read_only"),
                    encrypted: field_bool(resource, "encrypted").unwrap_or(false),
                    write_capable: field_bool(resource, "write_capable").unwrap_or(false),
                    unmount_capable: field_bool(resource, "unmount_capable").unwrap_or(false),
                    file_access_granted: field_bool(resource, "file_access_granted")
                        .unwrap_or(false),
                })
            })
            .collect();
        Self {
            health: domain.health(),
            blocks,
            can_mount: domain.write_capability("mount"),
            can_unmount: domain.write_capability("unmount"),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PairingChallenge {
    pub challenge_id: String,
    pub pair_request_id: String,
    pub prompt_kind: String,
    pub comparison_code: Option<String>,
    pub expires_at_monotonic_ns: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BluetoothAdapter {
    pub id: String,
    pub generation: String,
    pub name: Option<String>,
    pub address: Option<String>,
    pub powered: Option<bool>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BluetoothDevice {
    pub id: String,
    pub generation: String,
    pub name: Option<String>,
    pub address: Option<String>,
    pub paired: Option<bool>,
    pub connected: Option<bool>,
    pub challenge: Option<PairingChallenge>,
}

impl BluetoothDevice {
    pub fn is_paired(&self) -> Option<bool> {
        self.paired
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BluetoothFacts {
    pub health: Health,
    pub adapters: Vec<BluetoothAdapter>,
    pub devices: Vec<BluetoothDevice>,
    pub can_read_devices: bool,
    pub can_pair: bool,
    pub can_unpair: bool,
    pub can_respond_challenge: bool,
    pub can_set_powered: bool,
}

impl BluetoothFacts {
    pub fn from_domain(domain: &DomainState) -> Self {
        let adapters = sorted_resources(domain, "adapter")
            .into_iter()
            .filter_map(|resource| {
                let meta = resource_meta(resource)?;
                Some(BluetoothAdapter {
                    id: meta.id,
                    generation: meta.generation,
                    name: field_str(resource, "name"),
                    address: field_str(resource, "address"),
                    powered: field_bool(resource, "powered"),
                })
            })
            .collect();
        let devices = sorted_resources(domain, "device")
            .into_iter()
            .filter_map(|resource| {
                let meta = resource_meta(resource)?;
                let challenge = field(resource, "pairing_challenge").and_then(|value| {
                    Some(PairingChallenge {
                        challenge_id: value.get("challenge_id")?.as_str()?.to_string(),
                        pair_request_id: value.get("pair_request_id")?.as_str()?.to_string(),
                        prompt_kind: value.get("prompt_kind")?.as_str()?.to_string(),
                        comparison_code: value
                            .get("comparison_code")
                            .and_then(Json::as_str)
                            .map(str::to_string),
                        expires_at_monotonic_ns: value.get("expires_at_monotonic_ns")?.as_u64()?,
                    })
                });
                Some(BluetoothDevice {
                    id: meta.id,
                    generation: meta.generation,
                    name: field_str(resource, "name"),
                    address: field_str(resource, "address"),
                    paired: field_bool(resource, "paired"),
                    connected: field_bool(resource, "connected"),
                    challenge,
                })
            })
            .collect();
        Self {
            health: domain.health(),
            adapters,
            devices,
            can_read_devices: domain.write_capability("read_devices")
                || domain.read_capability("read_devices"),
            can_pair: domain.write_capability("pair"),
            can_unpair: domain.write_capability("unpair"),
            can_respond_challenge: domain.write_capability("respond_pairing_challenge"),
            can_set_powered: domain.write_capability("set_adapter_powered"),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AccountProfile {
    pub id: String,
    pub generation: String,
    pub user_name: Option<String>,
    pub real_name: Option<String>,
    pub avatar_path: Option<String>,
    pub avatar_is_default: Option<bool>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AccountFacts {
    pub health: Health,
    pub profile: Option<AccountProfile>,
    pub can_set_avatar: bool,
}

impl AccountFacts {
    pub fn from_domain(domain: &DomainState) -> Self {
        let profile = sorted_resources(domain, "account")
            .into_iter()
            .next()
            .and_then(|resource| {
                let meta = resource_meta(resource)?;
                Some(AccountProfile {
                    id: meta.id,
                    generation: meta.generation,
                    user_name: field_str(resource, "user_name"),
                    real_name: field_str(resource, "real_name"),
                    avatar_path: field_str(resource, "avatar_path"),
                    avatar_is_default: field_bool(resource, "avatar_is_default"),
                })
            });
        Self {
            health: domain.health(),
            profile,
            can_set_avatar: domain.write_capability("set_avatar"),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SystemTimezoneFacts {
    pub health: Health,
    pub timezone: Option<String>,
    pub ntp: Option<bool>,
    pub can_set: bool,
}

impl SystemTimezoneFacts {
    pub fn from_domain(domain: &DomainState) -> Self {
        let resource = sorted_resources(domain, "system_timezone")
            .into_iter()
            .next();
        Self {
            health: domain.health(),
            timezone: resource.and_then(|resource| field_str(resource, "timezone")),
            ntp: resource.and_then(|resource| field_bool(resource, "ntp")),
            can_set: domain.write_capability("set_timezone"),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SystemLayoutFacts {
    pub health: Health,
    pub layout: Option<String>,
    pub variant: Option<String>,
    pub model: Option<String>,
    pub can_set: bool,
}

impl SystemLayoutFacts {
    pub fn from_domain(domain: &DomainState) -> Self {
        let resource = sorted_resources(domain, "system_layout").into_iter().next();
        Self {
            health: domain.health(),
            layout: resource.and_then(|resource| field_str(resource, "layout")),
            variant: resource.and_then(|resource| field_str(resource, "variant")),
            model: resource.and_then(|resource| field_str(resource, "model")),
            can_set: domain.write_capability("set_layout"),
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct BrightnessLevel {
    pub id: String,
    pub generation: String,
    pub brightness: Option<f64>,
    pub max: Option<f64>,
    pub write_capable: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct BrightnessFacts {
    pub health: Health,
    pub levels: Vec<BrightnessLevel>,
    pub can_read: bool,
    pub can_set: bool,
}

impl BrightnessFacts {
    pub fn from_domain(domain: &DomainState) -> Self {
        let levels = sorted_resources(domain, "output")
            .into_iter()
            .filter_map(|resource| {
                let meta = resource_meta(resource)?;
                Some(BrightnessLevel {
                    id: meta.id,
                    generation: meta.generation,
                    brightness: field_f64(resource, "brightness"),
                    max: field_f64(resource, "max_brightness")
                        .or_else(|| field_f64(resource, "max")),
                    write_capable: field_bool(resource, "write_capable").unwrap_or(false),
                })
            })
            .collect();
        Self {
            health: domain.health(),
            levels,
            can_read: domain.read_capability("read_brightness"),
            can_set: domain.write_capability("set_brightness"),
        }
    }
}
