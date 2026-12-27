//! SNMP collector (v1/v2c/v3): system facts, IF-MIB counters, CPU/memory, LLDP and CDP
//! neighbours. Works against every vendor in the inventory, so it is also the
//! "LibreNMS-style" baseline that API drivers enrich.

use crate::config::{Secret, SnmpConfig};
use crate::model::{ArpEntry, DeviceFacts, Interface, InventoryItem, Neighbor, Poe, Processor, Sensor, Snapshot, Usage, Vlan};
use anyhow::{Context, Result, anyhow, bail};
use snmp2::{AsyncSession, Oid, Value, v3};
use std::collections::{BTreeMap, HashMap};
use std::sync::Mutex;
use std::time::{Duration, Instant};

/// An owned copy of an SNMP value (snmp2 values borrow the receive buffer).
#[derive(Debug, Clone)]
pub enum SVal {
    Int(i64),
    Str(Vec<u8>),
    Oid(Vec<u64>),
    Ip([u8; 4]),
    Num(u64),
    Ticks(u32),
    Null,
}

impl SVal {
    fn from_value(v: &Value<'_>) -> Option<SVal> {
        Some(match v {
            Value::Integer(i) => SVal::Int(*i),
            Value::OctetString(s) | Value::Opaque(s) => SVal::Str(s.to_vec()),
            Value::ObjectIdentifier(o) => SVal::Oid(oid_parts(o)),
            Value::IpAddress(a) => SVal::Ip(*a),
            Value::Counter32(n) | Value::Unsigned32(n) => SVal::Num(*n as u64),
            Value::Counter64(n) => SVal::Num(*n),
            Value::Timeticks(t) => SVal::Ticks(*t),
            Value::Null => SVal::Null,
            Value::EndOfMibView | Value::NoSuchObject | Value::NoSuchInstance => return None,
            _ => SVal::Null,
        })
    }
    pub fn as_u64(&self) -> Option<u64> {
        match self {
            SVal::Int(i) if *i >= 0 => Some(*i as u64),
            SVal::Num(n) => Some(*n),
            SVal::Ticks(t) => Some(*t as u64),
            SVal::Str(s) => std::str::from_utf8(s).ok()?.trim().parse().ok(),
            _ => None,
        }
    }
    pub fn as_string(&self) -> Option<String> {
        match self {
            SVal::Str(s) => {
                // Some agents end a text with zero bytes; Windows does for port names.
                let text = s.iter().rposition(|b| *b != 0).map_or(&s[..], |i| &s[..=i]);
                let control = text.iter().any(|b| *b < 0x20 && *b != b'\n' && *b != b'\r' && *b != b'\t');
                // Binary strings (MAC addresses, chassis ids) render as hex.
                if control || (text.len() < s.len() && std::str::from_utf8(text).is_err()) {
                    Some(hex_mac(s))
                } else {
                    Some(String::from_utf8_lossy(text).trim().to_string())
                }
            }
            SVal::Int(i) => Some(i.to_string()),
            SVal::Num(n) => Some(n.to_string()),
            SVal::Ip(a) => Some(format!("{}.{}.{}.{}", a[0], a[1], a[2], a[3])),
            SVal::Oid(o) => Some(o.iter().map(|x| x.to_string()).collect::<Vec<_>>().join(".")),
            SVal::Ticks(t) => Some(t.to_string()),
            SVal::Null => None,
        }
    }
}

fn hex_mac(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect::<Vec<_>>().join(":")
}

fn oid_parts(o: &Oid<'_>) -> Vec<u64> {
    o.iter().map(|it| it.collect()).unwrap_or_default()
}

fn parse_oid(s: &str) -> Vec<u64> {
    s.trim_start_matches('.').split('.').filter_map(|p| p.parse().ok()).collect()
}

pub struct SnmpClient {
    addr: String,
    cfg: SnmpConfig,
    timeout: Duration,
    /// Session kept open between the many requests of one poll.
    idle: Mutex<Option<(Instant, AsyncSession)>>,
    last_good: Mutex<HashMap<&'static str, BTreeMap<u32, SVal>>>,
}

/// Rows asked for per GETBULK. A TP-Link SG2210XMP-M2 stops answering SNMP for a minute or
/// more when asked for 30.
const BULK_ROWS: u32 = 10;

#[derive(Clone, Copy)]
enum Ask {
    Get,
    /// GETNEXT on v1, GETBULK otherwise.
    Next,
}

struct Reply {
    error_status: u32,
    /// `None` marks an object the agent doesn't have.
    varbinds: Vec<(Vec<u64>, Option<SVal>)>,
}

#[derive(Debug, thiserror::Error)]
#[error("SNMP timeout talking to {0}")]
struct SnmpTimeout(String);

impl SnmpClient {
    pub fn new(host: &str, cfg: &SnmpConfig) -> Self {
        let addr = if host.contains(':') && !host.starts_with('[') {
            format!("[{host}]:{}", cfg.port)
        } else {
            format!("{host}:{}", cfg.port)
        };
        SnmpClient { addr, cfg: cfg.clone(), timeout: Duration::from_secs(cfg.timeout_secs.max(1)), idle: Default::default(), last_good: Default::default() }
    }

    fn is_v1(&self) -> bool {
        self.cfg.version == "1"
    }

    async fn session(&self, write: bool) -> Result<AsyncSession> {
        let req_id = (std::process::id() as i32).wrapping_mul(7919) & 0x3fff_ffff;
        match self.cfg.version.as_str() {
            "3" => {
                let user = self.cfg.v3_user.as_deref().context("snmp v3 needs v3_user")?;
                let auth_pw = resolve_opt(&self.cfg.v3_auth_password)?.unwrap_or_default();
                let mut sec = v3::Security::new(user.as_bytes(), auth_pw.as_bytes());
                if auth_pw.is_empty() {
                    sec = sec.with_auth(v3::Auth::NoAuthNoPriv);
                } else {
                    let proto = match self.cfg.v3_auth_protocol.as_deref().unwrap_or("sha1").to_ascii_lowercase().as_str() {
                        "md5" => v3::AuthProtocol::Md5,
                        "sha" | "sha1" => v3::AuthProtocol::Sha1,
                        "sha224" => v3::AuthProtocol::Sha224,
                        "sha256" => v3::AuthProtocol::Sha256,
                        "sha384" => v3::AuthProtocol::Sha384,
                        "sha512" => v3::AuthProtocol::Sha512,
                        other => bail!("unknown snmp v3 auth protocol {other}"),
                    };
                    sec = sec.with_auth_protocol(proto);
                    if let Some(pp) = resolve_opt(&self.cfg.v3_priv_password)? {
                        let cipher = match self.cfg.v3_priv_protocol.as_deref().unwrap_or("aes128").to_ascii_lowercase().as_str() {
                            "des" => v3::Cipher::Des,
                            "aes" | "aes128" => v3::Cipher::Aes128,
                            "aes192" => v3::Cipher::Aes192,
                            "aes256" => v3::Cipher::Aes256,
                            other => bail!("unknown snmp v3 privacy protocol {other}"),
                        };
                        sec = sec.with_auth(v3::Auth::AuthPriv { cipher, privacy_password: pp.into_bytes() });
                    }
                }
                let mut s = AsyncSession::new_v3(self.addr.as_str(), req_id, sec).await?;
                tokio::time::timeout(self.timeout, s.init()).await.map_err(|_| SnmpTimeout(format!("{} (v3 engine discovery)", self.addr)))??;
                Ok(s)
            }
            v => {
                let community = if write {
                    resolve_opt(&self.cfg.write_community)?.context("no write_community configured")?
                } else {
                    resolve_opt(&self.cfg.community)?.unwrap_or_else(|| "public".into())
                };
                let s = if v == "1" {
                    AsyncSession::new_v1(self.addr.as_str(), community.as_bytes(), req_id).await?
                } else {
                    AsyncSession::new_v2c(self.addr.as_str(), community.as_bytes(), req_id).await?
                };
                Ok(s)
            }
        }
    }

