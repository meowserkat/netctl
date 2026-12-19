//! SNMP collector (v1/v2c/v3): system facts, IF-MIB counters, CPU/memory, LLDP and CDP
//! neighbours. Works against every vendor in the inventory, so it is also the
//! "LibreNMS-style" baseline that API drivers enrich.

use crate::config::{Secret, SnmpConfig};
use crate::model::{DeviceFacts, Interface, Neighbor, Snapshot};
use anyhow::{Context, Result, anyhow, bail};
use snmp2::{AsyncSession, Oid, Value, v3};
use std::collections::BTreeMap;
use std::time::Duration;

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
                let txt = String::from_utf8_lossy(s);
                // Binary strings (MAC addresses, chassis ids) render as hex.
                if s.iter().any(|b| *b < 0x20 && *b != b'\n' && *b != b'\r' && *b != b'\t') {
                    Some(hex_mac(s))
                } else {
                    Some(txt.trim_end_matches('\0').trim().to_string())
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
}

impl SnmpClient {
    pub fn new(host: &str, cfg: &SnmpConfig) -> Self {
        let addr = if host.contains(':') && !host.starts_with('[') {
            format!("[{host}]:{}", cfg.port)
        } else {
            format!("{host}:{}", cfg.port)
        };
        SnmpClient { addr, cfg: cfg.clone(), timeout: Duration::from_secs(cfg.timeout_secs.max(1)) }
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
                tokio::time::timeout(self.timeout, s.init()).await.map_err(|_| anyhow!("snmp v3 engine discovery timed out"))??;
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

    /// GET several scalar OIDs. Missing objects are simply absent from the result.
    pub async fn get(&self, oids: &[&str]) -> Result<BTreeMap<String, SVal>> {
        let mut sess = self.session(false).await?;
        let parsed: Vec<Vec<u64>> = oids.iter().map(|o| parse_oid(o)).collect();
        let mut out = BTreeMap::new();
        // One OID per request: some agents reject the whole PDU if one OID is unknown (v1).
        for p in &parsed {
            let oid = Oid::from(p.as_slice()).map_err(|e| anyhow!("bad oid: {e:?}"))?;
            let pdu = match tokio::time::timeout(self.timeout, sess.get(&oid)).await {
                Ok(Ok(pdu)) => pdu,
                Ok(Err(e)) => {
                    // Mismatched/stale replies poison the socket; start fresh.
                    tracing::debug!("snmp get {:?}: {e:?}", p);
                    sess = self.session(false).await?;
                    continue;
                }
                Err(_) => bail!("SNMP timeout talking to {}", self.addr),
            };
            for (o, v) in pdu.varbinds {
                if let Some(sv) = SVal::from_value(&v) {
                    out.insert(oid_parts(&o).iter().map(|x| x.to_string()).collect::<Vec<_>>().join("."), sv);
                }
            }
        }
        Ok(out)
    }

    /// Walk a subtree. Returns (index suffix after the base OID, value).
    pub async fn walk(&self, base: &str) -> Result<Vec<(Vec<u64>, SVal)>> {
        let base = parse_oid(base);
        let mut sess = self.session(false).await?;
        let mut cur = base.clone();
        let mut out = Vec::new();
        'outer: for _ in 0..2000 {
            let oid = Oid::from(cur.as_slice()).map_err(|e| anyhow!("bad oid: {e:?}"))?;
            let fut = async {
                if self.is_v1() { sess.getnext(&oid).await } else { sess.getbulk(&[&oid], 0, 30).await }
            };
            let pdu = tokio::time::timeout(self.timeout, fut)
                .await
                .map_err(|_| anyhow!("SNMP timeout talking to {}", self.addr))?
                .map_err(|e| anyhow!("SNMP error from {}: {e:?}", self.addr))?;
            if pdu.error_status != 0 {
                break;
            }
            let mut last = None;
            let mut got = 0;
            for (o, v) in pdu.varbinds {
                let parts = oid_parts(&o);
                if !parts.starts_with(&base) || parts <= cur {
                    break 'outer;
                }
                got += 1;
                last = Some(parts.clone());
                match SVal::from_value(&v) {
                    Some(sv) => out.push((parts[base.len()..].to_vec(), sv)),
                    None => break 'outer,
                }
            }
            match last {
                Some(l) if got > 0 => cur = l,
                _ => break,
            }
        }
        Ok(out)
    }

