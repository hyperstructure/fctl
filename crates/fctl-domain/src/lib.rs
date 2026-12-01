//! Pure fctl logic, shared by the control plane (wasm) and native binaries.
//!
//! Nothing here does I/O or reads the clock: callers pass `now` (milliseconds
//! since the epoch) so the same code runs in a Worker and in tests.

pub mod account;
pub mod admin_tokens;
pub mod allowlist;
pub mod autopilot;
pub mod avatar;
pub mod base_branch;
pub mod branches;
pub mod cbor;
pub mod claude;
pub mod claude_oversight;
pub mod clouds;
pub mod context;
pub mod cookies;
pub mod crawlers;
pub mod cron;
pub mod diffs;
pub mod disk;
pub mod enrollment;
pub mod events;
pub mod files;
pub mod follow_ups;
pub mod github;
pub mod google;
pub mod hooks;
pub mod https;
pub mod id_tokens;
pub mod ids;
pub mod image;
pub mod issues;
pub mod journal;
pub mod kept_images;
pub mod limits;
pub mod linear;
pub mod memory;
pub mod merge_checks;
pub mod metadata;
pub mod microvm;
pub mod models;
pub mod naming;
pub mod networks;
pub mod notify;
pub mod order;
pub mod perm;
pub mod pools;
pub mod private_key;
pub mod published;
pub mod pulls;
pub mod qr;
pub mod reach;
pub mod reconcile;
pub mod remote_control;
pub mod repos;
pub mod retrospectives;
pub mod review_app;
pub mod reviews;
pub mod schedule;
pub mod schedules;
pub mod search;
pub mod service_accounts;
pub mod session_policy;
pub mod settings;
pub mod sign_in;
pub mod sigv4;
pub mod size;
pub mod slack;
pub mod slugs;
pub mod snapshots;
pub mod threads;
pub mod throttle;
pub mod tickets;
pub mod tokens;
pub mod totp;
pub mod triggers;
pub mod two_factor;
pub mod updates;
pub mod usage;
pub mod validate;
pub mod verify;
pub mod webauthn;
pub mod webhooks;
pub mod webpush;
pub mod workspace;
pub mod write_through;

/// Fills `buf` with cryptographically secure random bytes.
///
/// # Panics
/// Never in practice: the OS (or `crypto.getRandomValues` in Workers) does not
/// fail. If it ever does, continuing with predictable tokens would be worse.
#[allow(clippy::expect_used)]
pub fn random_bytes<const N: usize>() -> [u8; N] {
    let mut buf = [0u8; N];
    getrandom::fill(&mut buf).expect("secure random number generator unavailable");
    buf
}