    /// Send one read request and copy out the reply. UDP loses packets, so a timeout is
    /// retried once on a fresh socket. `sess` is left ready for the next request.
    async fn ask(&self, sess: &mut Option<AsyncSession>, kind: Ask, oid: &[u64]) -> Result<Reply> {
        let oid = Oid::from(oid).map_err(|e| anyhow!("bad oid: {e:?}"))?;
        let mut timeouts = 0;
        for _ in 0..4 {
            // Not left in `sess` while waiting: a late reply to an abandoned request would
            // answer the next one.
            let mut s = match sess.take() {
                Some(s) => s,
                None => match self.session(false).await {
                    Ok(s) => s,
                    // SNMPv3 discovery is a packet that can get lost too.
                    Err(e) if e.is::<SnmpTimeout>() && timeouts == 0 => {
                        timeouts += 1;
                        continue;
                    }
                    Err(e) => return Err(e),
                },
            };
            let fut = async {
                match kind {
                    Ask::Get => s.get(&oid).await,
                    Ask::Next if self.is_v1() => s.getnext(&oid).await,
                    Ask::Next => s.getbulk(&[&oid], 0, BULK_ROWS).await,
                }
                .map(|pdu| Reply {
                    error_status: pdu.error_status as u32,
                    varbinds: pdu.varbinds.map(|(o, v)| (oid_parts(&o), SVal::from_value(&v))).collect(),
                })
            };
            let started = Instant::now();
            let answer = tokio::time::timeout(self.timeout, fut).await;
            tracing::trace!("snmp {} {oid}: {} in {} ms", self.addr, if answer.is_ok() { "answered" } else { "timed out" }, started.elapsed().as_millis());
            match answer {
                Ok(Ok(r)) => {
                    *sess = Some(s);
                    return Ok(r);
                }
                // SNMPv3 clock resync: ask again on the same session.
                Ok(Err(snmp2::Error::AuthUpdated)) => *sess = Some(s),
                Ok(Err(snmp2::Error::RequestIdMismatch)) => {}
                Ok(Err(e)) => bail!("SNMP error from {}: {e:?}", self.addr),
                Err(_) => {
                    timeouts += 1;
                    if timeouts == 2 {
                        break;
                    }
                }
            }
        }
        Err(SnmpTimeout(self.addr.clone()).into())
    }

    /// A session left over from the previous request, if it is recent. Opening one is
    /// expensive for SNMPv3 (engine discovery plus a megabyte of hashing per password).
    fn take_idle(&self) -> Option<AsyncSession> {
        self.idle.lock().unwrap().take().filter(|(at, _)| at.elapsed() < Duration::from_secs(30)).map(|(_, s)| s)
    }

    fn put_idle(&self, s: Option<AsyncSession>) {
        if let Some(s) = s {
            *self.idle.lock().unwrap() = Some((Instant::now(), s));
        }
    }

    /// GET several scalar OIDs. Missing objects are simply absent from the result.
    pub async fn get(&self, oids: &[&str]) -> Result<BTreeMap<String, SVal>> {
        let mut sess = self.take_idle();
        let mut out = BTreeMap::new();
        // One OID per request: some agents reject the whole PDU if one OID is unknown (v1).
        for p in oids.iter().map(|o| parse_oid(o)) {
            match self.ask(&mut sess, Ask::Get, &p).await {
                Ok(r) => {
                    for (o, v) in r.varbinds {
                        if let Some(v) = v {
                            out.insert(o.iter().map(|x| x.to_string()).collect::<Vec<_>>().join("."), v);
                        }
                    }
                }
                Err(e) if e.is::<SnmpTimeout>() => return Err(e),
                Err(e) => tracing::debug!("snmp get {p:?}: {e:#}"),
            }
        }
        self.put_idle(sess);
        Ok(out)
    }

    /// Walk a subtree. Returns (index suffix after the base OID, value).
    pub async fn walk(&self, base: &str) -> Result<Vec<(Vec<u64>, SVal)>> {
        let base = parse_oid(base);
        let mut sess = self.take_idle();
        let mut cur = base.clone();
        let mut out = Vec::new();
        'outer: for _ in 0..2000 {
            let r = self.ask(&mut sess, Ask::Next, &cur).await?;
            if r.error_status != 0 || r.varbinds.is_empty() {
                break;
            }
            for (parts, v) in r.varbinds {
                if !parts.starts_with(&base) || parts <= cur {
                    break 'outer;
                }
                let Some(v) = v else { break 'outer };
                out.push((parts[base.len()..].to_vec(), v));
                cur = parts;
            }
        }
        self.put_idle(sess);
        Ok(out)
    }

    /// Walk a column and key it by the last index component (ifIndex for IF-MIB).
    async fn column(&self, base: &str) -> BTreeMap<u32, SVal> {
        self.try_column(base).await.unwrap_or_else(|e| {
            tracing::debug!("walk {base}: {e:#}");
            BTreeMap::new()
        })
    }

    async fn try_column(&self, base: &str) -> Result<BTreeMap<u32, SVal>> {
        Ok(self.walk(base).await?.into_iter().filter_map(|(idx, v)| Some((*idx.last()? as u32, v))).collect())
    }

    /// Like `column`, but when the device doesn't answer, use the last answer. For names and
    /// types: a port must not change its name (and start a new history) over a lost packet.
    async fn steady_column(&self, base: &'static str) -> BTreeMap<u32, SVal> {
        self.steady(base, &mut true).await
    }

    /// `steady_column` that also clears `answered` when the device didn't answer.
    async fn steady(&self, base: &'static str, answered: &mut bool) -> BTreeMap<u32, SVal> {
        match self.try_column(base).await {
            Ok(c) => {
                self.last_good.lock().unwrap().insert(base, c.clone());
                c
            }
            Err(e) => {
                tracing::debug!("walk {base}: {e:#}");
                *answered = false;
                self.last_good.lock().unwrap().get(base).cloned().unwrap_or_default()
            }
        }
    }

    /// An in/out counter pair: 64-bit, or 32-bit if the device has no 64-bit counters.
    /// `None` when it didn't answer. Falling back to 32-bit then would look like a counter
    /// reset, and going back like an enormous traffic spike.
    async fn counters(&self, wide: [&str; 2], narrow: [&str; 2]) -> Option<[BTreeMap<u32, SVal>; 2]> {
        let mut cols = wide;
        let mut first = self.try_column(cols[0]).await.ok()?;
        if first.is_empty() {
            cols = narrow;
            first = self.try_column(cols[0]).await.ok()?;
        }
        Some([first, self.try_column(cols[1]).await.ok()?])
    }

