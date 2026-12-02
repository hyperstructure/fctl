//! Just enough HTTP/1.1 and WebSockets (RFC 6455) for `microvm-serve`:
//! Lambda's lifecycle hooks are small POSTs, and the host's requests come
//! as WebSockets, which Lambda's endpoint carries to the microVM as plain
//! HTTP/1.1 upgrades. Each WebSocket becomes a byte stream
//! ([`tokio::io::DuplexStream`]): its binary messages, one after the other.

use anyhow::{Context, Result, bail};
use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use sha1::{Digest, Sha1};
use std::collections::HashMap;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, DuplexStream};
use tokio::sync::mpsc;

/// The most a request's head may take.
const MAX_HEAD: usize = 16 * 1024;
/// The most a hook's body may take: Lambda's run payload is 16 KiB at most.
const MAX_BODY: usize = 64 * 1024;
/// The most one WebSocket frame may carry.
const MAX_FRAME: u64 = 16 * 1024 * 1024;
/// What each WebSocket's stream buffers.
const BUFFER: usize = 1024 * 1024;

/// A request's head and body.
#[derive(Debug, Default)]
pub struct Request {
    pub method: String,
    pub path: String,
    /// Names in lowercase.
    pub headers: HashMap<String, String>,
    pub body: Vec<u8>,
}

impl Request {
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers.get(name).map(String::as_str)
    }
}

/// Reads a request's head, and its body unless it upgrades to a WebSocket.
pub async fn read_request(r: &mut (impl AsyncRead + Unpin)) -> Result<Request> {
    let mut head = Vec::with_capacity(1024);
    let mut byte = [0u8; 1];
    while !head.ends_with(b"\r\n\r\n") {
        if head.len() >= MAX_HEAD {
            bail!("the request's head is too long");
        }
        if r.read(&mut byte).await? == 0 {
            bail!("the connection closed before the request's head ended");
        }
        head.push(byte[0]);
    }
    let text = String::from_utf8_lossy(&head);
    let mut lines = text.split("\r\n");
    let first = lines.next().unwrap_or_default();
    let mut parts = first.split(' ');
    let (Some(method), Some(path)) = (parts.next(), parts.next()) else {
        bail!("not an HTTP request: {first:?}");
    };
    let mut req = Request {
        method: method.to_owned(),
        path: path.to_owned(),
        ..Request::default()
    };
    for line in lines.filter(|l| !l.is_empty()) {
        if let Some((name, value)) = line.split_once(':') {
            req.headers
                .insert(name.trim().to_ascii_lowercase(), value.trim().to_owned());
        }
    }
    if req
        .header("upgrade")
        .is_some_and(|u| u.eq_ignore_ascii_case("websocket"))
    {
        return Ok(req);
    }
    if req
        .header("transfer-encoding")
        .is_some_and(|t| t.to_ascii_lowercase().contains("chunked"))
    {
        req.body = read_chunked(r).await?;
    } else if let Some(len) = req.header("content-length") {
        let len: usize = len.parse().context("reading Content-Length")?;
        if len > MAX_BODY {
            bail!("the request's body is too long");
        }
        let mut body = vec![0u8; len];
        r.read_exact(&mut body).await?;
        req.body = body;
    }
    Ok(req)
}

async fn read_line(r: &mut (impl AsyncRead + Unpin)) -> Result<String> {
    let mut line = Vec::new();
    let mut byte = [0u8; 1];
    while !line.ends_with(b"\r\n") {
        if line.len() > 1024 || r.read(&mut byte).await? == 0 {
            bail!("a chunk's size line didn't end");
        }
        line.push(byte[0]);
    }
    line.truncate(line.len() - 2);
    Ok(String::from_utf8_lossy(&line).into_owned())
}

