# netctl Release Notes

All notable changes are recorded here. Versions follow semantic versioning (MAJOR.MINOR.PATCH),
starting at 0.0.x while the app is young. Every release lists **Added**, **Changed**, **Fixed**
and **Known limitations** so nothing is undocumented.

---

## 0.0.16 — 2026-12-27

Fixes from an audit of the whole code. After updating, refresh dashboard tabs that were open.

### Fixed
- **Passwords in quotes stayed readable in the audit log**, for example `set psksecret "my key"`, and so did the end of a password with a quote or backslash in it. They are now hidden. Entries logged before this version are not changed.
- **A device going offline no longer marks its other alerts as recovered.** They stay, with their acknowledgement, until a poll shows they are over.
- **Proxmox backups with missing parts were saved as good.** Now the backup fails and says which part couldn't be read. Nodes that are switched off are marked as offline in the backup. Over SSH, a user who can't read `/etc/pve` gets an error.
- **Some commands a Cisco switch refused were reported as done**, such as "Command rejected", "Authorization failed" and "% Bad VLAN list".
- **An Aruba access point that stops working is now shown as offline and raises an alert.** Before, it only disappeared from the list. One replaced by another with the same name is dropped. To drop one you removed for good, open the controller's settings and save them, or restart netctl.
- **VLANs and inventory no longer disappear for 6 hours when a device answers too slowly.** The last known ones stay, and netctl tries again after an hour.
- **Broken characters in SSH backups**, when a letter such as "é" was split between two network packets. Such a backup also looked changed when it wasn't.
- Scheduled backups of TP-Link access points and other SSH hosts without a config file no longer log a warning each time.
- A device named "test" can be opened, edited and deleted.
- With `allow_no_auth`, a web site could reach netctl by pointing its own name at netctl's address. Without a password, netctl now only answers on its IP address or a local name (no dot, or ending in .local, .lan, .internal or .home.arpa).
- **The clients graph showed a gap when nobody was connected**, and averages came out too high. It now shows 0.
- **Names ending in a zero byte were shown as number codes**, such as `49:6e:74:65`. A port that was shown that way gets its real name, so its graphs start again.
- When the device list can't be saved, for example on a full disk, editing or deleting a device now changes nothing. Before, the change was lost at the next restart.
- The README now says to stop netctl before copying its data folder.

### Changed
- Removed `futures`, a library netctl didn't use itself.

### Known limitations
- These fixes were tested with unit tests, not on real devices.
- A missing Aruba access point is forgotten when netctl restarts, even if it is really down.
- The end of a password can still show in the audit log if the password isn't in quotes and has a quote directly before `,`, `]`, `}` or `:`.
- With `allow_no_auth` behind a proxy, a public name such as `netctl.example.com` is refused. Use a password there.

## 0.0.15 — 2026-12-25

### Added
- **Model, firmware version and serial number of TP-Link switches monitored over SNMP.** The switch tested doesn't give them over SNMP, so netctl reads them with `show system-info` over SSH, when SSH is set up. It does so every 6 hours, not on every poll. If the login fails, it keeps the last answer and tries again after an hour.

### Known limitations
- After a firmware update on the switch, the old version can show for up to 6 hours, or until netctl restarts.

## 0.0.14 — 2026-12-25

Fixes from checking 0.0.13 on real Cisco, TP-Link, Proxmox and OPNsense devices.

### Fixed
- **SNMP timeouts on TP-Link switches.** Asking for 30 rows per request made an SG2210XMP-M2 stop answering SNMP for a minute or more. netctl now asks for 10. On that switch a poll went from 67 to about 5 seconds, and its LLDP neighbor now shows.
- **False "Real memory at 99%" alert on OPNsense.** FreeBSD reports the memory of running processes as "Real memory", beside the installed RAM. netctl now uses only the installed RAM.
- An OPNsense backup refused because of the API key said "backup_config is not supported". It now says whether the key isn't accepted or its user lacks a privilege, and so do the other OPNsense API errors.

### Added
- `RUST_LOG=netctl=trace` logs how long each SNMP request took.
- The README lists the privileges an OPNsense API user needs.

### Known limitations
- The page of a TP-Link switch monitored over SNMP doesn't show its model or firmware version.

## 0.0.13 — 2026-12-24

### Added
- **"Traffic on the busiest devices"**, a large 24-hour chart at the top of the dashboard. It can be moved and resized like the other widgets. Saved layouts are kept, with the chart added at the top.

