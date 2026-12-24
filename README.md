# netctl

A self-hosted network controller and monitor in Rust: control switches, firewalls and access
points from one place (in the spirit of Cisco DNA Center) and see their health and traffic
graphs (in the spirit of LibreNMS). Single binary with an embedded web dashboard and a SQLite
database.

![Overview](docs/overview.png)

**Supported gear**

| Device | Monitoring | Control |
|---|---|---|
| Cisco IOS / IOS-XE switches & routers | SNMP, RESTCONF (IOS-XE), CLI parsing | SSH CLI: port up/down, description, access VLAN, push config, backup, reboot |
| FortiGate | FortiOS REST API, SNMP | REST API: port up/down, description, policy on/off, backup, reboot, FortiAP reboot; SSH CLI |
| OPNsense | REST API, SNMP | REST API: firewall rule on/off, backup, reboot |
| TP-Link Omada controller (EAPs, switches) | Omada Open API | Device reboot, switch port up/down and name |
| TP-Link standalone switches | SNMP (incl. TP-Link CPU/memory MIB), SSH CLI (`show system-info`, CPU, memory) | SSH CLI (JetStream): port up/down, description, VLAN, push config, backup; SNMP SET |
| TP-Link standalone EAPs | SNMP | SSH shell commands |
| Proxmox VE hosts and clusters | Proxmox API or SSH (`pvesh`, `/proc`): host, storage, VMs and containers, interface traffic; SNMP | VM/container start, shut down, reboot, stop; host reboot; config backup (JSON); SSH shell |
| Aruba Instant APs | REST API (`show aps`, `show clients`), SNMP | Backup via API; SSH CLI config (`commit apply`) |
| Anything with SNMP | SNMP v1/v2c/v3 | Port up/down with a write community |

Monitoring merges the vendor API with SNMP, so a device with both shows everything either one
knows. Actions try the vendor API first, then the SSH CLI, then SNMP SET.

## Features

- **Dashboard:** masonry layout with movable, resizable tiles and widgets (point at one for its ⠿ and ◂ ▸ controls; the layout is remembered); devices up, ports up, managed APs and switches, clients and active alerts; a 24-hour traffic chart of the busiest devices; top devices by traffic with sparklines; device summary (devices, ports, health); an availability map; busiest devices, memory use and top ports; recent alerts, events and syslog.
- **Devices page:** grouped by type (network, firewall, wireless, server), filtered by status, OS, version, platform and location, as a basic or detailed list or as a wall of traffic, CPU, memory or temperature graphs.
- **Syslog:** built-in receiver (`syslog_listen`), searchable Syslog page, and a Syslog tab per device that also reads the device's own log buffer over SSH.
- **Device pages modelled on LibreNMS:** system details, overall traffic, port summary, 90-day availability, processors, memory pools, storage, temperature/fan/power sensors, PoE, alerts and events on one overview, with CPU, memory and traffic sparklines in the header.
- **Tabs per device:** Graphs, Health, Ports, VLANs, Neighbours, Inventory, ARP, VMs, Wireless, Firewall, Alerts, Syslog, Logs, Backups, Console (empty ones are hidden).
- **Graphs** for traffic, packets, errors, CPU, memory, clients, availability and every sensor, from 6 hours to 2 years or any custom range. Raw samples are rolled up hourly and kept for 2 years.
- **Ports:** detailed table (speed, duplex, VLAN, rates, packets, errors, media, MAC, IP, PoE, last change), per-port graphs, a column chooser, and a page with every port of every device.
- **Alerts:** acknowledge with a note to hide an alert until it clears; built-in rules for unreachable devices, high CPU/memory/storage, failing sensors, offline APs and PoE budget, with events when they start and clear.
- Topology map built from LLDP, CDP and controller uplinks.
- Wireless view: managed APs/switches with status and clients, client list with SSID, AP and signal.
- Firewall policies (FortiGate, OPNsense) with hit counts and enable/disable.
- **Configuration backups**: on demand or scheduled (every N hours or at set times of day), retention by count and age, skip-if-unchanged, view, diff, download, delete.
- Console: run commands (colour-coded output, quick commands, hints when a command is rejected), push configuration, or call any vendor API endpoint with the stored credentials.
- Events (device/port/AP up and down, alerts, changes, backups) and an audit log of every action.

Devices page, device overview, graphs and health:

![Devices](docs/devices.png)

![Device overview](docs/device.png)
![Console](docs/console.png)
![Proxmox VMs](docs/proxmox.png)
![Graphs](docs/graphs.png)
![Health](docs/health.png)

Port detail and topology map:

![Port graph](docs/ports.png)
![Topology](docs/topology.png)

## Quick start

```sh
cargo build --release
export NETCTL_TOKEN="$(openssl rand -hex 24)"
./target/release/netctl serve           # dashboard on http://127.0.0.1:8080
```

Open the dashboard, sign in with the value of `NETCTL_TOKEN`, and use **Add device**. Enter the
SSH, SNMP and API credentials there and press **Test connection** before saving.

To change the listen address, polling interval or backup policy, copy `netctl.example.toml` to
`netctl.toml` and edit the `[server]` section. You can also define devices there instead of in
the dashboard (handy for automation); those show read-only in the dashboard.

## Credentials and encryption

![Edit device](docs/edit-device.png)

