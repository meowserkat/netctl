//! HTTP API + embedded single-page dashboard.

use crate::engine::Engine;
use crate::model::Action;
use crate::store::now;
use axum::body::Body;
use axum::extract::{ConnectInfo, Path, Query, Request, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use rust_embed::RustEmbed;
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::{BTreeMap, HashMap};
use std::net::{IpAddr, SocketAddr};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

#[derive(RustEmbed)]
#[folder = "web/"]
struct Assets;

#[derive(Clone)]
pub struct AppState {
    pub engine: Arc<Engine>,
    pub token: Option<String>,
    pub limiter: Arc<LoginLimiter>,
}

type Res = Result<Response, ApiError>;

pub struct ApiError(StatusCode, String);

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        (self.0, Json(json!({ "error": self.1 }))).into_response()
    }
}

impl From<anyhow::Error> for ApiError {
    fn from(e: anyhow::Error) -> Self {
        let msg = format!("{e:#}");
        let code = if msg.starts_with("unknown device") { StatusCode::NOT_FOUND } else { StatusCode::BAD_GATEWAY };
        ApiError(code, msg)
    }
}

fn ok(v: impl serde::Serialize) -> Res {
    Ok(Json(v).into_response())
}

pub fn router(state: AppState) -> Router {
    let api = Router::new()
        .route("/summary", get(summary))
        .route("/devices", get(devices).post(add_device))
        .route("/test-device", post(test_device))
        .route("/devices/{name}", get(device).put(update_device).delete(delete_device))
        .route("/devices/{name}/settings", get(device_settings))
        .route("/devices/{name}/poll", post(poll))
        .route("/devices/{name}/series", get(series))
        .route("/devices/{name}/port", get(port_series))
        .route("/devices/{name}/traffic", get(traffic))
        .route("/devices/{name}/availability", get(availability))
        .route("/devices/{name}/sensor", get(sensor_series))
        .route("/devices/{name}/sparks", get(sparks))
        .route("/devices/{name}/devicelog", get(device_log))
        .route("/ports", get(all_ports))
        .route("/alerts", get(alerts))
        .route("/alerts/ack", post(ack_alert))
        .route("/syslog", get(syslog))
        .route("/devices/{name}/actions", post(action))
        .route("/devices/{name}/backups", get(device_backups).post(backup_now))
        .route("/backups", get(all_backups))
        .route("/backups/run-all", post(backup_all))
        .route("/backups/{id}", get(backup).delete(delete_backup))
        .route("/backups/{id}/download", get(download_backup))
        .route("/backups/{id}/diff", get(diff_backup))
        .route("/topology", get(topology))
        .route("/events", get(events))
        .route("/audit", get(audit))
        .fallback(|| async { ApiError(StatusCode::NOT_FOUND, "no such API endpoint".into()) })
        .layer(middleware::from_fn_with_state(state.clone(), auth));
    Router::new().nest("/api", api).fallback(static_file).with_state(state)
}

/// Slows down guessing of the API token: after too many wrong tokens an address has to wait.
#[derive(Default)]
pub struct LoginLimiter(Mutex<HashMap<IpAddr, (u32, Instant)>>);

impl LoginLimiter {
    const TRIES: u32 = 20;
    const WINDOW: Duration = Duration::from_secs(60);

    fn blocked(&self, ip: IpAddr) -> bool {
        self.0.lock().unwrap().get(&ip).is_some_and(|(n, at)| *n >= Self::TRIES && at.elapsed() < Self::WINDOW)
    }

    fn failed(&self, ip: IpAddr) {
        let mut m = self.0.lock().unwrap();
        m.retain(|_, (_, at)| at.elapsed() < Self::WINDOW);
        let e = m.entry(ip).or_insert((0, Instant::now()));
        e.0 += 1;
        if e.0 == Self::TRIES {
            e.1 = Instant::now();
            tracing::warn!("{ip}: {} wrong API tokens in a minute; refusing it for a minute", Self::TRIES);
        }
    }
}

async fn auth(State(st): State<AppState>, req: Request, next: Next) -> Response {
    if let Err(e) = authorize(&st, &req) {
        return e.into_response();
    }
    let mut r = next.run(req).await;
    r.headers_mut().insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    r.headers_mut().insert(header::X_CONTENT_TYPE_OPTIONS, HeaderValue::from_static("nosniff"));
    r
}

/// Whether a Host header names this server by address or by a name that only exists on a
/// local network. Anyone can point a public name at a private address (DNS rebinding).
fn is_local_host(host: &str) -> bool {
    let Ok(a) = host.parse::<axum::http::uri::Authority>() else { return false };
    let h = a.host().trim_matches(['[', ']']).to_ascii_lowercase();
    !h.contains('.') || h.parse::<IpAddr>().is_ok() || [".local", ".localhost", ".lan", ".internal", ".home.arpa"].iter().any(|s| h.ends_with(s))
}

