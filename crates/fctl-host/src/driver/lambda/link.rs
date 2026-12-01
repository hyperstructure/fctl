//! The host's requests to `fctl-agent microvm-serve` in a microVM: each a
//! WebSocket through the microVM's endpoint, with the endpoint's auth
//! token, the port, and the key the host ran the microVM with
//! ([`fctl_proto::microvm::KEY_HEADER`]), carrying one of
//! [`fctl_proto::vm`]'s requests and what follows it, as a vsock
//! connection does to a Firecracker VM's init.

use crate::driver::firecracker::vsock::{self, Output, Started};
use anyhow::{Context, Result, bail};
use fctl_proto::microvm::{KEY_HEADER, SERVE_PATH, SERVE_PORT};
use fctl_proto::vm::{Exec, Reply, Request};
use futures::{SinkExt, StreamExt};
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt, BufReader, DuplexStream, ReadHalf, WriteHalf};
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::http::HeaderValue;

/// How long connecting to a microVM, and its first answer, may take.
pub const CONNECT_TIMEOUT: Duration = Duration::from_secs(30);

/// Where a microVM's `microvm-serve` is, and what reaches it.
#[derive(Clone)]
pub struct Target {
    /// The microVM's endpoint, as Lambda says it: a host name
    /// (`mvm-….lambda-microvm.us-east-1.on.aws`), or a stand-in's
    /// `127.0.0.1:<port>`.
    pub endpoint: String,
    /// `X-aws-proxy-auth`'s value.
    pub token: String,
    /// The key the microVM was run with.
    pub key: String,
}

impl std::fmt::Debug for Target {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Target")
            .field("endpoint", &self.endpoint)
            .finish_non_exhaustive()
    }
}

/// The WebSocket's URL: TLS, but to a stand-in on this machine.
pub fn url(endpoint: &str) -> String {
    let host = match endpoint.strip_prefix('[') {
        // An IPv6 address, in brackets before its port.
        Some(rest) => rest.split(']').next().unwrap_or(rest),
        None => endpoint.split(':').next().unwrap_or(endpoint),
    };
    let local = matches!(host, "127.0.0.1" | "localhost" | "::1");
    let scheme = if local { "ws" } else { "wss" };
    format!("{scheme}://{endpoint}{SERVE_PATH}")
}

pub type Reader = BufReader<ReadHalf<DuplexStream>>;
pub type Writer = WriteHalf<DuplexStream>;

/// Opens a WebSocket to the microVM, as a byte stream.
pub async fn connect(target: &Target) -> Result<(Reader, Writer)> {
    let mut req = url(&target.endpoint).into_client_request()?;
    let headers = req.headers_mut();
    headers.insert("x-aws-proxy-auth", HeaderValue::from_str(&target.token)?);
    headers.insert("x-aws-proxy-port", HeaderValue::from(SERVE_PORT));
    headers.insert(KEY_HEADER, HeaderValue::from_str(&target.key)?);
    headers.insert(
        "user-agent",
        HeaderValue::from_str(&format!("fctl-host/{}", crate::agentbin::VERSION))?,
    );
    let connector = tokio_tungstenite::Connector::Rustls(fctl_client::tls_config());
    let config = tokio_tungstenite::tungstenite::protocol::WebSocketConfig::default()
        .max_message_size(Some(64 << 20))
        .max_frame_size(Some(32 << 20));
    let connecting =
        tokio_tungstenite::connect_async_tls_with_config(req, Some(config), true, Some(connector));
    let (ws, _) = tokio::time::timeout(CONNECT_TIMEOUT, connecting)
        .await
        .map_err(|_| anyhow::anyhow!("the microVM's endpoint didn't answer within 30 seconds"))?
        .map_err(|e| anyhow::anyhow!("connecting to the microVM's endpoint: {e}"))?;
    let (mut sink, mut stream) = ws.split();
    let (ours, theirs) = tokio::io::duplex(1024 * 1024);
    let (mut from_us, mut to_us) = tokio::io::split(ours);
    // The microVM's messages, as the stream's bytes.
    let inbound = tokio::spawn(async move {
        while let Some(msg) = stream.next().await {
            let data = match msg {
                Ok(Message::Binary(b)) => b.to_vec(),
                Ok(Message::Text(t)) => t.as_bytes().to_vec(),
                Ok(Message::Close(_)) | Err(_) => break,
                Ok(_) => continue,
            };
            if to_us.write_all(&data).await.is_err() {
                break;
            }
        }
        let _ = to_us.shutdown().await;
    });
    // The stream's bytes, as messages.
    tokio::spawn(async move {
        let mut buf = vec![0u8; 64 * 1024];
        loop {
            match from_us.read(&mut buf).await {
                Ok(0) | Err(_) => break,
                Ok(n) => {
                    if sink.send(Message::binary(buf[..n].to_vec())).await.is_err() {
                        break;
                    }
                }
            }
        }
        let _ = sink.send(Message::Close(None)).await;
        inbound.abort();
    });
    let (r, w) = tokio::io::split(theirs);
    Ok((BufReader::new(r), w))
}

