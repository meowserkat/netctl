//! Vendor-neutral data model shared by every driver, the poller, the store and the web API.

use serde::{Deserialize, Serialize};

/// Basic identity and health of a device.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct DeviceFacts {
    pub hostname: Option<String>,
    pub vendor: Option<String>,
    pub model: Option<String>,
    pub os_version: Option<String>,
    pub serial: Option<String>,
    pub uptime_secs: Option<u64>,
    pub cpu_pct: Option<f64>,
    pub mem_pct: Option<f64>,
    pub description: Option<String>,
}

impl DeviceFacts {
    /// Fill every empty field of `self` from `other`.
    pub fn fill_from(&mut self, other: &DeviceFacts) {
        macro_rules! fill {
            ($($f:ident),*) => { $( if self.$f.is_none() { self.$f = other.$f.clone(); } )* };
        }
        fill!(hostname, vendor, model, os_version, serial, uptime_secs, cpu_pct, mem_pct, description);
    }
}

/// One physical or logical interface (port, VLAN interface, tunnel, radio...).
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Interface {
    pub name: String,
    pub if_index: Option<u32>,
    pub description: Option<String>,
    pub admin_up: Option<bool>,
    pub oper_up: Option<bool>,
    pub speed_mbps: Option<u64>,
    pub mac: Option<String>,
    pub ip: Option<String>,
    pub vlan: Option<u16>,
    /// Monotonic counters (the store turns them into rates).
    pub in_octets: Option<u64>,
    pub out_octets: Option<u64>,
    pub in_errors: Option<u64>,
    pub out_errors: Option<u64>,
}

impl Interface {
    pub fn fill_from(&mut self, o: &Interface) {
        macro_rules! fill {
            ($($f:ident),*) => { $( if self.$f.is_none() { self.$f = o.$f.clone(); } )* };
        }
        fill!(if_index, description, admin_up, oper_up, speed_mbps, mac, ip, vlan, in_octets, out_octets, in_errors, out_errors);
    }
}

/// An LLDP / CDP / controller-reported adjacency, used for the topology map.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct Neighbor {
    pub local_port: String,
    pub remote_name: String,
    pub remote_port: Option<String>,
    pub remote_ip: Option<String>,
    pub protocol: String,
}

/// A device managed *through* this one: APs behind an Omada controller or an
/// Aruba Instant virtual controller, switches adopted by Omada, etc.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ManagedDevice {
    pub name: String,
    pub mac: Option<String>,
    pub ip: Option<String>,
    pub kind: Option<String>,
    pub model: Option<String>,
    pub firmware: Option<String>,
    pub online: Option<bool>,
    pub clients: Option<u32>,
    pub cpu_pct: Option<f64>,
    pub mem_pct: Option<f64>,
    pub uptime: Option<String>,
    pub uplink: Option<String>,
    pub site: Option<String>,
}

/// A wireless (or wired) end-user client.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Client {
    pub mac: String,
    pub name: Option<String>,
    pub ip: Option<String>,
    pub ssid: Option<String>,
    pub ap: Option<String>,
    pub signal: Option<i32>,
    pub channel: Option<String>,
    pub wireless: Option<bool>,
}

/// A firewall rule/policy (FortiGate policy, OPNsense filter rule).
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct FirewallRule {
    pub id: String,
    pub name: Option<String>,
    pub enabled: Option<bool>,
    pub action: Option<String>,
    pub source: Option<String>,
    pub destination: Option<String>,
    pub service: Option<String>,
    pub interfaces: Option<String>,
    pub hits: Option<u64>,
}

/// Everything one poll of a device returns.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Snapshot {
    pub facts: DeviceFacts,
    pub interfaces: Vec<Interface>,
    pub neighbors: Vec<Neighbor>,
    pub managed: Vec<ManagedDevice>,
    pub clients: Vec<Client>,
    pub firewall_rules: Vec<FirewallRule>,
    /// Which collectors contributed (e.g. ["api", "snmp"]).
    pub sources: Vec<String>,
    /// Non-fatal collector errors (e.g. SNMP timed out but the API worked).
    pub warnings: Vec<String>,
}