fn authorize(st: &AppState, req: &Request) -> Result<(), ApiError> {
    let hdr = |n: header::HeaderName| req.headers().get(n).and_then(|v| v.to_str().ok());
    if st.token.is_none() && hdr(header::HOST).is_some_and(|h| !is_local_host(h)) {
        return Err(ApiError(StatusCode::FORBIDDEN, "without a password, netctl only answers on its IP address or a local name; use one of those, or remove allow_no_auth from netctl.toml".into()));
    }
    match &st.token {
        Some(tok) => {
            let ip = req.extensions().get::<ConnectInfo<SocketAddr>>().map(|c| c.0.ip().to_canonical());
            if ip.is_some_and(|ip| st.limiter.blocked(ip)) {
                return Err(ApiError(StatusCode::TOO_MANY_REQUESTS, "too many wrong API tokens; try again in a minute".into()));
            }
            let given = hdr(header::AUTHORIZATION).and_then(|v| v.strip_prefix("Bearer "));
            if !constant_time_eq(given.unwrap_or("").as_bytes(), tok.as_bytes()) {
                // Opening the page before signing in sends no token; that isn't a guess.
                if let (Some(ip), Some(_)) = (ip, given) {
                    st.limiter.failed(ip);
                }
                return Err(ApiError(StatusCode::UNAUTHORIZED, "missing or wrong API token".into()));
            }
        }
        // Without a token, any web page open in a browser on this network could send
        // commands here. Browsers name the page's origin; only accept our own.
        None if !req.method().is_safe() => {
            if let Some(origin) = hdr(header::ORIGIN) {
                let from = origin.split_once("://").map(|(_, h)| h).unwrap_or(origin);
                if hdr(header::HOST).is_none_or(|h| !h.eq_ignore_ascii_case(from)) {
                    return Err(ApiError(StatusCode::FORBIDDEN, "request from another web site refused".into()));
                }
            }
        }
        None => {}
    }
    Ok(())
}

fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

async fn static_file(uri: axum::http::Uri, req_headers: HeaderMap) -> Response {
    let path = uri.path().trim_start_matches('/');
    let path = if path.is_empty() { "index.html" } else { path };
    match Assets::get(path).or_else(|| Assets::get("index.html")) {
        Some(f) => {
            let mime = mime_guess::from_path(if Assets::get(path).is_some() { path } else { "index.html" }).first_or_octet_stream();
            // Browsers keep the files but ask each time whether they changed, so an upgrade shows
            // up at once and a page load doesn't transfer them again.
            let hash: String = f.metadata.sha256_hash()[..12].iter().map(|b| format!("{b:02x}")).collect();
            let etag = format!("\"{hash}\"");
            let same = req_headers.get(header::IF_NONE_MATCH).and_then(|v| v.to_str().ok()).is_some_and(|v| v.contains(&etag));
            let mut r = Response::new(if same {
                Body::empty()
            } else {
                match f.data {
                    std::borrow::Cow::Borrowed(b) => Body::from(b),
                    std::borrow::Cow::Owned(b) => Body::from(b),
                }
            });
            if same {
                *r.status_mut() = StatusCode::NOT_MODIFIED;
            }
            r.headers_mut().insert(header::ETAG, HeaderValue::from_str(&etag).unwrap());
            r.headers_mut().insert(header::CACHE_CONTROL, HeaderValue::from_static("no-cache"));
            r.headers_mut().insert(header::REFERRER_POLICY, HeaderValue::from_static("no-referrer"));
            r.headers_mut().insert(header::CONTENT_TYPE, HeaderValue::from_str(mime.as_ref()).unwrap());
            r.headers_mut().insert("X-Content-Type-Options", HeaderValue::from_static("nosniff"));
            r.headers_mut().insert(
                "Content-Security-Policy",
                HeaderValue::from_static("default-src 'self'; style-src 'self'; img-src 'self' data:; object-src 'none'; base-uri 'none'; form-action 'self'; frame-ancestors 'none'"),
            );
            r
        }
        None => StatusCode::NOT_FOUND.into_response(),
    }
}

// ----------------------------------------------------------------------------------------

