//! Self-signed certificates for direct HTTPS access
//! (`Mydia.RemoteAccess.Certificates`).
//!
//! Mirrors Elixir's openssl invocation and file layout: the certificate and
//! key live in the server data root (`mydia_config::data_root`: `MYDIA_DATA_DIR`,
//! else the per-OS default) as `mydia-self-signed.pem` and
//! `mydia-self-signed-key.pem`. The fingerprint is the SHA-256 of the DER
//! certificate, uppercase hex with colons.

use std::fmt;
use std::path::{Path, PathBuf};
use std::process::Command;

use base64::Engine as _;
use mydia_config::Config;
use sha2::{Digest as _, Sha256};

/// Certificate file name under the data directory.
pub const CERT_FILENAME: &str = "mydia-self-signed.pem";
/// Private key file name under the data directory.
pub const KEY_FILENAME: &str = "mydia-self-signed-key.pem";
const SUBJECT: &str = "/C=US/O=Mydia/CN=Mydia Self-Signed";
const DAYS: &str = "3650";

/// The paths and fingerprint of this instance's self-signed certificate.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CertificateInfo {
    pub cert_path: PathBuf,
    pub key_path: PathBuf,
    /// SHA-256 of the DER certificate, `"A1:B2:..."`, when readable.
    pub fingerprint: Option<String>,
}

/// Why a certificate could not be ensured.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CertificateError {
    /// Creating the data directory failed.
    DataDir { path: PathBuf, message: String },
    /// `openssl` failed or is missing.
    Generation(String),
}

impl fmt::Display for CertificateError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::DataDir { path, message } => {
                write!(f, "cannot create {}: {message}", path.display())
            }
            Self::Generation(message) => write!(f, "Failed to generate certificate: {message}"),
        }
    }
}

impl std::error::Error for CertificateError {}

/// The direct-URLs data directory (`:direct_urls` `data_dir` in
/// `config/runtime.exs`), resolved by [`mydia_config::data_root`]:
/// `MYDIA_DATA_DIR` when non-empty, else the per-OS default (`priv/data` on
/// Linux).
pub fn data_dir(config: &Config) -> PathBuf {
    config.data_root()
}

/// Ensures a self-signed certificate exists under `data_dir`, generating one
/// with openssl when either file is missing (`ensure_certificate/0`).
pub fn ensure_certificate(data_dir: &Path) -> Result<CertificateInfo, CertificateError> {
    let cert_path = data_dir.join(CERT_FILENAME);
    let key_path = data_dir.join(KEY_FILENAME);
    if let Err(error) = std::fs::create_dir_all(data_dir) {
        return Err(CertificateError::DataDir {
            path: data_dir.to_owned(),
            message: error.to_string(),
        });
    }
    if cert_path.exists() && key_path.exists() {
        return Ok(CertificateInfo {
            fingerprint: compute_fingerprint(&cert_path),
            cert_path,
            key_path,
        });
    }
    generate_certificate(data_dir, &cert_path, &key_path)
}

/// `compute_fingerprint/1`: SHA-256 of the first PEM certificate's DER bytes,
/// uppercase hex in colon-separated pairs. `None` when unreadable or not PEM.
pub fn compute_fingerprint(cert_path: &Path) -> Option<String> {
    let pem_data = match std::fs::read_to_string(cert_path) {
        Ok(data) => data,
        Err(error) => {
            tracing::error!("Failed to read certificate for fingerprint: {error:?}");
            return None;
        }
    };
    let der = pem_certificate_der(&pem_data)?;
    let hash = Sha256::digest(der);
    let hex: String = hash
        .iter()
        .fold(String::with_capacity(64), |mut out, byte| {
            use std::fmt::Write as _;
            let _ = write!(out, "{byte:02X}");
            out
        });
    Some(
        hex.as_bytes()
            .chunks(2)
            .map(|pair| String::from_utf8_lossy(pair).into_owned())
            .collect::<Vec<_>>()
            .join(":"),
    )
}

/// The DER bytes of the first certificate in a PEM string.
pub fn pem_certificate_der(pem: &str) -> Option<Vec<u8>> {
    const BEGIN: &str = "-----BEGIN CERTIFICATE-----";
    const END: &str = "-----END CERTIFICATE-----";
    let start = pem.find(BEGIN)? + BEGIN.len();
    let rest = &pem[start..];
    let end = rest.find(END)?;
    let body: String = rest[..end].chars().filter(|c| !c.is_whitespace()).collect();
    base64::engine::general_purpose::STANDARD.decode(body).ok()
}