    /// Walk a column and key it by the last index component (ifIndex for IF-MIB).
    async fn column(&self, base: &str) -> BTreeMap<u32, SVal> {
        match self.walk(base).await {
            Ok(rows) => rows.into_iter().filter_map(|(idx, v)| Some((*idx.last()? as u32, v))).collect(),
            Err(e) => {
                tracing::debug!("walk {base}: {e:#}");
                BTreeMap::new()
            }
        }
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
            .get(&[SYS_DESCR, SYS_OBJECT_ID, SYS_UPTIME, SYS_NAME])
            .await
            .context("SNMP system group")?;
        if sys.is_empty() {
            bail!("no SNMP response from {}", self.addr);
        }
        let s = |k: &str| sys.get(k.trim_start_matches('.')).and_then(|v| v.as_string());
        let sys_oid = sys.get(SYS_OBJECT_ID).and_then(|v| match v {
            SVal::Oid(o) => Some(o.clone()),
            _ => None,
        });
        let enterprise = sys_oid.as_ref().and_then(|o| if o.starts_with(&[1, 3, 6, 1, 4, 1]) { o.get(6).copied() } else { None });
        let mut facts = DeviceFacts {
            hostname: s(SYS_NAME),
            description: s(SYS_DESCR),
            uptime_secs: sys.get(SYS_UPTIME).and_then(|v| v.as_u64()).map(|t| t / 100),
            vendor: enterprise.map(vendor_name),
            ..Default::default()
        };
        if let Some(d) = &facts.description {
            facts.os_version = guess_version(d);
        }

        // Interfaces (IF-MIB). 64-bit counters preferred, 32-bit as fallback.
        let names = self.column(IF_NAME).await;
        let descr = self.column(IF_DESCR).await;
        let alias = self.column(IF_ALIAS).await;
        let admin = self.column(IF_ADMIN).await;
        let oper = self.column(IF_OPER).await;
        let hspeed = self.column(IF_HIGH_SPEED).await;
        let speed = self.column(IF_SPEED).await;
        let mac = self.column(IF_PHYS).await;
        let mut hc_in = self.column(IF_HC_IN).await;
        let mut hc_out = self.column(IF_HC_OUT).await;
        if hc_in.is_empty() {
            hc_in = self.column(IF_IN_OCTETS).await;
            hc_out = self.column(IF_OUT_OCTETS).await;
        }
        let in_err = self.column(IF_IN_ERR).await;
        let out_err = self.column(IF_OUT_ERR).await;
        let pvid = self.column(DOT1Q_PVID).await; // keyed by bridge port; usually == ifIndex on switches

        let mut interfaces = Vec::new();
        let indices: std::collections::BTreeSet<u32> = descr.keys().chain(names.keys()).copied().collect();
        for idx in indices {
            let name = names
                .get(&idx)
                .and_then(|v| v.as_string())
                .filter(|s| !s.is_empty())
                .or_else(|| descr.get(&idx).and_then(|v| v.as_string()))
                .unwrap_or_else(|| format!("if{idx}"));
            interfaces.push(Interface {
                name,
                if_index: Some(idx),
                description: alias.get(&idx).and_then(|v| v.as_string()).filter(|s| !s.is_empty()),
                admin_up: admin.get(&idx).and_then(|v| v.as_u64()).map(|v| v == 1),
                oper_up: oper.get(&idx).and_then(|v| v.as_u64()).map(|v| v == 1),
                speed_mbps: hspeed
                    .get(&idx)
                    .and_then(|v| v.as_u64())
                    .filter(|v| *v > 0)
                    .or_else(|| speed.get(&idx).and_then(|v| v.as_u64()).map(|b| b / 1_000_000)),
                mac: mac.get(&idx).and_then(|v| match v {
                    SVal::Str(b) if b.len() == 6 => Some(hex_mac(b)),
                    _ => None,
                }),
                ip: None,
                vlan: pvid.get(&idx).and_then(|v| v.as_u64()).map(|v| v as u16),
                in_octets: hc_in.get(&idx).and_then(|v| v.as_u64()),
                out_octets: hc_out.get(&idx).and_then(|v| v.as_u64()),
                in_errors: in_err.get(&idx).and_then(|v| v.as_u64()),
                out_errors: out_err.get(&idx).and_then(|v| v.as_u64()),
            });
        }

        // CPU / memory: vendor MIBs first, HOST-RESOURCES as fallback.
        match enterprise {
            Some(9) => {
                let cpu = self.column(CISCO_CPU_5MIN).await;
                facts.cpu_pct = avg(cpu.values().filter_map(|v| v.as_u64()));
                let m = self.get(&[CISCO_MEM_USED, CISCO_MEM_FREE]).await.unwrap_or_default();
                if let (Some(u), Some(f)) = (m.get(CISCO_MEM_USED).and_then(|v| v.as_u64()), m.get(CISCO_MEM_FREE).and_then(|v| v.as_u64())) {
                    if u + f > 0 {
                        facts.mem_pct = Some(u as f64 * 100.0 / (u + f) as f64);
                    }
                }
            }
            Some(12356) => {
                let m = self.get(&[FG_CPU, FG_MEM, FG_SERIAL, FG_VERSION]).await.unwrap_or_default();
                facts.cpu_pct = m.get(FG_CPU).and_then(|v| v.as_u64()).map(|v| v as f64);
                facts.mem_pct = m.get(FG_MEM).and_then(|v| v.as_u64()).map(|v| v as f64);
                facts.serial = m.get(FG_SERIAL).and_then(|v| v.as_string());
                if let Some(v) = m.get(FG_VERSION).and_then(|v| v.as_string()) {
                    facts.os_version = Some(v);
                }
            }
            _ => {}
        }
        if facts.cpu_pct.is_none() {
            let loads = self.column(HR_PROC_LOAD).await;
            facts.cpu_pct = avg(loads.values().filter_map(|v| v.as_u64()));
        }
        if facts.mem_pct.is_none() {
            facts.mem_pct = self.hr_memory().await;
        }
        if facts.serial.is_none() {
            let ser = self.walk(ENT_SERIAL).await.unwrap_or_default();
            facts.serial = ser.into_iter().filter_map(|(_, v)| v.as_string()).find(|s| !s.is_empty());
        }
        if facts.model.is_none() {
            let models = self.walk(ENT_MODEL).await.unwrap_or_default();
            facts.model = models.into_iter().filter_map(|(_, v)| v.as_string()).find(|s| !s.is_empty());
        }

        let mut neighbors = self.lldp(&interfaces).await;
        if enterprise == Some(9) {
            neighbors.extend(self.cdp(&interfaces).await);
        }

        Ok(Snapshot {
            facts,
            interfaces,
            neighbors,
            sources: vec!["snmp".into()],
            ..Default::default()
        })
    }

