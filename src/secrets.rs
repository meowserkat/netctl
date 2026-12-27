//! Secret handling for device settings that travel as JSON between the dashboard and
//! the server. A secret is any object with a single key out of `env`, `file`, `enc`,
//! `value` (see `config::Secret`), plus two dashboard-only forms:
//! `{"stored": "..."}` (the masked value the edit form got back) and `{"value": ""}`;
//! both mean "keep what is stored".

use anyhow::{Result, bail};
use regex::Regex;
use serde_json::{Map, Value};
use std::sync::LazyLock;

fn secret_kind(v: &Value) -> Option<(&str, &Value)> {
    let o = v.as_object()?;
    if o.len() != 1 {
        return None;
    }
    let (k, val) = o.iter().next()?;
    matches!(k.as_str(), "env" | "file" | "enc" | "value" | "stored").then_some((k.as_str(), val))
}

/// Encrypt plaintext secrets in `new` and fill "keep" markers from `old` (same path).
/// Returns how many stored secrets were kept.
pub fn seal(new: &mut Value, old: Option<&Value>) -> Result<usize> {
    let mut kept = 0;
    if let Some((kind, val)) = secret_kind(new) {
        let text = val.as_str().unwrap_or("");
        let keep = kind == "stored" || (kind == "value" && text.is_empty());
        *new = if keep {
            match old {
                Some(o) if secret_kind(o).is_some() => {
                    kept += 1;
                    o.clone()
                }
                _ => Value::Null,
            }
        } else if kind == "value" {
            serde_json::json!({ "enc": crate::crypto::encrypt(text)? })
        } else if matches!(kind, "env" | "file") && old != Some(&*new) {
            // Otherwise anyone signed in could have netctl send any file or environment
            // variable of the server to a "device" of their choosing.
            bail!("{{ {kind} = ... }} secrets can only be set in netctl.toml");
        } else {
            new.clone()
        };
        return Ok(kept);
    }
    match new {
        Value::Object(map) => {
            let keys: Vec<String> = map.keys().cloned().collect();
            for k in keys {
                let o = old.and_then(|o| o.get(&k));
                kept += seal(map.get_mut(&k).unwrap(), o)?;
            }
            map.retain(|_, v| !v.is_null());
        }
        Value::Array(items) => {
            for (i, it) in items.iter_mut().enumerate() {
                kept += seal(it, old.and_then(|o| o.get(i)))?;
            }
        }
        _ => {}
    }
    Ok(kept)
}

/// Replace secrets with a description that never contains the secret itself.
pub fn mask(v: &mut Value) {
    if let Some((kind, val)) = secret_kind(v) {
        let label = match kind {
            "env" => format!("env:{}", val.as_str().unwrap_or("")),
            "file" => format!("file:{}", val.as_str().unwrap_or("")),
            "enc" => "encrypted".to_string(),
            _ => "plain text in config".to_string(),
        };
        let mut m = Map::new();
        m.insert("stored".into(), Value::String(label));
        *v = Value::Object(m);
        return;
    }
    match v {
        Value::Object(map) => map.values_mut().for_each(mask),
        Value::Array(items) => items.iter_mut().for_each(mask),
        _ => {}
    }
}

