//! `fctl-agent microvm-serve`: what runs in an AWS Lambda microVM, from the
//! image's `CMD` (docs/architecture.md#aws-lambda-microvms).
//!
//! Lambda builds the image by starting it and snapshotting it once
//! `microvm-serve` answers its `/ready` hook, so every microVM run from it
//! starts with `microvm-serve` already up. It serves two ports:
//!
//! - [`HOOKS_PORT`]: Lambda's lifecycle hooks. `/run` brings what the host
//!   ran the microVM with ([`RunPayload`]): the runner, and the key that
//!   the host's requests carry. `/suspend` writes out what the disk holds;
//!   the rest only answer.
//! - [`SERVE_PORT`]: the host's requests, as WebSockets through the
//!   microVM's endpoint, each carrying one of [`fctl_proto::vm`]'s
//!   requests and what follows it, as a vsock connection carries one to a
//!   Firecracker VM's init ([`crate::vm`]): `hello`, and `exec`, with which
//!   the host puts its fctl-agent in, starts the supervisor and attaches
//!   to it. A WebSocket without the run payload's key ([`KEY_HEADER`]) is
//!   refused, so that a program in the microVM can't have it run what it
//!   likes as root; the key comes only with the first `/run`, which Lambda
//!   sends before anything of the session's runs.
//!
//! Not as root (the dev stack's stand-in for Lambda runs it as the
//! developer), it runs programs as itself, whatever user they ask for.

mod http;

use crate::vm::{Serving, handle_stream};
use anyhow::{Context, Result};
use fctl_proto::microvm::{HOOKS_PATH, HOOKS_PORT, KEY_HEADER, RunPayload, SERVE_PATH, SERVE_PORT};
use fctl_proto::vm::Reply;
use std::net::SocketAddr;
use std::sync::{Arc, Mutex};
use tokio::net::{TcpListener, TcpStream};

/// What `microvm-serve` listens on, and whom sessions run as.
#[derive(Clone, Debug)]
pub struct Options {
    pub listen: SocketAddr,
    pub hooks: SocketAddr,
    /// The user the image's sessions run as: its `USER`, before the
    /// `USER root` that runs `microvm-serve`.
    pub user: String,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            listen: SocketAddr::from(([0, 0, 0, 0], SERVE_PORT)),
            hooks: SocketAddr::from(([0, 0, 0, 0], HOOKS_PORT)),
            user: "agent".into(),
        }
    }
}

/// What Lambda's `/run` brought.
#[derive(Clone, Debug, Default)]
struct Ran {
    microvm: Option<String>,
    payload: Option<RunPayload>,
}

#[derive(Clone)]
struct Shared {
    opts: Options,
    ran: Arc<Mutex<Option<Ran>>>,
    /// Its own environment, which programs get: the image's, as Lambda
    /// started it.
    env: Arc<Vec<String>>,
    as_itself: bool,
}

pub async fn serve(opts: Options) -> Result<()> {
    let hooks = TcpListener::bind(opts.hooks)
        .await
        .with_context(|| format!("listening for Lambda's hooks on {}", opts.hooks))?;
    let listener = TcpListener::bind(opts.listen)
        .await
        .with_context(|| format!("listening for the host on {}", opts.listen))?;
    let as_itself = !nix::unistd::geteuid().is_root();
    if as_itself {
        tracing::warn!("not running as root: programs run as this user, whatever they ask for");
    }
    let shared = Shared {
        opts,
        ran: Arc::new(Mutex::new(None)),
        env: Arc::new(
            std::env::vars()
                .filter(|(k, _)| !k.starts_with("FCTL_LOG"))
                .map(|(k, v)| format!("{k}={v}"))
                .collect(),
        ),
        as_itself,
    };
    tracing::info!(
        "microvm-serve {} ready: hooks on {}, the host's requests on {}",
        env!("CARGO_PKG_VERSION"),
        shared.opts.hooks,
        shared.opts.listen
    );
    let for_hooks = shared.clone();
    tokio::spawn(async move {
        loop {
            match hooks.accept().await {
                Ok((conn, _)) => {
                    let shared = for_hooks.clone();
                    tokio::spawn(async move {
                        if let Err(e) = hook(conn, &shared).await {
                            tracing::warn!("a hook: {e:#}");
                        }
                    });
                }
                Err(e) => tracing::warn!("taking a hook's connection: {e}"),
            }
        }
    });
    loop {
        let (conn, peer) = listener.accept().await.context("taking a connection")?;
        let shared = shared.clone();
        tokio::spawn(async move {
            if let Err(e) = request(conn, &shared).await {
                tracing::debug!("a request from {peer}: {e:#}");
            }
        });
    }
}