impl Snapshot {
    /// Merge a secondary snapshot (typically SNMP) into this one without overwriting
    /// data the primary collector already supplied.
    pub fn merge(&mut self, other: Snapshot) {
        self.facts.fill_from(&other.facts);
        if self.interfaces.is_empty() {
            self.interfaces = other.interfaces;
        } else {
            for oi in &other.interfaces {
                let key = oi.name.to_lowercase();
                if let Some(si) = self.interfaces.iter_mut().find(|i| {
                    i.name.to_lowercase() == key || (i.if_index.is_some() && i.if_index == oi.if_index)
                }) {
                    si.fill_from(oi);
                } else {
                    self.interfaces.push(oi.clone());
                }
            }
        }
        for n in other.neighbors {
            if !self.neighbors.iter().any(|x| x.local_port == n.local_port && x.remote_name == n.remote_name) {
                self.neighbors.push(n);
            }
        }
        if self.managed.is_empty() {
            self.managed = other.managed;
        }
        if self.clients.is_empty() {
            self.clients = other.clients;
        }
        if self.firewall_rules.is_empty() {
            self.firewall_rules = other.firewall_rules;
        }
        self.sources.extend(other.sources);
        self.warnings.extend(other.warnings);
    }
}

/// A control-plane operation. Serialized as `{"type": "...", ...}` in the HTTP API.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Action {
    /// Shut / no shut a port.
    SetInterfaceAdmin { interface: String, up: bool },
    SetInterfaceDescription { interface: String, description: String },
    /// Make a switch port an untagged access port in `vlan`.
    SetAccessVlan { interface: String, vlan: u16 },
    /// Enable/disable a firewall policy or rule by id/uuid.
    SetFirewallRuleEnabled { id: String, enabled: bool },
    /// Run a read-only/exec command over SSH and return its output.
    RunCommand { command: String },
    /// Enter configuration mode and push lines (Cisco-style dialects), then save.
    PushConfig { lines: Vec<String>, #[serde(default = "yes")] save: bool },
    /// Pull the running config and store it as a versioned backup.
    BackupConfig,
    /// Reboot the device itself, or a managed device (AP/switch) by MAC.
    Reboot { #[serde(default)] target: Option<String> },
    /// Escape hatch for REST drivers: call any API path with the device's credentials.
    ApiRequest { method: String, path: String, #[serde(default)] body: Option<serde_json::Value> },
}

fn yes() -> bool {
    true
}

impl Action {
    pub fn name(&self) -> &'static str {
        match self {
            Action::SetInterfaceAdmin { .. } => "set_interface_admin",
            Action::SetInterfaceDescription { .. } => "set_interface_description",
            Action::SetAccessVlan { .. } => "set_access_vlan",
            Action::SetFirewallRuleEnabled { .. } => "set_firewall_rule_enabled",
            Action::RunCommand { .. } => "run_command",
            Action::PushConfig { .. } => "push_config",
            Action::BackupConfig => "backup_config",
            Action::Reboot { .. } => "reboot",
            Action::ApiRequest { .. } => "api_request",
        }
    }
    /// Actions that change device state (vs. read-only ones).
    pub fn is_mutating(&self) -> bool {
        match self {
            Action::RunCommand { .. } | Action::BackupConfig => false,
            Action::ApiRequest { method, .. } => !method.eq_ignore_ascii_case("GET"),
            _ => true,
        }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ActionResult {
    pub ok: bool,
    pub output: String,
    /// Set by BackupConfig: the config text to store.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub config: Option<String>,
}

impl ActionResult {
    pub fn ok(output: impl Into<String>) -> Self {
        ActionResult { ok: true, output: output.into(), config: None }
    }
    pub fn config(text: String) -> Self {
        ActionResult { ok: true, output: format!("captured {} bytes of configuration", text.len()), config: Some(text) }
    }
}
