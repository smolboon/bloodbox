//! Fleet placement scheduler for selecting the optimal `smortbox-node`.
//!
//! Filters nodes by liveness (online status + fresh heartbeat), CPU/RAM/disk/GPU
//! capacity, and optional strict region constraints, then scores eligible candidates
//! by same-host fork affinity, region preference, snapshot cache locality, GPU
//! preservation, and balanced free headroom.

use std::fmt;
use std::str::FromStr;

use serde::{Deserialize, Serialize};

/// Default heartbeat TTL (seconds) beyond which a node is considered stale.
pub const DEFAULT_HEARTBEAT_TTL_SECS: i64 = 90;
/// Alias for [`DEFAULT_HEARTBEAT_TTL_SECS`] used by operator stale-node failover configuration.
pub const DEFAULT_NODE_STALE_SECS: i64 = DEFAULT_HEARTBEAT_TTL_SECS;

const SCORE_FORK_AFFINITY: i64 = 10_000;
const SCORE_REGION_MATCH: i64 = 2_000;
const SCORE_SNAPSHOT_LOCALITY: i64 = 1_000;
const SCORE_PRESERVE_GPU_NODE: i64 = 200;

/// Operational status of a `smortbox-node` host.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum NodeStatus {
    /// Accepting new sandboxes.
    #[default]
    #[serde(alias = "healthy")]
    Online,
    /// Existing sandboxes continue running, but no new placements are scheduled.
    Draining,
    /// Unavailable for scheduling.
    Offline,
}

impl NodeStatus {
    /// Canonical lowercase status string.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Online => "online",
            Self::Draining => "draining",
            Self::Offline => "offline",
        }
    }
}

impl fmt::Display for NodeStatus {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Error parsing a [`NodeStatus`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParseNodeStatusError(pub String);

impl fmt::Display for ParseNodeStatusError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "unknown node status '{}'; expected online, healthy, draining, or offline",
            self.0
        )
    }
}

impl std::error::Error for ParseNodeStatusError {}

impl FromStr for NodeStatus {
    type Err = ParseNodeStatusError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s.trim().to_ascii_lowercase().as_str() {
            "online" | "healthy" => Ok(Self::Online),
            "draining" => Ok(Self::Draining),
            "offline" => Ok(Self::Offline),
            other => Err(ParseNodeStatusError(other.to_owned())),
        }
    }
}

fn default_node_tags() -> serde_json::Value {
    serde_json::Value::Array(Vec::new())
}

/// Snapshot of a fleet compute node evaluated by the scheduler.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FleetNode {
    pub id: String,
    pub region: String,
    pub url: String,
    pub total_cpus: u32,
    pub used_cpus: u32,
    pub total_memory_mb: u32,
    pub used_memory_mb: u32,
    pub total_disk_gb: u32,
    pub used_disk_gb: u32,
    pub gpu_type: Option<String>,
    pub gpu_count: u32,
    pub used_gpus: u32,
    #[serde(default)]
    pub gpu_available: bool,
    #[serde(default = "default_node_tags")]
    pub tags: serde_json::Value,
    pub snapshots: Vec<String>,
    pub status: NodeStatus,
    pub last_heartbeat: i64,
}

impl FleetNode {
    /// Remaining unallocated vCPUs.
    #[must_use]
    pub const fn free_cpus(&self) -> u32 {
        self.total_cpus.saturating_sub(self.used_cpus)
    }

    /// Remaining unallocated RAM in MiB.
    #[must_use]
    pub const fn free_memory_mb(&self) -> u32 {
        self.total_memory_mb.saturating_sub(self.used_memory_mb)
    }

    /// Remaining unallocated disk space in GB.
    #[must_use]
    pub const fn free_disk_gb(&self) -> u32 {
        self.total_disk_gb.saturating_sub(self.used_disk_gb)
    }

    /// Remaining unallocated GPUs.
    #[must_use]
    pub const fn free_gpus(&self) -> u32 {
        self.gpu_count.saturating_sub(self.used_gpus)
    }

    /// Returns `true` when `stale_secs > 0` and this node's heartbeat age exceeds `stale_secs`.
    #[must_use]
    pub const fn is_stale(&self, now_unix: i64, stale_secs: i64) -> bool {
        stale_secs > 0 && now_unix.saturating_sub(self.last_heartbeat) > stale_secs
    }

    /// Effective operational status accounting for stale heartbeats (`"degraded"` when online & stale).
    #[must_use]
    pub const fn effective_status(&self, now_unix: i64, stale_secs: i64) -> &'static str {
        match self.status {
            NodeStatus::Online => {
                if self.is_stale(now_unix, stale_secs) {
                    "degraded"
                } else {
                    "healthy"
                }
            }
            NodeStatus::Draining => "draining",
            NodeStatus::Offline => "offline",
        }
    }
}

/// Placement constraints and hints for scheduling a sandbox.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlacementRequest {
    pub region: Option<String>,
    pub strict_region: bool,
    pub cpus: u32,
    pub memory_mb: u32,
    pub disk_gb: u32,
    pub gpu_type: Option<String>,
    pub gpu_count: u32,
    pub snapshot_id: Option<String>,
    pub fork_source_node_id: Option<String>,
    pub now_unix: i64,
    pub heartbeat_ttl_secs: i64,
}