async fn read_chunked(r: &mut (impl AsyncRead + Unpin)) -> Result<Vec<u8>> {
    let mut body = Vec::new();
    loop {
        let size = read_line(r).await?;
        let size = usize::from_str_radix(size.split(';').next().unwrap_or("").trim(), 16)
            .context("reading a chunk's size")?;
        if size == 0 {
            // Trailers, up to the empty line.
            while !read_line(r).await?.is_empty() {}
            return Ok(body);
        }
        // Not body.len() + size, which a size near usize::MAX overflows.
        if size > MAX_BODY - body.len() {
            bail!("the request's body is too long");
        }
        let start = body.len();
        body.resize(start + size, 0);
        r.read_exact(&mut body[start..]).await?;
        read_line(r).await?;
    }
}

/// Writes a response and its body, and ends the connection's use.
pub async fn respond(
    w: &mut (impl AsyncWrite + Unpin),
    status: u16,
    content_type: &str,
    body: &[u8],
) -> Result<()> {
    let reason = match status {
        200 => "OK",
        400 => "Bad Request",
        403 => "Forbidden",
        404 => "Not Found",
        405 => "Method Not Allowed",
        500 => "Internal Server Error",
        503 => "Service Unavailable",
        _ => "",
    };
    let head = format!(
        "HTTP/1.1 {status} {reason}\r\ncontent-type: {content_type}\r\ncontent-length: {}\r\nconnection: close\r\n\r\n",
        body.len()
    );
    w.write_all(head.as_bytes()).await?;
    w.write_all(body).await?;
    w.flush().await?;
    Ok(())
}

/// The `Sec-WebSocket-Accept` that answers a client's key.
pub fn accept_key(key: &str) -> String {
    let mut sha = Sha1::new();
    sha.update(key.trim().as_bytes());
    sha.update(b"258EAFA5-E914-47DA-95CA-C5AB0DC85B11");
    STANDARD.encode(sha.finalize())
}

/// Answers a WebSocket's upgrade, and carries its binary messages to and
/// from the stream it returns, until either side closes.
pub async fn upgrade<S>(mut conn: S, req: &Request) -> Result<DuplexStream>
where
    S: AsyncRead + AsyncWrite + Unpin + Send + 'static,
{
    let Some(key) = req.header("sec-websocket-key") else {
        respond(&mut conn, 400, "text/plain", b"not a WebSocket").await?;
        bail!("a WebSocket upgrade without a key");
    };
    let head = format!(
        "HTTP/1.1 101 Switching Protocols\r\nupgrade: websocket\r\nconnection: Upgrade\r\nsec-websocket-accept: {}\r\n\r\n",
        accept_key(key)
    );
    conn.write_all(head.as_bytes()).await?;
    conn.flush().await?;
    let (ours, theirs) = tokio::io::duplex(BUFFER);
    tokio::spawn(pump(conn, ours));
    Ok(theirs)
}

/// What goes out on a WebSocket: data, or a control frame.
enum Out {
    Binary(Vec<u8>),
    Pong(Vec<u8>),
    Close,
}

