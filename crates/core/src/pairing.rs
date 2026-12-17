//! One-time pairing tokens and remembered devices.

use parking_lot::Mutex;
use rand::RngCore;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    path::PathBuf,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};
use subtle::ConstantTimeEq;

pub const TOKEN_TTL: Duration = Duration::from_secs(300);

fn random_hex(bytes: usize) -> String {
    let mut b = vec![0u8; bytes];
    rand::thread_rng().fill_bytes(&mut b);
    hex::encode(b)
}

fn sha256_hex(s: &str) -> String {
    hex::encode(Sha256::digest(s.as_bytes()))
}

fn now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Device {
    pub id: String,
    pub name: String,
    /// SHA-256 of the device secret; the secret itself is only on the phone.
    secret_hash: String,
    pub added_at: u64,
    pub last_seen: u64,
}

pub struct Pairing {
    token: Mutex<Option<(String, Instant)>>,
    devices: Mutex<Vec<Device>>,
    path: Option<PathBuf>,
}

impl Pairing {
    pub fn load(path: Option<PathBuf>) -> Self {
        let devices = path
            .as_ref()
            .and_then(|p| std::fs::read_to_string(p).ok())
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_default();
        Self { token: Mutex::new(None), devices: Mutex::new(devices), path }
    }

    /// The current token, creating a fresh one if there is none or it expired.
    /// Returns the token and the seconds left.
    pub fn current_token(&self) -> (String, u64) {
        let mut t = self.token.lock();
        match &*t {
            Some((tok, at)) if at.elapsed() < TOKEN_TTL => {
                (tok.clone(), (TOKEN_TTL - at.elapsed()).as_secs())
            }
            _ => {
                let tok = random_hex(16);
                *t = Some((tok.clone(), Instant::now()));
                (tok, TOKEN_TTL.as_secs())
            }
        }
    }

    /// Consume the token. Succeeds once; the token is then gone.
    pub fn consume(&self, candidate: &str) -> bool {
        let mut t = self.token.lock();
        let ok = match &*t {
            Some((tok, at)) => {
                at.elapsed() < TOKEN_TTL
                    && bool::from(tok.as_bytes().ct_eq(candidate.as_bytes()))
            }
            None => false,
        };
        if ok {
            *t = None;
        }
        ok
    }

    /// Remember a newly approved phone. Returns (device id, secret).
    pub fn add_device(&self, name: &str) -> (String, String) {
        let id = random_hex(8);
        let secret = random_hex(32);
        let now = now_secs();
        let name: String = name.chars().take(64).collect();
        self.devices.lock().push(Device {
            id: id.clone(),
            name,
            secret_hash: sha256_hex(&secret),
            added_at: now,
            last_seen: now,
        });
        self.save();
        (id, secret)
    }

    pub fn verify(&self, id: &str, secret: &str) -> Option<Device> {
        let h = sha256_hex(secret);
        let mut list = self.devices.lock();
        let d = list
            .iter_mut()
            .find(|d| d.id == id && bool::from(d.secret_hash.as_bytes().ct_eq(h.as_bytes())))?;
        d.last_seen = now_secs();
        let d = d.clone();
        drop(list);
        self.save();
        Some(d)
    }

    pub fn devices(&self) -> Vec<Device> {
        self.devices.lock().clone()
    }

    pub fn forget(&self, id: &str) -> bool {
        let mut list = self.devices.lock();
        let before = list.len();
        list.retain(|d| d.id != id);
        let removed = list.len() != before;
        drop(list);
        self.save();
        removed
    }

    fn save(&self) {
        if let Some(p) = &self.path {
            if let Some(dir) = p.parent() {
                let _ = std::fs::create_dir_all(dir);
            }
            let json = serde_json::to_string_pretty(&*self.devices.lock()).unwrap_or_default();
            if let Err(e) = std::fs::write(p, json) {
                tracing::warn!("could not save devices: {e}");
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn token_is_one_time() {
        let p = Pairing::load(None);
        let (t, left) = p.current_token();
        assert_eq!(t.len(), 32);
        assert!(left > 290);
        assert_eq!(p.current_token().0, t, "stable until used");
        assert!(!p.consume("wrong"));
        assert!(p.consume(&t));
        assert!(!p.consume(&t), "second use fails");
        assert_ne!(p.current_token().0, t, "new token after use");
    }

    #[test]
    fn devices_persist_and_verify() {
        let path = std::env::temp_dir().join(format!("duosense-dev-{}.json", std::process::id()));
        let _ = std::fs::remove_file(&path);
        let p = Pairing::load(Some(path.clone()));
        let (id, secret) = p.add_device("Pixel");
        assert!(p.verify(&id, &secret).is_some());
        assert!(p.verify(&id, "nope").is_none());
        let p2 = Pairing::load(Some(path.clone()));
        assert_eq!(p2.devices().len(), 1);
        assert!(p2.verify(&id, &secret).is_some());
        assert!(!std::fs::read_to_string(&path).unwrap().contains(&secret), "secret not stored");
        assert!(p2.forget(&id));
        assert!(p2.verify(&id, &secret).is_none());
        let _ = std::fs::remove_file(&path);
    }
}
