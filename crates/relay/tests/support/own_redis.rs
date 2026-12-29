//! A private `redis-server` on a free port, one per test. The "Redis lost
//! mid-run" cases kill, restart and pause it. The dev shell has `redis-server`
//! on `PATH`; without it the test is skipped, unless `MYDIA_REQUIRE_REDIS=1`.

#![allow(
    dead_code,
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    reason = "test support"
)]

use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

pub struct OwnRedis {
    pub port: u16,
    dir: tempfile::TempDir,
    child: Option<Child>,
}

fn has_redis_server() -> bool {
    Command::new("redis-server")
        .arg("--version")
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|s| s.success())
}

/// Reserved for the whole test, also while the server is down: otherwise
/// another test's server could take it over.
#[cfg(target_os = "linux")]
fn free_port() -> u16 {
    mydia_core::test_support::refused_addr().port()
}

/// Only Linux lets `redis-server` bind a port that the test keeps reserved.
#[cfg(not(target_os = "linux"))]
fn free_port() -> u16 {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    listener.local_addr().unwrap().port()
}

impl OwnRedis {
    /// A fresh server on a free port, or `None` when `redis-server` is absent.
    pub async fn start() -> Option<OwnRedis> {
        if !has_redis_server() {
            assert!(
                std::env::var("MYDIA_REQUIRE_REDIS").as_deref() != Ok("1"),
                "MYDIA_REQUIRE_REDIS=1 but redis-server is not on PATH"
            );
            return None;
        }
        let mut redis = OwnRedis {
            port: free_port(),
            dir: tempfile::tempdir().unwrap(),
            child: None,
        };
        redis.spawn().await;
        Some(redis)
    }

    pub fn url(&self) -> String {
        format!("redis://127.0.0.1:{}", self.port)
    }

    async fn spawn(&mut self) {
        let child = Command::new("redis-server")
            .args(["--bind", "127.0.0.1", "--port"])
            .arg(self.port.to_string())
            .arg("--dir")
            .arg(self.dir.path())
            .args(["--save", "", "--appendonly", "no", "--daemonize", "no"])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        self.child = Some(child);
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            if self.ping().await {
                return;
            }
            assert!(Instant::now() < deadline, "redis-server did not start");
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    }

    async fn conn(&self) -> Option<redis::aio::MultiplexedConnection> {
        let client = redis::Client::open(self.url()).ok()?;
        tokio::time::timeout(
            Duration::from_secs(1),
            client.get_multiplexed_async_connection(),
        )
        .await
        .ok()?
        .ok()
    }

    async fn ping(&self) -> bool {
        match self.conn().await {
            Some(mut c) => redis::cmd("PING")
                .query_async::<String>(&mut c)
                .await
                .is_ok(),
            None => false,
        }
    }

    /// Runs one command on a connection of its own.
    pub async fn cmd(&self, args: &[&str]) -> redis::Value {
        let mut c = self.conn().await.expect("redis connection");
        let mut cmd = redis::cmd(args[0]);
        for a in &args[1..] {
            cmd.arg(*a);
        }
        cmd.query_async(&mut c).await.unwrap()
    }

    /// `SAVE`, so a restart brings the current keys back.
    pub async fn save(&self) {
        self.cmd(&["SAVE"]).await;
    }

    /// SIGKILL: the server vanishes without closing anything cleanly.
    pub fn kill(&mut self) {
        if let Some(mut child) = self.child.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }

    /// A new server on the same port and directory (it loads the last `SAVE`).
    pub async fn restart(&mut self) {
        self.kill();
        // The dump file is read from `--dir` under the default name.
        self.spawn().await;
    }
}

impl Drop for OwnRedis {
    fn drop(&mut self) {
        self.kill();
    }
}
