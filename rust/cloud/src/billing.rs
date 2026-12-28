//! Subscription plans, quota enforcement, and per-second usage pricing.
//!
//! All monetary values are accounted in exact integer microdollars (`1 USD = 1_000_000`
//! microdollars) to eliminate floating-point drift across ledgers.

use std::fmt;
use std::str::FromStr;

use serde::{Deserialize, Serialize};

/// Microdollars per 1.00 USD.
pub const MICRODOLLARS_PER_USD: i64 = 1_000_000;

/// Per-vCPU-second rate in microdollars (`$0.000014 / vCPU-sec` = `$0.0504 / vCPU-hr`).
pub const RATE_MICRODOLLARS_PER_VCPU_SEC: u64 = 14;
/// Per-GiB-second memory rate in microdollars (`$0.000004 / GiB-sec` = `$0.0144 / GiB-hr`).
pub const RATE_MICRODOLLARS_PER_GIB_RAM_SEC: u64 = 4;
/// Per-GiB-second disk rate in nanodollars (`$0.00000005 / GiB-sec` ≈ `$0.13 / GiB-month`).
pub const RATE_NANODOLLARS_PER_GB_DISK_SEC: u64 = 50;
/// Billable outbound egress rate in microdollars per GiB (`$0.09 / GiB`).
pub const RATE_MICRODOLLARS_PER_GIB_EGRESS: u64 = 90_000;
/// Standard Blood Browser job rate in microdollars (`$0.0001` per job).
pub const RATE_MICRODOLLARS_PER_BROWSER_JOB: i64 = 100;
/// Heavy Blood Browser job rate in microdollars (`$0.0002` for `render` or `pdf`).
pub const RATE_MICRODOLLARS_PER_BROWSER_HEAVY_JOB: i64 = 200;

/// Returns the metered cost in integer microdollars for a Blood Browser operation.
#[must_use]
pub fn browser_job_cost_microdollars(op: &str) -> i64 {
    match op.trim().to_ascii_lowercase().as_str() {
        "render" | "pdf" => RATE_MICRODOLLARS_PER_BROWSER_HEAVY_JOB,
        _ => RATE_MICRODOLLARS_PER_BROWSER_JOB,
    }
}

/// Subscription tier for an organization.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Plan {
    /// Entry-level free tier with $5 included credits.
    #[default]
    Free,
    /// Individual developer tier ($29/mo, $30 included credits).
    Pro,
    /// Power-user / GPU-enabled tier ($99/mo, $110 included credits).
    Builder,
    /// Team tier ($299/mo, $350 included credits).
    Team,
    /// Custom high-capacity enterprise tier ($2,000 included credits baseline).
    Enterprise,
}