### Changed
- **New look for the dashboard, tiles and charts**, modeled on BoardUI and EvilCharts, in light and dark.
  - Tiles have icons, ring gauges for shares, and colored labels for what needs attention.
  - Charts have smooth lines with a glow and a fading fill, a pulse on the newest point and a see-through tooltip. The curves never go above or below the measured values. Animations are off when the system asks for reduced motion.
  - Usage bars, tables, buttons, the menu and the device pages match.
- Active alerts and recent events on the dashboard are lists instead of tables, so long messages wrap instead of being cut off at the widget's edge.
- The move and resize buttons show when you point at a widget, and always on touch screens.
- Syslog takes two columns instead of the full width, beside recent events, unless you have resized it.
- The dashboard fits phone screens.

### Notes
- Both libraries are for React. Their styling was rebuilt in netctl's own CSS and SVG, so building netctl still needs only Rust. Credits and licenses are in `THIRD-PARTY.md`.
- The Inter typeface (48 KB) is built in; nothing is loaded from the internet.

## 0.0.12 — 2026-12-22

### Added
- **Windows installer** (`netctl-setup.exe`). Asks for a password, installs netctl as a service that starts with Windows, and adds a dashboard icon. Running a newer one updates in place.
- **Linux and Raspberry Pi downloads** with an `install.sh` that sets up a systemd service. They run on any 64-bit distribution with systemd.
- **Automatic releases.** Every new version on `main` is built, its installers tested, and published on GitHub, with download links that always give the newest version.
- `netctl set-password`, `netctl setup` and `netctl service` (Windows).

### Changed
- **`NETCTL_TOKEN` is now optional.** Without it, netctl makes a random password on first start and keeps it in `access-token` in the data folder. If the variable is set, it is used as before.
- `netctl` without a command runs `serve`, so double-clicking the program works.
- Without `-c`, the installed settings file is used when there is no `netctl.toml` in the current folder.
- The short-password warning now starts below 10 characters, the minimum the installers accept.
- Stopping netctl no longer waits for open browser connections for more than 3 seconds.
- README rewritten: plain install steps first, reference further down.

### Known limitations
- The Windows installer isn't code-signed, so Windows shows a warning the first time.
- No macOS download; build from source there.

## 0.0.11 — 2026-12-22

A security, bug and performance review. No settings need changing. The first start after the
upgrade adds database indexes, which can take a little while on a large database.

### Security
- **A malformed syslog packet could stop the syslog receiver** until netctl was restarted. Anyone who could reach the syslog port could send one.
- **SSH host key pins could be lost.** Devices polled at the same moment overwrote each other's entries in `known_hosts.json`, and a damaged file counted as empty, so a changed key could be trusted without a warning. Pins are now written one at a time, a damaged file is refused, and the error says which key changed and what to do.
- **Saved passwords stay with the address they were entered for.** Changing a device's address, a port or its TLS checking (or testing with a different one) while leaving the password fields blank used to send the saved credentials to the new address. netctl now asks for them again.
- `{ file = ... }` and `{ env = ... }` secrets are only accepted from `netctl.toml`. Through the web API they could be used to send files from the server to another machine.
- **Passwords, communities and keys are masked in new audit log entries.** Entries already in the log are not changed.
- The database holds configuration backups, so it is now readable only by its owner, and so is a newly created data folder.
- After 20 wrong API tokens within a minute, an address is refused for a minute. A warning is logged for a short token, and for running without one on a network address.
- With `allow_no_auth`, commands sent by other web sites open in your browser are refused.
- Port names, descriptions and rule ids that contain line breaks are refused, since they could add commands to an SSH session. A FortiGate API path can no longer redirect the token to another host, and netctl no longer follows a device's redirects to other hosts.

### Fixed
- **Incomplete configuration backups.** If a connection dropped partway, or the device paused in the middle of a line that looked like a prompt (such as `secret 9 $`), the part received so far was saved as a good backup. Now it is read to the end, or reported as failed.
- **False traffic spikes after a lost SNMP packet.** One lost reply made netctl switch to the 32-bit counters for a poll. Lost requests are now retried, and if the counters still don't answer, that poll has no traffic data and a warning says so. Ports also keep their names when the name table doesn't answer.
- A failed scheduled backup was only retried at the next scheduled time. It is now retried after an hour, then less often.
- If the encryption key file existed but couldn't be read, netctl replaced it, which made every saved credential unreadable. It now stops with an error.
- Proxmox VM power actions over SSH could run twice and hid the reason for a failure.
- The dashboard's 30-second refresh could replace the page you had just opened, for example while adding a device.
- Editing a device in the dashboard dropped its SSH key file and timeouts.
- A deleted or edited device could be written back by a poll that was still running.
- Unknown `/api/` addresses return 404 instead of the dashboard page.