/// One of Lambda's lifecycle hooks.
async fn hook(mut conn: TcpStream, shared: &Shared) -> Result<()> {
    let req = http::read_request(&mut conn).await?;
    let Some(name) = req
        .path
        .strip_prefix(HOOKS_PATH)
        .and_then(|p| p.strip_prefix('/'))
    else {
        return http::respond(&mut conn, 404, "text/plain", b"not a hook").await;
    };
    if req.method != "POST" {
        return http::respond(&mut conn, 405, "text/plain", b"hooks are POSTs").await;
    }
    match name {
        // Up and answering: Lambda snapshots it now, as the image builds.
        "ready" | "validate" | "resume" | "terminate" => {
            tracing::info!("hook: {name}");
        }
        "run" => {
            let ran = run_hook(&req.body);
            let mut kept = shared
                .ran
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            match kept.as_ref() {
                // Only the first, Lambda's, as the microVM starts: anything
                // later is from the microVM itself.
                Some(_) => tracing::warn!("hook: run again, which changes nothing"),
                None => {
                    tracing::info!(
                        "hook: run, as {} for runner {}",
                        ran.microvm.as_deref().unwrap_or("a microVM"),
                        ran.payload.as_ref().map_or("(none)", |p| p.runner.as_str())
                    );
                    *kept = Some(ran);
                }
            }
        }
        // What the disk holds is written out before Lambda checkpoints it.
        "suspend" => {
            tracing::info!("hook: suspend");
            let _ = tokio::task::spawn_blocking(nix::unistd::sync).await;
        }
        _ => return http::respond(&mut conn, 404, "text/plain", b"no such hook").await,
    }
    http::respond(&mut conn, 200, "application/json", b"{}").await
}

/// What `/run`'s body says: `{"microvmId": …, "runHookPayload": "…"}`,
/// the payload being the host's [`RunPayload`], as JSON.
fn run_hook(body: &[u8]) -> Ran {
    let v: serde_json::Value = serde_json::from_slice(body).unwrap_or_default();
    let microvm = v
        .get("microvmId")
        .and_then(|m| m.as_str())
        .map(str::to_owned);
    let payload = v
        .get("runHookPayload")
        .and_then(|p| p.as_str())
        .and_then(|p| serde_json::from_str::<RunPayload>(p).ok());
    Ran { microvm, payload }
}

/// A connection on the serving port: the host's WebSocket, or a look at
/// whether it is up (`GET /health`).
async fn request(mut conn: TcpStream, shared: &Shared) -> Result<()> {
    let req = http::read_request(&mut conn).await?;
    let upgrade = req
        .header("upgrade")
        .is_some_and(|u| u.eq_ignore_ascii_case("websocket"));
    if !upgrade {
        return match req.path.as_str() {
            "/health" => http::respond(&mut conn, 200, "text/plain", b"ok").await,
            _ => http::respond(&mut conn, 404, "text/plain", b"not here").await,
        };
    }
    let ran = shared
        .ran
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .clone();
    let key = ran
        .as_ref()
        .and_then(|r| r.payload.as_ref())
        .map(|p| p.key.clone());
    let presented = req.header(KEY_HEADER);
    let allowed = match (&key, presented) {
        (Some(key), Some(given)) => constant_eq(key.as_bytes(), given.as_bytes()),
        _ => false,
    };
    if req.path != SERVE_PATH || !allowed {
        tracing::warn!("refused a WebSocket to {} without the run's key", req.path);
        return http::respond(&mut conn, 403, "text/plain", b"not the host").await;
    }
    let stream = http::upgrade(conn, &req).await?;
    let (r, w) = tokio::io::split(stream);
    let payload = ran.as_ref().and_then(|r| r.payload.clone());
    let serving = Serving {
        hello: Reply {
            user: Some(shared.opts.user.clone()),
            arch: Some(std::env::consts::ARCH.to_owned()),
            microvm: ran.and_then(|r| r.microvm),
            runner: payload.as_ref().map(|p| p.runner.clone()),
            name: payload.map(|p| p.name),
            ..Reply::default()
        },
        env: shared.env.as_ref().clone(),
        as_itself: shared.as_itself,
        shutdown: false,
    };
    handle_stream(r, w, &serving).await
}

/// Whether two keys are the same, in a time that doesn't say how much of
/// them is.
fn constant_eq(a: &[u8], b: &[u8]) -> bool {
    a.len() == b.len() && a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_run_hook_brings_the_microvm_and_the_hosts_payload() {
        let payload = RunPayload {
            fctl: 1,
            runner: "rnr_1".into(),
            name: "warm-1".into(),
            key: "k".repeat(64),
        };
        let body = serde_json::json!({
            "microvmId": "mvm-01234567",
            "runHookPayload": serde_json::to_string(&payload).unwrap_or_default(),
        });
        let ran = run_hook(body.to_string().as_bytes());
        assert_eq!(ran.microvm.as_deref(), Some("mvm-01234567"));
        assert_eq!(ran.payload, Some(payload));
        // Lambda's own build runs, with no payload.
        let ran = run_hook(br#"{"microvmId":"mvm-1"}"#);
        assert_eq!(ran.payload, None);
        assert!(run_hook(b"not json").microvm.is_none());
    }

    #[test]
    fn keys_compare_whole() {
        assert!(constant_eq(b"abc", b"abc"));
        assert!(!constant_eq(b"abc", b"abd"));
        assert!(!constant_eq(b"abc", b"ab"));
    }
}
