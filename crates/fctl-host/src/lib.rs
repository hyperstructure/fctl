//! The fctl host: runs agent sessions in sandboxes on this machine.
//!
//! `fctl host run` starts [`daemon::Daemon`]; `fctl host install` writes the
//! config and a launchd/systemd service. See docs/architecture.md.

pub mod agentbin;
pub mod aws;
pub mod build;
pub mod caches;
pub mod claude_relay;
pub mod claude_token;
pub mod config;
pub mod daemon;
pub mod docker_access;
pub mod driver;
pub mod expiry;
pub mod files;
pub mod image;
pub mod kube;
pub mod liveness;
pub mod login;
pub mod refresh;
pub mod retire;
pub mod s3;
pub mod service;
pub mod session;
pub mod snapshots;
pub mod sysinfo;
pub mod update;
pub mod uplink;

pub use config::HostConfig;
pub use daemon::Daemon;