fn device_row(st: &AppState, name: &str) -> anyhow::Result<Value> {
    let node = st.engine.node(name)?;
    let s = st.engine.store.state(name)?;
    let snap = s.as_ref().and_then(|s| s.snapshot.as_ref());
    let ports_up = snap.map(|s| s.interfaces.iter().filter(|i| i.oper_up == Some(true)).count());
    let ports = snap.map(|s| s.interfaces.len());
    let traffic_bps = match snap {
        Some(sn) if s.as_ref().is_some_and(|s| s.ok) => {
            let rates = st.engine.store.current_rates(name)?;
            Some(traffic_ports(sn).iter().filter_map(|p| rates.get(p)).map(|r| r.in_bps + r.out_bps).sum::<f64>())
        }
        _ => None,
    };
    Ok(json!({
        "traffic_bps": traffic_bps,
        "sensors": snap.map(|s| s.sensors.len()),
        "sensors_alert": snap.map(|s| s.sensors.iter().filter(|x| x.status == "warning" || x.status == "critical").count()),
        "vlans": snap.map(|s| s.vlans.len()),
        "last_up": st.engine.store.last_up(name)?,
        "alerts": st.engine.store.alerts(Some(name))?.iter().filter(|a| !a.acked()).count(),
        "name": name,
        "kind": node.cfg.kind,
        "host": node.cfg.host,
        "site": node.cfg.site,
        "tags": node.cfg.tags,
        "capabilities": node.capabilities(),
        "status": match &s { None => "pending", Some(s) if s.ok => "up", Some(_) => "down" },
        "last_poll": s.as_ref().map(|s| s.ts),
        "error": s.as_ref().and_then(|s| s.error.clone()),
        "facts": snap.map(|s| &s.facts),
        "ports": ports, "ports_up": ports_up,
        "managed": snap.map(|s| s.managed.len()),
        "managed_online": snap.map(|s| s.managed.iter().filter(|m| m.online == Some(true)).count()),
        "clients": snap.map(|s| s.clients.len()),
        "warnings": snap.map(|s| &s.warnings),
        "last_backup": st.engine.store.last_backup_ts(name)?,
        "editable": st.engine.is_app_device(name),
    }))
}

async fn summary(State(st): State<AppState>) -> Res {
    let mut up = 0;
    let mut down = 0;
    let mut pending = 0;
    let (mut ports, mut ports_up, mut managed, mut managed_on, mut clients) = (0, 0, 0, 0, 0);
    let (mut ports_down, mut ports_disabled, mut sensors, mut sensors_ok, mut sensors_alert) = (0, 0, 0, 0, 0);
    for name in st.engine.names() {
        let s = st.engine.store.state(&name)?;
        match &s {
            None => pending += 1,
            Some(s) if !s.ok => down += 1,
            Some(_) => up += 1,
        }
        let reachable = s.as_ref().is_some_and(|s| s.ok);
        if let Some(sn) = s.as_ref().and_then(|s| s.snapshot.as_ref()) {
            ports += sn.interfaces.len();
            for i in &sn.interfaces {
                // Ports of an unreachable device count as down, as in LibreNMS.
                if i.admin_up == Some(false) {
                    ports_disabled += 1;
                } else if reachable && i.oper_up == Some(true) {
                    ports_up += 1;
                } else {
                    ports_down += 1;
                }
            }
            sensors += sn.sensors.len();
            sensors_ok += sn.sensors.iter().filter(|x| x.status == "ok").count();
            sensors_alert += sn.sensors.iter().filter(|x| x.status == "warning" || x.status == "critical").count();
            if reachable {
                managed += sn.managed.len();
                managed_on += sn.managed.iter().filter(|m| m.online == Some(true)).count();
                clients += sn.clients.len();
            }
        }
    }
    let alerts = active_alerts(&st)?;
    ok(json!({
        "devices": st.engine.names().len(), "up": up, "down": down, "pending": pending,
        "ports": ports, "ports_up": ports_up, "ports_down": ports_down, "ports_disabled": ports_disabled,
        "sensors": sensors, "sensors_ok": sensors_ok, "sensors_alert": sensors_alert,
        "syslog": st.engine.cfg.server.syslog_listen.is_some(),
        "managed": managed, "managed_online": managed_on,
        "clients": clients, "version": env!("CARGO_PKG_VERSION"),
        "alerts_critical": alerts.iter().filter(|a| !a.acked() && a.severity == "critical").count(),
        "alerts_warning": alerts.iter().filter(|a| !a.acked() && a.severity != "critical").count(),
        "alerts_acked": alerts.iter().filter(|a| a.acked()).count(),
        "events": st.engine.store.events(None, 15)?,
    }))
}

async fn devices(State(st): State<AppState>) -> Res {
    let rows: Vec<Value> = st.engine.names().iter().map(|n| device_row(&st, n)).collect::<anyhow::Result<_>>()?;
    ok(rows)
}

async fn device(State(st): State<AppState>, Path(name): Path<String>) -> Res {
    let mut row = device_row(&st, &name)?;
    let s = st.engine.store.state(&name)?;
    let rates = st.engine.store.current_rates(&name)?;
    if let Some(snap) = s.as_ref().and_then(|s| s.snapshot.as_ref()) {
        let ifs: Vec<Value> = snap
            .interfaces
            .iter()
            .map(|i| {
                let mut v = serde_json::to_value(i).unwrap();
                if let Some(r) = rates.get(&i.name) {
                    put_rates(&mut v, r);
                }
                v
            })
            .collect();
        row["interfaces"] = json!(ifs);
        row["neighbors"] = json!(snap.neighbors);
        row["managed_devices"] = json!(snap.managed);
        row["client_list"] = json!(snap.clients);
        row["firewall_rules"] = json!(snap.firewall_rules);
        row["sources"] = json!(snap.sources);
        row["processors"] = json!(snap.processors);
        row["mempools"] = json!(snap.mempools);
        row["storage"] = json!(snap.storage);
        row["sensors"] = json!(snap
            .sensors
            .iter()
            .map(|x| {
                let mut v = serde_json::to_value(x).unwrap();
                v["key"] = json!(crate::store::sensor_key(x));
                v
            })
            .collect::<Vec<_>>());
        row["vlans"] = json!(snap.vlans);
        row["inventory"] = json!(snap.inventory);
        row["arp"] = json!(snap.arp);
        row["poe"] = json!(snap.poe);
        row["guests"] = json!(snap.guests);
    }
    row["first_seen"] = json!(st.engine.store.first_seen(&name)?);
    row["alerts"] = json!(st.engine.store.alerts(Some(&name))?);
    let policy = st.engine.backup_policy(&name);
    row["backup_policy"] = json!({
        "enabled": policy.enabled,
        "interval_hours": policy.interval_hours,
        "at": policy.at,
        "keep_last": policy.keep_last,
        "max_age_days": policy.max_age_days,
    });
    ok(row)
}