    /// Set ifAdminStatus (1 = up, 2 = down).
    pub async fn set_if_admin(&self, if_index: u32, up: bool) -> Result<()> {
        let mut sess = self.session(true).await?;
        let mut oid = parse_oid(IF_ADMIN);
        oid.push(if_index as u64);
        let oid = Oid::from(oid.as_slice()).map_err(|e| anyhow!("bad oid: {e:?}"))?;
        let pdu = tokio::time::timeout(self.timeout, sess.set(&[(&oid, Value::Integer(if up { 1 } else { 2 }))]))
            .await
            .map_err(|_| anyhow!("SNMP SET timed out"))?
            .map_err(|e| anyhow!("SNMP SET failed: {e:?}"))?;
        if pdu.error_status != 0 {
            bail!("SNMP SET rejected by agent (error-status {})", pdu.error_status);
        }
        Ok(())
    }

    /// Resolve an interface name (ifName/ifDescr) to its ifIndex.
    pub async fn if_index_by_name(&self, name: &str) -> Result<u32> {
        let want = name.to_lowercase();
        for col in [IF_NAME, IF_DESCR] {
            for (idx, v) in self.column(col).await {
                if v.as_string().map(|s| s.to_lowercase()) == Some(want.clone()) {
                    return Ok(idx);
                }
            }
        }
        bail!("interface {name:?} not found in IF-MIB")
    }

