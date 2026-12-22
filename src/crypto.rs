//! Encryption of stored credentials (AES-256-GCM).
//!
//! The 256-bit key comes from, in order:
//! 1. `NETCTL_MASTER_PASSWORD`: stretched with Argon2id and a per-install salt
//!    (`<data_dir>/master.salt`). The key is then never on disk.
//! 2. `<data_dir>/master.key`: 32 random bytes created on first start (mode 0600).
//!
//! Ciphertext format: `v1:` + base64(nonce[12] || ciphertext+tag).

use aes_gcm::aead::{Aead, KeyInit};
use aes_gcm::{Aes256Gcm, Nonce};
use anyhow::{Context, Result, anyhow, bail};
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as B64;
use std::path::Path;
use std::sync::OnceLock;

static KEY: OnceLock<[u8; 32]> = OnceLock::new();

pub const PASSWORD_ENV: &str = "NETCTL_MASTER_PASSWORD";

/// Load or create the master key. Safe to call more than once (first call wins).
pub fn init(data_dir: &Path) -> Result<()> {
    if KEY.get().is_some() {
        return Ok(());
    }
    create_private_dir(data_dir)?;
    let key = match std::env::var(PASSWORD_ENV).ok().filter(|p| !p.is_empty()) {
        Some(pw) => {
            let salt_path = data_dir.join("master.salt");
            let salt = match std::fs::read(&salt_path) {
                Ok(s) if s.len() >= 16 => s,
                Ok(_) => bail!("{} is corrupt (expected at least 16 bytes)", salt_path.display()),
                // Only a missing file may be created: replacing one we merely failed to read
                // would make every stored credential undecryptable.
                Err(e) if e.kind() != std::io::ErrorKind::NotFound => {
                    return Err(e).with_context(|| format!("reading {}", salt_path.display()));
                }
                Err(_) => {
                    let mut s = [0u8; 16];
                    rand::fill(&mut s);
                    write_private(&salt_path, &s)?;
                    s.to_vec()
                }
            };
            let mut k = [0u8; 32];
            argon2::Argon2::default()
                .hash_password_into(pw.as_bytes(), &salt, &mut k)
                .map_err(|e| anyhow!("deriving key from {PASSWORD_ENV}: {e}"))?;
            k
        }
        None => {
            let path = data_dir.join("master.key");
            match std::fs::read(&path) {
                Ok(b) if b.len() == 32 => b.try_into().unwrap(),
                Ok(_) => bail!("{} is corrupt (expected 32 bytes)", path.display()),
                Err(e) if e.kind() != std::io::ErrorKind::NotFound => {
                    return Err(e).with_context(|| format!("reading {}", path.display()));
                }
                Err(_) => {
                    let mut k = [0u8; 32];
                    rand::fill(&mut k);
                    write_private(&path, &k)?;
                    tracing::info!("created encryption key {} (back it up with the data folder)", path.display());
                    k
                }
            }
        }
    };
    let _ = KEY.set(key);
    Ok(())
}

fn key() -> Result<&'static [u8; 32]> {
    KEY.get().context("encryption key not initialised")
}

pub fn encrypt(plain: &str) -> Result<String> {
    let cipher = Aes256Gcm::new_from_slice(key()?).map_err(|e| anyhow!("{e}"))?;
    let mut nonce = [0u8; 12];
    rand::fill(&mut nonce);
    let ct = cipher.encrypt(&Nonce::from(nonce), plain.as_bytes()).map_err(|_| anyhow!("encryption failed"))?;
    let mut out = nonce.to_vec();
    out.extend(ct);
    Ok(format!("v1:{}", B64.encode(out)))
}

pub fn decrypt(enc: &str) -> Result<String> {
    let raw = enc.strip_prefix("v1:").context("unknown encrypted secret format")?;
    let bytes = B64.decode(raw).context("encrypted secret is not valid base64")?;
    if bytes.len() < 12 + 16 {
        bail!("encrypted secret is too short");
    }
    let cipher = Aes256Gcm::new_from_slice(key()?).map_err(|e| anyhow!("{e}"))?;
    let nonce: [u8; 12] = bytes[..12].try_into().unwrap();
    let pt = cipher
        .decrypt(&Nonce::from(nonce), &bytes[12..])
        .map_err(|_| anyhow!("cannot decrypt a stored secret: wrong master key or password ({PASSWORD_ENV} / master.key)"))?;
    Ok(String::from_utf8(pt)?)
}

/// Create the data folder, closed to other users. An existing folder keeps its mode.
pub fn create_private_dir(path: &Path) -> Result<()> {
    let mut b = std::fs::DirBuilder::new();
    b.recursive(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        b.mode(0o700);
    }
    b.create(path).with_context(|| format!("creating {}", path.display()))
}

/// Write a file readable only by the owner, atomically (temp file + rename).
pub fn write_private(path: &Path, data: &[u8]) -> Result<()> {
    let tmp = path.with_extension("tmp");
    // A leftover temp file would keep its old permissions.
    let _ = std::fs::remove_file(&tmp);
    {
        use std::io::Write;
        let mut opts = std::fs::OpenOptions::new();
        opts.write(true).create(true).truncate(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            opts.mode(0o600);
        }
        let mut f = opts.open(&tmp).with_context(|| format!("writing {}", tmp.display()))?;
        f.write_all(data)?;
        f.sync_all()?;
    }
    std::fs::rename(&tmp, path).with_context(|| format!("replacing {}", path.display()))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn roundtrip() {
        let dir = std::env::temp_dir().join(format!("netctl-crypto-{}", std::process::id()));
        init(&dir).unwrap();
        let e = encrypt("s3cret community").unwrap();
        assert!(e.starts_with("v1:"));
        assert!(!e.contains("s3cret"));
        assert_ne!(e, encrypt("s3cret community").unwrap(), "random nonce per encryption");
        assert_eq!(decrypt(&e).unwrap(), "s3cret community");
        let mut tampered = e.clone();
        tampered.pop();
        tampered.push(if e.ends_with('A') { 'B' } else { 'A' });
        assert!(decrypt(&tampered).is_err());
    }
}