fn generate_certificate(
    data_dir: &Path,
    cert_path: &Path,
    key_path: &Path,
) -> Result<CertificateInfo, CertificateError> {
    generate_certificate_with("openssl", data_dir, cert_path, key_path)
}

/// Runs `program` as Elixir runs openssl; when it is not installed (stock
/// Windows) the certificate is generated in process instead.
fn generate_certificate_with(
    program: &str,
    data_dir: &Path,
    cert_path: &Path,
    key_path: &Path,
) -> Result<CertificateInfo, CertificateError> {
    tracing::info!("Generating self-signed certificate for direct access...");
    let output = Command::new(program)
        .args(["req", "-x509", "-newkey", "rsa:2048", "-keyout"])
        .arg(key_path)
        .arg("-out")
        .arg(cert_path)
        .args(["-sha256", "-days", DAYS, "-nodes", "-subj", SUBJECT])
        .output();
    match output {
        Ok(output) if output.status.success() => {}
        Ok(output) => {
            let mut message = String::from_utf8_lossy(&output.stdout).into_owned();
            message.push_str(&String::from_utf8_lossy(&output.stderr));
            tracing::error!("Failed to generate certificate: {message}");
            return Err(CertificateError::Generation(message));
        }
        // SIMPLIFIED(remote_access): Elixir fails without openssl; the port
        // generates an ECDSA P-256 certificate in process instead (openssl
        // makes RSA 2048). A full port matches the key type.
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            tracing::info!("openssl is not installed; generating the certificate in process");
            generate_in_process(cert_path, key_path).map_err(|message| {
                tracing::error!("Failed to generate certificate: {message}");
                CertificateError::Generation(message)
            })?;
        }
        Err(error) => {
            tracing::error!("Failed to generate certificate: {error}");
            return Err(CertificateError::Generation(error.to_string()));
        }
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        std::fs::set_permissions(key_path, std::fs::Permissions::from_mode(0o600)).map_err(
            |error| CertificateError::DataDir {
                path: data_dir.to_owned(),
                message: error.to_string(),
            },
        )?;
    }
    // SIMPLIFIED(remote_access): Windows has no mode bits; the key is created
    // with the default ACL. A full port sets an owner-only ACL.
    #[cfg(not(unix))]
    let _ = data_dir;
    tracing::info!("Self-signed certificate generated successfully");
    tracing::info!("Certificate: {}", cert_path.display());
    tracing::info!("Private key: {}", key_path.display());
    let fingerprint = compute_fingerprint(cert_path);
    Ok(CertificateInfo {
        cert_path: cert_path.to_owned(),
        key_path: key_path.to_owned(),
        fingerprint,
    })
}

/// The self-signed certificate openssl would make (subject, ten-year
/// validity), with an ECDSA P-256 key, written as PEM.
fn generate_in_process(cert_path: &Path, key_path: &Path) -> Result<(), String> {
    let key_pair = rcgen::KeyPair::generate().map_err(|e| e.to_string())?;
    let mut params = rcgen::CertificateParams::default();
    let mut name = rcgen::DistinguishedName::new();
    name.push(rcgen::DnType::CountryName, "US");
    name.push(rcgen::DnType::OrganizationName, "Mydia");
    name.push(rcgen::DnType::CommonName, "Mydia Self-Signed");
    params.distinguished_name = name;
    let today = chrono::Utc::now().date_naive();
    let days: i64 = DAYS.parse().unwrap_or(3650);
    let until = today + chrono::Days::new(days.unsigned_abs());
    let (year, month, day) = ymd(today)?;
    params.not_before = rcgen::date_time_ymd(year, month, day);
    let (year, month, day) = ymd(until)?;
    params.not_after = rcgen::date_time_ymd(year, month, day);
    let cert = params.self_signed(&key_pair).map_err(|e| e.to_string())?;
    write_private(key_path, key_pair.serialize_pem().as_bytes()).map_err(|e| e.to_string())?;
    std::fs::write(cert_path, cert.pem()).map_err(|e| e.to_string())?;
    Ok(())
}