    pub async fn collect(&self) -> Result<Snapshot> {
        let sys = self
            .get(&[SYS_DESCR, SYS_OBJECT_ID, SYS_UPTIME, SYS_NAME, SYS_CONTACT, SYS_LOCATION])
            .await
            .context("SNMP system group")?;
        if sys.is_empty() {
            bail!("no SNMP response from {}", self.addr);
        }
        let s = |k: &str| sys.get(k.trim_start_matches('.')).and_then(|v| v.as_string()).filter(|x| !x.is_empty());
        let sys_oid = sys.get(SYS_OBJECT_ID).and_then(|v| match v {
            SVal::Oid(o) => Some(o.clone()),
            _ => None,
        });
        let enterprise = sys_oid.as_ref().and_then(|o| if o.starts_with(&[1, 3, 6, 1, 4, 1]) { o.get(6).copied() } else { None });
        // Prefer the host's uptime (HOST-RESOURCES) over the SNMP agent's, which resets
        // whenever the agent restarts. Asked separately: SNMPv1 fails a whole GET on one
        // missing object.
        let host_ticks = self.get(&[HR_SYSTEM_UPTIME]).await.ok().and_then(|m| m.get(HR_SYSTEM_UPTIME).and_then(|v| v.as_u64()));
        // ifLastChange counts in the agent's sysUpTime, so keep that for port ages.
        let agent_ticks = sys.get(SYS_UPTIME).and_then(|v| v.as_u64());
        let uptime_ticks = host_ticks.filter(|t| *t > 0).or(agent_ticks);
        let mut facts = DeviceFacts {
            hostname: s(SYS_NAME),
            description: s(SYS_DESCR),
            uptime_secs: uptime_ticks.map(|t| t / 100),
            vendor: enterprise.map(vendor_name),
            object_id: sys_oid.as_ref().map(|o| format!(".{}", o.iter().map(|x| x.to_string()).collect::<Vec<_>>().join("."))),
            contact: s(SYS_CONTACT),
            location: s(SYS_LOCATION),
            ..Default::default()
        };
        if let Some(d) = &facts.description {
            facts.os_version = guess_version(d);
        }

        // Interfaces (IF-MIB). 64-bit counters preferred, 32-bit as fallback.
        let names = self.steady_column(IF_NAME).await;
        let descr = self.steady_column(IF_DESCR).await;
        let alias = self.column(IF_ALIAS).await;
        let iftype = self.steady_column(IF_TYPE).await;
        let admin = self.column(IF_ADMIN).await;
        let oper = self.column(IF_OPER).await;
        let last_change = self.column(IF_LAST_CHANGE).await;
        let hspeed = self.column(IF_HIGH_SPEED).await;
        let speed = self.column(IF_SPEED).await;
        let mac = self.column(IF_PHYS).await;
        let octets = self.counters([IF_HC_IN, IF_HC_OUT], [IF_IN_OCTETS, IF_OUT_OCTETS]).await;
        let packets = self.counters([IF_HC_IN_UCAST, IF_HC_OUT_UCAST], [IF_IN_UCAST, IF_OUT_UCAST]).await;
        let counters_lost = octets.is_none();
        let [hc_in, hc_out] = octets.unwrap_or_default();
        let [pk_in, pk_out] = packets.unwrap_or_default();
        let in_err = self.column(IF_IN_ERR).await;
        let out_err = self.column(IF_OUT_ERR).await;
        let duplex = self.column(DOT3_DUPLEX).await;
        let pvid = self.column(DOT1Q_PVID).await; // keyed by bridge port; usually == ifIndex on switches

        // IPv4 addresses per interface: ipAdEntIfIndex / ipAdEntNetMask, indexed by address.
        let mut ips: BTreeMap<u32, String> = BTreeMap::new();
        let masks: BTreeMap<Vec<u64>, SVal> = self.walk(IP_AD_MASK).await.unwrap_or_default().into_iter().collect();
        for (idx, v) in self.walk(IP_AD_IFINDEX).await.unwrap_or_default() {
            if idx.len() == 4 {
                if let Some(ifi) = v.as_u64() {
                    let prefix = masks.get(&idx).and_then(|m| match m {
                        SVal::Ip(a) => Some(u32::from_be_bytes(*a).count_ones()),
                        _ => None,
                    });
                    let ip = format!("{}.{}.{}.{}", idx[0], idx[1], idx[2], idx[3]);
                    if ip.starts_with("127.") {
                        continue;
                    }
                    ips.entry(ifi as u32).or_insert(match prefix {
                        Some(p) => format!("{ip}/{p}"),
                        None => ip,
                    });
                }
            }
        }

        let mut interfaces = Vec::new();
        let indices: std::collections::BTreeSet<u32> = descr.keys().chain(names.keys()).copied().collect();
        for idx in indices {
            let name = names
                .get(&idx)
                .and_then(|v| v.as_string())
                .filter(|s| !s.is_empty())
                .or_else(|| descr.get(&idx).and_then(|v| v.as_string()))
                .unwrap_or_else(|| format!("if{idx}"));
            let u = |m: &BTreeMap<u32, SVal>| m.get(&idx).and_then(|v| v.as_u64());
            interfaces.push(Interface {
                name,
                if_index: Some(idx),
                description: alias.get(&idx).and_then(|v| v.as_string()).filter(|s| !s.is_empty()),
                admin_up: u(&admin).map(|v| v == 1),
                oper_up: u(&oper).map(|v| v == 1),
                speed_mbps: u(&hspeed).filter(|v| *v > 0).or_else(|| u(&speed).map(|b| b / 1_000_000)),
                mac: mac.get(&idx).and_then(|v| match v {
                    SVal::Str(b) if b.len() == 6 => Some(hex_mac(b)),
                    _ => None,
                }),
                ip: ips.get(&idx).cloned(),
                vlan: u(&pvid).map(|v| v as u16),
                in_octets: u(&hc_in),
                out_octets: u(&hc_out),
                in_errors: u(&in_err),
                out_errors: u(&out_err),
                in_pkts: u(&pk_in),
                out_pkts: u(&pk_out),
                duplex: u(&duplex).and_then(|d| match d {
                    2 => Some("half".to_string()),
                    3 => Some("full".to_string()),
                    _ => None,
                }),
                if_type: u(&iftype).map(if_type_name),
                last_change_secs: match (agent_ticks, u(&last_change)) {
                    (Some(up), Some(lc)) if lc <= up => Some((up - lc) / 100),
                    _ => None,
                },
                poe_delivering: None,
            });
        }

        // Processors, memory and storage: vendor MIBs first, HOST-RESOURCES as fallback.
        let mut processors = Vec::new();
        let mut mempools = Vec::new();
        let mut storage = Vec::new();
        let ent_names = self.column(ENT_NAME).await;
        // Memory reported only as a percentage (no byte counts).
        let mut pct_mem: Option<f64> = None;
        match enterprise {
            Some(9) => {
                let cpu = self.column(CISCO_CPU_5MIN).await;
                let phys = self.column(CISCO_CPU_PHYS).await;
                for (idx, v) in &cpu {
                    let name = phys
                        .get(idx)
                        .and_then(|p| p.as_u64())
                        .and_then(|p| ent_names.get(&(p as u32)))
                        .and_then(|n| n.as_string())
                        .filter(|n| !n.is_empty())
                        .unwrap_or_else(|| format!("CPU {idx}"));
                    if let Some(l) = v.as_u64() {
                        processors.push(Processor { name, load_pct: l as f64 });
                    }
                }
                let pool_names = self.column(CISCO_MEMPOOL_NAME).await;
                let used = self.column(CISCO_MEMPOOL_USED).await;
                let free = self.column(CISCO_MEMPOOL_FREE).await;
                for (idx, n) in &pool_names {
                    if let (Some(u), Some(f)) = (used.get(idx).and_then(|v| v.as_u64()), free.get(idx).and_then(|v| v.as_u64())) {
                        mempools.push(Usage { name: n.as_string().unwrap_or_default(), used: u, total: u + f });
                    }
                }
                if mempools.is_empty() {
                    // CISCO-ENHANCED-MEMPOOL-MIB (IOS-XE); index entPhysicalIndex.poolIndex
                    let names = self.walk(CEMP_NAME).await.unwrap_or_default();
                    let used: BTreeMap<Vec<u64>, SVal> = self.walk(CEMP_USED).await.unwrap_or_default().into_iter().collect();
                    let free: BTreeMap<Vec<u64>, SVal> = self.walk(CEMP_FREE).await.unwrap_or_default().into_iter().collect();
                    for (idx, n) in names {
                        if let (Some(u), Some(f)) = (used.get(&idx).and_then(|v| v.as_u64()), free.get(&idx).and_then(|v| v.as_u64())) {
                            mempools.push(Usage { name: n.as_string().unwrap_or_default(), used: u, total: u + f });
                        }
                    }
                }
            }
            Some(12356) => {
                let m = self.get(&[FG_CPU, FG_MEM, FG_MEM_CAP, FG_DISK_USED, FG_DISK_CAP, FG_SERIAL, FG_VERSION]).await.unwrap_or_default();
                let g = |k: &str| m.get(k).and_then(|v| v.as_u64());
                if let Some(c) = g(FG_CPU) {
                    processors.push(Processor { name: "CPU".into(), load_pct: c as f64 });
                }
                if let (Some(pct), Some(cap_kb)) = (g(FG_MEM), g(FG_MEM_CAP)) {
                    let total = cap_kb * 1024;
                    mempools.push(Usage { name: "System memory".into(), used: total * pct / 100, total });
                }
                if let (Some(u), Some(c)) = (g(FG_DISK_USED), g(FG_DISK_CAP)) {
                    if c > 0 {
                        storage.push(Usage { name: "Disk".into(), used: u * 1024 * 1024, total: c * 1024 * 1024 });
                    }
                }
                facts.serial = m.get(FG_SERIAL).and_then(|v| v.as_string());
                if let Some(v) = m.get(FG_VERSION).and_then(|v| v.as_string()) {
                    facts.os_version = Some(v);
                }
            }
            Some(11863) => {
                // TP-Link JetStream/Omada switches: TPLINK-SYSMONITOR-MIB (per stack unit).
                let cpu = self.column(TP_CPU_1MIN).await;
                for (idx, v) in &cpu {
                    if let Some(l) = v.as_u64() {
                        processors.push(Processor { name: if cpu.len() == 1 { "CPU".into() } else { format!("Unit {idx} CPU") }, load_pct: l as f64 });
                    }
                }
                let mem = self.column(TP_MEM_UTIL).await;
                let vals: Vec<f64> = mem.values().filter_map(|v| v.as_u64()).map(|v| v as f64).collect();
                if !vals.is_empty() {
                    pct_mem = Some(vals.iter().sum::<f64>() / vals.len() as f64);
                }
            }
            _ => {}
        }
        if processors.is_empty() {
            let loads = self.column(HR_PROC_LOAD).await;
            let dev_descr = self.column(HR_DEVICE_DESCR).await;
            for (i, (idx, v)) in loads.iter().enumerate() {
                if let Some(l) = v.as_u64() {
                    let d = dev_descr.get(idx).and_then(|d| d.as_string()).filter(|d| !d.is_empty());
                    processors.push(Processor {
                        name: match d {
                            Some(d) if loads.len() == 1 => d,
                            _ => format!("Processor {}", i + 1),
                        },
                        load_pct: l as f64,
                    });
                }
            }
        }
        let (hr_mem, hr_disks) = self.hr_storage().await;
        if mempools.is_empty() {
            mempools = hr_mem;
        }
        if storage.is_empty() {
            storage = hr_disks;
        }
        facts.cpu_pct = (!processors.is_empty()).then(|| processors.iter().map(|p| p.load_pct).sum::<f64>() / processors.len() as f64);
        let (mu, mt) = mempools.iter().fold((0u64, 0u64), |(u, t), m| (u + m.used, t + m.total));
        if mt > 0 {
            // The first pool is the main one on most platforms (Processor / Physical memory).
            let main = &mempools[0];
            facts.mem_pct = Some(if main.total > 0 { main.used as f64 * 100.0 / main.total as f64 } else { mu as f64 * 100.0 / mt as f64 });
        }

        if facts.mem_pct.is_none() {
            facts.mem_pct = pct_mem;
        }

        if facts.serial.is_none() || facts.model.is_none() {
            // The chassis is usually the entity with the lowest index that has a serial/model.
            if facts.serial.is_none() {
                let ser = self.walk(ENT_SERIAL).await.unwrap_or_default();
                facts.serial = ser.into_iter().filter_map(|(_, v)| v.as_string()).find(|s| !s.is_empty());
            }
            if facts.model.is_none() {
                let models = self.walk(ENT_MODEL).await.unwrap_or_default();
                facts.model = models.into_iter().filter_map(|(_, v)| v.as_string()).find(|s| !s.is_empty());
            }
        }

        let sensors = self.sensors(enterprise, &ent_names).await;
        let poe = self.poe().await;
        let arp = self.arp(&interfaces).await;

        let mut neighbors = self.lldp(&interfaces).await;
        if enterprise == Some(9) {
            neighbors.extend(self.cdp(&interfaces).await);
        }

        let mut warnings = Vec::new();
        if counters_lost {
            warnings.push("snmp: the traffic counters didn't answer in time, so this poll has no traffic data".to_string());
        }
        // The agent answers but hides everything past the system group: Debian/Proxmox ship
        // snmpd with `rocommunity public default -V systemonly`.
        if interfaces.is_empty() && processors.is_empty() && storage.is_empty() && mempools.is_empty() {
            warnings.push(
                "snmp: the agent answers but shows only its system group (a restricted view). On Linux/Proxmox, remove \"-V systemonly\" from the rocommunity line in /etc/snmp/snmpd.conf and restart snmpd"
                    .to_string(),
            );
        }
        Ok(Snapshot {
            facts,
            interfaces,
            neighbors,
            processors,
            mempools,
            storage,
            sensors,
            poe,
            arp,
            sources: vec!["snmp".into()],
            warnings,
            ..Default::default()
        })
    }

