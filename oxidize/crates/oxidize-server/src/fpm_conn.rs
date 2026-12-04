//! The open FastCGI connection of a php-fpm request scope (`fpm_scope.rs`):
//! frames out on STDIN, frame lines in from STDOUT, the time limit and the
//! end of the PHP request.
//!
//! Every PHP -> Rust frame carries the scope's nonce (`n`), and every reply
//! the sequence number (`seq`) of the operation it answers. A frame line
//! without the nonce, or a reply to another operation, is output that got
//! past the channel's buffers (a `Response::send()`, an `ob_end_flush()`
//! loop, a streamed response inside the scope): the scope ends right there
//! instead of taking it for an answer.

use crate::fpm_scope::Permit;
use crate::fpm_wire::{push_stdout, read_record, record, stdin_frame, take_frame, Read1, STDIN};
use serde_json::{json, Value};
use std::io::Write;
use std::net::{Shutdown, TcpStream};
use std::sync::atomic::{AtomicU8, Ordering};
use std::sync::Arc;
use std::time::Duration;

/// The open FastCGI connection of a scope.
pub(crate) struct Conn {
    stream: TcpStream,
    /// STDOUT bytes after the CGI head not yet split into lines.
    stdout: Vec<u8>,
    /// The scope's nonce: every frame from PHP must carry it.
    nonce: String,
    /// Sequence number of the last operation sent.
    seq: u64,
    ended: bool,
    expired: Arc<AtomicU8>,
    watchdog: Option<tokio::task::JoinHandle<()>>,
    max_duration: Duration,
    _permit: Permit,
}

impl Conn {
    pub(crate) fn new(
        stream: TcpStream,
        stdout: Vec<u8>,
        nonce: String,
        expired: Arc<AtomicU8>,
        watchdog: Option<tokio::task::JoinHandle<()>>,
        max_duration: Duration,
        permit: Permit,
    ) -> Self {
        Self {
            stream,
            stdout,
            nonce,
            seq: 0,
            ended: false,
            expired,
            watchdog,
            max_duration,
            _permit: permit,
        }
    }

    fn fail(&self, what: &str, e: impl std::fmt::Display) -> String {
        match self.expired.load(Ordering::SeqCst) {
            crate::fpm_scope::CUT_TIME_LIMIT => format!(
                "the request scope hit its time limit ({} ms, OXIDIZE_SCOPE_MAX_MS) and was ended",
                self.max_duration.as_millis()
            ),
            crate::fpm_scope::CUT_SHUTDOWN => crate::fpm_scope::CUT_BY_SHUTDOWN.to_string(),
            _ => format!("request scope: {what}: {e}"),
        }
    }

    /// Ends the scope on a protocol violation: PHP sees the end of its input.
    fn violation(&mut self, what: String) -> String {
        crate::metrics::METRICS.scope_violations.inc();
        tracing::warn!("request scope ended: {what}");
        let _ = self.stream.shutdown(Shutdown::Both);
        self.ended = true;
        format!("request scope: protocol violation: {what}")
    }

    fn next_frame(&mut self) -> Result<Value, String> {
        // The buffer may hold lines from earlier records: look once, then only
        // after a record that brought a newline.
        let mut complete = true;
        loop {
            if complete {
                match take_frame(&mut self.stdout, Some(&self.nonce)) {
                    Some(Ok(frame)) => return Ok(frame),
                    Some(Err(e)) => return Err(self.violation(e)),
                    None => {}
                }
            }
            if self.ended {
                return Err(self.fail("read", "the PHP request ended"));
            }
            match read_record(&mut self.stream) {
                Ok(Read1::Stdout(bytes)) => match push_stdout(&mut self.stdout, &bytes) {
                    Ok(c) => complete = c,
                    Err(e) => return Err(self.violation(e)),
                },
                Ok(Read1::End) => self.ended = true,
                Err(e) => {
                    self.ended = true;
                    return Err(self.fail("read", e));
                }
            }
        }
    }

    /// Sends one operation with the next sequence number.
    fn send(&mut self, mut op: Value) -> Result<u64, String> {
        self.seq += 1;
        op["seq"] = json!(self.seq);
        let frame = stdin_frame(op.to_string().as_bytes());
        self.stream
            .write_all(&frame)
            .map_err(|e| self.fail("write", e))?;
        Ok(self.seq)
    }

    /// One operation; returns its envelope `{"ok", "value"|"error"}`.
    pub(crate) fn request(&mut self, op: &Value) -> Result<Value, String> {
        let seq = self.send(op.clone())?;
        let frame = self.next_frame()?;
        match frame["t"].as_str() {
            Some("reply") if frame["seq"].as_u64() == Some(seq) => Ok(frame["r"].clone()),
            Some("reply") => Err(self.violation(format!(
                "reply to operation {} while waiting for {seq}",
                frame["seq"]
            ))),
            Some("finished") => {
                self.ended = true;
                Err(self.fail("call", "the PHP request ended"))
            }
            other => Err(self.violation(format!(
                "unexpected frame {other:?} while waiting for reply {seq}"
            ))),
        }
    }

    /// Ends the PHP request; returns its final headers (`Set-Cookie` included).
    pub(crate) fn finish(mut self) -> Result<Vec<(String, String)>, String> {
        self.send(json!({ "op": "end" }))?;
        let _ = self.stream.write_all(&record(STDIN, &[]));
        let frame = self.next_frame()?;
        if frame["t"] != "finished" {
            return Err(self.violation(format!(
                "unexpected frame {} while waiting for the end",
                frame["t"]
            )));
        }
        let headers = frame["headers"]
            .as_array()
            .map(|hs| {
                hs.iter()
                    .filter_map(|h| Some((h[0].as_str()?.to_string(), h[1].as_str()?.to_string())))
                    .collect()
            })
            .unwrap_or_default();
        // Let php-fpm complete the request (fastcgi_finish_request follows right away).
        let _ = self.stream.set_read_timeout(Some(Duration::from_secs(1)));
        while !self.ended {
            match read_record(&mut self.stream) {
                Ok(Read1::Stdout(_)) => {}
                Ok(Read1::End) | Err(_) => self.ended = true,
            }
        }
        Ok(headers)
    }
}

impl Drop for Conn {
    fn drop(&mut self) {
        if let Some(w) = self.watchdog.take() {
            w.abort();
        }
        if !self.ended {
            // PHP sees the end of its input and ends the request.
            let _ = self.stream.shutdown(Shutdown::Both);
        }
    }
}