async fn add_device(State(st): State<AppState>, Json(v): Json<Value>) -> Res {
    let name = st.engine.add_device(v, "web").await.map_err(bad_request)?;
    ok(json!({"name": name}))
}

async fn update_device(State(st): State<AppState>, Path(name): Path<String>, Json(v): Json<Value>) -> Res {
    st.engine.update_device(&name, v, "web").await.map_err(bad_request)?;
    ok(json!({"name": name}))
}

async fn delete_device(State(st): State<AppState>, Path(name): Path<String>) -> Res {
    st.engine.delete_device(&name, "web").await.map_err(bad_request)?;
    ok(json!({"deleted": name}))
}

async fn device_settings(State(st): State<AppState>, Path(name): Path<String>) -> Res {
    let settings = st.engine.device_settings(&name)?;
    ok(json!({"settings": settings, "editable": st.engine.is_app_device(&name)}))
}

#[derive(Deserialize)]
struct TestQ {
    existing: Option<String>,
}

async fn test_device(State(st): State<AppState>, Query(q): Query<TestQ>, Json(v): Json<Value>) -> Res {
    let (poll, ssh) = match st.engine.test_device(v, q.existing.as_deref()).await {
        Ok(r) => r,
        Err(e) => return ok(json!({"ok": false, "error": format!("{e:#}")})),
    };
    let ssh = ssh.map(|r| match r {
        Ok(m) => json!({"ok": true, "detail": m}),
        Err(e) => json!({"ok": false, "detail": format!("{e:#}")}),
    });
    match poll {
        Ok(s) => ok(json!({
            "ssh": ssh,
            "ok": true,
            "sources": s.sources,
            "hostname": s.facts.hostname,
            "model": s.facts.model,
            "version": s.facts.os_version,
            "interfaces": s.interfaces.len(),
            "neighbors": s.neighbors.len(),
            "managed": s.managed.len(),
            "clients": s.clients.len(),
            "warnings": s.warnings,
        })),
        Err(e) => ok(json!({"ok": false, "error": format!("{e:#}"), "ssh": ssh})),
    }
}

fn bad_request(e: anyhow::Error) -> ApiError {
    ApiError(StatusCode::BAD_REQUEST, format!("{e:#}"))
}

async fn poll(State(st): State<AppState>, Path(name): Path<String>) -> Res {
    st.engine.poll_one(&name).await?;
    ok(device_row(&st, &name)?)
}

#[derive(Deserialize)]
struct RangeQ {
    hours: Option<i64>,
    /// Unix seconds; `from`/`to` override `hours`.
    from: Option<i64>,
    to: Option<i64>,
    #[serde(rename = "if")]
    ifname: Option<String>,
    key: Option<String>,
    days: Option<i64>,
}

impl RangeQ {
    fn range(&self) -> (i64, i64) {
        let to = self.to.unwrap_or_else(now).clamp(0, now() + 60);
        let from = self.from.unwrap_or_else(|| to - self.hours.unwrap_or(24).clamp(1, 24 * 800) * 3600);
        let from = from.clamp(to - 800 * 86400, to);
        (from, to.max(from + 60))
    }
}

async fn series(State(st): State<AppState>, Path(name): Path<String>, Query(q): Query<RangeQ>) -> Res {
    st.engine.node(&name)?;
    let (from, to) = q.range();
    ok(st.engine.store.dev_series(&name, from, to)?)
}

async fn port_series(State(st): State<AppState>, Path(name): Path<String>, Query(q): Query<RangeQ>) -> Res {
    st.engine.node(&name)?;
    let ifname = q.ifname.clone().ok_or(ApiError(StatusCode::BAD_REQUEST, "missing ?if=".into()))?;
    let (from, to) = q.range();
    ok(st.engine.store.port_rates(&name, &ifname, from, to)?)
}