    /// Slow-changing data, refreshed every few hours: physical inventory and VLANs.
    /// The last value is false when the device didn't answer some of it.
    pub async fn discover(&self) -> (Vec<InventoryItem>, Vec<Vlan>, bool) {
        let mut all = true;
        let col = |m: &BTreeMap<u32, SVal>, i: &u32| m.get(i).and_then(|v| v.as_string()).filter(|s| !s.is_empty());
        let descr = self.steady(ENT_DESCR, &mut all).await;
        let mut inventory = Vec::new();
        if !descr.is_empty() {
            let parent = self.steady(ENT_CONTAINED_IN, &mut all).await;
            let class = self.steady(ENT_CLASS, &mut all).await;
            let name = self.steady(ENT_NAME, &mut all).await;
            let hw = self.steady(ENT_HW_REV, &mut all).await;
            let fw = self.steady(ENT_FW_REV, &mut all).await;
            let sw = self.steady(ENT_SW_REV, &mut all).await;
            let serial = self.steady(ENT_SERIAL, &mut all).await;
            let model = self.steady(ENT_MODEL, &mut all).await;
            for idx in descr.keys() {
                inventory.push(InventoryItem {
                    index: *idx,
                    parent: parent.get(idx).and_then(|v| v.as_u64()).filter(|p| *p > 0).map(|p| p as u32),
                    class: class.get(idx).and_then(|v| v.as_u64()).map(entity_class),
                    name: col(&name, idx),
                    description: col(&descr, idx),
                    model: col(&model, idx),
                    serial: col(&serial, idx),
                    hardware_rev: col(&hw, idx),
                    firmware_rev: col(&fw, idx),
                    software_rev: col(&sw, idx),
                });
            }
        }
        let mut vlans: Vec<Vlan> = self
            .steady(DOT1Q_VLAN_NAME, &mut all)
            .await
            .into_iter()
            .map(|(idx, v)| Vlan { id: idx as u16, name: v.as_string().filter(|s| !s.is_empty()) })
            .collect();
        if vlans.is_empty() {
            // Cisco VTP: index managementDomain.vlanId
            vlans = self
                .steady(VTP_VLAN_NAME, &mut all)
                .await
                .into_iter()
                .map(|(idx, v)| Vlan { id: idx as u16, name: v.as_string().filter(|s| !s.is_empty()) })
                .filter(|v| !(1002..=1005).contains(&v.id))
                .collect();
        }
        vlans.sort_by_key(|v| v.id);
        vlans.dedup_by_key(|v| v.id);
        (inventory, vlans, all)
    }

    /// HOST-RESOURCES storage: RAM -> memory pools, fixed disks / flash -> storage.
    async fn hr_storage(&self) -> (Vec<Usage>, Vec<Usage>) {
        let types = self.column(HR_STORAGE_TYPE).await;
        if types.is_empty() {
            return (vec![], vec![]);
        }
        let descr = self.column(HR_STORAGE_DESCR).await;
        let units = self.column(HR_STORAGE_UNITS).await;
        let size = self.column(HR_STORAGE_SIZE).await;
        let used = self.column(HR_STORAGE_USED).await;
        let (mut mem, mut disks) = (vec![], vec![]);
        let base = parse_oid(HR_STORAGE_TYPES);
        for (idx, t) in &types {
            let SVal::Oid(o) = t else { continue };
            let kind = if o.starts_with(&base) && o.len() == base.len() + 1 { o[base.len()] } else { 0 };
            let unit = units.get(idx).and_then(|v| v.as_u64()).unwrap_or(1).max(1);
            let (Some(sz), Some(us)) = (size.get(idx).and_then(|v| v.as_u64()), used.get(idx).and_then(|v| v.as_u64())) else { continue };
            if sz == 0 {
                continue;
            }
            let u = Usage { name: descr.get(idx).and_then(|v| v.as_string()).unwrap_or_else(|| format!("storage {idx}")), used: us * unit, total: sz * unit };
            match kind {
                2 => mem.push(u),           // hrStorageRam
                4 | 9 => disks.push(u),     // hrStorageFixedDisk, hrStorageFlashMemory
                _ => {}
            }
        }
        drop_bsd_real_memory(&mut mem);
        (mem, disks)
    }

    async fn sensors(&self, enterprise: Option<u64>, ent_names: &BTreeMap<u32, SVal>) -> Vec<Sensor> {
        let mut out = Vec::new();
        let name_of = |idx: &u32| ent_names.get(idx).and_then(|v| v.as_string()).filter(|s| !s.is_empty()).unwrap_or_else(|| format!("sensor {idx}"));
        // ENTITY-SENSOR-MIB and CISCO-ENTITY-SENSOR-MIB share one layout.
        for base in [ENT_SENSOR, CISCO_ENT_SENSOR] {
            let types = self.column(&format!("{base}.1")).await;
            if types.is_empty() {
                continue;
            }
            let scale = self.column(&format!("{base}.2")).await;
            let prec = self.column(&format!("{base}.3")).await;
            let value = self.column(&format!("{base}.4")).await;
            let status = self.column(&format!("{base}.5")).await;
            for (idx, t) in &types {
                let Some(t) = t.as_u64() else { continue };
                let (class, unit) = match t {
                    3 | 4 => ("voltage", "V"),
                    5 => ("current", "A"),
                    6 => ("power", "W"),
                    8 => ("temperature", "°C"),
                    9 => ("humidity", "%"),
                    10 => ("fan", "rpm"),
                    14 => ("dbm", "dBm"),
                    _ => continue,
                };
                let raw = match value.get(idx) {
                    Some(SVal::Int(i)) => *i as f64,
                    Some(v) => v.as_u64().map(|x| x as f64).unwrap_or(f64::NAN),
                    None => continue,
                };
                let exp = scale.get(idx).and_then(|v| v.as_u64()).map(|s| (s as i32 - 9) * 3).unwrap_or(0);
                let p = prec.get(idx).and_then(|v| match v {
                    SVal::Int(i) => Some(*i as i32),
                    _ => None,
                }).unwrap_or(0);
                let v = raw * 10f64.powi(exp) / 10f64.powi(p);
                let st = status.get(idx).and_then(|v| v.as_u64()).unwrap_or(1);
                if out.iter().any(|s: &Sensor| s.name == name_of(idx) && s.class == class) {
                    continue;
                }
                out.push(Sensor {
                    class: class.into(),
                    name: name_of(idx),
                    value: v.is_finite().then_some((v * 100.0).round() / 100.0),
                    unit: Some(unit.into()),
                    state: None,
                    status: if st == 1 { "ok" } else if st == 2 { "unknown" } else { "critical" }.into(),
                });
            }
        }
        if enterprise == Some(9) {
            let env_state = |s: u64| match s {
                1 => ("normal", "ok"),
                2 => ("warning", "warning"),
                3 => ("critical", "critical"),
                4 => ("shutdown", "critical"),
                5 => ("notPresent", "unknown"),
                _ => ("notFunctioning", "critical"),
            };
            let tdesc = self.column(ENVMON_TEMP_DESCR).await;
            let tval = self.column(ENVMON_TEMP_VALUE).await;
            let tstate = self.column(ENVMON_TEMP_STATE).await;
            for (idx, d) in &tdesc {
                let name = d.as_string().unwrap_or_default();
                if out.iter().any(|s| s.class == "temperature" && s.name == name) {
                    continue;
                }
                let (txt, st) = env_state(tstate.get(idx).and_then(|v| v.as_u64()).unwrap_or(1));
                out.push(Sensor {
                    class: "temperature".into(),
                    name,
                    value: tval.get(idx).and_then(|v| v.as_u64()).map(|v| v as f64),
                    unit: Some("°C".into()),
                    state: Some(txt.into()),
                    status: st.into(),
                });
            }
            for (base_d, base_s, label) in [(ENVMON_FAN_DESCR, ENVMON_FAN_STATE, "fan"), (ENVMON_PSU_DESCR, ENVMON_PSU_STATE, "power")] {
                let desc = self.column(base_d).await;
                let state = self.column(base_s).await;
                for (idx, d) in &desc {
                    let (txt, st) = env_state(state.get(idx).and_then(|v| v.as_u64()).unwrap_or(1));
                    out.push(Sensor {
                        class: "state".into(),
                        name: format!("{} ({label})", d.as_string().unwrap_or_default()),
                        value: None,
                        unit: None,
                        state: Some(txt.into()),
                        status: st.into(),
                    });
                }
            }
        }
        if enterprise == Some(12356) {
            let names = self.column(FG_HW_SENSOR_NAME).await;
            let vals = self.column(FG_HW_SENSOR_VALUE).await;
            let alarm = self.column(FG_HW_SENSOR_ALARM).await;
            for (idx, n) in &names {
                let name = n.as_string().unwrap_or_default();
                let lname = name.to_lowercase();
                let (class, unit) = if lname.contains("fan") {
                    ("fan", "rpm")
                } else if lname.contains("temp") || lname.contains("cpu") || lname.contains("dts") {
                    ("temperature", "°C")
                } else if lname.contains('v') {
                    ("voltage", "V")
                } else {
                    ("other", "")
                };
                out.push(Sensor {
                    class: class.into(),
                    name,
                    value: vals.get(idx).and_then(|v| v.as_string()).and_then(|v| v.trim().parse().ok()),
                    unit: (!unit.is_empty()).then(|| unit.into()),
                    state: None,
                    status: if alarm.get(idx).and_then(|v| v.as_u64()) == Some(1) { "critical" } else { "ok" }.into(),
                });
            }
        }
        if out.iter().all(|s| s.class != "temperature") {
            // LM-SENSORS-MIB (net-snmp on Linux / FreeBSD, e.g. OPNsense)
            let dev = self.column(LM_TEMP_DEVICE).await;
            let val = self.column(LM_TEMP_VALUE).await;
            for (idx, d) in &dev {
                if let Some(v) = val.get(idx).and_then(|v| v.as_u64()) {
                    out.push(Sensor {
                        class: "temperature".into(),
                        name: d.as_string().unwrap_or_default(),
                        value: Some(v as f64 / 1000.0),
                        unit: Some("°C".into()),
                        state: None,
                        status: "ok".into(),
                    });
                }
            }
        }
        out
    }

