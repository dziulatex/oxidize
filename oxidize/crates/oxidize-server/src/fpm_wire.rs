//! The wire format of php-fpm request scopes (see `fpm_scope.rs`): FastCGI
//! records and params, Rust -> PHP frames on STDIN, PHP -> Rust frame lines
//! on STDOUT.

use crate::fpm::Fpm;
use serde_json::Value;
use std::io::Read;

/// Path of the scope request (an older bundle answers 404 there: no side effects).
pub const SCOPE_PATH: &str = "/_oxidize/scope";
/// Request header with the service secret; on a response, `answer` marks
/// Symfony's own answer (a refusal) to a scope request.
pub const SCOPE_HEADER: &str = "x-oxidize-scope";
pub const SCOPE_CONTENT_TYPE: &str = "application/x-oxidize-scope";
/// Declared length of the never-ending scope body.
pub const DECLARED_LENGTH: u64 = 1 << 40;
/// First byte of every PHP -> Rust frame line.
pub const FRAME_MARK: u8 = 0x1e;

pub(crate) const BEGIN_REQUEST: u8 = 1;
pub(crate) const END_REQUEST: u8 = 3;
pub(crate) const PARAMS: u8 = 4;
pub(crate) const STDIN: u8 = 5;
pub(crate) const STDOUT: u8 = 6;
pub(crate) const STDERR: u8 = 7;

/// One FastCGI record.
pub fn record(kind: u8, content: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(content.len() + 16);
    let mut chunks = content.chunks(65535).peekable();
    if chunks.peek().is_none() {
        out.extend_from_slice(&[1, kind, 0, 1, 0, 0, 0, 0]);
    }
    for chunk in chunks {
        let len = chunk.len() as u16;
        out.extend_from_slice(&[1, kind, 0, 1, (len >> 8) as u8, len as u8, 0, 0]);
        out.extend_from_slice(chunk);
    }
    out
}

/// FastCGI name-value pairs.
pub fn name_values(pairs: &[(String, String)]) -> Vec<u8> {
    fn len(out: &mut Vec<u8>, n: usize) {
        if n < 128 {
            out.push(n as u8);
        } else {
            out.extend_from_slice(&(n as u32 | 0x8000_0000).to_be_bytes());
        }
    }
    let mut out = Vec::new();
    for (name, value) in pairs {
        len(&mut out, name.len());
        len(&mut out, value.len());
        out.extend_from_slice(name.as_bytes());
        out.extend_from_slice(value.as_bytes());
    }
    out
}

/// A Rust -> PHP frame, as FastCGI STDIN records.
pub fn stdin_frame(payload: &[u8]) -> Vec<u8> {
    let mut framed = format!("{:08x}", payload.len()).into_bytes();
    framed.extend_from_slice(payload);
    record(STDIN, &framed)
}

/// FastCGI params of the scope request.
pub fn scope_params(
    fpm: &Fpm,
    secret: &str,
    headers: &[(String, String)],
    peer: Option<std::net::SocketAddr>,
) -> Vec<(String, String)> {
    let (remote_addr, remote_port) = crate::fpm::remote(peer);
    let mut p: Vec<(String, String)> = [
        ("GATEWAY_INTERFACE", "CGI/1.1"),
        ("SERVER_SOFTWARE", "oxidize-server"),
        ("SERVER_PROTOCOL", "HTTP/1.1"),
        ("REQUEST_METHOD", "PUT"),
        ("SCRIPT_FILENAME", fpm.front_controller.as_str()),
        ("SCRIPT_NAME", "/index.php"),
        ("DOCUMENT_ROOT", fpm.document_root.as_str()),
        ("DOCUMENT_URI", "/index.php"),
        ("REQUEST_URI", SCOPE_PATH),
        ("QUERY_STRING", ""),
        ("SERVER_NAME", "localhost"),
        ("SERVER_PORT", "80"),
        ("CONTENT_TYPE", SCOPE_CONTENT_TYPE),
    ]
    .iter()
    .map(|(k, v)| (k.to_string(), v.to_string()))
    .collect();
    p.push(("CONTENT_LENGTH".into(), DECLARED_LENGTH.to_string()));
    p.push(("REMOTE_ADDR".into(), remote_addr));
    p.push(("REMOTE_PORT".into(), remote_port.to_string()));
    for (name, value) in headers {
        let lower = name.to_ascii_lowercase();
        // httpoxy: never forward a Proxy header; the body headers travel in the meta frame.
        if matches!(lower.as_str(), "content-type" | "content-length" | "proxy")
            || lower.starts_with("x-oxidize-")
        {
            continue;
        }
        let key = format!("HTTP_{}", lower.replace('-', "_").to_ascii_uppercase());
        match p.iter_mut().find(|(k, _)| *k == key) {
            Some((_, v)) => {
                v.push_str(if lower == "cookie" { "; " } else { ", " });
                v.push_str(value);
            }
            None => p.push((key, value.clone())),
        }
    }
    p.push(("HTTP_X_OXIDIZE_SCOPE".into(), secret.to_string()));
    p
}

/// What reading the PHP side produced.
#[derive(Debug, PartialEq, Eq)]
pub enum Read1 {
    Stdout(Vec<u8>),
    End,
}