/// Ports that count towards a device's overall traffic: physical and radio interfaces,
/// not loopbacks, VLAN/virtual interfaces, tunnels or LAGs (their members are counted).
fn traffic_ports(snap: &crate::model::Snapshot) -> Vec<String> {
    snap.interfaces
        .iter()
        .filter(|i| matches!(i.if_type.as_deref(), None | Some("ethernet" | "wifi" | "ppp" | "other")))
        .filter(|i| {
            let n = i.name.to_lowercase();
            !(n.starts_with("lo") || n.starts_with("vlan") || n.starts_with("null") || n.starts_with("tunnel"))
        })
        .map(|i| i.name.clone())
        .collect()
}

async fn traffic(State(st): State<AppState>, Path(name): Path<String>, Query(q): Query<RangeQ>) -> Res {
    st.engine.node(&name)?;
    let (from, to) = q.range();
    let ports = st.engine.store.state(&name)?.and_then(|s| s.snapshot.clone()).map(|s| traffic_ports(&s)).unwrap_or_default();
    ok(st.engine.store.traffic(&name, &ports, from, to)?)
}

async fn availability(State(st): State<AppState>, Path(name): Path<String>, Query(q): Query<RangeQ>) -> Res {
    st.engine.node(&name)?;
    ok(st.engine.store.availability(&name, q.days.unwrap_or(90).clamp(1, 730))?)
}

async fn sensor_series(State(st): State<AppState>, Path(name): Path<String>, Query(q): Query<RangeQ>) -> Res {
    st.engine.node(&name)?;
    let key = q.key.clone().ok_or(ApiError(StatusCode::BAD_REQUEST, "missing ?key=".into()))?;
    let (from, to) = q.range();
    ok(st.engine.store.sensor_series(&name, &key, from, to, crate::store::MAX_POINTS)?)
}

/// Small 24-hour series for header sparklines and the health list, in one request.
async fn sparks(State(st): State<AppState>, Path(name): Path<String>, Query(q): Query<RangeQ>) -> Res {
    st.engine.node(&name)?;
    let (from, to) = q.range();
    let store = &st.engine.store;
    let dev = store.dev_series(&name, from, to)?;
    let snap = store.state(&name)?.and_then(|s| s.snapshot.clone());
    let ports = snap.as_deref().map(traffic_ports).unwrap_or_default();
    let thin = |v: Vec<(i64, f64)>| -> Vec<(i64, f64)> {
        let step = v.len().div_ceil(60).max(1);
        v.chunks(step).map(|c| (c[c.len() - 1].0, c.iter().map(|p| p.1).sum::<f64>() / c.len() as f64)).collect()
    };
    let traffic: Vec<(i64, f64)> = store.traffic(&name, &ports, from, to)?.into_iter().map(|p| (p.ts, p.in_bps + p.out_bps)).collect();
    let mut sensors = BTreeMap::new();
    for x in snap.as_ref().map(|s| &s.sensors[..]).unwrap_or_default() {
        if x.value.is_some() {
            let k = crate::store::sensor_key(x);
            let v: Vec<(i64, f64)> = store.sensor_series(&name, &k, from, to, 60)?.into_iter().map(|p| (p.ts, p.v)).collect();
            sensors.insert(k, v);
        }
    }
    ok(json!({
        "cpu": thin(dev.iter().filter_map(|p| p.cpu.map(|v| (p.ts, v))).collect()),
        "mem": thin(dev.iter().filter_map(|p| p.mem.map(|v| (p.ts, v))).collect()),
        "traffic": thin(traffic),
        "sensors": sensors,
    }))
}

/// Every port of every device, with current rates (the global Ports page).
async fn all_ports(State(st): State<AppState>) -> Res {
    let mut out = Vec::new();
    for name in st.engine.names() {
        let Some(snap) = st.engine.store.state(&name)?.and_then(|s| s.snapshot.clone()) else { continue };
        let rates = st.engine.store.current_rates(&name)?;
        for i in &snap.interfaces {
            let mut v = serde_json::to_value(i).unwrap();
            v["device"] = json!(name);
            if let Some(r) = rates.get(&i.name) {
                put_rates(&mut v, r);
            }
            out.push(v);
        }
    }
    ok(out)
}

fn put_rates(v: &mut Value, r: &crate::store::RatePoint) {
    v["in_bps"] = json!(r.in_bps);
    v["out_bps"] = json!(r.out_bps);
    v["in_pps"] = json!(r.in_pps);
    v["out_pps"] = json!(r.out_pps);
    v["in_err_rate"] = json!(r.in_err);
    v["out_err_rate"] = json!(r.out_err);
}

fn active_alerts(st: &AppState) -> anyhow::Result<Vec<crate::store::ActiveAlert>> {
    let names: std::collections::BTreeSet<String> = st.engine.names().into_iter().collect();
    Ok(st.engine.store.alerts(None)?.into_iter().filter(|a| names.contains(&a.device)).collect())
}

#[derive(Deserialize)]
struct SyslogQ {
    device: Option<String>,
    q: Option<String>,
    /// Show this severity and worse (0 emergency … 7 debug).
    level: Option<u8>,
    limit: Option<i64>,
}