impl Plan {
    /// Canonical lowercase string identifier.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Free => "free",
            Self::Pro => "pro",
            Self::Builder => "builder",
            Self::Team => "team",
            Self::Enterprise => "enterprise",
        }
    }

    /// Exact resource, snapshot, egress, and credit limits for this plan.
    #[must_use]
    pub const fn limits(self) -> PlanLimits {
        match self {
            Self::Free => PlanLimits {
                plan: Self::Free,
                monthly_price_cents: 0,
                included_credits_microdollars: 5 * MICRODOLLARS_PER_USD,
                max_machines: 5,
                max_running: 2,
                max_vcpus_per_machine: 2,
                max_memory_mb_per_machine: 2_048,
                max_disk_gb_per_machine: 10,
                max_snapshots: 3,
                monthly_egress_gb: 10,
                gpu_allowed: false,
            },
            Self::Pro => PlanLimits {
                plan: Self::Pro,
                monthly_price_cents: 2_900,
                included_credits_microdollars: 30 * MICRODOLLARS_PER_USD,
                max_machines: 25,
                max_running: 10,
                max_vcpus_per_machine: 8,
                max_memory_mb_per_machine: 16_384,
                max_disk_gb_per_machine: 50,
                max_snapshots: 25,
                monthly_egress_gb: 100,
                gpu_allowed: false,
            },
            Self::Builder => PlanLimits {
                plan: Self::Builder,
                monthly_price_cents: 9_900,
                included_credits_microdollars: 110 * MICRODOLLARS_PER_USD,
                max_machines: 100,
                max_running: 40,
                max_vcpus_per_machine: 16,
                max_memory_mb_per_machine: 32_768,
                max_disk_gb_per_machine: 100,
                max_snapshots: 100,
                monthly_egress_gb: 500,
                gpu_allowed: true,
            },
            Self::Team => PlanLimits {
                plan: Self::Team,
                monthly_price_cents: 29_900,
                included_credits_microdollars: 350 * MICRODOLLARS_PER_USD,
                max_machines: 500,
                max_running: 200,
                max_vcpus_per_machine: 32,
                max_memory_mb_per_machine: 65_536,
                max_disk_gb_per_machine: 250,
                max_snapshots: 500,
                monthly_egress_gb: 2_000,
                gpu_allowed: true,
            },
            Self::Enterprise => PlanLimits {
                plan: Self::Enterprise,
                monthly_price_cents: 0,
                included_credits_microdollars: 2_000 * MICRODOLLARS_PER_USD,
                max_machines: 5_000,
                max_running: 2_000,
                max_vcpus_per_machine: 64,
                max_memory_mb_per_machine: 262_144,
                max_disk_gb_per_machine: 1_000,
                max_snapshots: 5_000,
                monthly_egress_gb: 20_000,
                gpu_allowed: true,
            },
        }
    }
}

impl fmt::Display for Plan {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Error returned when parsing an unrecognized plan name.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsePlanError(pub String);

impl fmt::Display for ParsePlanError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "unknown plan '{}'; expected one of free, pro, builder, team, enterprise",
            self.0
        )
    }
}

impl std::error::Error for ParsePlanError {}

impl FromStr for Plan {
    type Err = ParsePlanError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s.trim().to_ascii_lowercase().as_str() {
            "free" => Ok(Self::Free),
            "pro" => Ok(Self::Pro),
            "builder" => Ok(Self::Builder),
            "team" => Ok(Self::Team),
            "enterprise" => Ok(Self::Enterprise),
            other => Err(ParsePlanError(other.to_owned())),
        }
    }
}

/// Concrete quota and credit limits associated with a [`Plan`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlanLimits {
    pub plan: Plan,
    pub monthly_price_cents: u64,
    pub included_credits_microdollars: i64,
    pub max_machines: u32,
    pub max_running: u32,
    pub max_vcpus_per_machine: u32,
    pub max_memory_mb_per_machine: u32,
    pub max_disk_gb_per_machine: u32,
    pub max_snapshots: u32,
    pub monthly_egress_gb: u64,
    pub gpu_allowed: bool,
}

/// Converts exact microdollars into USD for API readability.
#[must_use]
#[allow(clippy::cast_precision_loss)]
pub fn microdollars_to_usd(microdollars: i64) -> f64 {
    (microdollars as f64) / (MICRODOLLARS_PER_USD as f64)
}

/// Converts a positive USD amount to exact integer microdollars (rounded to nearest microdollar).
///
/// # Errors
/// Returns an error string if the value is non-finite, non-positive, or overflows `i64`.
#[allow(clippy::cast_possible_truncation, clippy::cast_precision_loss)]
pub fn usd_to_microdollars(usd: f64) -> Result<i64, String> {
    if !usd.is_finite() || usd <= 0.0 {
        return Err("amount_usd must be a finite positive number".into());
    }
    let scaled = (usd * (MICRODOLLARS_PER_USD as f64)).round();
    if scaled > (i64::MAX as f64) || scaled < 1.0 {
        return Err("amount_usd is out of valid range".into());
    }
    Ok(scaled as i64)
}