### Changed
- **Much faster dashboard.** The latest poll results and port rates are kept in memory, and database lookups use indexes. With 20 devices, 960 ports and 10 days of history, the device list went from 348 ms to 2 ms and the ports page from 341 ms to 5 ms.
- SNMP polls reuse one session instead of opening one per table. A test poll went from 306 to 95 ms with SNMP v2c, and from 631 to 84 ms with v3.
- Syslog messages are stored in batches, and the newest million are kept.
- Audit entries older than `history_days` (2 years by default) are deleted; they used to be kept forever.
- At most 8 backups run at the same time. SIGTERM (systemd, Docker) now shuts netctl down cleanly.
- The release binary is about 30% smaller.

### Known limitations
- netctl still serves plain HTTP. Put a TLS reverse proxy in front of it on networks you don't trust.
- `chrono`, a date library netctl uses, is no longer maintained (RUSTSEC-2026-0543). It has no known vulnerability. None of the other dependencies has an open security advisory.

## 0.0.10 — 2026-12-21

### Changed
- **Proxmox falls back to SSH when the API token can't do something.**
  - If the token is refused (HTTP 403) or the API is unreachable, and SSH is set up, netctl reads the host and VMs over SSH (`pvesh`) instead. The API's error stays as a warning so it can still be fixed.
  - If only the VM list is refused, the host data still comes from the API and the VMs from SSH.
  - VM power actions and backups that the token isn't allowed to do are retried over SSH.
- The 403 hint now says the role has to go on the token itself when the token has Privilege Separation turned on. That's the usual cause when the user already has the role.

## 0.0.9 — 2026-12-21

### Added
- **Resizable dashboard widgets.** Each widget has ◂ ▸ buttons beside its drag handle to make it one column narrower or wider, from a single column up to the full width. Widths are remembered in the browser and fit the number of columns the window has room for. "Reset layout" restores them along with the order.

### Changed
- The VMs tab says what's missing when no guests are listed: an API token, or SSH as root (or a user allowed `sudo -n pvesh`).

## 0.0.8 — 2026-12-21

### Added
- **Proxmox VE over SSH.** You don't need an API token any more.
  - Logged in as root, or as a user allowed to run `sudo -n pvesh`, netctl uses `pvesh` to read the host, storage, network and every VM and container, the same data the API gives. VM power actions and configuration backups work over SSH too. Backups are the `/etc/pve` and `/etc/network/interfaces` files.
  - Logged in as any other user, it still reads CPU, memory, swap, uptime, root disk and interfaces from `/proc` and `/sys`. A warning says what the VM list needs.
- **Proxmox interface traffic.** Byte, packet and error counters come from `/proc/net/dev` whenever SSH is set up, even alongside an API token, because the API has no interface counters. The overall traffic graph counts the physical NICs.
- **Clearer warnings:**
  - An SNMP agent that answers but exposes only its system group now raises a warning with the fix. This is the Debian/Proxmox default `rocommunity public default -V systemonly`.
  - A host whose SNMP description shows a Proxmox kernel, but whose type is set to something else, now gets a warning to switch its type to Proxmox VE.

### Fixed
- Proxmox interface types now match the rest of netctl: `ethernet`, `lag`, `bridge` and `l2vlan`.

## 0.0.7 — 2026-12-21

### Added
- **Proxmox VE** (`kind = "proxmox"`), monitored through the Proxmox API on port 8006 with an API token (`api_token = "user@realm!tokenid=secret"`; the PVEAuditor role is enough to monitor).
  - Host details: CPU model, Proxmox version, uptime, CPU, memory, swap, root filesystem, every active storage, and network interfaces (bridges, bonds, VLANs) with their addresses. A cluster shows each node, and offline nodes raise warnings.
  - A **VMs** tab lists every VM and container with status, CPU, memory, disk, uptime, network totals and tags. It has a filter and a column chooser. You can Start, Shut down, Reboot or Stop a guest from there.
  - **Configuration backups** capture storage, cluster options, each node's network, DNS and hosts, and every guest's configuration as one JSON document.
  - Optional SSH gives quick commands such as `qm list`, `pct list` and `pvecm status`. Optional SNMP (net-snmp on the host) adds interface traffic graphs.
