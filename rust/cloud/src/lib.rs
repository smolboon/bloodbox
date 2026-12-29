//! Multi-tenant control plane and live multi-node gateway for Smortbox Cloud.
//!
//! Provides organization, team membership, immutable audit logs, scoped API key
//! management, agent self-signup claim flows, AES-256-GCM encrypted organization
//! secrets, fleet node scheduling, live multi-node sandbox HTTP proxying, ephemeral
//! Ed25519 SSH/Connect access token issuance, per-second usage metering and credit
//! ledger accounting, async HMAC-SHA256 webhook delivery with retries and receipts,
//! and a hosted Streamable HTTP MCP endpoint.

#![forbid(unsafe_code)]

pub mod api;
pub mod billing;
pub mod browser;
pub mod crypto;
pub mod proxy;
pub mod ratelimit;
pub mod scheduler;
pub mod ssh;
pub mod store;
pub mod web;
pub mod webhooks;
pub mod ws_proxy;
