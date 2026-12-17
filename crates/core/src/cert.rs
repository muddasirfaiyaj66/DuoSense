//! Local TLS: a per-computer certificate authority and a server certificate.
//!
//! Phones need HTTPS for camera access. DuoSense creates, once per computer:
//!
//! * a **local CA** ("DuoSense Local CA (<computer>)"). It is restricted with
//!   X.509 *name constraints* to private LAN addresses and `localhost`, so even
//!   if its key leaked it could not impersonate any public website. Installing
//!   it on the phone (optional) removes the browser's certificate warning for
//!   good.
//! * a **server certificate** for this computer's LAN IPs, signed by that CA.
//!   Regenerated when the computer gets an IP it does not cover, or when it
//!   nears expiry. Phones that did not install the CA see the usual one-time
//!   warning instead.

use anyhow::{Context, Result};
use rcgen::{
    BasicConstraints, CertificateParams, CidrSubnet, DistinguishedName, DnType, ExtendedKeyUsagePurpose,
    GeneralSubtree, IsCa, KeyPair, KeyUsagePurpose, NameConstraints,
};
use std::{fs, net::IpAddr, path::Path};
use time::{Duration, OffsetDateTime};

pub struct TlsMaterial {
    /// Server certificate followed by the CA certificate (PEM chain).
    pub cert_pem: String,
    pub key_pem: String,
    /// SHA-256 fingerprint of the server certificate.
    pub fingerprint: String,
    /// The CA certificate in DER form, served to phones at /duosense-ca.crt.
    pub ca_der: Vec<u8>,
    /// SHA-256 fingerprint of the CA certificate (shown so users can compare).
    pub ca_fingerprint: String,
    pub ca_name: String,
}

#[derive(serde::Serialize, serde::Deserialize)]
struct LeafMeta {
    sans: Vec<String>,
    not_after: i64,
    #[serde(default)]
    ca_fingerprint: String,
}

#[derive(serde::Serialize, serde::Deserialize)]
struct CaMeta {
    cn: String,
}

/// Private ranges the CA may issue for (RFC 1918, link-local, loopback).
fn permitted_subtrees() -> Vec<GeneralSubtree> {
    vec![
        GeneralSubtree::IpAddress(CidrSubnet::V4([10, 0, 0, 0], [255, 0, 0, 0])),
        GeneralSubtree::IpAddress(CidrSubnet::V4([172, 16, 0, 0], [255, 240, 0, 0])),
        GeneralSubtree::IpAddress(CidrSubnet::V4([192, 168, 0, 0], [255, 255, 0, 0])),
        GeneralSubtree::IpAddress(CidrSubnet::V4([169, 254, 0, 0], [255, 255, 0, 0])),
        GeneralSubtree::IpAddress(CidrSubnet::V4([127, 0, 0, 0], [255, 0, 0, 0])),
        GeneralSubtree::DnsName("localhost".into()),
    ]
}

/// The CA's parameters are rebuilt identically from the stored name, so the
/// stored key can keep signing server certificates that chain to the CA the
/// phone installed.
fn ca_params(cn: &str) -> Result<CertificateParams> {
    let mut p = CertificateParams::new(Vec::<String>::new())?;
    let mut dn = DistinguishedName::new();
    dn.push(DnType::CommonName, cn);
    dn.push(DnType::OrganizationName, "DuoSense");
    p.distinguished_name = dn;
    p.is_ca = IsCa::Ca(BasicConstraints::Constrained(0));
    p.key_usages = vec![KeyUsagePurpose::KeyCertSign, KeyUsagePurpose::CrlSign, KeyUsagePurpose::DigitalSignature];
    p.name_constraints = Some(NameConstraints { permitted_subtrees: permitted_subtrees(), excluded_subtrees: vec![] });
    let now = OffsetDateTime::now_utc();
    p.not_before = now - Duration::days(1);
    p.not_after = now + Duration::days(3650);
    Ok(p)
}

struct Ca {
    cert: rcgen::Certificate,
    key: KeyPair,
    pem: String,
    der: Vec<u8>,
    name: String,
}