    async fn poe(&self) -> Option<Poe> {
        let det = self.walk(PETH_PORT_DETECT).await.ok()?;
        if det.is_empty() {
            return None;
        }
        let delivering = det.iter().filter(|(_, v)| v.as_u64() == Some(3)).count() as u32;
        let budget = self.walk(PETH_MAIN_POWER).await.unwrap_or_default();
        let used = self.walk(PETH_MAIN_CONSUMPTION).await.unwrap_or_default();
        let sum = |v: &[(Vec<u64>, SVal)]| (!v.is_empty()).then(|| v.iter().filter_map(|(_, x)| x.as_u64()).sum::<u64>() as f64);
        Some(Poe { ports_delivering: delivering, budget_w: sum(&budget), consumption_w: sum(&used) })
    }

    async fn arp(&self, ifs: &[Interface]) -> Vec<ArpEntry> {
        let rows = self.walk(IP_NET_TO_MEDIA_PHYS).await.unwrap_or_default();
        rows.into_iter()
            .take(5000)
            .filter_map(|(idx, v)| {
                if idx.len() != 5 {
                    return None;
                }
                let mac = match v {
                    SVal::Str(b) if b.len() == 6 => hex_mac(&b),
                    _ => return None,
                };
                Some(ArpEntry {
                    ip: format!("{}.{}.{}.{}", idx[1], idx[2], idx[3], idx[4]),
                    mac,
                    interface: ifs.iter().find(|i| i.if_index == Some(idx[0] as u32)).map(|i| i.name.clone()),
                })
            })
            .collect()
    }

    async fn lldp(&self, ifs: &[Interface]) -> Vec<Neighbor> {
        // lldpRemTable index: timeMark.localPortNum.remIndex
        let sys_names = self.walk(LLDP_REM_SYSNAME).await.unwrap_or_default();
        if sys_names.is_empty() {
            return vec![];
        }
        let port_ids: BTreeMap<Vec<u64>, SVal> = self.walk(LLDP_REM_PORTID).await.unwrap_or_default().into_iter().collect();
        let port_desc: BTreeMap<Vec<u64>, SVal> = self.walk(LLDP_REM_PORTDESC).await.unwrap_or_default().into_iter().collect();
        let loc_ports: BTreeMap<u32, SVal> = self.column(LLDP_LOC_PORTDESC).await;
        let loc_ids: BTreeMap<u32, SVal> = self.column(LLDP_LOC_PORTID).await;
        let mgmt = self.walk(LLDP_REM_MGMT).await.unwrap_or_default();
        sys_names
            .into_iter()
            .filter(|(idx, _)| idx.len() >= 3)
            .map(|(idx, name)| {
                let local_num = idx[1] as u32;
                let local_port = loc_ids
                    .get(&local_num)
                    .and_then(|v| v.as_string())
                    .filter(|s| ifs.iter().any(|i| &i.name == s))
                    .or_else(|| loc_ports.get(&local_num).and_then(|v| v.as_string()))
                    .or_else(|| ifs.iter().find(|i| i.if_index == Some(local_num)).map(|i| i.name.clone()))
                    .unwrap_or_else(|| format!("port{local_num}"));
                let remote_port = port_desc
                    .get(&idx)
                    .and_then(|v| v.as_string())
                    .filter(|s| !s.is_empty())
                    .or_else(|| port_ids.get(&idx).and_then(|v| v.as_string()));
                // lldpRemManAddrTable index: timeMark.localPort.remIndex.addrSubtype.addrLen.addr...
                let remote_ip = mgmt.iter().find_map(|(m, _)| {
                    if m.len() >= 9 && m[0..3] == idx[0..3] && m[3] == 1 && m[4] == 4 {
                        Some(format!("{}.{}.{}.{}", m[5], m[6], m[7], m[8]))
                    } else {
                        None
                    }
                });
                Neighbor {
                    local_port,
                    remote_name: name.as_string().unwrap_or_default(),
                    remote_port,
                    remote_ip,
                    protocol: "lldp".into(),
                }
            })
            .filter(|n| !n.remote_name.is_empty())
            .collect()
    }

