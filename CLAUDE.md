# netctl

Self-hosted Rust app that monitors and controls network gear. Public repo.
Read [HANDOFF.md](HANDOFF.md) before larger work: current status, why things are the way they are, next steps.

## Rules

- Work on a branch and open a PR. **Anthony merges, never Claude.**
- **Merging a new `version` in `Cargo.toml` to `main` publishes a release.** Change it only when asked to prepare a release, together with `Cargo.lock` and `CHANGELOG.md`.
- Never commit, print or open `data/` or `netctl.toml`: they hold the encryption key, device logins and backups.
- Don't run `cargo fmt`: the code doesn't use the standard format, so it would change hundreds of places.
- The dashboard in `web/` is plain JS and CSS, with no framework or npm. It is embedded in the program, so rebuild after editing it.
- A fix for risky logic gets a unit test next to the code.
- Say what was only unit-tested and what was seen on real devices.

## Checks

- `cargo test --locked`
- `node --check web/app.js` after editing the dashboard (syntax only; it has no tests)
