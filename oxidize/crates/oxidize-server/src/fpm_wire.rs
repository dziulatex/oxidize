//! The wire format of php-fpm request scopes (see `fpm_scope.rs`): FastCGI
//! records and params, Rust -> PHP frames on STDIN, PHP -> Rust frame lines
//! on STDOUT.

use crate::fpm::Fpm;
use serde_json::Value;
use std::io::Read;
use std::net::TcpStream;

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
pub fn scope_params(fpm: &Fpm, secret: &str, headers: &[(String, String)]) -> Vec<(String, String)> {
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
        ("REMOTE_ADDR", "127.0.0.1"),
        ("REMOTE_PORT", "0"),
        ("CONTENT_TYPE", SCOPE_CONTENT_TYPE),
    ]
    .iter()
    .map(|(k, v)| (k.to_string(), v.to_string()))
    .collect();
    p.push(("CONTENT_LENGTH".into(), DECLARED_LENGTH.to_string()));
    for (name, value) in headers {
        let lower = name.to_ascii_lowercase();
        // httpoxy: never forward a Proxy header; the body headers travel in the meta frame.
        if matches!(lower.as_str(), "content-type" | "content-length" | "proxy") || lower.starts_with("x-oxidize-") {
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
pub(crate) enum Read1 {
    Stdout(Vec<u8>),
    End,
}

pub(crate) fn read_record(stream: &mut TcpStream) -> std::io::Result<Read1> {
    loop {
        let mut head = [0u8; 8];
        stream.read_exact(&mut head)?;
        let len = u16::from_be_bytes([head[4], head[5]]) as usize + head[6] as usize;
        let mut body = vec![0u8; len];
        stream.read_exact(&mut body)?;
        body.truncate(u16::from_be_bytes([head[4], head[5]]) as usize);
        match head[1] {
            STDOUT => return Ok(Read1::Stdout(body)),
            STDERR if !body.is_empty() => eprintln!("php-fpm stderr: {}", String::from_utf8_lossy(&body).trim_end()),
            END_REQUEST => return Ok(Read1::End),
            _ => {}
        }
    }
}

/// Takes the next complete frame line out of `buf`; stray lines are dropped.
pub fn take_frame(buf: &mut Vec<u8>) -> Option<Result<Value, String>> {
    while let Some(i) = buf.iter().position(|&b| b == b'\n') {
        let line: Vec<u8> = buf.drain(..=i).collect();
        let line = &line[..line.len() - 1];
        if line.first() == Some(&FRAME_MARK) {
            return Some(serde_json::from_slice(&line[1..]).map_err(|e| format!("malformed scope frame: {e}")));
        }
        if !line.iter().all(u8::is_ascii_whitespace) {
            eprintln!("oxidize-server: stray output in a request scope: {}", String::from_utf8_lossy(line));
        }
    }
    None
}

/// Offset of the first complete frame line in `buf`.
pub(crate) fn frame_line(buf: &[u8]) -> Option<usize> {
    let mut start = 0;
    while let Some(len) = buf[start..].iter().position(|&b| b == b'\n') {
        if buf[start] == FRAME_MARK {
            return Some(start);
        }
        start += len + 1;
    }
    None
}