async fn syslog(State(st): State<AppState>, Query(q): Query<SyslogQ>) -> Res {
    let rows = st.engine.store.syslog(q.device.as_deref(), q.level.unwrap_or(7).min(7), q.q.as_deref(), q.limit.unwrap_or(200).clamp(1, 5000))?;
    ok(json!({ "enabled": st.engine.cfg.server.syslog_listen.is_some(), "listen": st.engine.cfg.server.syslog_listen, "messages": rows }))
}

/// Read the device's own log buffer over SSH (on demand, not polled).
async fn device_log(State(st): State<AppState>, Path(name): Path<String>) -> Res {
    let node = st.engine.node(&name)?;
    let Some(cli) = &node.cli else {
        return ok(json!({"ok": false, "error": "SSH is not set up for this device, so its log buffer can't be read."}));
    };
    match tokio::time::timeout(Duration::from_secs(90), cli.device_log()).await {
        Ok(Ok(text)) => ok(json!({"ok": true, "command": cli.dialect.log_command(), "text": text})),
        Ok(Err(e)) => ok(json!({"ok": false, "error": format!("{e:#}")})),
        Err(_) => ok(json!({"ok": false, "error": "timed out reading the log"})),
    }
}

async fn alerts(State(st): State<AppState>) -> Res {
    ok(active_alerts(&st)?)
}

#[derive(Deserialize)]
struct AckReq {
    device: String,
    key: String,
    #[serde(default = "yes")]
    ack: bool,
    #[serde(default)]
    note: String,
}
fn yes() -> bool {
    true
}

async fn ack_alert(State(st): State<AppState>, Json(r): Json<AckReq>) -> Res {
    if r.note.len() > 500 {
        return Err(ApiError(StatusCode::BAD_REQUEST, "note is too long (500 characters at most)".into()));
    }
    let done = st.engine.store.ack_alert(&r.device, &r.key, r.ack, "web", &r.note)?;
    if !done {
        return Err(ApiError(StatusCode::NOT_FOUND, "that alert is no longer active".into()));
    }
    st.engine.store.audit(&r.device, &format!("{} alert {}", if r.ack { "acknowledge" } else { "unacknowledge" }, r.key), true, &r.note, "web")?;
    ok(json!({"ok": true}))
}

async fn action(State(st): State<AppState>, Path(name): Path<String>, Json(a): Json<Action>) -> Res {
    a.validate().map_err(bad_request)?;
    if matches!(a, Action::BackupConfig) {
        let id = st.engine.backup(&name, "manual").await?;
        return ok(json!({"ok": true, "output": format!("backup saved as #{}", id.unwrap_or_default()), "backup_id": id}));
    }
    let r = st.engine.execute(&name, &a, "web").await?;
    // Refresh state after a change so the UI shows the result.
    if a.is_mutating() && r.ok {
        let e = st.engine.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_secs(3)).await;
            let _ = e.poll_one(&name).await;
        });
    }
    ok(r)
}

async fn device_backups(State(st): State<AppState>, Path(name): Path<String>) -> Res {
    st.engine.node(&name)?;
    ok(st.engine.store.list_backups(Some(&name))?)
}

async fn backup_now(State(st): State<AppState>, Path(name): Path<String>) -> Res {
    let id = st.engine.backup(&name, "manual").await?;
    ok(json!({ "backup_id": id }))
}

async fn backup_all(State(st): State<AppState>) -> Res {
    let mut results = BTreeMap::new();
    let mut tasks = Vec::new();
    for name in st.engine.names() {
        let e = st.engine.clone();
        tasks.push((name.clone(), tokio::spawn(async move { e.backup(&name, "manual").await })));
    }
    for (name, t) in tasks {
        let r = match t.await {
            Ok(Ok(id)) => json!({"ok": true, "backup_id": id}),
            Ok(Err(e)) => json!({"ok": false, "error": format!("{e:#}")}),
            Err(e) => json!({"ok": false, "error": e.to_string()}),
        };
        results.insert(name, r);
    }
    ok(results)
}

async fn all_backups(State(st): State<AppState>) -> Res {
    ok(st.engine.store.list_backups(None)?)
}

async fn backup(State(st): State<AppState>, Path(id): Path<i64>) -> Res {
    match st.engine.store.get_backup(id)? {
        Some((meta, content)) => ok(json!({"meta": meta, "content": content})),
        None => Err(ApiError(StatusCode::NOT_FOUND, format!("no backup #{id}"))),
    }
}

async fn delete_backup(State(st): State<AppState>, Path(id): Path<i64>) -> Res {
    let meta = st.engine.store.get_backup(id)?.map(|(m, _)| m);
    if !st.engine.store.delete_backup(id)? {
        return Err(ApiError(StatusCode::NOT_FOUND, format!("no backup #{id}")));
    }
    if let Some(m) = meta {
        st.engine.store.audit(&m.device, &format!("delete backup #{id}"), true, "", "web")?;
    }
    ok(json!({"deleted": id}))
}