/// Sends `request`; the connection and the first reply.
pub async fn ask(target: &Target, request: &Request) -> Result<(Reader, Writer, Reply)> {
    let asking = async {
        let (mut r, mut w) = connect(target).await?;
        let mut line = serde_json::to_vec(request)?;
        line.push(b'\n');
        w.write_all(&line).await?;
        let reply = vsock::read_reply(&mut r).await?;
        Ok::<_, anyhow::Error>((r, w, reply))
    };
    tokio::time::timeout(CONNECT_TIMEOUT * 2, asking)
        .await
        .map_err(|_| anyhow::anyhow!("the microVM didn't answer within a minute"))?
}

/// Sends `request`, failing with the error it answers with.
async fn request(target: &Target, request: &Request) -> Result<(Reader, Writer)> {
    let (r, w, reply) = ask(target, request).await?;
    if let Some(e) = reply.error {
        bail!("{e}");
    }
    Ok((r, w))
}

/// What `microvm-serve` says of itself: its version, its user, its
/// architecture, Lambda's id for the microVM and who ran it.
pub async fn hello(target: &Target) -> Result<Reply> {
    let (_, _, reply) = ask(
        target,
        &Request::Hello {
            now_ms: Some(vsock::now_ms()),
        },
    )
    .await?;
    Ok(reply)
}

/// Runs `exec` with `input`, to its end.
pub async fn run(target: &Target, mut exec: Exec, input: Option<&[u8]>) -> Result<Output> {
    exec.stdin = input.is_some();
    exec.now_ms = Some(vsock::now_ms());
    let (r, w) = request(target, &Request::Exec(exec)).await?;
    vsock::run_on(r, w, input).await
}

/// Starts `exec` without waiting for it, with nothing in or out.
pub async fn detach(target: &Target, mut exec: Exec) -> Result<()> {
    exec.detach = true;
    exec.stdin = false;
    exec.now_ms = Some(vsock::now_ms());
    request(target, &Request::Exec(exec)).await.map(drop)
}

/// Starts `exec` with its input and output piped.
pub async fn start(target: &Target, mut exec: Exec) -> Result<Started> {
    exec.stdin = true;
    exec.detach = false;
    exec.now_ms = Some(vsock::now_ms());
    let (r, w) = request(target, &Request::Exec(exec)).await?;
    Ok(vsock::start_on(r, w))
}

/// Runs `script` with `sh -c` as `user`, and returns what it wrote; an
/// error with what it wrote to stderr when it fails.
pub async fn sh(target: &Target, user: Option<&str>, script: &str) -> Result<String> {
    let out = run(
        target,
        Exec {
            argv: vec!["/bin/sh".into(), "-c".into(), script.into()],
            user: user.map(str::to_owned),
            ..Exec::default()
        },
        None,
    )
    .await
    .context("running a command in the microVM")?;
    if out.code != 0 {
        bail!(
            "a command in the microVM failed ({}): {}",
            out.code,
            String::from_utf8_lossy(&out.stderr).trim()
        );
    }
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn microvms_are_reached_over_tls_but_a_stand_in_here() {
        assert_eq!(
            url("mvm-1.lambda-microvm.us-east-1.on.aws"),
            "wss://mvm-1.lambda-microvm.us-east-1.on.aws/fctl/v1/vm"
        );
        assert_eq!(url("127.0.0.1:41234"), "ws://127.0.0.1:41234/fctl/v1/vm");
        assert_eq!(url("localhost:9"), "ws://localhost:9/fctl/v1/vm");
        assert_eq!(url("[::1]:9"), "ws://[::1]:9/fctl/v1/vm");
        // A host that only starts like one isn't one.
        assert!(url("127.0.0.1.evil.example").starts_with("wss://"));
        assert!(url("[2001:db8::1]:9").starts_with("wss://"));
    }
}