    async fn cdp(&self, ifs: &[Interface]) -> Vec<Neighbor> {
        // cdpCacheTable index: ifIndex.deviceIndex
        let ids = self.walk(CDP_DEVICE_ID).await.unwrap_or_default();
        let ports: BTreeMap<Vec<u64>, SVal> = self.walk(CDP_DEVICE_PORT).await.unwrap_or_default().into_iter().collect();
        let addrs: BTreeMap<Vec<u64>, SVal> = self.walk(CDP_ADDRESS).await.unwrap_or_default().into_iter().collect();
        ids.into_iter()
            .filter(|(idx, _)| idx.len() >= 2)
            .map(|(idx, id)| {
                let ifindex = idx[0] as u32;
                Neighbor {
                    local_port: ifs
                        .iter()
                        .find(|i| i.if_index == Some(ifindex))
                        .map(|i| i.name.clone())
                        .unwrap_or_else(|| format!("if{ifindex}")),
                    remote_name: id.as_string().unwrap_or_default().split('(').next().unwrap_or("").trim().to_string(),
                    remote_port: ports.get(&idx).and_then(|v| v.as_string()),
                    remote_ip: addrs.get(&idx).and_then(|v| match v {
                        SVal::Str(b) if b.len() == 4 => Some(format!("{}.{}.{}.{}", b[0], b[1], b[2], b[3])),
                        _ => None,
                    }),
                    protocol: "cdp".into(),
                }
            })
            .collect()
    }
}

fn resolve_opt(s: &Option<Secret>) -> Result<Option<String>> {
    s.as_ref().map(|s| s.resolve()).transpose()
}

/// On FreeBSD (OPNsense), net-snmp lists "Real memory" beside "Physical memory". It covers only
/// the memory of running processes, not the installed RAM, and is always nearly full.
fn drop_bsd_real_memory(mem: &mut Vec<Usage>) {
    if mem.iter().any(|m| m.name == "Physical memory") {
        mem.retain(|m| m.name != "Real memory");
    }
}

fn vendor_name(ent: u64) -> String {
    match ent {
        9 => "Cisco",
        12356 => "Fortinet",
        11863 => "TP-Link",
        14823 => "Aruba",
        47196 => "Aruba",
        8072 => "Net-SNMP",
        12325 => "pfSense/OPNsense",
        2636 => "Juniper",
        _ => return format!("enterprise {ent}"),
    }
    .to_string()
}

fn if_type_name(t: u64) -> String {
    match t {
        6 | 62 | 69 | 117 => "ethernet",
        24 => "loopback",
        53 => "virtual",
        131 => "tunnel",
        135 | 136 => "vlan",
        161 => "lag",
        71 => "wifi",
        23 | 108 => "ppp",
        209 => "bridge",
        1 => "other",
        _ => return format!("type {t}"),
    }
    .to_string()
}

fn entity_class(c: u64) -> String {
    match c {
        3 => "chassis",
        4 => "backplane",
        5 => "container",
        6 => "power supply",
        7 => "fan",
        8 => "sensor",
        9 => "module",
        10 => "port",
        11 => "stack",
        12 => "cpu",
        _ => "other",
    }
    .to_string()
}

fn guess_version(descr: &str) -> Option<String> {
    let re = regex::Regex::new(r"(?i)version\s+([\w.()\-]+)").ok()?;
    re.captures(descr).map(|c| c[1].trim_end_matches(',').to_string())
}