async fn download_backup(State(st): State<AppState>, Path(id): Path<i64>) -> Res {
    let Some((meta, content)) = st.engine.store.get_backup(id)? else {
        return Err(ApiError(StatusCode::NOT_FOUND, format!("no backup #{id}")));
    };
    let ext = if content.trim_start().starts_with("<?xml") { "xml" } else if content.trim_start().starts_with('{') { "json" } else { "cfg" };
    let when = chrono::DateTime::from_timestamp(meta.ts, 0).map(|d| d.format("%Y%m%d-%H%M%S").to_string()).unwrap_or_default();
    let safe: String = meta.device.chars().map(|c| if c.is_ascii_alphanumeric() || c == '-' || c == '_' { c } else { '_' }).collect();
    let mut h = HeaderMap::new();
    h.insert(header::CONTENT_TYPE, HeaderValue::from_static("text/plain; charset=utf-8"));
    h.insert(
        header::CONTENT_DISPOSITION,
        HeaderValue::from_str(&format!("attachment; filename=\"{safe}_{when}_{id}.{ext}\"")).unwrap(),
    );
    Ok((h, content).into_response())
}

#[derive(Deserialize)]
struct DiffQ {
    against: Option<i64>,
}

async fn diff_backup(State(st): State<AppState>, Path(id): Path<i64>, Query(q): Query<DiffQ>) -> Res {
    let Some((meta, new)) = st.engine.store.get_backup(id)? else {
        return Err(ApiError(StatusCode::NOT_FOUND, format!("no backup #{id}")));
    };
    let other = match q.against {
        Some(o) => st.engine.store.get_backup(o)?,
        None => {
            let list = st.engine.store.list_backups(Some(&meta.device))?;
            let pos = list.iter().position(|b| b.id == id);
            match pos.and_then(|p| list.get(p + 1)) {
                Some(prev) => st.engine.store.get_backup(prev.id)?,
                None => None,
            }
        }
    };
    let Some((ometa, old)) = other else { return ok(json!({"diff": "", "note": "no earlier backup to compare with"})) };
    let diff = similar::TextDiff::from_lines(&old, &new)
        .unified_diff()
        .context_radius(3)
        .header(&format!("#{} ({})", ometa.id, ometa.ts), &format!("#{} ({})", meta.id, meta.ts))
        .to_string();
    ok(json!({"diff": diff, "from": ometa.id, "to": meta.id}))
}

async fn topology(State(st): State<AppState>) -> Res {
    // Aliases so neighbour names (sysName, hostname, IP) resolve to inventory names.
    let mut alias: HashMap<String, String> = HashMap::new();
    let mut snaps = BTreeMap::new();
    let all = st.engine.all_nodes();
    for (name, node) in &all {
        alias.insert(name.to_lowercase(), name.clone());
        alias.insert(node.cfg.host.to_lowercase(), name.clone());
        if let Some(s) = st.engine.store.state(name)? {
            if let Some(snap) = s.snapshot.clone() {
                if let Some(h) = &snap.facts.hostname {
                    alias.insert(h.to_lowercase(), name.clone());
                    alias.insert(h.split('.').next().unwrap_or(h).to_lowercase(), name.clone());
                }
                snaps.insert(name.clone(), (s.ok, snap));
                continue;
            }
            snaps.insert(name.clone(), (s.ok, Default::default()));
        }
    }
    let resolve = |n: &str, ip: Option<&String>| -> String {
        let l = n.to_lowercase();
        alias
            .get(&l)
            .or_else(|| alias.get(l.split('.').next().unwrap_or(&l)))
            .or_else(|| ip.and_then(|i| alias.get(i)))
            .cloned()
            .unwrap_or_else(|| n.to_string())
    };
    let mut nodes: BTreeMap<String, Value> = BTreeMap::new();
    for (name, node) in &all {
        let status = snaps.get(name).map(|(ok, _)| if *ok { "up" } else { "down" }).unwrap_or("pending");
        nodes.insert(name.clone(), json!({"id": name, "kind": node.cfg.kind, "status": status, "managed": false}));
    }
    let mut edges: BTreeMap<(String, String), Value> = BTreeMap::new();
    let mut add_edge = |a: String, b: String, label: String, proto: &str| {
        if a == b {
            return;
        }
        let key = if a < b { (a.clone(), b.clone()) } else { (b.clone(), a.clone()) };
        edges.entry(key).or_insert(json!({"source": a, "target": b, "label": label, "protocol": proto}));
    };
    for (name, (_, snap)) in &snaps {
        for m in &snap.managed {
            let id = resolve(&m.name, m.ip.as_ref());
            nodes.entry(id.clone()).or_insert(json!({
                "id": id, "kind": m.kind, "status": match m.online { Some(true) => "up", Some(false) => "down", None => "unknown" },
                "managed": true, "parent": name
            }));
            if m.uplink.is_none() {
                add_edge(name.clone(), id, "managed".into(), "controller");
            }
        }
        for n in &snap.neighbors {
            if n.protocol.ends_with("-uplink") {
                let a = resolve(&n.local_port, None);
                let b = resolve(&n.remote_name, n.remote_ip.as_ref());
                nodes.entry(b.clone()).or_insert(json!({"id": b, "kind": null, "status": "unknown", "managed": false, "external": true}));
                add_edge(a, b, n.remote_port.clone().unwrap_or_default(), &n.protocol);
                continue;
            }
            let b = resolve(&n.remote_name, n.remote_ip.as_ref());
            nodes.entry(b.clone()).or_insert(json!({"id": b, "kind": null, "status": "unknown", "managed": false, "external": true}));
            add_edge(
                name.clone(),
                b,
                format!("{} ↔ {}", n.local_port, n.remote_port.clone().unwrap_or_default()),
                &n.protocol,
            );
        }
    }
    ok(json!({"nodes": nodes.into_values().collect::<Vec<_>>(), "edges": edges.into_values().collect::<Vec<_>>()}))
}