- Credentials entered in the dashboard are encrypted (AES-256-GCM) before they are written to `data/devices.toml`, which is created with owner-only permissions. The dashboard never sends a stored secret back to the browser; leaving a field blank keeps the saved value.
- The key is `data/master.key` (32 random bytes, created on first start). Back it up together with the data folder; without it the saved credentials can't be read.
- Or set `NETCTL_MASTER_PASSWORD`: the key is then derived from the password with Argon2id and never stored. Use the same password on every start. Switching between the two modes means re-entering the credentials.
- In `netctl.toml`, a secret can be `{ env = "VAR" }`, `{ file = "/path" }` or `{ enc = "v1:..." }`. Get the encrypted form with `echo 'my-secret' | netctl encrypt`.

Build on Windows the same way (`cargo build --release`), giving `netctl.exe`.

## Command line

```
netctl serve                         run dashboard, poller and backup scheduler
netctl check [device]                poll once and print a summary
netctl backup [device]               take a backup now (all devices if none given)
netctl backups [device]              list stored backups
netctl show-backup <id>              print a stored backup
netctl encrypt                       encrypt a secret from stdin for netctl.toml
netctl exec <device> '<json>'        run an action, for example:
    '{"type":"set_interface_admin","interface":"Gi1/0/5","up":false}'
    '{"type":"set_access_vlan","interface":"Gi1/0/5","vlan":30}'
    '{"type":"set_firewall_rule_enabled","id":"12","enabled":false}'
    '{"type":"run_command","command":"show ip route"}'
    '{"type":"push_config","lines":["interface Gi1/0/5","description printer"],"save":true}'
    '{"type":"reboot","target":"AA-BB-CC-DD-EE-FF"}'
    '{"type":"api_request","method":"GET","path":"/api/v2/monitor/system/status"}'
```

Use `-c path/to/netctl.toml` to pick another config file. `RUST_LOG=netctl=debug` shows more detail.

## Device setup notes

- **Cisco:** a privilege-15 user (or `enable_password`), SNMP v2c/v3. For RESTCONF on IOS-XE: `restconf` and `ip http secure-server`, then `restconf = true`. Old IOS needs `legacy_algorithms = true` under `[device.ssh]`.
- **FortiGate:** System → Administrators → Create New → REST API Admin; put the token in an env var and reference it as `api_token`. Trusted hosts on the API admin must include the netctl server.
- **OPNsense:** System → Access → Users → (user) → API keys. For SNMP install `os-net-snmp`.
- **Omada:** Global → Settings → Platform Integration → Open API → Add new app (Client mode, admin role). Use the Interface Access Address as `base_url`, plus Omada ID, Client ID and Client Secret.
- **TP-Link standalone switch:** enable SSH and SNMP in the web UI (or the Omada controller for Omada-managed switches). Without SNMP, netctl still shows CPU, memory and system details over SSH, but not ports or traffic graphs. Many models need `legacy_algorithms = true`.
- **Proxmox VE:** either SSH as root (or a user allowed `sudo -n pvesh`), which gives everything including VMs and interface traffic, or an API token. For a token: Datacenter → Permissions → API Tokens → Add (untick "Privilege Separation", or give the token the PVEAuditor role on `/`, plus VM.PowerMgmt to start and stop guests). Put `user@realm!tokenid=secret` in `api_token`. With a token, also set up SSH for interface traffic graphs. If you add SNMP, Debian's default `snmpd.conf` shows only the system group: remove `-V systemonly` from the `rocommunity` line and set `agentaddress udp:161`.
- **Aruba Instant:** on the VC, `allow-rest-api` (Instant 8.x). The REST API listens on port 4343.

## Backups

Backups are stored in the SQLite database in `data_dir`. Policy, from `[server.backup]` or a
per-device `[device.backup]`:

| Key | Meaning |
|---|---|
| `enabled` | turn scheduled backups on or off |
| `interval_hours` | back up every N hours |
| `at` | fixed local times, e.g. `["02:00", "14:00"]`; wins over `interval_hours` |
| `keep_last` | keep at most N backups per device (0 = unlimited) |
| `max_age_days` | delete backups older than N days (0 = never); the newest is always kept |
| `skip_unchanged` | don't store a scheduled backup identical to the previous one |

Download a backup from the device's Backups tab (or the Backups page), or `netctl show-backup <id> > file`.

## Security

- The HTTP API requires the bearer token from `api_token_env` (refuses to start without it unless `allow_no_auth = true`).
- SSH host keys are pinned on first connect in `data_dir/known_hosts.json`; a changed key is refused until you delete that entry.
- Device credentials are stored encrypted, or read from environment variables or files; never in plain text unless you write `{ value = ... }` yourself.
- netctl serves plain HTTP; use a reverse proxy (Caddy, nginx) for TLS if it is reachable from other machines.

## Layout

```
src/main.rs            CLI
src/config.rs          inventory and policy
src/crypto.rs          AES-256-GCM secret encryption, master key
src/secrets.rs         sealing and masking secrets for the dashboard
src/engine.rs          poller, backup scheduler, audit
src/syslog.rs          syslog receiver and parser
src/alerts.rs          built-in alert rules
src/store.rs           SQLite storage, rates, hourly rollups, availability, retention
src/snmp.rs            SNMP collector
src/ssh.rs             SSH CLI engine and vendor dialects
src/drivers/*.rs       Cisco, FortiGate, OPNsense, Omada, TP-Link, Aruba Instant
src/web.rs             HTTP API
web/                   dashboard (embedded at build time)
```

See [CHANGELOG.md](CHANGELOG.md) for versions and known limitations.