/// Carries a WebSocket's messages to `stream`, and what `stream` gives
/// back as binary messages.
async fn pump<S>(conn: S, stream: DuplexStream)
where
    S: AsyncRead + AsyncWrite + Unpin + Send + 'static,
{
    let (mut conn_r, mut conn_w) = tokio::io::split(conn);
    let (mut stream_r, mut stream_w) = tokio::io::split(stream);
    let (out_tx, mut out_rx) = mpsc::channel::<Out>(16);
    let writer = tokio::spawn(async move {
        while let Some(out) = out_rx.recv().await {
            let (opcode, payload) = match out {
                Out::Binary(p) => (0x2, p),
                Out::Pong(p) => (0xA, p),
                Out::Close => (0x8, Vec::new()),
            };
            let closing = opcode == 0x8;
            if conn_w.write_all(&frame(opcode, &payload)).await.is_err() {
                return;
            }
            if closing {
                let _ = conn_w.shutdown().await;
                return;
            }
        }
    });
    // The stream's bytes, as messages.
    let outgoing = out_tx.clone();
    let from_stream = tokio::spawn(async move {
        let mut buf = vec![0u8; 64 * 1024];
        loop {
            match stream_r.read(&mut buf).await {
                Ok(0) | Err(_) => {
                    let _ = outgoing.send(Out::Close).await;
                    return;
                }
                Ok(n) => {
                    if outgoing.send(Out::Binary(buf[..n].to_vec())).await.is_err() {
                        return;
                    }
                }
            }
        }
    });
    // The messages, as the stream's bytes.
    loop {
        match read_frame(&mut conn_r).await {
            Ok(Some((0x0..=0x2, payload))) => {
                if stream_w.write_all(&payload).await.is_err() {
                    break;
                }
            }
            Ok(Some((0x9, payload))) => {
                if out_tx.send(Out::Pong(payload)).await.is_err() {
                    break;
                }
            }
            Ok(Some((0xA, _))) => {}
            Ok(Some((0x8, _))) | Ok(None) => {
                let _ = out_tx.send(Out::Close).await;
                break;
            }
            Ok(Some((op, _))) => {
                tracing::debug!("a WebSocket frame of opcode {op} ended the connection");
                let _ = out_tx.send(Out::Close).await;
                break;
            }
            Err(e) => {
                tracing::debug!("reading a WebSocket frame: {e:#}");
                break;
            }
        }
    }
    let _ = stream_w.shutdown().await;
    drop(out_tx);
    from_stream.abort();
    let _ = writer.await;
}

/// A frame from the server: unmasked.
pub fn frame(opcode: u8, payload: &[u8]) -> Vec<u8> {
    let mut f = Vec::with_capacity(payload.len() + 10);
    f.push(0x80 | opcode);
    match payload.len() {
        n if n < 126 => f.push(n as u8),
        n if n <= 0xFFFF => {
            f.push(126);
            f.extend_from_slice(&(n as u16).to_be_bytes());
        }
        n => {
            f.push(127);
            f.extend_from_slice(&(n as u64).to_be_bytes());
        }
    }
    f.extend_from_slice(payload);
    f
}