- **Acknowledge alerts.** Every alert has an "Acknowledge…" button and an optional note. Acknowledged alerts leave the active list, the dashboard count and the device badges, and appear under "Acknowledged" with who, when and the note. An acknowledgement ends when the alert clears, so a returning problem shows up again. A warning that turns critical also comes back. Acknowledging and unacknowledging are recorded in the event and audit logs.

### Changed
- **Dashboard widgets flow into a masonry layout.** Each widget takes only the height it needs, and shorter widgets fill the space under shorter ones. There are no more gaps from rows lined up to their tallest widget. Drag-to-reorder still works.

### Known limitations
- Without SNMP on the Proxmox host, the overall traffic graph stays empty, because the Proxmox API gives no interface counters.
- Proxmox guest network totals reset when a guest restarts.

## 0.0.6 — 2026-12-20

### Added
- **TP-Link switch CPU and memory.** Read from the TP-Link SNMP MIB (`1.3.6.1.4.1.11863`, 1-minute CPU and memory utilisation). When SNMP doesn't answer, netctl reads `show cpu-utilization` and `show memory-utilization` over SSH instead, so the status page fills in either way.
- **SNMP→SSH fallback** for Cisco and TP-Link switches: if SNMP times out but SSH works, facts, CPU and memory come from the CLI and the device stays up with a warning.
- **Colour-coded command output**, in a MobaXterm-like palette on a dark terminal background: interface names magenta, IP addresses purple, up/connected green, down/disabled red, unassigned yellow, manual/unset/static blue, MAC addresses teal, error lines (`% …`) bold red, `interface …` lines bold magenta, and `!` separators green. Used in the console, the device log buffer, config backups and the audit log.
- **Device Syslog tab**: reads the device's own log buffer over SSH (`show logging` on Cisco, `show logging buffer` on TP-Link, `show log system` on Aruba, `execute log display` on FortiGate, `/var/log` or `journalctl` on Linux-based gear), and lists the syslog messages netctl received from that device. The Logs tab now holds netctl's events for the device.
- **Console quick commands** per device type, and a hint when the device rejects a command (for example, `show interface brief` on IOS suggests `show ip interface brief`).
- **Movable dashboard and device page.** Drag the ⠿ handle (or focus it and use the arrow keys) to reorder the dashboard tiles, the dashboard widgets and the boxes on a device's overview. The order is kept in the browser. "Reset layout" restores the default.
- **Column chooser** on both port tables. Packets, error totals, MAC and PoE start hidden. The choice is remembered.

### Fixed
- When a device rejected a console command, netctl showed only "command failed". It now shows the device's own reply (the `^` marker and the error line) and marks the result as rejected.
- The console trims stray spaces around a command before sending it.

### Known limitations
- Layouts and column choices are stored per browser, not per user on the server.
- The command highlighter works on patterns, so an unusual word can be coloured by mistake. It never changes the text.

## 0.0.5 — 2026-12-20

### Added
- **Syslog receiver** (like LibreNMS syslog): set `syslog_listen = "0.0.0.0:514"` under `[server]` and point devices at netctl. Messages are matched to devices by source address and parsed (RFC 3164, RFC 5424, and Cisco `%FACILITY-SEVERITY-MNEMONIC`). They appear on a new Syslog page (search, level and device filters), in a dashboard widget, and on each device's Logs tab. They are kept for `retention_days`.
- **Devices page** modelled on LibreNMS's device list:
  - Groups: Network, Firewall, Wireless and Server.
  - Filters: status, OS, version, platform and location.
  - Basic and Detail lists. Detail shows a status stripe, hostname, ports/sensors/clients, platform, OS and version, up or down time, location, current traffic, alert count and action buttons.
  - Graph views with a 24-hour graph per device: Bits, CPU, Memory and Temperature.
- **Dashboard widgets:**
  - Top devices by traffic, with 24-hour sparklines.
  - Device summary: devices, ports and health, split into up, down, disabled and total.
  - The device table moved to the Devices page.

### Fixed
- **TP-Link (Omada/JetStream) switches over SSH** failed with "timed out waiting for prompt". netctl now presses Enter as a carriage return, which these CLIs need and every other CLI accepts. It also no longer requires a clean first prompt; these switches print a log line glued to it ("SG2210XMP-M2>#2026-12-19 … Login the CLI …").
- Test connection shows each result on its own line.
- Testing a saved device with blank secret fields now uses its stored credentials, for devices from `netctl.toml` too.