/// Returns the per-GPU-second rate in microdollars for a given GPU model.
#[must_use]
pub fn gpu_rate_microdollars_per_sec(gpu_type: &str) -> u64 {
    match gpu_type.trim().to_ascii_lowercase().as_str() {
        "t4" => 150,
        "l4" => 220,
        "a10g" => 300,
        "a100" => 800,
        "h100" => 1_100,
        _ => 500,
    }
}

/// Inputs to the per-second usage cost calculator.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UsageMeterInput {
    pub cpus: u32,
    pub memory_mb: u32,
    pub disk_gb: u32,
    pub gpu_type: Option<String>,
    pub gpu_count: u32,
    pub egress_mb: u64,
    pub duration_secs: u64,
}

/// Itemized cost breakdown in exact microdollars.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct UsageCostBreakdown {
    pub cpu_microdollars: i64,
    pub memory_microdollars: i64,
    pub disk_microdollars: i64,
    pub gpu_microdollars: i64,
    pub egress_microdollars: i64,
    pub total_microdollars: i64,
    pub total_usd: f64,
}

/// Calculates exact per-second metered cost for a sandbox interval and egress volume.
#[must_use]
pub fn calculate_usage_cost(input: &UsageMeterInput) -> UsageCostBreakdown {
    let secs = u128::from(input.duration_secs);

    let cpu_u128 = u128::from(input.cpus)
        .saturating_mul(secs)
        .saturating_mul(u128::from(RATE_MICRODOLLARS_PER_VCPU_SEC));

    // Ceil division over 1024 MiB/GiB so small durations/sizes are never under-billed to 0 unexpectedly.
    let mem_num = u128::from(input.memory_mb)
        .saturating_mul(secs)
        .saturating_mul(u128::from(RATE_MICRODOLLARS_PER_GIB_RAM_SEC));
    let mem_u128 = if mem_num == 0 {
        0
    } else {
        mem_num.saturating_add(1_023) / 1_024
    };

    // Disk priced in nanodollars/GB-sec, rounded up to microdollars.
    let disk_nanos = u128::from(input.disk_gb)
        .saturating_mul(secs)
        .saturating_mul(u128::from(RATE_NANODOLLARS_PER_GB_DISK_SEC));
    let disk_u128 = if disk_nanos == 0 {
        0
    } else {
        disk_nanos.saturating_add(999) / 1_000
    };

    let gpu_rate = input
        .gpu_type
        .as_deref()
        .map_or(0, gpu_rate_microdollars_per_sec);
    let gpu_u128 = u128::from(input.gpu_count)
        .saturating_mul(secs)
        .saturating_mul(u128::from(gpu_rate));

    let egress_num = u128::from(input.egress_mb)
        .saturating_mul(u128::from(RATE_MICRODOLLARS_PER_GIB_EGRESS));
    let egress_u128 = if egress_num == 0 {
        0
    } else {
        egress_num.saturating_add(1_023) / 1_024
    };

    let cpu_microdollars = saturate_u128_to_i64(cpu_u128);
    let memory_microdollars = saturate_u128_to_i64(mem_u128);
    let disk_microdollars = saturate_u128_to_i64(disk_u128);
    let gpu_microdollars = saturate_u128_to_i64(gpu_u128);
    let egress_microdollars = saturate_u128_to_i64(egress_u128);

    let total_microdollars = cpu_microdollars
        .saturating_add(memory_microdollars)
        .saturating_add(disk_microdollars)
        .saturating_add(gpu_microdollars)
        .saturating_add(egress_microdollars);

    UsageCostBreakdown {
        cpu_microdollars,
        memory_microdollars,
        disk_microdollars,
        gpu_microdollars,
        egress_microdollars,
        total_microdollars,
        total_usd: microdollars_to_usd(total_microdollars),
    }
}

fn saturate_u128_to_i64(value: u128) -> i64 {
    i64::try_from(value).unwrap_or(i64::MAX)
}

/// Request parameters evaluated against an organization's plan limits and credit balance.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct QuotaCheckInput {
    pub plan: Plan,
    pub credit_balance_microdollars: i64,
    pub current_total_machines: u32,
    pub current_running_machines: u32,
    pub requested_cpus: u32,
    pub requested_memory_mb: u32,
    pub requested_disk_gb: u32,
    pub requested_gpus: u32,
}