/// Hide passwords, communities and keys in CLI lines, configs and API replies, for the
/// audit log. Errs on the side of hiding too much.
pub fn redact(text: &str) -> String {
    const WORDS: &str = "password|passwd|passphrase|secret|community|psksecret|pre-shared-key|ppk-secret|key-string|private-key|wpa-psk|api[-_]?key|api[-_]?secret|api[-_]?token|access[-_]?token|client[-_]?secret|cipassword";
    // A password can hold an escaped quote; JSON_ESC is the same for JSON inside a string.
    static JSON: LazyLock<Regex> = LazyLock::new(|| Regex::new(&format!(r#"(?i)("[\w-]*(?:{WORDS}|token)[\w-]*"\s*:\s*")(?:[^"\\]|\\.)+"#)).unwrap());
    static JSON_ESC: LazyLock<Regex> = LazyLock::new(|| Regex::new(&format!(r#"(?i)("[\w-]*(?:{WORDS}|passwd|token)[\w-]*\\?"\s*:\s*\\?")[^"\\]+"#)).unwrap());
    static XML: LazyLock<Regex> = LazyLock::new(|| Regex::new(&format!(r"(?i)(<[\w-]*(?:{WORDS})[\w-]*>)[^<]+")).unwrap());
    // The value is a quoted text, the same with its quotes escaped inside JSON, or one word. A
    // word can hold quotes and backslashes, but a quote before , ] } or : ends a JSON string.
    // "password 7 0822455D", "secret 9 $9$...", "set psksecret ENC abc", "community public RO"
    static CLI: LazyLock<Regex> = LazyLock::new(|| Regex::new(&format!(r#"(?i)((?:^|[\s"])(?:[\w-]*-)?(?:{WORDS})[ \t:=]+(?:(?:\d{{1,2}}|ENC|sha256|sha512|encrypted)[ \t]+)?)(?:"(?:[^"\\\n]|\\.)*"?|\\"(?:[^"\\]|\\{{3}}["\\]|\\{{1,2}}[^"\\])*(?:\\")?|'(?:[^'"\\\n]|\\\S)*'|(?:[^\s"\\]|\\[^\s"])(?:[^\s"\\]|\\\S|"[^\s"\\,\]}}:])*)"#)).unwrap());
    static SNMPV3: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)\b((?:auth[ \t]+(?:md5|sha[\w-]*(?:[ \t]+\d{3})?)|priv[ \t]+(?:des|3des|aes[\w-]*(?:[ \t]+\d{3})?))[ \t]+)\S+").unwrap());
    static KEYS: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)\b((?:tacacs|radius|server)[\w-]*[^\n]*?[ \t]key[ \t]+(?:\d{1,2}[ \t]+)?|crypto isakmp key[ \t]+(?:\d[ \t]+)?)\S+").unwrap());
    let mut out = text.to_string();
    for re in [&JSON, &JSON_ESC, &XML, &SNMPV3, &KEYS, &CLI] {
        out = re.replace_all(&out, "${1}***").into_owned();
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn redacts_audit_text() {
        for (line, gone) in [
            ("username admin privilege 15 secret 9 $9$abc", "$9$abc"),
            ("enable password hunter2", "hunter2"),
            ("line vty 0 4\n password 7 0822455D0A16", "0822455D0A16"),
            ("snmp-server community s3cr3t RO", "s3cr3t"),
            ("snmp-server user u g v3 auth sha AuthPw1 priv aes 128 PrivPw1", "AuthPw1"),
            ("snmp-server user u g v3 auth sha AuthPw1 priv aes 128 PrivPw1", "PrivPw1"),
            ("set psksecret ENC abcDEF==", "abcDEF"),
            ("radius-server host 10.0.0.1 key 7 13061E010803", "13061E010803"),
            ("crypto isakmp key 0 vpnkey address 0.0.0.0", "vpnkey"),
            (r#"{"type":"push_config","lines":["enable secret topsecret"],"save":true}"#, "topsecret"),
            (r#"{"type":"api_request","body":{"password":"pw123","name":"x"}}"#, "pw123"),
            ("<password>xmlpw</password>", "xmlpw"),
            (r#"set passwd "hunter2""#, "hunter2"),
            (r#"set psksecret "my long key""#, "key\""),
            (r#"set psksecret "a\"tail""#, "tail"),
            (r#"{"type":"push_config","lines":["set psksecret \"my longkey\""],"save":true}"#, "longkey"),
            (r#"{"type":"push_config","lines":["set psksecret \"a\\\"tail\""],"save":true}"#, "tail"),
            (r"enable secret ab\cdtail", "tail"),
            (r#"enable secret ab"cdtail"#, "tail"),
            (r"set psksecret 'my keytail'", "tail"),
            (r#"{"type":"api_request","body":{"password":"a\"tail","name":"x"}}"#, "tail"),
        ] {
            let r = redact(line);
            assert!(!r.contains(gone), "{line} -> {r}");
            assert!(r.contains("***"));
        }
        let plain = "interface GigabitEthernet1/0/5\n description printer\n switchport access vlan 30";
        assert_eq!(redact(plain), plain);
        // The action stays readable JSON, and only the password goes.
        for (lines, left) in [
            (json!(["enable secret topsecret", "end"]), json!(["enable secret ***", "end"])),
            (json!(["enable secret ab\\cd", "end"]), json!(["enable secret ***", "end"])),
            (json!(["enable secret ab\"cd", "end"]), json!(["enable secret ***", "end"])),
            (json!(["enable secret ab\\", "end"]), json!(["enable secret ***", "end"])),
            (json!(["set psksecret 'my key'", "end"]), json!(["set psksecret ***", "end"])),
            (json!(["set psksecret \"my \\\"key\"", "end"]), json!(["set psksecret ***", "end"])),
        ] {
            let r = redact(&json!({"lines": lines}).to_string());
            assert_eq!(serde_json::from_str::<Value>(&r).unwrap(), json!({"lines": left}));
        }
    }

    #[test]
    fn server_side_secrets_only_from_config() {
        let mut new = json!({"snmp": {"community": {"file": "/etc/shadow"}}});
        assert!(seal(&mut new, None).is_err());
        let mut new = json!({"snmp": {"community": {"env": "NETCTL_TOKEN"}}});
        assert!(seal(&mut new, Some(&json!({"snmp": {"community": {"env": "COMM"}}}))).is_err());
    }

    #[test]
    fn seal_and_mask() {
        crate::crypto::init(&std::env::temp_dir().join(format!("netctl-secrets-{}", std::process::id()))).unwrap();
        let old = json!({"name": "sw1", "ssh": {"username": "a", "password": {"enc": "v1:OLD"}}, "snmp": {"community": {"env": "COMM"}}});
        let mut new = json!({
            "name": "sw1",
            "ssh": {"username": "a", "password": {"value": ""}, "enable_password": {"value": "en4ble"}},
            "snmp": {"community": {"stored": "env:COMM"}, "write_community": {"value": ""}}
        });
        assert_eq!(seal(&mut new, Some(&old)).unwrap(), 2, "two stored secrets kept");
        assert_eq!(new["ssh"]["password"], json!({"enc": "v1:OLD"}), "blank keeps old");
        assert_eq!(new["snmp"]["community"], json!({"env": "COMM"}), "masked value keeps old");
        assert!(new["snmp"].get("write_community").is_none(), "blank with nothing stored is dropped");
        let enc = new["ssh"]["enable_password"]["enc"].as_str().unwrap();
        assert_eq!(crate::crypto::decrypt(enc).unwrap(), "en4ble");

        let mut shown = new.clone();
        mask(&mut shown);
        assert_eq!(shown["ssh"]["enable_password"], json!({"stored": "encrypted"}));
        assert_eq!(shown["snmp"]["community"], json!({"stored": "env:COMM"}));
        assert!(!shown.to_string().contains("v1:"));
    }
}