fn load_or_create_ca(dir: &Path) -> Result<Ca> {
    let (cp, kp, mp) = (dir.join("ca.pem"), dir.join("ca-key.pem"), dir.join("ca.json"));
    if let (Ok(pem), Ok(key), Ok(meta)) = (fs::read_to_string(&cp), fs::read_to_string(&kp), fs::read_to_string(&mp)) {
        if let (Ok(key), Ok(meta)) = (KeyPair::from_pem(&key), serde_json::from_str::<CaMeta>(&meta)) {
            // Re-create an issuer with the same name and key. The phone keeps the
            // original CA certificate (ca.pem), which has the same subject and key.
            let cert = ca_params(&meta.cn)?.self_signed(&key)?;
            let der = pem_to_der(&pem);
            return Ok(Ca { cert, key, pem, der, name: meta.cn });
        }
    }
    let host = crate::engine::hostname();
    let host: String = host.chars().filter(|c| c.is_ascii_alphanumeric() || *c == '-').take(32).collect();
    let cn = format!("DuoSense Local CA ({host})");
    let key = KeyPair::generate()?;
    let cert = ca_params(&cn)?.self_signed(&key)?;
    let pem = cert.pem();
    write_private(&kp, &key.serialize_pem())?;
    fs::write(&cp, &pem)?;
    fs::write(&mp, serde_json::to_string(&CaMeta { cn: cn.clone() })?)?;
    Ok(Ca { der: cert.der().to_vec(), cert, key, pem, name: cn })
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
    let ca = load_or_create_ca(dir).context("local certificate authority")?;
    let ca_fingerprint = sha256_fp(&ca.der);
    let (cp, kp, mp) = (dir.join("cert.pem"), dir.join("key.pem"), dir.join("cert.json"));
    let wanted = wanted_sans(ips);
    let now = OffsetDateTime::now_utc().unix_timestamp();

    let done = |leaf_pem: String, key_pem: String| {
        let fingerprint = sha256_fp(&pem_to_der(&leaf_pem));
        TlsMaterial {
            cert_pem: format!("{}\n{}", leaf_pem.trim_end(), ca.pem),
            key_pem,
            fingerprint,
            ca_der: ca.der.clone(),
            ca_fingerprint: ca_fingerprint.clone(),
            ca_name: ca.name.clone(),
        }
    };

    let old_meta = fs::read_to_string(&mp).ok().and_then(|m| serde_json::from_str::<LeafMeta>(&m).ok());
    if let (Ok(leaf), Ok(key), Some(meta)) = (fs::read_to_string(&cp), fs::read_to_string(&kp), &old_meta) {
        let covers = wanted.iter().all(|s| meta.sans.contains(s));
        let fresh = meta.not_after - now > 7 * 86_400;
        if covers && fresh && meta.ca_fingerprint == ca_fingerprint {
            return Ok(done(leaf, key));
        }
    }

    // Keep previously covered IPs so a laptop moving between networks does not
    // invalidate the certificate every time.
    let mut sans = wanted;
    if let Some(meta) = old_meta {
        for s in meta.sans {
            if !sans.contains(&s) && sans.len() < 24 {
                sans.push(s);
            }
        }
    }
    let mut params = CertificateParams::new(sans.clone())?;
    params.distinguished_name.push(DnType::CommonName, "DuoSense");
    params.distinguished_name.push(DnType::OrganizationName, "DuoSense");
    params.is_ca = IsCa::ExplicitNoCa;
    params.key_usages = vec![KeyUsagePurpose::DigitalSignature, KeyUsagePurpose::KeyEncipherment];
    params.extended_key_usages = vec![ExtendedKeyUsagePurpose::ServerAuth];
    params.use_authority_key_identifier_extension = true;
    let n = OffsetDateTime::now_utc();
    params.not_before = n - Duration::days(1);
    // Apple rejects server certificates valid for more than 398 days.
    let not_after = n + Duration::days(397);
    params.not_after = not_after;
    let key = KeyPair::generate()?;
    let leaf = params.signed_by(&key, &ca.cert, &ca.key)?;
    let (leaf_pem, key_pem) = (leaf.pem(), key.serialize_pem());
    fs::write(&cp, &leaf_pem)?;
    write_private(&kp, &key_pem)?;
    fs::write(&mp, serde_json::to_string(&LeafMeta { sans, not_after: not_after.unix_timestamp(), ca_fingerprint: ca_fingerprint.clone() })?)?;
    Ok(done(leaf_pem, key_pem))
}

/// Write a private key readable only by the current user where supported.
fn write_private(path: &Path, data: &str) -> Result<()> {
    #[cfg(unix)]
    {
        use std::io::Write;
        use std::os::unix::fs::OpenOptionsExt;
        let mut f = fs::OpenOptions::new().write(true).create(true).truncate(true).mode(0o600).open(path)?;
        f.write_all(data.as_bytes())?;
        Ok(())
    }
    #[cfg(not(unix))]
    {
        // %APPDATA% is already private to the user on Windows.
        fs::write(path, data)?;
        Ok(())
    }
}

