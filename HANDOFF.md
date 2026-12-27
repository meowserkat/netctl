# netctl handoff

> Moved out of `claude-projects` on 2026-12-27. `netctl\data` below is the data folder of the old source copy, `E:\CLAUDE\claude-projects\netctl\data`.

Written 2026-12-26, updated 2026-12-27, from the "Network Control" project chat. Reference docs are in
[README.md](README.md) (install, settings, source layout) and [CHANGELOG.md](CHANGELOG.md) (every
version, with known limitations). This file covers why things are the way they are, and what's left.

**Goal:** one self-hosted Rust app that controls network gear like Cisco DNA Center and shows it like LibreNMS.
**Repo:** `meowserkat/netctl` (public).

## Current status

- **0.0.16 is released and installed** (2026-12-27), and all netctl work is merged. It fixes the findings of a full code audit (PRs 1 and 2; details in the changelog).
- Anthony backed up all devices in the installed 0.0.16 and reported that every backup worked. The other 0.0.16 fixes have only unit tests, or no test of their own, and haven't been seen on real gear.
- 53 unit tests. CI also installs, signs in, updates and uninstalls on real Windows and Linux runners.
- **Seen working on real gear (2026-12-25, source build):**
  - Cisco C9200CX: SNMP, and a complete backup over SSH
  - TP-Link SG2210XMP-M2: SNMP status, ports and traffic, and a complete backup over SSH
  - Proxmox: API and SSH, all VMs listed, backup
  - OPNsense 26.7: API, firewall rules listed, backup
  - Omada EAP772: SNMP
- **Only tested in a simulated lab:** FortiGate, Omada controller, Aruba Instant, and turning OPNsense rules on or off. The Raspberry Pi build has never run on a Pi.
- **New look checked** (2026-12-25) in light mode, at phone size and with a week of history. It works; the flaws found are under Next steps.

## Architecture decisions

| Decision | Why / what to keep in mind |
|---|---|
| Single Rust binary: axum, SQLite (bundled), dashboard embedded from `web/` | Nothing else to install. Rebuild after editing `web/`. |
| Dashboard is plain JS, CSS and SVG, with no framework or npm build | EvilCharts and BoardUI need React, so their look was rebuilt by hand (credits in `THIRD-PARTY.md`). |
| `Driver` trait per vendor, wrapped by `Node` (`src/drivers/mod.rs`) | `Node` merges vendor and SNMP data. Actions try vendor API, then SSH CLI, then SNMP SET; a driver returns `Unsupported` to pass one on. |
| SSH uses an interactive shell with a `Dialect` per CLI family (`src/ssh.rs`) | Sends CR, not LF (TP-Link ignores LF). Skips `enable` if the prompt is already `#`. Waits for the login banner to settle. |
| Device credentials are AES-256-GCM encrypted in `data/devices.toml` | Key is `data/master.key`, or derived from `NETCTL_MASTER_PASSWORD`. Losing or switching the key means re-entering credentials. Secrets never go back to the browser. |
| Changing a device's address requires re-entering its secrets | Stops saved passwords being sent to another host. Web input can't use `{ file }` or `{ env }` secrets, for the same reason. |
| SSH host keys pinned on first connect (`data/known_hosts.json`) | A changed key is refused until its entry is deleted. |
| Raw samples kept 30 days, hourly rollups 2 years | Gives long graphs with a small database. Latest results are also kept in memory for speed. |
| Backups live in SQLite; retention by count and by age | The newest is always kept. Partial configs are rejected, not saved. |
| SNMP asks for 10 rows per request (`BULK_ROWS` in `src/snmp.rs`) | 30 made a TP-Link SG2210XMP-M2 stop answering SNMP for a minute or more. |
| TP-Link model and firmware come over SSH, kept for 6 hours | The switch doesn't give them over SNMP, and logging in on every poll is wasteful. |
| One dashboard password, plain HTTP | Installers listen on this computer only by default. Use a TLS reverse proxy beyond that. |
| Repo is public (decided 2026-12-26; replaces the 2026-12-22 choice to keep it private) | Downloads need no GitHub sign-in. |

## Working rules

- Versions are 0.0.x. Every release gets a `CHANGELOG.md` entry.
- **Merging a new `version` in `Cargo.toml` to `main` publishes a release** through `.github/workflows/netctl-release.yml`. Update `Cargo.lock` too, because CI builds with `--locked`.
- If publishing stops halfway, run the workflow again before merging anything else. It publishes until the title of `netctl-latest` shows the version in `Cargo.toml`, so don't edit that title by hand.
- Work on a branch and open a PR. Anthony merges.
- Never commit `data/` or `netctl.toml`. Both are gitignored; `data/` holds the encryption key and backups.

Run from source on Windows (PowerShell):

```powershell
cd E:\CLAUDE\netctl
cargo test
cargo run --release -- serve    # uses .\data
```

The installed version is a separate Windows service with its data in `C:\ProgramData\netctl\data`. If it is
using port 8080, stop it first (`Stop-Service netctl` in an administrator terminal).

## Next steps

1. **In the installed netctl** (it keeps its own settings and history, separate from `netctl\data`):
   - Enter the new OPNsense API key, if not done. An HTTP 401 warning means it's missing.
   - Backups made before 0.0.11, and Proxmox backups made before 0.0.16, could be incomplete. The Omada EAP772 can't be backed up.
   - Look through its audit log for passwords in quotes typed in commands: versions before 0.0.16 didn't hide those, and before 0.0.11 none were hidden. The log in `netctl\data` was checked on 2026-12-25 and has none.
2. **Flaws found in the new look.** Anthony chose to leave them for now (2026-12-25):
   - Pages open partway down: nothing resets the scroll position when switching pages. This is the one real bug.
   - The menu highlights "Overview" when editing a device, and nothing on device pages. Both should highlight "Devices".
   - On phones: the last column of Device summary is cut off by about 15 px, "Reboot…" wraps to its own line, and the widgets' narrower/wider buttons show but do nothing.
   - On phones, the device and VM tables scroll sideways, with the VM power buttons far to the right, and the Graphs tab puts nine previews before the main graph.
   - The "2 years" preview on the Graphs tab sits alone on a second row at some widths.
3. **Small points left from the audit** (2026-12-27), none urgent:
   - Two ports with the same name on one device mix their counters.
   - One slow device delays the whole poll round, which matters only with a short poll interval.
   - Behind a reverse proxy, 20 wrong passwords block everyone for a minute.
   - CI runs the unit tests only on Linux, and its actions are pinned by version tag, not by commit.
   - Unconfirmed: OPNsense may answer "failed" to a rule change while netctl shows success; FortiGate backups may look changed every time; Linux memory alerts may count cache as used.

Known gaps, none requested yet: email/Slack alerts and editable thresholds, user accounts, built-in HTTPS,
renaming devices, creating or editing firewall rules, layouts saved on the server, a signed Windows
installer, and replacing `chrono` (unmaintained, RUSTSEC-2026-0543).