impl PlacementRequest {
    /// Effective number of GPUs needed (if `gpu_type` is specified with `gpu_count == 0`, requires 1).
    #[must_use]
    pub const fn effective_gpu_count(&self) -> u32 {
        if self.gpu_type.is_some() && self.gpu_count == 0 {
            1
        } else {
            self.gpu_count
        }
    }
}

/// Selected placement target together with its score and human/agent-readable rationale.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlacementDecision {
    pub node_id: String,
    pub node_url: String,
    pub region: String,
    pub score: i64,
    pub reasons: Vec<String>,
}

/// Reason scheduling failed to locate a host.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NoEligibleNode {
    pub checked_nodes: usize,
    pub message: String,
}

impl fmt::Display for NoEligibleNode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "no eligible node found among {} registered node(s): {}",
            self.checked_nodes, self.message
        )
    }
}

impl std::error::Error for NoEligibleNode {}

/// Selects the highest-scoring eligible node for `req`.
///
/// # Errors
/// Returns [`NoEligibleNode`] if no online, fresh node satisfies all capacity, GPU,
/// and strict-region constraints.
pub fn select_node(
    nodes: &[FleetNode],
    req: &PlacementRequest,
) -> Result<PlacementDecision, NoEligibleNode> {
    if nodes.is_empty() {
        return Err(NoEligibleNode {
            checked_nodes: 0,
            message: "no fleet nodes are registered".into(),
        });
    }

    let required_gpus = req.effective_gpu_count();
    let mut best: Option<PlacementDecision> = None;
    let mut offline_or_stale = 0usize;
    let mut region_mismatches = 0usize;
    let mut gpu_mismatches = 0usize;
    let mut capacity_shortfalls = 0usize;

    for node in nodes {
        if node.status != NodeStatus::Online || node.is_stale(req.now_unix, req.heartbeat_ttl_secs)
        {
            offline_or_stale += 1;
            continue;
        }

        if req.strict_region
            && let Some(wanted_region) = req.region.as_deref()
            && !node.region.eq_ignore_ascii_case(wanted_region)
        {
            region_mismatches += 1;
            continue;
        }

        if required_gpus > 0 && !node_satisfies_gpu(node, req.gpu_type.as_deref(), required_gpus) {
            gpu_mismatches += 1;
            continue;
        }

        if node.free_cpus() < req.cpus
            || node.free_memory_mb() < req.memory_mb
            || node.free_disk_gb() < req.disk_gb
        {
            capacity_shortfalls += 1;
            continue;
        }

        let candidate = score_candidate(node, req, required_gpus);
        let replace = match &best {
            None => true,
            Some(current) => {
                candidate.score > current.score
                    || (candidate.score == current.score && candidate.node_id < current.node_id)
            }
        };
        if replace {
            best = Some(candidate);
        }
    }

    best.ok_or_else(|| NoEligibleNode {
        checked_nodes: nodes.len(),
        message: format!(
            "{offline_or_stale} offline/stale, {region_mismatches} region mismatch, \
             {gpu_mismatches} GPU mismatch, {capacity_shortfalls} insufficient capacity"
        ),
    })
}

fn node_satisfies_gpu(node: &FleetNode, wanted_gpu: Option<&str>, required_gpus: u32) -> bool {
    if !node.gpu_available || node.free_gpus() < required_gpus {
        return false;
    }
    match wanted_gpu {
        None => true,
        Some(wanted) => node
            .gpu_type
            .as_deref()
            .is_some_and(|actual| actual.eq_ignore_ascii_case(wanted)),
    }
}

fn score_candidate(
    node: &FleetNode,
    req: &PlacementRequest,
    required_gpus: u32,
) -> PlacementDecision {
    let mut score: i64 = 0;
    let mut reasons = Vec::new();

    if req
        .fork_source_node_id
        .as_deref()
        .is_some_and(|src| src == node.id)
    {
        score += SCORE_FORK_AFFINITY;
        reasons.push("same_host_fork_affinity".into());
    }

    if req
        .region
        .as_deref()
        .is_some_and(|wanted| node.region.eq_ignore_ascii_case(wanted))
    {
        score += SCORE_REGION_MATCH;
        reasons.push("region_match".into());
    }

    if req
        .snapshot_id
        .as_deref()
        .is_some_and(|snap| node.snapshots.iter().any(|cached| cached == snap))
    {
        score += SCORE_SNAPSHOT_LOCALITY;
        reasons.push("snapshot_cache_hit".into());
    }

    if required_gpus == 0 && node.gpu_count == 0 {
        score += SCORE_PRESERVE_GPU_NODE;
        reasons.push("cpu_node_preferred".into());
    }

    let cpu_after = i64::from(node.free_cpus().saturating_sub(req.cpus));
    let mem_after = i64::from(node.free_memory_mb().saturating_sub(req.memory_mb));
    let disk_after = i64::from(node.free_disk_gb().saturating_sub(req.disk_gb));

    let cpu_pct = (cpu_after * 100) / i64::from(node.total_cpus.max(1));
    let mem_pct = (mem_after * 100) / i64::from(node.total_memory_mb.max(1));
    let disk_pct = (disk_after * 100) / i64::from(node.total_disk_gb.max(1));
    let headroom = (cpu_pct * 2) + (mem_pct * 2) + disk_pct;
    score += headroom;
    reasons.push(format!("headroom_score:{headroom}"));

    PlacementDecision {
        node_id: node.id.clone(),
        node_url: node.url.clone(),
        region: node.region.clone(),
        score,
        reasons,
    }
}