/// Writes a file only its owner can read, from the moment it exists.
fn write_private(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    use std::io::Write as _;
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create(true).truncate(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    options.open(path)?.write_all(bytes)
}

fn ymd(date: chrono::NaiveDate) -> Result<(i32, u8, u8), String> {
    use chrono::Datelike as _;
    let month = u8::try_from(date.month()).map_err(|e| e.to_string())?;
    let day = u8::try_from(date.day()).map_err(|e| e.to_string())?;
    Ok((date.year(), month, day))
}

#[cfg(test)]
mod tests {
    #![allow(
        clippy::unwrap_used,
        clippy::expect_used,
        reason = "test: a setup or assertion failure must fail the test"
    )]

    use super::*;

    #[cfg(unix)]
    #[test]
    fn a_key_is_never_readable_by_others() {
        use std::os::unix::fs::PermissionsExt as _;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("key.pem");
        write_private(&path, b"key").unwrap();
        let mode = std::fs::metadata(&path).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600);
    }

    fn openssl_available() -> bool {
        Command::new("openssl")
            .arg("version")
            .output()
            .is_ok_and(|o| o.status.success())
    }

    #[test]
    fn fingerprint_is_colon_separated_uppercase_sha256() {
        let dir = tempfile::tempdir().unwrap();
        assert!(compute_fingerprint(&dir.path().join("missing.pem")).is_none());
        let cert = dir.path().join(CERT_FILENAME);
        let key = dir.path().join(KEY_FILENAME);
        if !openssl_available() {
            return;
        }
        let info = ensure_certificate(dir.path()).unwrap();
        assert_eq!(info.cert_path, cert);
        assert_eq!(info.key_path, key);
        assert!(cert.exists() && key.exists());

        let fingerprint = info.fingerprint.as_ref().unwrap();
        assert_eq!(fingerprint.len(), 95);
        assert_eq!(fingerprint.split(':').count(), 32);
        assert!(
            fingerprint
                .chars()
                .all(|c| c.is_ascii_hexdigit() || c == ':')
        );
        assert!(fingerprint.chars().all(|c| !c.is_ascii_lowercase()));
        assert_eq!(compute_fingerprint(&cert).as_ref(), Some(fingerprint));

        // The key is private to the owner.
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            let mode = std::fs::metadata(&key).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o600);
        }

        // A second call reuses both files and returns the same fingerprint.
        let again = ensure_certificate(dir.path()).unwrap();
        assert_eq!(again.fingerprint, info.fingerprint);
    }

    /// Without the openssl binary (stock Windows) the certificate is made
    /// in process, with the same files, subject and fingerprint format.
    #[test]
    fn generates_in_process_when_openssl_is_missing() {
        let dir = tempfile::tempdir().unwrap();
        let cert = dir.path().join(CERT_FILENAME);
        let key = dir.path().join(KEY_FILENAME);
        let info = generate_certificate_with("mydia-test-no-such-openssl", dir.path(), &cert, &key)
            .unwrap();
        assert_eq!(info.cert_path, cert);
        let fingerprint = info.fingerprint.as_ref().unwrap();
        assert_eq!(fingerprint.split(':').count(), 32);
        let key_pem = std::fs::read_to_string(&key).unwrap();
        assert!(
            key_pem.starts_with("-----BEGIN PRIVATE KEY-----"),
            "{key_pem}"
        );
        let der = pem_certificate_der(&std::fs::read_to_string(&cert).unwrap()).unwrap();
        // The subject's organization and common name are in the DER.
        let contains = |needle: &[u8]| der.windows(needle.len()).any(|w| w == needle);
        assert!(contains(b"Mydia Self-Signed"));
        assert!(contains(b"Mydia"));
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            let mode = std::fs::metadata(&key).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o600);
        }
    }

    #[test]
    fn a_missing_or_invalid_pem_has_no_fingerprint() {
        let dir = tempfile::tempdir().unwrap();
        let cert = dir.path().join("bad.pem");
        std::fs::write(&cert, "not a certificate").unwrap();
        assert!(compute_fingerprint(&cert).is_none());
        assert!(
            pem_certificate_der("-----BEGIN CERTIFICATE-----\n!!!\n-----END CERTIFICATE-----")
                .is_none()
        );
    }
}
