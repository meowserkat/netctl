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
    #[serde(default)]
    pub object_id: Option<String>,
    #[serde(default)]
    pub contact: Option<String>,
    #[serde(default)]
    pub location: Option<String>,
}

impl DeviceFacts {
    /// Fill every empty field of `self` from `other`.
    pub fn fill_from(&mut self, other: &DeviceFacts) {
        macro_rules! fill {
            ($($f:ident),*) => { $( if self.$f.is_none() { self.$f = other.$f.clone(); } )* };
        }
        fill!(hostname, vendor, model, os_version, serial, uptime_secs, cpu_pct, mem_pct, description, object_id, contact, location);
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
    #[serde(default)]
    pub in_pkts: Option<u64>,
    #[serde(default)]
    pub out_pkts: Option<u64>,
    /// "full" / "half"
    #[serde(default)]
    pub duplex: Option<String>,
    /// IANA ifType name, e.g. "ethernetCsmacd", "softwareLoopback", "l2vlan".
    #[serde(default)]
    pub if_type: Option<String>,
    /// Seconds since the port last changed state (from ifLastChange).
    #[serde(default)]
    pub last_change_secs: Option<u64>,
    /// PoE power being delivered on this port.
    #[serde(default)]
    pub poe_delivering: Option<bool>,
}

impl Interface {
    pub fn fill_from(&mut self, o: &Interface) {
        macro_rules! fill {
            ($($f:ident),*) => { $( if self.$f.is_none() { self.$f = o.$f.clone(); } )* };
        }
        fill!(if_index, description, admin_up, oper_up, speed_mbps, mac, ip, vlan, in_octets, out_octets, in_errors, out_errors, in_pkts, out_pkts, duplex, if_type, last_change_secs, poe_delivering);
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

/// One CPU / core with its load.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Processor {
    pub name: String,
    pub load_pct: f64,
}

/// A memory pool or a storage volume (bytes).
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Usage {
    pub name: String,
    pub used: u64,
    pub total: u64,
}

/// A health sensor: temperature, fan, power supply, voltage, state...
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Sensor {
    /// temperature | fan | power | voltage | current | humidity | dbm | state
    pub class: String,
    pub name: String,
    pub value: Option<f64>,
    pub unit: Option<String>,
    /// Text state for state sensors, e.g. "normal", "on", "notPresent".
    pub state: Option<String>,
    /// ok | warning | critical | unknown
    pub status: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Vlan {
    pub id: u16,
    pub name: Option<String>,
}

/// ENTITY-MIB physical inventory entry.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct InventoryItem {
    pub index: u32,
    pub parent: Option<u32>,
    pub class: Option<String>,
    pub name: Option<String>,
    pub description: Option<String>,
    pub model: Option<String>,
    pub serial: Option<String>,
    pub hardware_rev: Option<String>,
    pub firmware_rev: Option<String>,
    pub software_rev: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ArpEntry {
    pub ip: String,
    pub mac: String,
    pub interface: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Poe {
    pub ports_delivering: u32,
    pub budget_w: Option<f64>,
    pub consumption_w: Option<f64>,
}

/// A virtual machine or container on a hypervisor (Proxmox VE).
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Guest {
    pub id: u32,
    pub name: String,
    /// "VM" or "Container"
    pub kind: String,
    pub node: String,
    /// running | stopped | paused | ...
    pub status: String,
    pub cpu_pct: Option<f64>,
    pub cpus: Option<f64>,
    pub mem_used: Option<u64>,
    pub mem_total: Option<u64>,
    pub disk_total: Option<u64>,
    pub uptime_secs: Option<u64>,
    /// Bytes since the guest started.
    pub net_in: Option<u64>,
    pub net_out: Option<u64>,
    pub template: bool,
    pub tags: Option<String>,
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
    #[serde(default)]
    pub processors: Vec<Processor>,
    #[serde(default)]
    pub mempools: Vec<Usage>,
    #[serde(default)]
    pub storage: Vec<Usage>,
    #[serde(default)]
    pub sensors: Vec<Sensor>,
    #[serde(default)]
    pub vlans: Vec<Vlan>,
    #[serde(default)]
    pub inventory: Vec<InventoryItem>,
    #[serde(default)]
    pub arp: Vec<ArpEntry>,
    #[serde(default)]
    pub poe: Option<Poe>,
    #[serde(default)]
    pub guests: Vec<Guest>,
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
        macro_rules! take_if_empty {
            ($($f:ident),*) => { $( if self.$f.is_empty() { self.$f = other.$f; } )* };
        }
        take_if_empty!(processors, mempools, storage, vlans, inventory, arp, guests);
        for s in other.sensors {
            if !self.sensors.iter().any(|x| x.name == s.name && x.class == s.class) {
                self.sensors.push(s);
            }
        }
        if self.poe.is_none() {
            self.poe = other.poe;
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
    /// Start, shut down, stop, reboot, suspend or resume a VM or container by id.
    GuestPower { id: u32, op: String },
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
            Action::GuestPower { .. } => "guest_power",
        }
    }
    /// Reject names that would smuggle extra lines into a CLI session or API path.
    pub fn validate(&self) -> anyhow::Result<()> {
        let name = |what: &str, s: &str, max: usize| {
            if s.trim().is_empty() || s.chars().count() > max || s.chars().any(|c| c.is_control() || c == '"') {
                anyhow::bail!("invalid {what} {s:?}");
            }
            Ok(())
        };
        match self {
            Action::SetInterfaceAdmin { interface, .. } | Action::SetAccessVlan { interface, .. } => name("interface name", interface, 128)?,
            Action::SetInterfaceDescription { interface, description } => {
                name("interface name", interface, 128)?;
                if description.chars().any(char::is_control) {
                    anyhow::bail!("a description must be a single line");
                }
            }
            Action::SetFirewallRuleEnabled { id, .. } => name("rule id", id, 128)?,
            Action::Reboot { target: Some(t) } => name("reboot target", t, 128)?,
            _ => {}
        }
        if let Action::SetAccessVlan { vlan, .. } = self {
            if !(1..=4094).contains(vlan) {
                anyhow::bail!("VLAN must be between 1 and 4094");
            }
        }
        Ok(())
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

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn rejects_injected_lines() {
        let a = |i: &str| Action::SetInterfaceAdmin { interface: i.into(), up: true };
        assert!(a("Gi1/0/5").validate().is_ok());
        assert!(a("Port-channel 1").validate().is_ok());
        assert!(a("Gi1/0/5\nno enable secret").validate().is_err());
        assert!(a("Gi1/0/5\rreload").validate().is_err());
        assert!(a("").validate().is_err());
        assert!(Action::SetAccessVlan { interface: "Gi1".into(), vlan: 4095 }.validate().is_err());
    }
}