// --- OIDs ---------------------------------------------------------------------------
pub const SYS_DESCR: &str = "1.3.6.1.2.1.1.1.0";
pub const SYS_OBJECT_ID: &str = "1.3.6.1.2.1.1.2.0";
pub const SYS_UPTIME: &str = "1.3.6.1.2.1.1.3.0";
pub const SYS_NAME: &str = "1.3.6.1.2.1.1.5.0";
pub const SYS_CONTACT: &str = "1.3.6.1.2.1.1.4.0";
pub const SYS_LOCATION: &str = "1.3.6.1.2.1.1.6.0";
const IF_TYPE: &str = "1.3.6.1.2.1.2.2.1.3";
const IF_LAST_CHANGE: &str = "1.3.6.1.2.1.2.2.1.9";
const IF_IN_UCAST: &str = "1.3.6.1.2.1.2.2.1.11";
const IF_OUT_UCAST: &str = "1.3.6.1.2.1.2.2.1.17";
const IF_HC_IN_UCAST: &str = "1.3.6.1.2.1.31.1.1.1.7";
const IF_HC_OUT_UCAST: &str = "1.3.6.1.2.1.31.1.1.1.11";
const DOT3_DUPLEX: &str = "1.3.6.1.2.1.10.7.2.1.19";
const IP_AD_IFINDEX: &str = "1.3.6.1.2.1.4.20.1.2";
const IP_AD_MASK: &str = "1.3.6.1.2.1.4.20.1.3";
const IP_NET_TO_MEDIA_PHYS: &str = "1.3.6.1.2.1.4.22.1.2";
const HR_DEVICE_DESCR: &str = "1.3.6.1.2.1.25.3.2.1.3";
const HR_STORAGE_TYPES: &str = "1.3.6.1.2.1.25.2.1";
const HR_STORAGE_DESCR: &str = "1.3.6.1.2.1.25.2.3.1.3";
const HR_STORAGE_UNITS: &str = "1.3.6.1.2.1.25.2.3.1.4";
const ENT_DESCR: &str = "1.3.6.1.2.1.47.1.1.1.1.2";
const ENT_CONTAINED_IN: &str = "1.3.6.1.2.1.47.1.1.1.1.4";
const ENT_CLASS: &str = "1.3.6.1.2.1.47.1.1.1.1.5";
const ENT_NAME: &str = "1.3.6.1.2.1.47.1.1.1.1.7";
const ENT_HW_REV: &str = "1.3.6.1.2.1.47.1.1.1.1.8";
const ENT_FW_REV: &str = "1.3.6.1.2.1.47.1.1.1.1.9";
const ENT_SW_REV: &str = "1.3.6.1.2.1.47.1.1.1.1.10";
const ENT_SENSOR: &str = "1.3.6.1.2.1.99.1.1.1";
const CISCO_ENT_SENSOR: &str = "1.3.6.1.4.1.9.9.91.1.1.1.1";
const CISCO_CPU_PHYS: &str = "1.3.6.1.4.1.9.9.109.1.1.1.1.2";
const CISCO_MEMPOOL_NAME: &str = "1.3.6.1.4.1.9.9.48.1.1.1.2";
const CISCO_MEMPOOL_USED: &str = "1.3.6.1.4.1.9.9.48.1.1.1.5";
const CISCO_MEMPOOL_FREE: &str = "1.3.6.1.4.1.9.9.48.1.1.1.6";
const CEMP_NAME: &str = "1.3.6.1.4.1.9.9.221.1.1.1.1.3";
const CEMP_USED: &str = "1.3.6.1.4.1.9.9.221.1.1.1.1.7";
const CEMP_FREE: &str = "1.3.6.1.4.1.9.9.221.1.1.1.1.8";
const ENVMON_TEMP_DESCR: &str = "1.3.6.1.4.1.9.9.13.1.3.1.2";
const ENVMON_TEMP_VALUE: &str = "1.3.6.1.4.1.9.9.13.1.3.1.3";
const ENVMON_TEMP_STATE: &str = "1.3.6.1.4.1.9.9.13.1.3.1.6";
const ENVMON_FAN_DESCR: &str = "1.3.6.1.4.1.9.9.13.1.4.1.2";
const ENVMON_FAN_STATE: &str = "1.3.6.1.4.1.9.9.13.1.4.1.3";
const ENVMON_PSU_DESCR: &str = "1.3.6.1.4.1.9.9.13.1.5.1.2";
const ENVMON_PSU_STATE: &str = "1.3.6.1.4.1.9.9.13.1.5.1.3";
const VTP_VLAN_NAME: &str = "1.3.6.1.4.1.9.9.46.1.3.1.1.4";
const DOT1Q_VLAN_NAME: &str = "1.3.6.1.2.1.17.7.1.4.3.1.1";
const PETH_PORT_DETECT: &str = "1.3.6.1.2.1.105.1.1.1.6";
const PETH_MAIN_POWER: &str = "1.3.6.1.2.1.105.1.3.1.1.2";
const PETH_MAIN_CONSUMPTION: &str = "1.3.6.1.2.1.105.1.3.1.1.4";
const FG_MEM_CAP: &str = "1.3.6.1.4.1.12356.101.4.1.5.0";
const FG_DISK_USED: &str = "1.3.6.1.4.1.12356.101.4.1.6.0";
const FG_DISK_CAP: &str = "1.3.6.1.4.1.12356.101.4.1.7.0";
const FG_HW_SENSOR_NAME: &str = "1.3.6.1.4.1.12356.101.4.3.2.1.2";
const FG_HW_SENSOR_VALUE: &str = "1.3.6.1.4.1.12356.101.4.3.2.1.3";
const FG_HW_SENSOR_ALARM: &str = "1.3.6.1.4.1.12356.101.4.3.2.1.4";
const LM_TEMP_DEVICE: &str = "1.3.6.1.4.1.2021.13.16.2.1.2";
const LM_TEMP_VALUE: &str = "1.3.6.1.4.1.2021.13.16.2.1.3";
const IF_DESCR: &str = "1.3.6.1.2.1.2.2.1.2";
const IF_SPEED: &str = "1.3.6.1.2.1.2.2.1.5";
const IF_PHYS: &str = "1.3.6.1.2.1.2.2.1.6";
const IF_ADMIN: &str = "1.3.6.1.2.1.2.2.1.7";
const IF_OPER: &str = "1.3.6.1.2.1.2.2.1.8";
const IF_IN_OCTETS: &str = "1.3.6.1.2.1.2.2.1.10";
const IF_IN_ERR: &str = "1.3.6.1.2.1.2.2.1.14";
const IF_OUT_OCTETS: &str = "1.3.6.1.2.1.2.2.1.16";
const IF_OUT_ERR: &str = "1.3.6.1.2.1.2.2.1.20";
const IF_NAME: &str = "1.3.6.1.2.1.31.1.1.1.1";
const IF_HC_IN: &str = "1.3.6.1.2.1.31.1.1.1.6";
const IF_HC_OUT: &str = "1.3.6.1.2.1.31.1.1.1.10";
const IF_HIGH_SPEED: &str = "1.3.6.1.2.1.31.1.1.1.15";
const IF_ALIAS: &str = "1.3.6.1.2.1.31.1.1.1.18";
const DOT1Q_PVID: &str = "1.3.6.1.2.1.17.7.1.4.5.1.1";
const HR_SYSTEM_UPTIME: &str = "1.3.6.1.2.1.25.1.1.0";
const TP_CPU_1MIN: &str = "1.3.6.1.4.1.11863.6.4.1.1.1.1.3";
const TP_MEM_UTIL: &str = "1.3.6.1.4.1.11863.6.4.1.2.1.1.2";
const HR_PROC_LOAD: &str = "1.3.6.1.2.1.25.3.3.1.2";
const HR_STORAGE_TYPE: &str = "1.3.6.1.2.1.25.2.3.1.2";
const HR_STORAGE_SIZE: &str = "1.3.6.1.2.1.25.2.3.1.5";
const HR_STORAGE_USED: &str = "1.3.6.1.2.1.25.2.3.1.6";
const ENT_MODEL: &str = "1.3.6.1.2.1.47.1.1.1.1.13";
const ENT_SERIAL: &str = "1.3.6.1.2.1.47.1.1.1.1.11";
const CISCO_CPU_5MIN: &str = "1.3.6.1.4.1.9.9.109.1.1.1.1.8";
const FG_VERSION: &str = "1.3.6.1.4.1.12356.101.4.1.1.0";
const FG_CPU: &str = "1.3.6.1.4.1.12356.101.4.1.3.0";
const FG_MEM: &str = "1.3.6.1.4.1.12356.101.4.1.4.0";
const FG_SERIAL: &str = "1.3.6.1.4.1.12356.100.1.1.1.0";
const LLDP_LOC_PORTID: &str = "1.0.8802.1.1.2.1.3.7.1.3";
const LLDP_LOC_PORTDESC: &str = "1.0.8802.1.1.2.1.3.7.1.4";
const LLDP_REM_PORTID: &str = "1.0.8802.1.1.2.1.4.1.1.7";
const LLDP_REM_PORTDESC: &str = "1.0.8802.1.1.2.1.4.1.1.8";
const LLDP_REM_SYSNAME: &str = "1.0.8802.1.1.2.1.4.1.1.9";
const LLDP_REM_MGMT: &str = "1.0.8802.1.1.2.1.4.2.1.4";
const CDP_ADDRESS: &str = "1.3.6.1.4.1.9.9.23.1.2.1.1.4";
const CDP_DEVICE_ID: &str = "1.3.6.1.4.1.9.9.23.1.2.1.1.6";
const CDP_DEVICE_PORT: &str = "1.3.6.1.4.1.9.9.23.1.2.1.1.7";

#[cfg(test)]
mod tests {
    use super::*;
    #[tokio::test]
    async fn discovery_keeps_the_last_answer() {
        // v3 without a user fails before anything is sent, like a device that doesn't answer.
        let c = SnmpClient::new("127.0.0.1", &toml::from_str("version = '3'").unwrap());
        c.last_good.lock().unwrap().insert(DOT1Q_VLAN_NAME, BTreeMap::from([(20, SVal::Str(b"office".to_vec()))]));
        let (_, vlans, all) = c.discover().await;
        assert_eq!((vlans[0].id, vlans[0].name.as_deref(), all), (20, Some("office"), false));
    }

    #[test]
    fn text_or_binary() {
        for (raw, shown) in [
            (&b"Intel Ethernet\0"[..], "Intel Ethernet"),
            (b"Gi1/0/1 ", "Gi1/0/1"),
            (b"\xbc\x24\x11\x41\x42\x43", "bc:24:11:41:42:43"),
            (b"\xbc\x24\x31\x41\x42\x00", "bc:24:31:41:42:00"),
            (b"\0\0\0\0\0\0", "00:00:00:00:00:00"),
        ] {
            assert_eq!(SVal::Str(raw.to_vec()).as_string().as_deref(), Some(shown));
        }
    }

    #[test]
    fn bsd_real_memory() {
        let u = |n: &str| Usage { name: n.into(), used: 1, total: 2 };
        let mut both = vec![u("Physical memory"), u("Real memory")];
        drop_bsd_real_memory(&mut both);
        assert_eq!(both.iter().map(|m| m.name.as_str()).collect::<Vec<_>>(), ["Physical memory"]);
        let mut only = vec![u("Real memory")];
        drop_bsd_real_memory(&mut only);
        assert_eq!(only.len(), 1);
    }

    #[test]
    fn version_from_sysdescr() {
        let d = "Cisco IOS Software, C2960X Software (C2960X-UNIVERSALK9-M), Version 15.2(7)E8, RELEASE SOFTWARE (fc3)";
        assert_eq!(guess_version(d).as_deref(), Some("15.2(7)E8"));
    }
    #[test]
    fn oid_parse() {
        assert_eq!(parse_oid(".1.3.6.1"), vec![1, 3, 6, 1]);
    }
}
