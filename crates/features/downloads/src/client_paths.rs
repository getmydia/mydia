//! Where the paths a download client reports are on this host.

use mydia_core::paths;
use tokio::sync::OnceCell;

use crate::clients::adapter_for;
use crate::error::DownloadsError;
use crate::model::{ClientConfig, PathMappingView};
use crate::path_mapping::{apply_mapping, is_root, normalize_prefix, rewrite, under_prefix};
use crate::service::Downloads;

/// Translates one client's paths to this host's, in this order:
///
/// 1. a path mapping;
/// 2. the path as it is, when it exists here;
/// 3. the client's Download Directory. It and the client's default save folder
///    are two names of one folder, so a path under the second is under the
///    first, when it exists there.
///
/// Anything else comes back as reported, so a failed import names the path the
/// client gave. The client is asked for its save folder only for step 3, and
/// once per value of this type.
pub(crate) struct ClientPaths<'a> {
    downloads: &'a Downloads,
    client: Option<&'a ClientConfig>,
    mappings: Vec<PathMappingView>,
    save_folder: OnceCell<Option<String>>,
}

impl Downloads {
    /// The translation of `client`'s paths; without a client, only the path
    /// mappings apply.
    pub(crate) async fn client_paths<'a>(
        &'a self,
        client: Option<&'a ClientConfig>,
    ) -> Result<ClientPaths<'a>, DownloadsError> {
        Ok(ClientPaths {
            downloads: self,
            client,
            mappings: self.list_path_mappings().await?,
            save_folder: OnceCell::new(),
        })
    }
}

/// Whether `path`, or a name for it that cannot be looked at, is on this host.
async fn exists(path: &str) -> bool {
    tokio::fs::try_exists(paths::to_native(path))
        .await
        .unwrap_or(true)
}

fn same_folder(a: &str, b: &str) -> bool {
    let expanded = |path: &str| {
        let stored = normalize_prefix(path);
        paths::expand(&stored).unwrap_or(stored)
    };
    !a.is_empty() && !b.is_empty() && expanded(a) == expanded(b)
}

impl ClientPaths<'_> {
    /// `path` on this host.
    pub(crate) async fn local(&self, path: &str) -> String {
        if let Some(mapped) = self.mapped(path) {
            return mapped;
        }
        if let Some(directory) = self.translating_directory()
            && !exists(path).await
            && let Some(folder) = self.save_folder().await
            && under_prefix(path, folder)
        {
            let local = apply_mapping(path, folder, &directory);
            if exists(&local).await {
                return local;
            }
        }
        path.to_owned()
    }

    /// Whether `path`, as the client reports it, is the folder all of its
    /// downloads share.
    pub(crate) async fn is_download_root(&self, path: &str) -> bool {
        let Some(root) = self.directory() else {
            return false;
        };
        if same_folder(path, root) {
            return true;
        }
        let local = self.local(path).await;
        same_folder(&local, root)
            || self
                .mapped(root)
                .is_some_and(|root| same_folder(&local, &root))
    }

    fn mapped(&self, path: &str) -> Option<String> {
        rewrite(&self.mappings, path)
    }

    fn directory(&self) -> Option<&str> {
        self.client?
            .download_directory
            .as_deref()
            .filter(|directory| !directory.trim().is_empty())
    }

    /// The Download Directory where it names the client's own folder. With
    /// seedbox fetching it is where the copies go, which the client does not
    /// know.
    fn translating_directory(&self) -> Option<String> {
        if crate::seedbox::fetches_remotely(self.client?) {
            return None;
        }
        self.directory().map(normalize_prefix)
    }

    async fn save_folder(&self) -> Option<&str> {
        let client = self.client?;
        self.save_folder
            .get_or_init(|| async {
                let adapter = self.downloads.adapter_config(client);
                match adapter_for(client.client_type)
                    .default_save_path(&adapter)
                    .await
                {
                    // A relative folder says nothing, and a root would claim
                    // every path of the client.
                    Ok(folder) => folder
                        .map(|folder| normalize_prefix(&folder))
                        .filter(|folder| paths::split_root(folder).is_some() && !is_root(folder)),
                    Err(error) => {
                        tracing::warn!(
                            client = %client.name,
                            %error,
                            "Could not read the client's save folder"
                        );
                        None
                    }
                }
            })
            .await
            .as_deref()
    }
}