#[derive(Deserialize)]
struct EventQ {
    device: Option<String>,
    limit: Option<i64>,
}

async fn events(State(st): State<AppState>, Query(q): Query<EventQ>) -> Res {
    ok(st.engine.store.events(q.device.as_deref(), q.limit.unwrap_or(200).clamp(1, 5000))?)
}

async fn audit(State(st): State<AppState>, Query(q): Query<EventQ>) -> Res {
    ok(st.engine.store.audit_log(q.limit.unwrap_or(200).clamp(1, 5000))?)
}

#[cfg(test)]
mod tests {
    use super::*;
    use tower::ServiceExt;

    fn app(tag: &str, token: Option<&str>) -> Router {
        let dir = std::env::temp_dir().join(format!("netctl-web-{}-{tag}", std::process::id()));
        let cfg = toml::from_str(&format!("[server]\ndata_dir = {:?}\n", dir.display().to_string())).unwrap();
        router(AppState { engine: Engine::new(cfg).unwrap(), token: token.map(String::from), limiter: Default::default() })
    }

    async fn status(app: &Router, method: &str, path: &str, headers: &[(&str, &str)]) -> StatusCode {
        let mut r = Request::builder().method(method).uri(path).extension(ConnectInfo(SocketAddr::from(([192, 0, 2, 9], 1234))));
        for (k, v) in headers {
            r = r.header(*k, *v);
        }
        app.clone().oneshot(r.body(Body::empty()).unwrap()).await.unwrap().status()
    }

    #[tokio::test]
    async fn token_is_required_and_guessing_is_limited() {
        let a = app("token", Some("right"));
        let good = [("authorization", "Bearer right")];
        assert_eq!(status(&a, "GET", "/api/devices", &good).await, 200);
        assert_eq!(status(&a, "GET", "/api/nope", &good).await, 404);
        assert_eq!(status(&a, "GET", "/", &[]).await, 200, "the page itself is public");
        for _ in 0..30 {
            assert_eq!(status(&a, "GET", "/api/devices", &[]).await, 401, "no token is not a guess");
        }
        for _ in 0..20 {
            assert_eq!(status(&a, "GET", "/api/devices", &[("authorization", "Bearer wrong")]).await, 401);
        }
        assert_eq!(status(&a, "GET", "/api/devices", &good).await, 429);
    }

    #[tokio::test]
    async fn cross_site_requests_refused_without_token() {
        let a = app("csrf", None);
        let run = "/api/backups/run-all";
        assert_eq!(status(&a, "POST", run, &[("host", "netctl:8080"), ("origin", "http://evil.example")]).await, 403);
        assert_eq!(status(&a, "POST", run, &[("host", "netctl:8080"), ("origin", "http://netctl:8080")]).await, 200);
        assert_eq!(status(&a, "POST", run, &[("host", "netctl:8080")]).await, 200, "scripts send no origin");
        let evil = [("host", "evil.example:8080"), ("origin", "http://evil.example:8080")];
        assert_eq!(status(&a, "POST", run, &evil).await, 403, "a public name pointed at this address");
        assert_eq!(status(&a, "GET", "/api/devices", &evil[..1]).await, 403);
        for host in ["127.0.0.1:8080", "[::1]:8080", "localhost:8080", "netctl.home.lan", "10.0.0.5"] {
            assert_eq!(status(&a, "GET", "/api/devices", &[("host", host)]).await, 200, "{host}");
        }
        let a = app("proxy", Some("right"));
        assert_eq!(status(&a, "GET", "/api/devices", &[("host", "netctl.example.com"), ("authorization", "Bearer right")]).await, 200);
    }

    #[tokio::test]
    async fn a_device_can_be_called_test() {
        let a = app("name", None);
        assert_eq!(status(&a, "GET", "/api/devices/test", &[]).await, 404, "unknown device, not a wrong method");
    }

    #[test]
    fn extreme_ranges() {
        for (from, to) in [(i64::MIN, i64::MAX), (i64::MAX, i64::MIN), (0, 0)] {
            let (f, t) = RangeQ { hours: None, from: Some(from), to: Some(to), ifname: None, key: None, days: None }.range();
            assert!(f < t);
        }
    }
}
