# netctl Release Notes

All notable changes are recorded here. Versions follow semantic versioning (MAJOR.MINOR.PATCH),
starting at 0.0.x while the app is young. Every release lists **Added**, **Changed**, **Fixed**
and **Known limitations** so nothing is undocumented.

---

## 0.0.2 — 2026-12-19

### Added
- **Add, edit and delete devices in the dashboard** ("Add device" on the overview, "Edit…" and "Delete…" on a device page). The form adapts to the device type and covers SSH (username, password, enable password, port, legacy algorithms), SNMP v1/v2c/v3 (communities, v3 user, auth and privacy protocols and passwords), vendor API credentials (FortiGate token, OPNsense key/secret, Aruba Instant login, Cisco RESTCONF, Omada Open API app) and an optional per-device backup schedule.
- **Test connection** button: polls the device with the entered settings before saving and shows what it found or the error.
- **Encrypted credentials:** passwords, communities and API keys entered in the dashboard are encrypted with AES-256-GCM before being written to `data/devices.toml` (file mode 0600). The key is `data/master.key`, created on first start, or is derived from `NETCTL_MASTER_PASSWORD` with Argon2id so it never touches the disk.
- Encrypted secrets also work in `netctl.toml` as `{ enc = "v1:..." }`; `netctl encrypt` reads a secret from stdin and prints the line to paste.
- Edit forms never receive stored secrets back: they show "Saved (encrypted). Leave blank to keep." and a blank field keeps the stored value.
- Device add, edit and delete are recorded in the audit log.

### Changed
- `netctl.toml` is now optional: without it netctl starts with default settings and you add devices in the dashboard.
- Devices defined in `netctl.toml` are shown read-only in the dashboard; devices added in the dashboard live in `data/devices.toml`. A name used in both is refused at start-up.
- A device whose credentials can't be read (for example a missing environment variable) now shows as down with the reason instead of stopping netctl.

### Known limitations
- Switching between `master.key` and `NETCTL_MASTER_PASSWORD`, or changing the password, makes existing encrypted secrets unreadable; re-enter them (there is no re-key command yet). Back up `master.key` together with the data folder.
- Devices can't be renamed; delete and re-add instead (history and backups stay under the old name).

## 0.0.1 — 2026-12-19

First release.

### Added
- **Multi-vendor inventory** in `netctl.toml`, with secrets read from environment variables or files (never stored in the config).
- **Drivers**
  - **Cisco IOS / IOS-XE:** SSH CLI with enable mode, paging and confirmation handling; optional RESTCONF on IOS-XE; parses `show version`, `show interfaces`, CDP and LLDP detail when SNMP isn't configured.
  - **FortiGate:** FortiOS REST API (token): system status, CPU/memory, interfaces with counters, firewall policies with hit counts, LLDP neighbours, managed FortiAPs and Wi-Fi clients. Port up/down and description, policy enable/disable, config backup and reboot over the API. SSH CLI for commands.
  - **OPNsense:** REST API (key/secret): system info, memory, uptime, interfaces with counters, firewall rules. Rule enable/disable (with apply), config backup (`config.xml`), reboot.
  - **TP-Link Omada controller:** Open API (client credentials): all sites, EAPs/switches/gateways with status, CPU, memory, clients and uplinks; client list; reboot a device; disable/enable or rename a switch port.
  - **TP-Link standalone switches:** SNMP monitoring plus JetStream CLI over SSH (port shut/no shut, description, access VLAN, push config, backup).
  - **TP-Link standalone EAPs:** SNMP monitoring, SSH shell commands.
  - **Aruba Instant:** REST API on the virtual controller: version, uptime, APs (`show aps`), clients (`show clients`), running-config backup; SSH CLI for configuration (`commit apply`).
  - **Any SNMP device:** v1/v2c/v3 (SHA-1/SHA-2, DES/AES).
- **SNMP collector** used by every device: sysName/Descr/Uptime, IF-MIB with 64-bit counters, vendor CPU/memory (Cisco, Fortinet, HOST-RESOURCES), ENTITY-MIB model/serial, LLDP and CDP neighbours. SNMP data fills in whatever the vendor API leaves out.
- **Actions** with fallback (vendor API → SSH CLI → SNMP SET): port enable/disable, description, access VLAN, firewall rule enable/disable, run command, push configuration lines, backup, reboot (device or managed AP/switch), and raw vendor API requests.
- **Configuration backups:** take one now (per device or all devices), scheduled backups every N hours or at fixed times of day, retention by count (`keep_last`) and by age (`max_age_days`) with the newest backup always kept, unchanged configs skipped, per-device overrides, view, diff against the previous version, download as a file, delete. Volatile lines (timestamps, NTP clock period) are stripped so diffs show real changes.
- **Web dashboard** (embedded in the binary): overview tiles and device table, per-device pages (CPU/memory and client graphs, availability, port table with live rates, per-port traffic and error graphs with 6 h / 24 h / 7 d / 30 d ranges, neighbours, managed APs/switches and clients, firewall policies, backups, console), topology map from LLDP/CDP and controller uplinks, events, audit log, light and dark themes.
- **Events:** device down/up, port up/down, managed AP/switch offline/online, changes and backups.
- **Audit log** of every action with its output.
- **CLI:** `serve`, `check` (poll everything once), `backup`, `backups`, `show-backup`, `exec` (run an action as JSON).
- **Security:** API token required by default (constant-time compare), SSH host keys pinned on first use and changed keys refused, per-device TLS verification switch, strict Content-Security-Policy on the dashboard, device data rendered as text only.

### Known limitations
- Vendor drivers were tested against mocked APIs and a lab SNMP agent/SSH server, not yet against real Cisco, FortiGate, OPNsense, Omada or Aruba hardware. Field names that vary between firmware versions are read tolerantly, but expect small fixes once it meets real gear.
- Omada port changes look up the port's profile from the switch details; on some controller versions the profile may need to be set in the Omada UI first.
- Aruba Instant configuration changes go over SSH; the REST API is only used for `show` commands and backups (use the API request console for other endpoints).
- TP-Link JetStream access-VLAN commands use the `switchport general` / `pvid` syntax; newer firmware with different syntax can use "Push configuration".
- OPNsense and FortiGate firewall rules can be enabled/disabled, not yet created or edited from the UI.
- Single shared API token; no per-user accounts yet. Serve it behind a TLS reverse proxy when it leaves localhost.