/// The next frame's opcode and payload, unmasked; `None` once the
/// connection ends between frames.
pub async fn read_frame(r: &mut (impl AsyncRead + Unpin)) -> Result<Option<(u8, Vec<u8>)>> {
    let mut head = [0u8; 2];
    match r.read_exact(&mut head).await {
        Ok(_) => {}
        Err(e) if e.kind() == std::io::ErrorKind::UnexpectedEof => return Ok(None),
        Err(e) => return Err(e.into()),
    }
    let opcode = head[0] & 0x0F;
    let masked = head[1] & 0x80 != 0;
    let len = match head[1] & 0x7F {
        126 => {
            let mut b = [0u8; 2];
            r.read_exact(&mut b).await?;
            u64::from(u16::from_be_bytes(b))
        }
        127 => {
            let mut b = [0u8; 8];
            r.read_exact(&mut b).await?;
            u64::from_be_bytes(b)
        }
        n => u64::from(n),
    };
    if len > MAX_FRAME {
        bail!("a WebSocket frame of {len} bytes is too long");
    }
    let mut mask = [0u8; 4];
    if masked {
        r.read_exact(&mut mask).await?;
    }
    let mut payload = vec![0u8; usize::try_from(len)?];
    r.read_exact(&mut payload).await?;
    if masked {
        for (i, b) in payload.iter_mut().enumerate() {
            *b ^= mask[i % 4];
        }
    }
    Ok(Some((opcode, payload)))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A client's frame: masked.
    fn client_frame(opcode: u8, payload: &[u8]) -> Vec<u8> {
        let mask = [1u8, 2, 3, 4];
        let mut f = vec![0x80 | opcode];
        match payload.len() {
            n if n < 126 => f.push(0x80 | n as u8),
            n => {
                f.push(0x80 | 126);
                f.extend_from_slice(&(n as u16).to_be_bytes());
            }
        }
        f.extend_from_slice(&mask);
        f.extend(payload.iter().enumerate().map(|(i, b)| b ^ mask[i % 4]));
        f
    }

    #[test]
    fn the_accept_key_is_the_rfcs() {
        // RFC 6455's own example.
        assert_eq!(
            accept_key("dGhlIHNhbXBsZSBub25jZQ=="),
            "s3pPLMBiTxaQ9kYGzzhZRbK+xOo="
        );
    }

    #[tokio::test]
    async fn requests_read_with_their_bodies_plain_or_chunked() -> Result<()> {
        let plain = b"POST /aws/lambda-microvms/runtime/v1/run HTTP/1.1\r\nHost: x\r\nContent-Length: 5\r\n\r\nhello";
        let req = read_request(&mut &plain[..]).await?;
        assert_eq!(req.method, "POST");
        assert_eq!(req.path, "/aws/lambda-microvms/runtime/v1/run");
        assert_eq!(req.body, b"hello");
        let chunked = b"POST /x HTTP/1.1\r\nTransfer-Encoding: chunked\r\n\r\n3\r\nhel\r\n2\r\nlo\r\n0\r\n\r\n";
        assert_eq!(read_request(&mut &chunked[..]).await?.body, b"hello");
        assert!(read_request(&mut &b"GET /"[..]).await.is_err());
        // A chunk too long to add to the body's length is refused.
        let huge = b"POST /x HTTP/1.1\r\nTransfer-Encoding: chunked\r\n\r\n3\r\nhel\r\nffffffffffffffff\r\n";
        assert!(read_request(&mut &huge[..]).await.is_err());
        Ok(())
    }

    #[tokio::test]
    async fn a_websocket_carries_bytes_both_ways_and_answers_pings() -> Result<()> {
        let (client, server) = tokio::io::duplex(64 * 1024);
        let (mut cr, mut cw) = tokio::io::split(client);
        let mut req = Request::default();
        req.headers.insert(
            "sec-websocket-key".into(),
            "dGhlIHNhbXBsZSBub25jZQ==".into(),
        );
        let serving = tokio::spawn(async move { upgrade(server, &req).await });
        // The 101.
        let mut head = Vec::new();
        let mut byte = [0u8; 1];
        while !head.ends_with(b"\r\n\r\n") {
            cr.read_exact(&mut byte).await?;
            head.push(byte[0]);
        }
        assert!(String::from_utf8_lossy(&head).contains("s3pPLMBiTxaQ9kYGzzhZRbK+xOo="));
        let mut stream = serving.await??;
        // In: two messages, one stream.
        cw.write_all(&client_frame(0x2, b"{\"type\":")).await?;
        cw.write_all(&client_frame(0x2, b"\"hello\"}\n")).await?;
        let mut got = vec![0u8; 17];
        stream.read_exact(&mut got).await?;
        assert_eq!(got, b"{\"type\":\"hello\"}\n");
        // A ping gets its pong.
        cw.write_all(&client_frame(0x9, b"hi")).await?;
        assert_eq!(read_frame(&mut cr).await?, Some((0xA, b"hi".to_vec())));
        // Out: as binary messages, long ones too.
        let long = vec![7u8; 70_000];
        stream.write_all(&long).await?;
        let mut back = Vec::new();
        while back.len() < long.len() {
            let Some((op, payload)) = read_frame(&mut cr).await? else {
                bail!("closed early");
            };
            assert_eq!(op, 0x2);
            back.extend(payload);
        }
        assert_eq!(back, long);
        // The client closes: the stream ends, and the close is answered.
        cw.write_all(&client_frame(0x8, b"")).await?;
        let mut rest = Vec::new();
        stream.read_to_end(&mut rest).await?;
        assert!(rest.is_empty());
        assert_eq!(read_frame(&mut cr).await?, Some((0x8, Vec::new())));
        Ok(())
    }
}
