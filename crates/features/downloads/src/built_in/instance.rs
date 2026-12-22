//! One running instance: the engine, the VPN gate when torrents are tunneled
//! and the space guard (`Mydia.Downloads.BuiltIn.Supervisor`).

use std::sync::Arc;
use std::time::Duration;

use mydia_events::EventBus;
use mydia_events::vpn::VpnStatusChanged;
use tokio::task::{JoinHandle, JoinSet};

use super::BuiltIn;
use super::config::BuiltInConfig;
use super::engine::{Credentials, Engine, EngineOptions};
use super::space_guard::{INTERVAL, Ports, SpaceGuard};
use super::status::Status;
use super::vpn_gate;
use crate::clients::{ClientError, DownloadClient as _, rqbit::Rqbit};
use crate::disk_guard;
use crate::model::{DownloadState, ListOptions};

/// Stopping the engine waits up to 10 s for rqbit to exit.
const ENGINE_SHUTDOWN: Duration = Duration::from_secs(15);

pub(super) struct Instance {
    pub(super) engine: Engine,
    engine_task: JoinHandle<()>,
    gate_task: Option<JoinHandle<()>>,
    guard_task: JoinHandle<()>,
}

/// Ends a task and waits until everything it held is dropped. A finished one
/// may have given its result to [`Instance::failed`], and awaiting it again
/// would panic.
async fn end(task: JoinHandle<()>) {
    if task.is_finished() {
        return;
    }
    task.abort();
    let _ = task.await;
}

impl Instance {
    pub(super) fn start(
        built_in: &BuiltIn,
        events: &EventBus,
        config: &Arc<BuiltInConfig>,
        credentials: Credentials,
        options: EngineOptions,
    ) -> Self {
        let status = built_in.status_cell();
        status.set(Some(Status {
            warnings: config.warnings.clone(),
            ..Status::default()
        }));
        let tunneled = config.tunnel.is_some();
        let (engine, engine_task) = Engine::spawn(
            Arc::clone(config),
            credentials,
            status.clone(),
            options,
            !tunneled,
        );
        // Subscribed before the gate first reads the status, so no change in
        // between is lost.
        let gate_task = tunneled.then(|| {
            let source = built_in.clone();
            tokio::spawn(vpn_gate::run(
                engine.clone(),
                config.port,
                move || source.vpn_status(),
                events.subscribe::<VpnStatusChanged>(),
            ))
        });
        let guard_task = tokio::spawn(keep_guarding(built_in.clone(), Arc::clone(config)));
        Self {
            engine,
            engine_task,
            gate_task,
            guard_task,
        }
    }

    /// Resolves when the engine or its gate ended on its own, which only a
    /// bug does. Neither may run without the other.
    pub(super) async fn failed(&mut self) -> String {
        let (part, result) = match self.gate_task.as_mut() {
            Some(gate) => tokio::select! {
                result = &mut self.engine_task => ("engine", result),
                result = gate => ("VPN gate", result),
            },
            None => ("engine", (&mut self.engine_task).await),
        };
        match result {
            Ok(()) => format!("the {part} stopped"),
            Err(error) => format!("the {part} failed: {error}"),
        }
    }

    /// Stops everything and returns once rqbit is gone.
    pub(super) async fn stop(self, built_in: &BuiltIn) {
        let Self {
            engine,
            mut engine_task,
            gate_task,
            guard_task,
        } = self;
        if let Some(gate) = gate_task {
            end(gate).await;
        }
        end(guard_task).await;
        // The engine's last handle: its task now stops rqbit and ends.
        drop(engine);
        if !engine_task.is_finished()
            && tokio::time::timeout(ENGINE_SHUTDOWN, &mut engine_task)
                .await
                .is_err()
        {
            tracing::error!("the torrent engine did not stop in time; killing it");
            end(engine_task).await;
        }
        built_in.status_cell().set(None);
    }
}

/// Runs the space guard, starting it again if it panics.
async fn keep_guarding(built_in: BuiltIn, config: Arc<BuiltInConfig>) {
    loop {
        let guard = SpaceGuard::new(
            ManagedPorts {
                built_in: built_in.clone(),
                fallback_reserve: config.min_free_space_bytes,
            },
            built_in.status_cell().clone(),
            &config.download_path,
            &config.state_dir,
        )
        .await;
        // Dropping the set aborts the guard with this task.
        let mut running = JoinSet::new();
        running.spawn(guard.run(INTERVAL));
        if let Some(Err(error)) = running.join_next().await {
            tracing::error!(%error, "the space guard failed; starting it again");
        }
    }
}

struct ManagedPorts {
    built_in: BuiltIn,
    fallback_reserve: u64,
}

impl ManagedPorts {
    fn adapter_config(&self) -> Result<crate::clients::AdapterConfig, String> {
        self.built_in
            .client_config()
            .map(|client| client.adapter_config())
            .ok_or_else(|| "the client is off".to_owned())
    }
}

fn message(error: &ClientError) -> String {
    error.message()
}

#[async_trait::async_trait]
impl Ports for ManagedPorts {
    fn reserve(&self) -> u64 {
        self.built_in
            .runtime()
            .map_or(self.fallback_reserve, |runtime| {
                runtime.config.min_free_space_bytes
            })
    }

    async fn free_bytes(&self, path: &str) -> Result<u64, String> {
        disk_guard::free_bytes(path).await
    }

    async fn list(&self) -> Result<Vec<(String, bool)>, String> {
        Ok(Rqbit
            .list_torrents(&self.adapter_config()?, &ListOptions::default())
            .await
            .map_err(|error| message(&error))?
            .into_iter()
            .map(|torrent| (torrent.id, torrent.state == DownloadState::Downloading))
            .collect())
    }

    async fn pause(&self, id: &str) -> Result<(), String> {
        Rqbit
            .pause_torrent(&self.adapter_config()?, id)
            .await
            .map_err(|error| message(&error))
    }

    async fn resume(&self, id: &str) -> Result<(), String> {
        Rqbit
            .resume_torrent(&self.adapter_config()?, id)
            .await
            .map_err(|error| message(&error))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn ending_a_task_whose_result_was_taken_does_not_panic() {
        let mut task = tokio::spawn(async {});
        (&mut task).await.unwrap();
        end(task).await;
    }
}
