//! Native media-server rescan notifications (`Mydia.MediaServer.Notifier`):
//! every enabled server is told to refresh its library after an import,
//! partial import, move or re-match. Fire-and-forget, as Elixir's `notify_all/1`.

use std::sync::Arc;

use async_trait::async_trait;
use mydia_library::hooks::MediaServerNotifier;

use crate::client::Jellyfin;
use crate::service::MediaServers;

/// The library's [`MediaServerNotifier`] hook, implemented over the
/// `media_servers` service.
pub struct NativeMediaServerNotifier {
    servers: MediaServers,
}

impl NativeMediaServerNotifier {
    pub fn new(servers: MediaServers) -> Self {
        Self { servers }
    }
}

#[async_trait]
impl MediaServerNotifier for NativeMediaServerNotifier {
    async fn notify_all(&self, _path: Option<&str>) -> Result<(), String> {
        let configs = self
            .servers
            .list_configs()
            .await
            .map_err(|error| error.to_string())?;
        let enabled: Vec<_> = configs.into_iter().filter(|c| c.enabled).collect();
        if enabled.is_empty() {
            tracing::debug!("No enabled media servers to notify");
            return Ok(());
        }
        tracing::info!(
            count = enabled.len(),
            "Notifying media servers to refresh libraries"
        );
        for server in enabled {
            // Spawned per server, fire-and-forget as Elixir's `Task.start/1`;
            // failures are logged and never affect the caller.
            tokio::spawn(async move {
                let adapter = Jellyfin::direct();
                match adapter.update_library(&server).await {
                    Ok(()) => tracing::info!(
                        server_name = %server.name,
                        server_type = %server.server_type,
                        "Successfully notified media server"
                    ),
                    Err(error) => tracing::warn!(
                        server_name = %server.name,
                        server_type = %server.server_type,
                        %error,
                        "Failed to notify media server"
                    ),
                }
            });
        }
        Ok(())
    }
}

/// `Mydia.MediaServer.Client.adapter_for/1`: Jellyfin is the native adapter.
pub fn native_notifier(servers: MediaServers) -> Arc<dyn MediaServerNotifier> {
    Arc::new(NativeMediaServerNotifier::new(servers))
}