## 0.0.4 — 2026-12-20

### Fixed
- **Cisco backups and commands failed for users at privilege 15** with "timed out waiting for prompt; last output: \"enable\"". netctl could mistake a login-banner line for the prompt and send `enable` when it wasn't needed. It now waits for the banner to finish, asks for a fresh prompt, and only treats the line the cursor is on as a prompt. Users who land on `#` skip `enable`. If `enable` prints nothing, netctl asks for the prompt again instead of timing out.
- A device that asks for an enable password when none is set now says so, rather than sending an empty password.

### Changed
- **Test connection reports SSH separately.** It now logs in over SSH on its own and shows "SSH: logged in, privileged prompt Switch#" or the exact failure, even when SNMP or the API supplied the poll data.
- **Clearer SSH login errors.** netctl asks the server which login methods it accepts. The error names what was tried and what the server accepts, e.g. "tried password; the server accepts public key, keyboard-interactive". It also says when no password or key is set.
- Keyboard-interactive login answers a "Username:" prompt with the username (some AAA setups ask again) and other prompts with the password.

## 0.0.3 — 2026-12-19

LibreNMS-style device detail and dashboards.

### Added
- **Device overview like LibreNMS:** system table (system name, address, hardware, OS, serial, SNMP object ID, contact, location, device added, last polled, uptime), overall traffic graph with in above and out below the axis, port summary (total, up, down, disabled) with every port listed, a 90-day availability bar with % reachable, processor and memory graphs with a bar per CPU core and memory pool, storage bars, health badges (temperature, fans, power, voltage), PoE use, active alerts and recent events.
- **CPU, memory and traffic sparklines** in every device page header.
- **New device tabs:** Graphs (traffic, packets, errors, CPU, memory, clients and availability, each shown at all nine ranges at once and large for the one you pick), Health (every sensor with a 24-hour trend; click for its history), VLANs, Inventory (chassis, modules, PSUs, fans and transceivers as a tree), ARP table, Alerts and Logs. Tabs with nothing to show are hidden.
- **Detailed ports table:** status, last change, speed, duplex, VLAN, in/out rate, packets per second, error rate, error totals, media type, MAC, IP and PoE; sortable columns and an up/down/disabled/with-errors filter. Port graphs now include packets and errors.
- **Ports page** listing every port of every device, and an **Alerts page**.
- **Dashboard widgets:** availability map (a tile per device), busiest devices by CPU, memory use, top ports by traffic, active alerts.
- **Graph ranges** 6 h, 24 h, 48 h, 1 week, 2 weeks, 1 month, 2 months, 1 year and 2 years, plus a custom From/To. The time axis now covers the whole range you picked.
- **Built-in alert rules,** checked on every poll: device unreachable, a processor or memory pool at 90%+, storage at 90% (warning) or 95% (critical), a sensor in warning or critical state, a managed AP or switch offline, PoE draw at 90% of budget. Each alert logs an event when it starts and when it clears.
- **More SNMP data:** sysContact and sysLocation; per-core CPU (Cisco, Fortinet, HOST-RESOURCES); memory pools (Cisco, Fortinet, HOST-RESOURCES); storage; ENTITY-SENSOR, Cisco entity sensor and environment monitor, Fortinet hardware and LM-SENSORS readings; PoE status and budget; ENTITY-MIB inventory; VLAN names (Q-BRIDGE, Cisco VTP); ARP; port type, duplex, last change and unicast packet counters. Inventory and VLANs are refreshed every 6 hours.
- **Long-term history:** completed hours are rolled up into hourly tables kept for `history_days` (default 730), so graphs reach back 2 years and availability 90 days while raw samples still expire after `retention_days`. Long graphs are thinned to about 600 points.
- API: `/api/devices/{name}/traffic`, `/availability`, `/sensor`, `/sparks`, `/api/ports`, `/api/alerts`; series endpoints accept `from`/`to` (unix seconds) as well as `hours`.

### Changed
- Uptime comes from the host (HOST-RESOURCES `hrSystemUptime`) when the device reports it, so it no longer resets when only the SNMP agent restarts.
- The database is upgraded in place on first start (new tables and packet columns); "device added" for existing devices is their oldest stored sample.

### Known limitations
- Alert thresholds are fixed; custom rules and notifications (email, Slack) are not there yet.
- Sensor thresholds come from the device's own status; netctl does not set its own limits per sensor.
- Hourly history starts when 0.0.3 first runs, plus whatever raw samples (up to `retention_days`) were already stored.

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