/// Reads FastCGI records until STDOUT data or the end of the request
/// (STDERR is logged, other records are skipped).
pub fn read_record(stream: &mut impl Read) -> std::io::Result<Read1> {
    loop {
        let mut head = [0u8; 8];
        stream.read_exact(&mut head)?;
        let len = u16::from_be_bytes([head[4], head[5]]) as usize + head[6] as usize;
        let mut body = vec![0u8; len];
        stream.read_exact(&mut body)?;
        body.truncate(u16::from_be_bytes([head[4], head[5]]) as usize);
        match head[1] {
            STDOUT => return Ok(Read1::Stdout(body)),
            STDERR if !body.is_empty() => tracing::warn!(
                "php-fpm stderr: {}",
                String::from_utf8_lossy(&body).trim_end()
            ),
            END_REQUEST => return Ok(Read1::End),
            _ => {}
        }
    }
}

/// Takes the next complete frame line out of `buf`; stray lines are dropped.
/// With a `nonce`, a frame line without it is a protocol violation (output
/// pushed past the channel's buffers that looks like a frame).
pub fn take_frame(buf: &mut Vec<u8>, nonce: Option<&str>) -> Option<Result<Value, String>> {
    while let Some(i) = buf.iter().position(|&b| b == b'\n') {
        let line: Vec<u8> = buf.drain(..=i).collect();
        let line = &line[..line.len() - 1];
        if line.first() == Some(&FRAME_MARK) {
            return Some(match nonce {
                Some(nonce) => parse_frame(line, nonce).ok_or_else(|| {
                    "a scope frame without this scope's nonce (forged output?)".to_string()
                }),
                None => serde_json::from_slice(&line[1..])
                    .map_err(|e| format!("malformed scope frame: {e}")),
            });
        }
        if !line.iter().all(u8::is_ascii_whitespace) {
            tracing::warn!(
                "stray output in a request scope: {}",
                String::from_utf8_lossy(line)
            );
        }
    }
    None
}

/// Longest frame line PHP may send inside a scope (a reply carrying a large
/// value): output beyond it without a newline ends the scope instead of
/// growing the buffer without bound.
pub const MAX_FRAME_LINE: usize = 256 * 1024 * 1024;

/// Appends STDOUT bytes of a scope to `buf`; returns whether the buffer may now
/// hold a complete line. Only new bytes are searched for `\n`, so output
/// without newlines costs linear time instead of a rescan of the whole buffer
/// per FastCGI record.
pub fn push_stdout(buf: &mut Vec<u8>, bytes: &[u8]) -> Result<bool, String> {
    buf.extend_from_slice(bytes);
    let complete = bytes.contains(&b'\n');
    if !complete && buf.len() > MAX_FRAME_LINE {
        return Err(format!(
            "more than {MAX_FRAME_LINE} bytes of output without a newline"
        ));
    }
    Ok(complete)
}

/// Whether a CGI head declares the scope stream (`Content-Type:
/// application/x-oxidize-scope`, set by the bundle's `ScopeChannel::start()`).
/// Anything else is Symfony's own answer: its body is never parsed for frames.
pub fn is_scope_stream(head: &[u8]) -> bool {
    String::from_utf8_lossy(head).lines().any(|line| {
        line.split_once(':').is_some_and(|(name, value)| {
            name.trim().eq_ignore_ascii_case("content-type")
                && value
                    .split(';')
                    .next()
                    .unwrap_or("")
                    .trim()
                    .eq_ignore_ascii_case(SCOPE_CONTENT_TYPE)
        })
    })
}

/// Where the first non-blank line of `buf` starts and ends (its `\n`), once
/// it is complete: the `opened` frame must be exactly that line (no output
/// may come before it).
pub fn first_line(buf: &[u8]) -> Option<(usize, usize)> {
    let start = buf.iter().position(|b| !b.is_ascii_whitespace())?;
    let len = buf[start..].iter().position(|&b| b == b'\n')?;
    Some((start, start + len))
}

/// Parses a frame line (0x1E + JSON) that must carry `nonce` in `n`; `None`
/// for anything else (stray output, a forged or another scope's frame).
pub fn parse_frame(line: &[u8], nonce: &str) -> Option<Value> {
    let json = line.strip_prefix(&[FRAME_MARK])?;
    let frame: Value = serde_json::from_slice(json).ok()?;
    let given = frame["n"].as_str()?;
    crate::scope::same_secret(given, nonce).then_some(frame)
}

/// How far the start of a scope response got (see `fpm_scope::open`).
#[derive(Debug, PartialEq)]
pub enum ScopeStart {
    /// The CGI head or the first body line is not complete yet.
    Incomplete,
    /// Symfony's own answer (no scope Content-Type): read it to its end.
    Answer,
    /// The scope opened: the `opened` frame, and where the bytes after its line start.
    Opened(Value, usize),
    /// A scope stream whose first line is not this scope's `opened` frame.
    Refused,
}

/// Decides from the raw STDOUT bytes read so far whether the scope opened.
/// Only a response declaring the scope stream (its Content-Type) may open
/// it, and only with `opened` as its very first line carrying this scope's
/// nonce: an answer reflecting request data (an error page, a refusal) can
/// never pass for a frame.
pub fn scope_start(raw: &[u8], nonce: &str) -> ScopeStart {
    let Some(at) = raw.windows(4).position(|w| w == b"\r\n\r\n") else {
        return ScopeStart::Incomplete;
    };
    let at = at + 4;
    if !is_scope_stream(&raw[..at]) {
        return ScopeStart::Answer;
    }
    let Some((start, end)) = first_line(&raw[at..]) else {
        return ScopeStart::Incomplete;
    };
    match parse_frame(&raw[at + start..at + end], nonce) {
        Some(frame) if frame["t"] == "opened" => ScopeStart::Opened(frame, at + end + 1),
        _ => ScopeStart::Refused,
    }
}
