//! The session gauges of `GET /metrics`
//! (`Mydia.Metrics.Measurements.streaming/0`).

use std::sync::Arc;

use mydia_system::hooks::{StreamingMetricsSource, StreamingSessionCounts};

use crate::direct::DirectSessions;
use crate::hls::manager::{HlsManager, HlsMode};

/// Counts the sessions both trackers hold in memory.
pub(crate) struct StreamingMetrics {
    pub(crate) hls: Arc<HlsManager>,
    pub(crate) direct: Arc<DirectSessions>,
}

#[async_trait::async_trait]
impl StreamingMetricsSource for StreamingMetrics {
    async fn session_counts(&self) -> StreamingSessionCounts {
        let mut counts = StreamingSessionCounts {
            hls_copy: self.hls.count(HlsMode::Copy),
            hls_transcode: self.hls.count(HlsMode::Transcode),
            ..StreamingSessionCounts::default()
        };
        for session in self.direct.list().await {
            match session.kind {
                "remux" => counts.remux += 1,
                _ => counts.direct += 1,
            }
        }
        counts
    }
}
