//! Prometheus text exposition metrics for the `smortbox` node.

use std::fmt::Write as _;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Instant;

use axum::extract::{Request, State};
use axum::http::{HeaderValue, StatusCode, header};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};

use crate::orchestrator::Orchestrator;
use crate::sandboxes::{Error, Sandboxes};
use crate::store::State as SandboxState;

/// Standard Prometheus text exposition content type.
pub(crate) const PROMETHEUS_CONTENT_TYPE: &str = "text/plain; version=0.0.4; charset=utf-8";

/// Lightweight atomic counters and process start time shared across API handlers.
#[derive(Clone)]
pub(crate) struct Metrics {
    started_at: Instant,
    http_requests_total: Arc<AtomicU64>,
}

impl Metrics {
    #[must_use]
    pub(crate) fn new() -> Self {
        Self {
            started_at: Instant::now(),
            http_requests_total: Arc::new(AtomicU64::new(0)),
        }
    }

    #[must_use]
    pub(crate) fn requests(&self) -> u64 {
        self.http_requests_total.load(Ordering::Relaxed)
    }

    #[must_use]
    pub(crate) fn uptime_seconds(&self) -> f64 {
        self.started_at.elapsed().as_secs_f64()
    }
}

/// Axum middleware that increments `smortbox_http_requests_total` for every HTTP request.
pub(crate) async fn count_requests(
    State(metrics): State<Metrics>,
    request: Request,
    next: Next,
) -> Response {
    metrics.http_requests_total.fetch_add(1, Ordering::Relaxed);
    next.run(request).await
}

/// Collects a live node snapshot and formats it in Prometheus text exposition format.
pub(crate) async fn render<O: Orchestrator>(
    sandboxes: &Sandboxes<O>,
    metrics: &Metrics,
) -> Result<Response, Error> {
    let (info, list, snapshots) =
        tokio::try_join!(sandboxes.info(), sandboxes.list(), sandboxes.snapshots())?;

    let mut running = 0u64;
    let mut paused = 0u64;
    let mut pausing = 0u64;
    let mut starting = 0u64;
    let mut stopping = 0u64;
    let mut failed = 0u64;

    for sandbox in &list {
        match sandbox.state {
            SandboxState::Running => running += 1,
            SandboxState::Paused => paused += 1,
            SandboxState::Pausing => pausing += 1,
            SandboxState::Starting => starting += 1,
            SandboxState::Stopping => stopping += 1,
            SandboxState::Failed => failed += 1,
        }
    }

    let mut out = String::with_capacity(1024);
    let _ = writeln!(
        out,
        "# HELP smortbox_sandboxes_total Current number of sandboxes by lifecycle state."
    );
    let _ = writeln!(out, "# TYPE smortbox_sandboxes_total gauge");
    for (label, count) in [
        ("running", running),
        ("paused", paused),
        ("pausing", pausing),
        ("starting", starting),
        ("stopping", stopping),
        ("failed", failed),
    ] {
        let _ = writeln!(out, "smortbox_sandboxes_total{{state=\"{label}\"}} {count}");
    }

    let _ = writeln!(
        out,
        "# HELP smortbox_vcpus_used Total vCPUs currently allocated to sandboxes."
    );
    let _ = writeln!(out, "# TYPE smortbox_vcpus_used gauge");
    let _ = writeln!(out, "smortbox_vcpus_used {}", info.used.cpus);

    let _ = writeln!(
        out,
        "# HELP smortbox_vcpus_limit Configured vCPU capacity limit for this node."
    );
    let _ = writeln!(out, "# TYPE smortbox_vcpus_limit gauge");
    let _ = writeln!(out, "smortbox_vcpus_limit {}", info.limits.cpus);

    let _ = writeln!(
        out,
        "# HELP smortbox_memory_mb_used Total memory in MiB currently allocated to sandboxes."
    );
    let _ = writeln!(out, "# TYPE smortbox_memory_mb_used gauge");
    let _ = writeln!(out, "smortbox_memory_mb_used {}", info.used.memory_mb);

    let _ = writeln!(
        out,
        "# HELP smortbox_memory_mb_limit Configured memory limit in MiB for this node."
    );
    let _ = writeln!(out, "# TYPE smortbox_memory_mb_limit gauge");
    let _ = writeln!(out, "smortbox_memory_mb_limit {}", info.limits.memory_mb);

    let _ = writeln!(
        out,
        "# HELP smortbox_snapshots_total Current number of saved sandbox snapshots."
    );
    let _ = writeln!(out, "# TYPE smortbox_snapshots_total gauge");
    let _ = writeln!(out, "smortbox_snapshots_total {}", snapshots.len());

    let _ = writeln!(
        out,
        "# HELP smortbox_http_requests_total Total HTTP requests handled by this node."
    );
    let _ = writeln!(out, "# TYPE smortbox_http_requests_total counter");
    let _ = writeln!(out, "smortbox_http_requests_total {}", metrics.requests());

    let _ = writeln!(
        out,
        "# HELP smortbox_uptime_seconds Process uptime in seconds."
    );
    let _ = writeln!(out, "# TYPE smortbox_uptime_seconds gauge");
    let _ = writeln!(
        out,
        "smortbox_uptime_seconds {:.3}",
        metrics.uptime_seconds()
    );

    let headers = [
        (
            header::CONTENT_TYPE,
            HeaderValue::from_static(PROMETHEUS_CONTENT_TYPE),
        ),
        (header::CACHE_CONTROL, HeaderValue::from_static("no-store")),
        (
            header::X_CONTENT_TYPE_OPTIONS,
            HeaderValue::from_static("nosniff"),
        ),
    ];
    Ok((StatusCode::OK, headers, out).into_response())
}
