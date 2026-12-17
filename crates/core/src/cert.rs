//! Locally generated, self-signed TLS certificate.
//!
//! Phones need HTTPS for camera access. The certificate is generated once,
//! stored next to the config and reused so the phone only has to accept it
//! once. It is regenerated when this computer gets an IP it does not cover,
//! or when it is close to expiry.

use anyhow::{Context, Result};
use std::{fs, net::IpAddr, path::Path};
use time::{Duration, OffsetDateTime};

pub struct TlsMaterial {
    pub cert_pem: String,
    pub key_pem: String,
    /// SHA-256 fingerprint of the DER certificate (shown in the UI).
    pub fingerprint: String,
}

#[derive(serde::Serialize, serde::Deserialize)]
struct Meta {
    sans: Vec<String>,
    not_after: i64,
}

fn wanted_sans(ips: &[IpAddr]) -> Vec<String> {
    let mut v: Vec<String> = vec!["localhost".into(), "127.0.0.1".into()];
    for ip in ips {
        let s = ip.to_string();
        if !v.contains(&s) {
            v.push(s);
        }
    }
    v
}

pub fn load_or_create(dir: &Path, ips: &[IpAddr]) -> Result<TlsMaterial> {
    fs::create_dir_all(dir).with_context(|| format!("creating {}", dir.display()))?;
    let (cp, kp, mp) = (dir.join("cert.pem"), dir.join("key.pem"), dir.join("cert.json"));
    let wanted = wanted_sans(ips);
    let now = OffsetDateTime::now_utc().unix_timestamp();

    if let (Ok(cert_pem), Ok(key_pem), Ok(meta)) =
        (fs::read_to_string(&cp), fs::read_to_string(&kp), fs::read_to_string(&mp))
    {
        if let Ok(meta) = serde_json::from_str::<Meta>(&meta) {
            let covers = wanted.iter().all(|s| meta.sans.contains(s));
            let fresh = meta.not_after - now > 7 * 86_400;
            if covers && fresh {
                let fingerprint = fingerprint_of(&cert_pem);
                return Ok(TlsMaterial { cert_pem, key_pem, fingerprint });
            }
        }
    }

    // Keep previously covered IPs so a laptop moving between networks does not
    // invalidate the certificate every time.
    let mut sans = wanted;
    if let Ok(Ok(meta)) = fs::read_to_string(&mp).map(|m| serde_json::from_str::<Meta>(&m)) {
        for s in meta.sans {
            if !sans.contains(&s) && sans.len() < 24 {
                sans.push(s);
            }
        }
    }
    let (cert_pem, key_pem, not_after) = generate(&sans)?;
    fs::write(&cp, &cert_pem)?;
    fs::write(&kp, &key_pem)?;
    fs::write(&mp, serde_json::to_string(&Meta { sans, not_after })?)?;
    let fingerprint = fingerprint_of(&cert_pem);
    Ok(TlsMaterial { cert_pem, key_pem, fingerprint })
}

fn generate(sans: &[String]) -> Result<(String, String, i64)> {
    let mut params = rcgen::CertificateParams::new(sans.to_vec())?;
    params
        .distinguished_name
        .push(rcgen::DnType::CommonName, "DuoSense (local)");
    params
        .distinguished_name
        .push(rcgen::DnType::OrganizationName, "DuoSense");
    let now = OffsetDateTime::now_utc();
    params.not_before = now - Duration::days(1);
    // Apple rejects server certificates valid for more than 398 days.
    let not_after = now + Duration::days(397);
    params.not_after = not_after;
    let key = rcgen::KeyPair::generate()?;
    let cert = params.self_signed(&key)?;
    Ok((cert.pem(), key.serialize_pem(), not_after.unix_timestamp()))
}

fn fingerprint_of(pem: &str) -> String {
    use base64::Engine as _;
    use sha2::{Digest, Sha256};
    let b64: String = pem
        .lines()
        .filter(|l| !l.starts_with("-----"))
        .collect();
    let der = base64::engine::general_purpose::STANDARD
        .decode(b64)
        .unwrap_or_default();
    let d = Sha256::digest(der);
    d.iter()
        .map(|b| format!("{b:02X}"))
        .collect::<Vec<_>>()
        .join(":")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn creates_reuses_and_extends() {
        let dir = std::env::temp_dir().join(format!("duosense-cert-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let a: IpAddr = "192.168.1.10".parse().unwrap();
        let b: IpAddr = "10.0.0.7".parse().unwrap();
        let t1 = load_or_create(&dir, &[a]).unwrap();
        let t2 = load_or_create(&dir, &[a]).unwrap();
        assert_eq!(t1.fingerprint, t2.fingerprint, "reused");
        let t3 = load_or_create(&dir, &[b]).unwrap();
        assert_ne!(t1.fingerprint, t3.fingerprint, "regenerated for new IP");
        let meta: Meta = serde_json::from_str(&fs::read_to_string(dir.join("cert.json")).unwrap()).unwrap();
        assert!(meta.sans.contains(&"192.168.1.10".into()) && meta.sans.contains(&"10.0.0.7".into()));
        let _ = fs::remove_dir_all(&dir);
    }
}
