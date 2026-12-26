# netctl

A self-hosted network controller and monitor in Rust: control switches, firewalls and access
points from one place (in the spirit of Cisco DNA Center) and see their health and traffic
graphs (in the spirit of LibreNMS). It runs on your own computer or
server, and you use it in your web browser.

![Overview](docs/overview.png)

## Install

> The downloads are private. Sign in to GitHub with an account that was invited to this repository,
> otherwise the links show "404 Not Found".

| Your computer | Download the newest version |
|---|---|
| **Windows** 10, 11 or Server (64-bit) | [**netctl-setup.exe**](https://github.com/meowserkat/claude-projects/releases/download/netctl-latest/netctl-setup.exe) |
| **Linux** PC or server (64-bit) | [**netctl-linux-pc.tar.gz**](https://github.com/meowserkat/claude-projects/releases/download/netctl-latest/netctl-linux-pc.tar.gz) |
| **Raspberry Pi** (64-bit system) | [**netctl-linux-raspberry-pi.tar.gz**](https://github.com/meowserkat/claude-projects/releases/download/netctl-latest/netctl-linux-raspberry-pi.tar.gz) |

You don't need anything else. Install it on one computer that stays on and can reach your network gear.

### Windows

1. Download **netctl-setup.exe** and open it.
2. If Windows says "Windows protected your PC", click **More info**, then **Run anyway**. It says this because the installer isn't signed with a paid certificate.
3. Choose a password and click through to **Finish**. The dashboard opens in your browser.
4. Sign in with that password.

To open it again later, use the **netctl dashboard** icon on the desktop. netctl keeps running in the background and starts with Windows.

### Linux and Raspberry Pi

1. Download the file for your computer from the table above.
2. Open a terminal in the folder with the download and run:

   ```sh
   tar -xzf netctl-linux-*.tar.gz
   sudo ./netctl/install.sh
   ```

3. It shows an address and a password. Open the address in your browser and sign in.

### Add your first device

1. Click **Add device**, choose the type, and enter its IP address and login.
2. Press **Test connection**. If it works, press **Save**.

Some devices need a setting switched on first: see [Device setup notes](#device-setup-notes).

### Update

Download the newest version from the same links and install it again the same way. Your devices, password and history are kept. To hear about new versions, click **Watch** → **Custom** → **Releases** at the top of the GitHub page.

### If something doesn't work

| Problem | What to do |
|---|---|
| The download link says "404 Not Found" | Sign in to GitHub, and accept the invitation to this repository first. |
| I forgot the password | **Windows:** right-click Start, open **Terminal (Admin)**, and run `& "C:\Program Files\netctl\netctl.exe" set-password`, then `Restart-Service netctl`. **Linux:** run `sudo -u netctl netctl set-password`, then `sudo systemctl restart netctl`. |
| I want to open the dashboard from another computer or phone | Edit the settings file (below): change `127.0.0.1` to `0.0.0.0`, then restart netctl as above. On Windows, also run setup again so it opens the firewall. Then browse to `http://<IP address of the netctl computer>:8080`. Windows only allows this on networks marked **Private**. |
| The page doesn't open | Check the log. **Windows:** `C:\ProgramData\netctl\netctl.log`. **Linux:** `sudo journalctl -u netctl -n 50`. |
| I want to remove it | **Windows:** Settings → Apps → netctl → Uninstall. **Linux:** `sudo ./netctl/install.sh --uninstall`. |

### Where things are

| | Windows | Linux |
|---|---|---|
| Settings file | `C:\ProgramData\netctl\netctl.toml` | `/etc/netctl/netctl.toml` |
| Devices, history, backups, encryption key | `C:\ProgramData\netctl\data` | `/var/lib/netctl` |

Only administrators and netctl itself can open these. Copy the whole data folder to back netctl up. All settings are listed in [netctl.example.toml](netctl.example.toml).

## Supported gear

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

## Credentials and encryption

![Edit device](docs/edit-device.png)

- Credentials entered in the dashboard are encrypted (AES-256-GCM) before they are written to `data/devices.toml`, which is created with owner-only permissions. The dashboard never sends a stored secret back to the browser; leaving a field blank keeps the saved value.
- The key is `data/master.key` (32 random bytes, created on first start). Back it up together with the data folder; without it the saved credentials can't be read.
- Or set `NETCTL_MASTER_PASSWORD`: the key is then derived from the password with Argon2id and never stored. Use the same password on every start. Switching between the two modes means re-entering the credentials.
- In `netctl.toml`, a secret can be `{ env = "VAR" }`, `{ file = "/path" }` or `{ enc = "v1:..." }`. Get the encrypted form with `echo 'my-secret' | netctl encrypt`.

## Command line

```
netctl [serve]                       run dashboard, poller and backup scheduler
netctl set-password                  change the dashboard password
netctl service status                Windows service: install, uninstall, start, stop, status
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

netctl uses `netctl.toml` in the current folder, or else the installed one; `-c path/to/netctl.toml` picks
another. On an installed system run commands as the netctl user on Linux (`sudo -u netctl netctl check`) and
in an administrator terminal on Windows. `RUST_LOG=netctl=debug` shows more detail.

## Device setup notes

- **Cisco:** a privilege-15 user (or `enable_password`), SNMP v2c/v3. For RESTCONF on IOS-XE: `restconf` and `ip http secure-server`, then `restconf = true`. Old IOS needs `legacy_algorithms = true` under `[device.ssh]`.
- **FortiGate:** System → Administrators → Create New → REST API Admin; put the token in an env var and reference it as `api_token`. Trusted hosts on the API admin must include the netctl server.
- **OPNsense:** System → Access → Users → (user) → API keys. The user needs these privileges: "Lobby: Dashboard", "Diagnostics: Netstat", "Diagnostics: Logs: Firewall: Live View", "Diagnostics: Configuration History" (backups), "Firewall: Rules" and "Diagnostics: Reboot System" (only to reboot from netctl). "All pages" covers everything, but gives the key full access. For SNMP install `os-net-snmp`.
- **Omada:** Global → Settings → Platform Integration → Open API → Add new app (Client mode, admin role). Use the Interface Access Address as `base_url`, plus Omada ID, Client ID and Client Secret.
- **TP-Link standalone switch:** enable SSH and SNMP in the web UI (or the Omada controller for Omada-managed switches). Without SNMP, netctl still shows CPU, memory and system details over SSH, but not ports or traffic graphs. With SNMP, set up SSH too: the model and firmware version come from there. Many models need `legacy_algorithms = true`.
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

- The dashboard and HTTP API require a password (sent as a bearer token). It comes from the `NETCTL_TOKEN` environment variable if set, or else from the `access-token` file in the data folder, which is created with a random password on first start.
- The installers make the dashboard reachable from the same computer only, unless you choose otherwise.
- The service runs as its own low-privilege account, and only it and administrators can open the data folder.
- SSH host keys are pinned on first connect in `data_dir/known_hosts.json`; a changed key is refused until you delete that entry.
- Device credentials are stored encrypted, or read from environment variables or files; never in plain text unless you write `{ value = ... }` yourself.
- netctl serves plain HTTP; use a reverse proxy (Caddy, nginx) for TLS if it is reachable from other machines.

## Build from source

For developers, with [Rust](https://rustup.rs) installed:

```sh
cargo build --release
./target/release/netctl        # prints the address and, the first time, the password
```

This keeps its data in `./data`. To move from a source build to an installed netctl, install it, stop it,
copy everything from the old `data` folder into the installed data folder, and start it again (on Linux run
`sudo chown -R netctl: /var/lib/netctl` first). If you used `NETCTL_TOKEN`, sign in with the password you chose at install instead.

**Publishing a new version:** change `version` in `Cargo.toml`, add a section to `CHANGELOG.md`, and merge to
`main`. GitHub Actions then builds and tests the installers and puts them on the
[Releases page](https://github.com/meowserkat/claude-projects/releases?q=netctl); the links above always give the newest.

## Layout

```
src/main.rs            CLI
src/config.rs          inventory and policy
src/crypto.rs          AES-256-GCM secret encryption, master key
src/secrets.rs         sealing and masking secrets for the dashboard
src/setup.rs           first-run settings and dashboard password
src/service.rs         Windows service
src/engine.rs          poller, backup scheduler, audit
src/syslog.rs          syslog receiver and parser
src/alerts.rs          built-in alert rules
src/store.rs           SQLite storage, rates, hourly rollups, availability, retention
src/snmp.rs            SNMP collector
src/ssh.rs             SSH CLI engine and vendor dialects
src/drivers/*.rs       Cisco, FortiGate, OPNsense, Omada, TP-Link, Aruba Instant
src/web.rs             HTTP API
web/                   dashboard (embedded at build time)
packaging/             Windows and Linux installers and their tests
```

See [CHANGELOG.md](CHANGELOG.md) for versions and known limitations.
