//! What must survive a restart: the ACME account and the certificate, in
//! `<data root>/acme`. Losing them costs one of the few identical certificates
//! Let's Encrypt issues per week.

use std::path::{Path, PathBuf};

use rustls::pki_types::{CertificateDer, PrivateKeyDer, pem::PemObject as _};
use rustls::sign::CertifiedKey;
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};

use super::AcmeSettings;
use crate::certificates::write_private;

const ACCOUNT: &str = "account.json";
const CERTIFICATE: &str = "certificate.json";

/// One file, so that a chain is never next to another one's key.
#[derive(Clone, Serialize, Deserialize)]
pub(super) struct StoredCertificate {
    pub(super) domain: String,
    pub(super) directory: String,
    /// PEM, the server's own certificate first.
    pub(super) chain: String,
    pub(super) private_key: String,
}

impl StoredCertificate {
    /// Refuses a key that does not belong to the certificate.
    #[expect(
        deprecated,
        reason = "ring is the TLS provider this build ships (see the server's listener)"
    )]
    pub(super) fn certified_key(&self) -> Result<CertifiedKey, String> {
        let chain = CertificateDer::pem_slice_iter(self.chain.as_bytes())
            .collect::<Result<Vec<_>, _>>()
            .map_err(|e| format!("invalid certificate: {e}"))?;
        let key = PrivateKeyDer::from_pem_slice(self.private_key.as_bytes())
            .map_err(|e| format!("invalid private key: {e}"))?;
        CertifiedKey::from_der(chain, key, &rustls::crypto::ring::default_provider())
            .map_err(|e| format!("invalid certificate and key: {e}"))
    }
}

/// The account's credentials and the authority they are for.
#[derive(Serialize, Deserialize)]
struct StoredAccount<T> {
    directory: String,
    credentials: T,
}

pub(super) struct Store {
    dir: PathBuf,
}

impl Store {
    pub(super) fn new(data_root: &Path) -> Self {
        Self {
            dir: data_root.join("acme"),
        }
    }

    /// The certificate for these settings, when there is one.
    pub(super) fn certificate(
        &self,
        settings: &AcmeSettings,
    ) -> Result<Option<StoredCertificate>, String> {
        Ok(self
            .read::<StoredCertificate>(CERTIFICATE)?
            .filter(|c| c.domain == settings.domain && c.directory == settings.directory))
    }

    pub(super) fn save_certificate(&self, certificate: &StoredCertificate) -> Result<(), String> {
        self.write(CERTIFICATE, certificate)
    }

    /// The account at `directory`, when there is one.
    pub(super) fn account<T: DeserializeOwned>(
        &self,
        directory: &str,
    ) -> Result<Option<T>, String> {
        Ok(self
            .read::<StoredAccount<T>>(ACCOUNT)?
            .filter(|account| account.directory == directory)
            .map(|account| account.credentials))
    }

    pub(super) fn save_account<T: Serialize>(
        &self,
        directory: &str,
        credentials: T,
    ) -> Result<(), String> {
        let directory = directory.to_owned();
        self.write(
            ACCOUNT,
            &StoredAccount {
                directory,
                credentials,
            },
        )
    }

    pub(super) fn forget_account(&self) {
        if let Err(error) = std::fs::remove_file(self.dir.join(ACCOUNT)) {
            tracing::warn!(%error, "cannot remove the ACME account");
        }
    }

    fn read<T: DeserializeOwned>(&self, name: &str) -> Result<Option<T>, String> {
        let path = self.dir.join(name);
        let bytes = match std::fs::read(&path) {
            Ok(bytes) => bytes,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(format!("cannot read {}: {error}", path.display())),
        };
        serde_json::from_slice(&bytes)
            .map(Some)
            .map_err(|error| format!("cannot read {}: {error}", path.display()))
    }

    /// Written beside the old file and moved over it, so a crash leaves one or
    /// the other.
    fn write<T: Serialize>(&self, name: &str, value: &T) -> Result<(), String> {
        let path = self.dir.join(name);
        let fail = |error: std::io::Error| format!("cannot write {}: {error}", path.display());
        let bytes = serde_json::to_vec_pretty(value).map_err(|e| e.to_string())?;
        std::fs::create_dir_all(&self.dir).map_err(fail)?;
        let new = self.dir.join(format!("{name}.new"));
        write_private(&new, &bytes).map_err(fail)?;
        std::fs::rename(&new, &path).map_err(fail)
    }
}

#[cfg(test)]
mod tests {
    #![allow(
        clippy::unwrap_used,
        reason = "test: a setup failure must fail the test"
    )]

    use super::*;

    #[test]
    fn files_are_private_and_belong_to_one_domain_and_authority() {
        let root = tempfile::tempdir().unwrap();
        let store = Store::new(root.path());
        let settings = |domain: &str, directory: &str| AcmeSettings {
            domain: domain.to_owned(),
            directory: directory.to_owned(),
        };
        let mine = settings("a.example.com", "https://ca.test/dir");
        assert!(store.certificate(&mine).unwrap().is_none());

        store
            .save_certificate(&StoredCertificate {
                domain: mine.domain.clone(),
                directory: mine.directory.clone(),
                chain: "chain".to_owned(),
                private_key: "key".to_owned(),
            })
            .unwrap();
        store.save_account(&mine.directory, "me").unwrap();
        assert!(store.certificate(&mine).unwrap().is_some());
        for other in [
            settings("b.example.com", &mine.directory),
            settings(&mine.domain, "https://staging.test/dir"),
        ] {
            assert!(store.certificate(&other).unwrap().is_none());
        }
        let account = |directory: &str| store.account::<String>(directory).unwrap();
        assert_eq!(account(&mine.directory).as_deref(), Some("me"));
        assert_eq!(account("https://staging.test/dir"), None);

        #[cfg(unix)]
        for name in [ACCOUNT, CERTIFICATE] {
            use std::os::unix::fs::PermissionsExt as _;
            let mode = std::fs::metadata(root.path().join("acme").join(name))
                .unwrap()
                .permissions()
                .mode();
            assert_eq!(mode & 0o777, 0o600, "{name}");
        }

        store.forget_account();
        assert_eq!(account(&mine.directory), None);
    }
}