fn pem_to_der(pem: &str) -> Vec<u8> {
    use base64::Engine as _;
    let b64: String = pem
        .lines()
        .skip_while(|l| !l.starts_with("-----BEGIN"))
        .skip(1)
        .take_while(|l| !l.starts_with("-----END"))
        .collect();
    base64::engine::general_purpose::STANDARD.decode(b64).unwrap_or_default()
}

fn sha256_fp(der: &[u8]) -> String {
    use sha2::{Digest, Sha256};
    Sha256::digest(der).iter().map(|b| format!("{b:02X}")).collect::<Vec<_>>().join(":")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp(name: &str) -> std::path::PathBuf {
        let d = std::env::temp_dir().join(format!("duosense-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        d
    }

    #[test]
    fn creates_reuses_and_extends() {
        let dir = tmp("cert");
        let a: IpAddr = "192.168.1.10".parse().unwrap();
        let b: IpAddr = "10.0.0.7".parse().unwrap();
        let t1 = load_or_create(&dir, &[a]).unwrap();
        let t2 = load_or_create(&dir, &[a]).unwrap();
        assert_eq!(t1.fingerprint, t2.fingerprint, "server cert reused");
        let t3 = load_or_create(&dir, &[b]).unwrap();
        assert_ne!(t1.fingerprint, t3.fingerprint, "regenerated for new IP");
        assert_eq!(t1.ca_fingerprint, t3.ca_fingerprint, "CA never changes");
        let meta: LeafMeta = serde_json::from_str(&fs::read_to_string(dir.join("cert.json")).unwrap()).unwrap();
        assert!(meta.sans.contains(&"192.168.1.10".into()) && meta.sans.contains(&"10.0.0.7".into()));
        assert_eq!(t3.cert_pem.matches("BEGIN CERTIFICATE").count(), 2, "chain includes CA");
        let _ = fs::remove_dir_all(&dir);
    }

    /// The server certificate must verify against the stored CA with a real
    /// TLS stack, including after the CA is reloaded from disk.
    #[test]
    fn chain_verifies_with_rustls() {
        use rustls::client::danger::ServerCertVerifier;
        use rustls::pki_types::{CertificateDer, ServerName, UnixTime};
        let dir = tmp("chain");
        let ip: IpAddr = "192.168.50.2".parse().unwrap();
        let first = load_or_create(&dir, &[ip]).unwrap();
        // Force a new server certificate signed by the *reloaded* CA.
        fs::remove_file(dir.join("cert.json")).unwrap();
        let t = load_or_create(&dir, &[ip]).unwrap();
        assert_eq!(first.ca_der, t.ca_der);

        let mut roots = rustls::RootCertStore::empty();
        roots.add(CertificateDer::from(t.ca_der.clone())).unwrap();
        #[allow(deprecated)]
        let provider = std::sync::Arc::new(rustls::crypto::ring::default_provider());
        let verifier = rustls::client::WebPkiServerVerifier::builder_with_provider(roots.into(), provider).build().unwrap();
        let leaf = CertificateDer::from(pem_to_der(&t.cert_pem));
        let name = ServerName::IpAddress(rustls::pki_types::IpAddr::from(ip));
        verifier.verify_server_cert(&leaf, &[], &name, &[], UnixTime::now()).expect("server cert chains to CA");

        // Name constraints: a certificate for a public IP must be rejected.
        let mut evil = CertificateParams::new(vec!["8.8.8.8".to_string()]).unwrap();
        evil.is_ca = IsCa::ExplicitNoCa;
        let ca = load_or_create_ca(&dir).unwrap();
        let k = KeyPair::generate().unwrap();
        let bad = evil.signed_by(&k, &ca.cert, &ca.key).unwrap();
        let bad_name = ServerName::IpAddress(rustls::pki_types::IpAddr::from("8.8.8.8".parse::<IpAddr>().unwrap()));
        assert!(
            verifier.verify_server_cert(&CertificateDer::from(bad.der().to_vec()), &[], &bad_name, &[], UnixTime::now()).is_err(),
            "CA must not be usable for public addresses"
        );
        let _ = fs::remove_dir_all(&dir);
    }
}