/// Quota or credit failure encountered before scheduling a sandbox.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum QuotaViolation {
    /// Organization has zero or negative remaining credits.
    InsufficientCredits { balance_microdollars: i64 },
    /// Plan tier does not include GPU instances.
    GpuNotAllowed { plan: Plan },
    /// A numeric plan quota limit would be exceeded.
    LimitExceeded {
        resource: &'static str,
        requested: u32,
        limit: u32,
        plan: Plan,
    },
}

impl fmt::Display for QuotaViolation {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InsufficientCredits {
                balance_microdollars,
            } => write!(
                f,
                "insufficient credits: current balance is {balance_microdollars} microdollars"
            ),
            Self::GpuNotAllowed { plan } => write!(
                f,
                "GPU sandboxes are not available on the '{plan}' plan (upgrade to builder or higher)"
            ),
            Self::LimitExceeded {
                resource,
                requested,
                limit,
                plan,
            } => write!(
                f,
                "plan '{plan}' limit exceeded for {resource}: requested {requested}, maximum is {limit}"
            ),
        }
    }
}

impl std::error::Error for QuotaViolation {}

/// Validates an organization's credit balance and plan limits before scheduling a sandbox.
///
/// # Errors
/// Returns [`QuotaViolation`] when credits are exhausted or any plan quota is exceeded.
pub fn check_quota(input: QuotaCheckInput) -> Result<(), QuotaViolation> {
    check_quota_with_options(input, true, 1)
}

/// Validates an organization's plan limits and (optionally) positive credit balance
/// for creating `machine_delta` new running sandboxes.
///
/// # Errors
/// Returns [`QuotaViolation`] when credits are exhausted (if `enforce_credits` is true)
/// or any plan quota would be exceeded.
pub fn check_quota_with_options(
    input: QuotaCheckInput,
    enforce_credits: bool,
    machine_delta: u32,
) -> Result<(), QuotaViolation> {
    let limits = input.plan.limits();
    let delta = machine_delta.max(1);

    if enforce_credits && input.credit_balance_microdollars <= 0 {
        return Err(QuotaViolation::InsufficientCredits {
            balance_microdollars: input.credit_balance_microdollars,
        });
    }

    if input.requested_gpus > 0 && !limits.gpu_allowed {
        return Err(QuotaViolation::GpuNotAllowed { plan: input.plan });
    }

    let next_total = input.current_total_machines.saturating_add(delta);
    if next_total > limits.max_machines {
        return Err(QuotaViolation::LimitExceeded {
            resource: "machines",
            requested: next_total,
            limit: limits.max_machines,
            plan: input.plan,
        });
    }

    let next_running = input.current_running_machines.saturating_add(delta);
    if next_running > limits.max_running {
        return Err(QuotaViolation::LimitExceeded {
            resource: "running_machines",
            requested: next_running,
            limit: limits.max_running,
            plan: input.plan,
        });
    }

    if input.requested_cpus > limits.max_vcpus_per_machine {
        return Err(QuotaViolation::LimitExceeded {
            resource: "vcpus",
            requested: input.requested_cpus,
            limit: limits.max_vcpus_per_machine,
            plan: input.plan,
        });
    }

    if input.requested_memory_mb > limits.max_memory_mb_per_machine {
        return Err(QuotaViolation::LimitExceeded {
            resource: "memory_mb",
            requested: input.requested_memory_mb,
            limit: limits.max_memory_mb_per_machine,
            plan: input.plan,
        });
    }

    if input.requested_disk_gb > limits.max_disk_gb_per_machine {
        return Err(QuotaViolation::LimitExceeded {
            resource: "disk_gb",
            requested: input.requested_disk_gb,
            limit: limits.max_disk_gb_per_machine,
            plan: input.plan,
        });
    }

    Ok(())
}
