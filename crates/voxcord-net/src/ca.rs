//! Per-machine local ECDSA P-256 CA and dynamic leaf certificate minting.
//!
//! Each Voxcord installation generates its own unique local CA (never shared
//! across machines). Leaf certificates are minted on demand strictly for
//! intercepted Discord/telemetry hostnames and cached in memory.

use std::collections::HashMap;
use std::fs;
use std::io::BufReader;
use std::path::Path;
use std::sync::{Arc, RwLock};

use rcgen::{
    BasicConstraints, Certificate, CertificateParams, DistinguishedName, DnType,
    ExtendedKeyUsagePurpose, IsCa, KeyPair, KeyUsagePurpose, SanType,
};
use rustls::pki_types::{CertificateDer, PrivateKeyDer};
use rustls::ServerConfig;
use thiserror::Error;
use time::{Duration, OffsetDateTime};

#[derive(Debug, Error)]
pub enum CaError {
    #[error("certificate generation error: {0}")]
    Rcgen(#[from] rcgen::Error),
    #[error("tls config error: {0}")]
    Rustls(#[from] rustls::Error),
    #[error("io error: {0}")]
    Io(#[from] std::io::Error),
    #[error("invalid pem key or certificate: {0}")]
    Pem(String),
}

/// Per-machine local Certificate Authority with in-memory per-host leaf cache.
#[derive(Clone)]
pub struct LocalCa {
    ca_cert_pem: String,
    ca_cert_der: CertificateDer<'static>,
    ca_key_pem: String,
    leaf_cache: Arc<RwLock<HashMap<String, Arc<ServerConfig>>>>,
}

impl LocalCa {
    /// Generates a brand-new unique ECDSA P-256 local root CA in memory.
    pub fn generate() -> Result<Self, CaError> {
        let key_pair = KeyPair::generate_for(&rcgen::PKCS_ECDSA_P256_SHA256)?;
        let mut params = CertificateParams::default();
        params.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
        params.key_usages = vec![KeyUsagePurpose::KeyCertSign, KeyUsagePurpose::CrlSign];
        let mut dn = DistinguishedName::new();
        dn.push(DnType::CommonName, "Voxcord Local Proxy CA");
        dn.push(DnType::OrganizationName, "Voxcord Local");
        params.distinguished_name = dn;
        let now = OffsetDateTime::now_utc();
        params.not_before = now - Duration::days(1);
        params.not_after = now + Duration::days(3650);

        let cert = params.self_signed(&key_pair)?;
        let ca_cert_pem = cert.pem();
        let ca_cert_der = CertificateDer::from(cert.der().to_vec());
        let ca_key_pem = key_pair.serialize_pem();

        Ok(Self {
            ca_cert_pem,
            ca_cert_der,
            ca_key_pem,
            leaf_cache: Arc::new(RwLock::new(HashMap::new())),
        })
    }

    /// Loads an existing CA from `(cert_path, key_path)`, or generates and saves a new one.
    pub fn load_or_create(cert_path: &Path, key_path: &Path) -> Result<Self, CaError> {
        if cert_path.exists() && key_path.exists() {
            return Self::from_pem_files(cert_path, key_path);
        }
        if let Some(parent) = cert_path.parent() {
            fs::create_dir_all(parent)?;
        }
        if let Some(parent) = key_path.parent() {
            fs::create_dir_all(parent)?;
        }
        let ca = Self::generate()?;
        fs::write(cert_path, &ca.ca_cert_pem)?;
        fs::write(key_path, &ca.ca_key_pem)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(key_path, fs::Permissions::from_mode(0o600))?;
        }
        Ok(ca)
    }

    /// Loads an existing CA from PEM files on disk.
    pub fn from_pem_files(cert_path: &Path, key_path: &Path) -> Result<Self, CaError> {
        let ca_cert_pem = fs::read_to_string(cert_path)?;
        let ca_key_pem = fs::read_to_string(key_path)?;
        let mut reader = BufReader::new(ca_cert_pem.as_bytes());
        let certs: Vec<CertificateDer<'static>> = rustls_pemfile::certs(&mut reader)
            .collect::<Result<Vec<_>, _>>()
            .map_err(|e| CaError::Pem(e.to_string()))?;
        let ca_cert_der = certs
            .into_iter()
            .next()
            .ok_or_else(|| CaError::Pem("no certificate found in ca.pem".into()))?;
        // Validate the key parses cleanly
        let _ = KeyPair::from_pem(&ca_key_pem)?;
        Ok(Self {
            ca_cert_pem,
            ca_cert_der,
            ca_key_pem,
            leaf_cache: Arc::new(RwLock::new(HashMap::new())),
        })
    }

    /// Returns the PEM-encoded root CA certificate for per-user OS trust installation.
    pub fn cert_pem(&self) -> &str {
        &self.ca_cert_pem
    }

    /// Returns the DER-encoded root CA certificate (useful for test `RootCertStore`).
    pub fn cert_der(&self) -> CertificateDer<'static> {
        self.ca_cert_der.clone()
    }

    /// Returns a cached or freshly minted `rustls::ServerConfig` for `host`.
    pub fn server_config_for_host(&self, host: &str) -> Result<Arc<ServerConfig>, CaError> {
        let host_lower = host.to_ascii_lowercase();
        if let Some(cfg) = self
            .leaf_cache
            .read()
            .expect("leaf cache poisoned")
            .get(&host_lower)
            .cloned()
        {
            return Ok(cfg);
        }

        let ca_key = KeyPair::from_pem(&self.ca_key_pem)?;
        let ca_params = CertificateParams::from_ca_cert_pem(&self.ca_cert_pem)?;
        let ca_cert: Certificate = ca_params.self_signed(&ca_key)?;

        let leaf_key = KeyPair::generate_for(&rcgen::PKCS_ECDSA_P256_SHA256)?;
        let mut leaf_params = CertificateParams::default();
        leaf_params.is_ca = IsCa::NoCa;
        leaf_params.key_usages = vec![
            KeyUsagePurpose::DigitalSignature,
            KeyUsagePurpose::KeyEncipherment,
        ];
        leaf_params.extended_key_usages = vec![ExtendedKeyUsagePurpose::ServerAuth];
        let mut dn = DistinguishedName::new();
        dn.push(DnType::CommonName, host_lower.clone());
        leaf_params.distinguished_name = dn;
        let now = OffsetDateTime::now_utc();
        leaf_params.not_before = now - Duration::days(1);
        leaf_params.not_after = now + Duration::days(30);

        if let Ok(ip) = host_lower.parse::<std::net::IpAddr>() {
            leaf_params.subject_alt_names.push(SanType::IpAddress(ip));
        } else if let Ok(dns) = host_lower.clone().try_into() {
            leaf_params.subject_alt_names.push(SanType::DnsName(dns));
        }

        let leaf_cert = leaf_params.signed_by(&leaf_key, &ca_cert, &ca_key)?;
        let leaf_der = CertificateDer::from(leaf_cert.der().to_vec());
        let key_der = PrivateKeyDer::try_from(leaf_key.serialize_der())
            .map_err(|e| CaError::Pem(e.to_string()))?;

        #[allow(deprecated)]
        let provider = Arc::new(rustls::crypto::ring::default_provider());
        let mut config = ServerConfig::builder_with_provider(provider)
            .with_safe_default_protocol_versions()?
            .with_no_client_auth()
            .with_single_cert(vec![leaf_der, self.ca_cert_der.clone()], key_der)?;
        config.alpn_protocols = vec![b"http/1.1".to_vec()];

        let arc_cfg = Arc::new(config);
        self.leaf_cache
            .write()
            .expect("leaf cache poisoned")
            .insert(host_lower, arc_cfg.clone());
        Ok(arc_cfg)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn generates_ca_and_mints_leaf_certs() {
        let ca = LocalCa::generate().unwrap();
        assert!(ca.cert_pem().contains("BEGIN CERTIFICATE"));
        let cfg1 = ca.server_config_for_host("discord.com").unwrap();
        let cfg2 = ca.server_config_for_host("discord.com").unwrap();
        assert!(Arc::ptr_eq(&cfg1, &cfg2));
    }
}
