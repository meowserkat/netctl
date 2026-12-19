//! Secret handling for device settings that travel as JSON between the dashboard and
//! the server. A secret is any object with a single key out of `env`, `file`, `enc`,
//! `value` (see `config::Secret`), plus two dashboard-only forms:
//! `{"stored": "..."}` (the masked value the edit form got back) and `{"value": ""}`;
//! both mean "keep what is stored".

use anyhow::Result;
use serde_json::{Map, Value};

fn secret_kind(v: &Value) -> Option<(&str, &Value)> {
    let o = v.as_object()?;
    if o.len() != 1 {
        return None;
    }
    let (k, val) = o.iter().next()?;
    matches!(k.as_str(), "env" | "file" | "enc" | "value" | "stored").then_some((k.as_str(), val))
}

/// Encrypt plaintext secrets in `new` and fill "keep" markers from `old` (same path).
pub fn seal(new: &mut Value, old: Option<&Value>) -> Result<()> {
    if let Some((kind, val)) = secret_kind(new) {
        let text = val.as_str().unwrap_or("");
        let keep = kind == "stored" || (kind == "value" && text.is_empty());
        *new = if keep {
            match old {
                Some(o) if secret_kind(o).is_some() => o.clone(),
                _ => Value::Null,
            }
        } else if kind == "value" {
            serde_json::json!({ "enc": crate::crypto::encrypt(text)? })
        } else {
            new.clone()
        };
        return Ok(());
    }
    match new {
        Value::Object(map) => {
            let keys: Vec<String> = map.keys().cloned().collect();
            for k in keys {
                let o = old.and_then(|o| o.get(&k));
                seal(map.get_mut(&k).unwrap(), o)?;
            }
            map.retain(|_, v| !v.is_null());
        }
        Value::Array(items) => {
            for (i, it) in items.iter_mut().enumerate() {
                seal(it, old.and_then(|o| o.get(i)))?;
            }
        }
        _ => {}
    }
    Ok(())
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

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn seal_and_mask() {
        crate::crypto::init(&std::env::temp_dir().join(format!("netctl-secrets-{}", std::process::id()))).unwrap();
        let old = json!({"name": "sw1", "ssh": {"username": "a", "password": {"enc": "v1:OLD"}}, "snmp": {"community": {"env": "COMM"}}});
        let mut new = json!({
            "name": "sw1",
            "ssh": {"username": "a", "password": {"value": ""}, "enable_password": {"value": "en4ble"}},
            "snmp": {"community": {"stored": "env:COMM"}, "write_community": {"value": ""}}
        });
        seal(&mut new, Some(&old)).unwrap();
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