    async fn hr_memory(&self) -> Option<f64> {
        let types = self.walk(HR_STORAGE_TYPE).await.ok()?;
        let ram_type = parse_oid(HR_STORAGE_RAM);
        let idx = types.iter().find_map(|(i, v)| match v {
            SVal::Oid(o) if *o == ram_type => i.last().copied(),
            _ => None,
        })?;
        let size_oid = format!("{HR_STORAGE_SIZE}.{idx}");
        let used_oid = format!("{HR_STORAGE_USED}.{idx}");
        let m = self.get(&[&size_oid, &used_oid]).await.ok()?;
        let size = m.get(&size_oid)?.as_u64()?;
        let used = m.get(&used_oid)?.as_u64()?;
        (size > 0).then(|| used as f64 * 100.0 / size as f64)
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

fn avg(it: impl Iterator<Item = u64>) -> Option<f64> {
    let v: Vec<u64> = it.collect();
    (!v.is_empty()).then(|| v.iter().sum::<u64>() as f64 / v.len() as f64)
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

fn guess_version(descr: &str) -> Option<String> {
    let re = regex::Regex::new(r"(?i)version\s+([\w.()\-]+)").ok()?;
    re.captures(descr).map(|c| c[1].trim_end_matches(',').to_string())
}

// --- OIDs ---------------------------------------------------------------------------
pub const SYS_DESCR: &str = "1.3.6.1.2.1.1.1.0";
pub const SYS_OBJECT_ID: &str = "1.3.6.1.2.1.1.2.0";
pub const SYS_UPTIME: &str = "1.3.6.1.2.1.1.3.0";
pub const SYS_NAME: &str = "1.3.6.1.2.1.1.5.0";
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
const HR_PROC_LOAD: &str = "1.3.6.1.2.1.25.3.3.1.2";
const HR_STORAGE_TYPE: &str = "1.3.6.1.2.1.25.2.3.1.2";
const HR_STORAGE_SIZE: &str = "1.3.6.1.2.1.25.2.3.1.5";
const HR_STORAGE_USED: &str = "1.3.6.1.2.1.25.2.3.1.6";
const HR_STORAGE_RAM: &str = "1.3.6.1.2.1.25.2.1.2";
const ENT_MODEL: &str = "1.3.6.1.2.1.47.1.1.1.1.13";
const ENT_SERIAL: &str = "1.3.6.1.2.1.47.1.1.1.1.11";
const CISCO_CPU_5MIN: &str = "1.3.6.1.4.1.9.9.109.1.1.1.1.8";
const CISCO_MEM_USED: &str = "1.3.6.1.4.1.9.9.48.1.1.1.5.1";
const CISCO_MEM_FREE: &str = "1.3.6.1.4.1.9.9.48.1.1.1.6.1";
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
