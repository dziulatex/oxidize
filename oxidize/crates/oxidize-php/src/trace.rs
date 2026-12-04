//! Boundary trace for the Symfony profiler (`Oxidize\Kernel::traceStart()`).
//!
//! Records every crossing between PHP and Rust on the current PHP thread:
//! PHP -> Rust entry points (`Oxidize\Kernel` methods, `Oxidize\Shared`) and
//! Rust -> PHP calls through the bridge (services, `has`, state operations),
//! with nesting, timing, argument/result sizes, errors and panics.
//!
//! Off by default. While off, every hook costs one thread-local `bool` read
//! and records nothing; the bundle turns it on only for requests the Symfony
//! profiler collects (`OxidizeBundle`'s `TraceListener`).
//!
//! Sizes are approximate payload bytes (string lengths, 8 per number, keys
//! included), not memory use. Contents are only kept when tracing was started
//! with `contents = true`, as JSON truncated to `max_content` bytes.

use crate::fatal::{self, Abort};
use crate::zval_ht::{self, Key};
use ext_php_rs::prelude::PhpResult;
use ext_php_rs::types::Zval;
use oxidize::ServiceError;
use serde_json::Value;
use std::cell::{Cell, RefCell};
use std::time::Instant;

/// Events kept per trace; later ones only increase `dropped` (a request that
/// never stops its trace must not grow without bound in a long-lived worker).
pub const MAX_EVENTS: usize = 10_000;
/// Default cap of a recorded argument/result preview, in bytes.
pub const DEFAULT_MAX_CONTENT: usize = 512;
/// Error messages are cut to this many bytes.
const MAX_ERROR: usize = 2048;
/// Arrays nested deeper are not measured further (self-referencing arrays).
const MAX_DEPTH: usize = 64;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Status {
    Ok,
    Error,
    Panic,
    Fatal,
    Exit,
}

impl Status {
    pub fn as_str(self) -> &'static str {
        match self {
            Status::Ok => "ok",
            Status::Error => "error",
            Status::Panic => "panic",
            Status::Fatal => "fatal",
            Status::Exit => "exit",
        }
    }
}

/// One crossing of the boundary.
#[derive(Clone, Debug)]
pub struct Event {
    /// `route`, `fast_route`, `listener.request`, ... (PHP -> Rust),
    /// `php.service`, `php.has`, `php.state` (Rust -> PHP), `shared` (store).
    pub kind: &'static str,
    pub name: String,
    /// Index of the enclosing event in the same trace.
    pub parent: Option<usize>,
    pub depth: usize,
    /// Since `start()`, in nanoseconds.
    pub start_ns: u64,
    pub duration_ns: u64,
    pub arg_bytes: usize,
    pub result_bytes: usize,
    pub status: Status,
    pub error: Option<String>,
    pub args: Option<String>,
    pub result: Option<String>,
    /// HTTP status of a route or listener response.
    pub http_status: Option<i64>,
}

#[derive(Default)]
struct Recorder {
    origin: Option<Instant>,
    /// Bumped by `start`/`stop`/`drain`: tokens of an older trace are ignored.
    generation: u64,
    events: Vec<Event>,
    open: Vec<usize>,
    dropped: u64,
    contents: bool,
    max_content: usize,
}

thread_local! {
    static ON: Cell<bool> = const { Cell::new(false) };
    static REC: RefCell<Recorder> = RefCell::new(Recorder::default());
}

/// Handle of an open event.
#[derive(Clone, Copy, Debug)]
pub struct Token {
    generation: u64,
    index: usize,
}

/// Whether this thread records.
#[inline]
pub fn enabled() -> bool {
    ON.with(Cell::get)
}

/// Starts a fresh trace (discarding any previous one).
pub fn start(contents: bool, max_content: usize) {
    REC.with(|r| {
        let mut r = r.borrow_mut();
        let generation = r.generation + 1;
        *r = Recorder {
            origin: Some(Instant::now()),
            generation,
            contents,
            max_content,
            ..Recorder::default()
        };
    });
    ON.with(|on| on.set(true));
}

/// Stops recording and frees the trace.
pub fn stop() {
    ON.with(|on| on.set(false));
    REC.with(|r| {
        let mut r = r.borrow_mut();
        let generation = r.generation + 1;
        *r = Recorder {
            generation,
            ..Recorder::default()
        };
    });
}

/// The events recorded so far and how many were dropped; the trace goes on
/// empty (events still open are closed with what they had so far).
pub fn drain() -> (Vec<Event>, u64) {
    REC.with(|r| {
        let mut r = r.borrow_mut();
        let now = r.origin.map(|o| o.elapsed().as_nanos() as u64);
        let open = std::mem::take(&mut r.open);
        for i in open {
            if let (Some(now), Some(e)) = (now, r.events.get_mut(i)) {
                e.duration_ns = now.saturating_sub(e.start_ns);
            }
        }
        r.generation += 1;
        let dropped = std::mem::take(&mut r.dropped);
        (std::mem::take(&mut r.events), dropped)
    })
}

fn contents_cap() -> Option<usize> {
    REC.with(|r| {
        let r = r.borrow();
        r.contents.then_some(r.max_content)
    })
}

/// Opens an event. `None` (nothing recorded) while off or over `MAX_EVENTS`.
pub fn begin(
    kind: &'static str,
    name: String,
    arg_bytes: usize,
    args: Option<String>,
) -> Option<Token> {
    if !enabled() {
        return None;
    }
    REC.with(|r| {
        let mut r = r.borrow_mut();
        if r.events.len() >= MAX_EVENTS {
            r.dropped += 1;
            return None;
        }
        let start_ns = r.origin.map_or(0, |o| o.elapsed().as_nanos() as u64);
        let parent = r.open.last().copied();
        let index = r.events.len();
        let depth = r.open.len();
        r.events.push(Event {
            kind,
            name,
            parent,
            depth,
            start_ns,
            duration_ns: 0,
            arg_bytes,
            result_bytes: 0,
            status: Status::Ok,
            error: None,
            args,
            result: None,
            http_status: None,
        });
        r.open.push(index);
        Some(Token {
            generation: r.generation,
            index,
        })
    })
}

/// What an event ended with.
#[derive(Default)]
pub struct Outcome {
    pub failed: bool,
    pub abort: Option<Abort>,
    pub error: Option<String>,
    pub result_bytes: usize,
    pub result: Option<String>,
    pub http_status: Option<i64>,
}

/// Closes an event (and any event opened inside it and left open by a jump).
pub fn end(token: Option<Token>, outcome: Outcome) {
    let Some(token) = token else { return };
    REC.with(|r| {
        let mut r = r.borrow_mut();
        if r.generation != token.generation {
            return;
        }
        if let Some(pos) = r.open.iter().rposition(|&i| i == token.index) {
            r.open.truncate(pos);
        }
        let now = r.origin.map_or(0, |o| o.elapsed().as_nanos() as u64);
        let Some(e) = r.events.get_mut(token.index) else {
            return;
        };
        e.duration_ns = now.saturating_sub(e.start_ns);
        e.result_bytes = outcome.result_bytes;
        e.result = outcome.result;
        e.http_status = outcome.http_status;
        if let Some(message) = outcome.error {
            e.error.get_or_insert_with(|| cut(message, MAX_ERROR));
        }
        e.status = match outcome.abort {
            Some(Abort::Fatal) => Status::Fatal,
            Some(Abort::Exit) => Status::Exit,
            None if e.status != Status::Ok => e.status,
            None if outcome.failed => classify(e.error.as_deref()),
            None => Status::Ok,
        };
    });
}

fn classify(error: Option<&str>) -> Status {
    // Every panic oxidize catches is reported as "... panicked: <message>".
    match error {
        Some(m) if m.contains(" panicked: ") => Status::Panic,
        _ => Status::Error,
    }
}

/// Whether events of `kind` are PHP -> Rust entry points.
fn is_entry(kind: &str) -> bool {
    !kind.starts_with("php.") && kind != "shared"
}

/// Notes an error message on the innermost open event when it is an entry
/// point (the exception it is about to throw). An exception made while a
/// Rust -> PHP call is innermost belongs to an untraced method PHP called
/// from that callback (`Kernel::routes()`, `Oxidize\Shared`), not to the call.
pub fn note_error(message: &str) {
    if !enabled() {
        return;
    }
    REC.with(|r| {
        let mut r = r.borrow_mut();
        let Some(&i) = r.open.last() else { return };
        if let Some(e) = r.events.get_mut(i) {
            if e.error.is_none() && is_entry(e.kind) {
                e.error = Some(cut(message.to_string(), MAX_ERROR));
                e.status = classify(e.error.as_deref());
            }
        }
    });
}

fn cut(mut s: String, max: usize) -> String {
    if s.len() > max {
        let mut at = max;
        while !s.is_char_boundary(at) {
            at -= 1;
        }
        s.truncate(at);
        s.push('…');
    }
    s
}

/// How many values [`zval_bytes`] looks at, at most: an array holding itself
/// (by reference) twice, or one shared array nested in itself level after
/// level, would otherwise cost 2^64 steps (security review 2 INFO); past the
/// budget the estimate stops growing.
pub const MAX_BYTES_VISITS: usize = 100_000;

/// Approximate payload bytes of a PHP value (looks at no more than
/// [`MAX_BYTES_VISITS`] values).
pub fn zval_bytes(z: &Zval) -> usize {
    let mut budget = MAX_BYTES_VISITS;
    zval_bytes_at(z, 0, &mut budget)
}

fn zval_bytes_at(z: &Zval, depth: usize, budget: &mut usize) -> usize {
    if *budget == 0 {
        return 0;
    }
    *budget -= 1;
    let z = z.dereference();
    if let Some(s) = z.zend_str() {
        return s.as_bytes().len();
    }
    if z.long().is_some() || z.double().is_some() {
        return 8;
    }
    if z.is_null() || z.bool().is_some() {
        return 1;
    }
    match z.array() {
        Some(ht) if depth < MAX_DEPTH => {
            let mut sum = 0;
            for (k, v) in zval_ht::entries(ht) {
                if *budget == 0 {
                    break;
                }
                sum += match k {
                    Key::Long(_) => 8,
                    Key::Str(s) => s.as_bytes().len(),
                };
                sum += zval_bytes_at(v, depth + 1, budget);
            }
            sum
        }
        _ => 0,
    }
}

/// Counts the bytes `serde_json` writes, without keeping them.
struct Count(usize);

impl std::io::Write for Count {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.0 += buf.len();
        Ok(buf.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

/// Bytes of the JSON encoding of `v`.
pub fn json_bytes(v: &Value) -> usize {
    let mut c = Count(0);
    let _ = serde_json::to_writer(&mut c, v);
    c.0
}

fn json_bytes_all(vs: &[Value]) -> usize {
    // As one JSON array: brackets and commas included.
    vs.iter().map(json_bytes).sum::<usize>() + vs.len().saturating_sub(1) + 2
}

/// Preview of a JSON value, cut to `max` bytes.
pub fn preview_json(v: &Value, max: usize) -> String {
    cut(v.to_string(), max)
}

fn preview_zval(z: &Zval, max: usize) -> String {
    match crate::zval_json::zval_to_json(z) {
        Ok(v) => preview_json(&v, max),
        Err(_) => "<not representable>".into(),
    }
}

fn http_status_of(z: &Zval) -> Option<i64> {
    z.dereference()
        .array()
        .and_then(|a| a.get("status"))
        .and_then(Zval::long)
}

/// Body of an `Oxidize\Kernel` entry point: runs it through
/// [`fatal::entry`], recording one event while tracing is on.
pub fn entry(
    kind: &'static str,
    name: String,
    args: &Zval,
    body: impl FnOnce(&str) -> PhpResult<Zval>,
) -> PhpResult<Zval> {
    // `name` moves into the closure: a fatal error re-raised by
    // `fatal::entry` skips the caller's frame, which must own nothing.
    fatal::entry(move || {
        if !enabled() {
            return body(&name);
        }
        let cap = contents_cap();
        let token = begin(
            kind,
            name.clone(),
            zval_bytes(args),
            cap.map(|m| preview_zval(args, m)),
        );
        let out = body(&name);
        let mut outcome = Outcome {
            abort: fatal::aborted(),
            ..Outcome::default()
        };
        match &out {
            Ok(z) => {
                outcome.result_bytes = zval_bytes(z);
                outcome.result = cap.map(|m| preview_zval(z, m));
                if kind.ends_with("route") || kind.starts_with("listener.") {
                    outcome.http_status = http_status_of(z);
                }
            }
            Err(_) => outcome.failed = true,
        }
        end(token, outcome);
        out
    })
}

/// A Rust -> PHP call through the bridge (`f` makes it with `args`).
pub fn php_call<T>(
    kind: &'static str,
    name: impl FnOnce() -> String,
    args: Vec<Value>,
    f: impl FnOnce(Vec<Value>) -> Result<T, ServiceError>,
    result_json: fn(&T) -> Option<&Value>,
) -> Result<T, ServiceError> {
    if !enabled() {
        return f(args);
    }
    let cap = contents_cap();
    let token = begin(
        kind,
        name(),
        json_bytes_all(&args),
        cap.map(|m| preview_json(&Value::Array(args.clone()), m)),
    );
    let out = f(args);
    let mut outcome = Outcome {
        abort: fatal::aborted(),
        ..Outcome::default()
    };
    match &out {
        Ok(v) => {
            if let Some(v) = result_json(v) {
                outcome.result_bytes = json_bytes(v);
                outcome.result = cap.map(|m| preview_json(v, m));
            }
        }
        Err(e) => {
            outcome.failed = true;
            outcome.error = Some(e.to_string());
            if matches!(e, ServiceError::Fatal(_)) && outcome.abort.is_none() {
                outcome.abort = Some(Abort::Fatal);
            }
        }
    }
    end(token, outcome);
    out
}

/// A `has($id)` question to the bridge.
pub fn php_has(id: &str, f: impl FnOnce() -> bool) -> bool {
    if !enabled() {
        return f();
    }
    let token = begin("php.has", id.to_string(), id.len(), None);
    let found = f();
    end(
        token,
        Outcome {
            abort: fatal::aborted(),
            result_bytes: 1,
            result: contents_cap().map(|_| found.to_string()),
            ..Outcome::default()
        },
    );
    found
}

/// An `Oxidize\Shared` operation called from PHP.
pub fn shared<T, E: std::fmt::Display>(
    op: &str,
    key: &str,
    arg_bytes: usize,
    f: impl FnOnce() -> Result<T, E>,
) -> Result<T, E> {
    if !enabled() {
        return f();
    }
    let token = begin("shared", format!("{op} {key}"), key.len() + arg_bytes, None);
    let out = f();
    let mut outcome = Outcome::default();
    if let Err(e) = &out {
        outcome.failed = true;
        outcome.error = Some(e.to_string());
    }
    end(token, outcome);
    out
}

/// One event as PHP receives it (`Kernel::traceDrain()`).
#[derive(serde::Serialize)]
pub struct Row {
    pub id: usize,
    pub parent: Option<usize>,
    pub depth: usize,
    pub kind: &'static str,
    pub name: String,
    pub start_us: f64,
    pub duration_us: f64,
    pub arg_bytes: usize,
    pub result_bytes: usize,
    pub status: &'static str,
    pub error: Option<String>,
    pub args: Option<String>,
    pub result: Option<String>,
    pub http_status: Option<i64>,
}

/// `array{events: list<Row>, dropped: int}`, written straight into a PHP
/// value by `zval_ser` (the struct field keys are prepared once per drain).
#[derive(serde::Serialize)]
pub struct Drained {
    pub events: Vec<Row>,
    pub dropped: u64,
}

/// Drains the trace into the rows PHP receives.
pub fn drain_rows() -> Drained {
    let (events, dropped) = drain();
    let events = events
        .into_iter()
        .enumerate()
        .map(|(id, e)| Row {
            id,
            parent: e.parent,
            depth: e.depth,
            kind: e.kind,
            name: e.name,
            start_us: e.start_ns as f64 / 1000.0,
            duration_us: e.duration_ns as f64 / 1000.0,
            arg_bytes: e.arg_bytes,
            result_bytes: e.result_bytes,
            status: e.status.as_str(),
            error: e.error,
            args: e.args,
            result: e.result,
            http_status: e.http_status,
        })
        .collect();
    Drained { events, dropped }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ok() -> Outcome {
        Outcome::default()
    }

    #[test]
    fn off_records_nothing() {
        stop();
        assert!(begin("route", "r".into(), 1, None).is_none());
        assert!(drain().0.is_empty());
    }

    #[test]
    fn nesting_parents_and_depths() {
        start(false, 0);
        let a = begin("route", "a".into(), 3, None);
        let b = begin("php.service", "S::m".into(), 2, None);
        let c = begin("service", "I::x".into(), 0, None);
        end(c, ok());
        end(b, ok());
        let d = begin("php.state", "user".into(), 2, None);
        end(d, ok());
        end(a, ok());
        let (ev, dropped) = drain();
        stop();
        assert_eq!(dropped, 0);
        let shape: Vec<_> = ev
            .iter()
            .map(|e| (e.name.as_str(), e.parent, e.depth))
            .collect();
        assert_eq!(
            shape,
            [
                ("a", None, 0),
                ("S::m", Some(0), 1),
                ("I::x", Some(1), 2),
                ("user", Some(0), 1)
            ]
        );
        assert!(ev[0].duration_ns >= ev[1].duration_ns);
        assert!(ev[1].start_ns >= ev[0].start_ns);
    }

    #[test]
    fn drain_clears_and_ignores_stale_tokens() {
        start(false, 0);
        let a = begin("route", "a".into(), 0, None);
        let (ev, _) = drain();
        assert_eq!(ev.len(), 1);
        end(a, ok()); // token of the drained trace: no effect, no panic
        let b = begin("route", "b".into(), 0, None);
        end(b, ok());
        let (ev, _) = drain();
        stop();
        assert_eq!(ev.len(), 1);
        assert_eq!(ev[0].name, "b");
        assert_eq!(ev[0].parent, None, "the drained open event is not a parent");
    }

    #[test]
    fn errors_panics_and_aborts() {
        start(false, 0);
        let a = begin("route", "a".into(), 0, None);
        note_error("Rust handler for route \"a\" panicked: boom");
        end(
            a,
            Outcome {
                failed: true,
                ..ok()
            },
        );
        let b = begin("function", "f".into(), 0, None);
        note_error("no such function");
        end(
            b,
            Outcome {
                failed: true,
                ..ok()
            },
        );
        let c = begin("php.service", "S::m".into(), 0, None);
        end(
            c,
            Outcome {
                failed: true,
                abort: Some(Abort::Fatal),
                error: Some("PHP fatal error".into()),
                ..ok()
            },
        );
        let d = begin("php.service", "S::m".into(), 0, None);
        end(
            d,
            Outcome {
                abort: Some(Abort::Exit),
                ..ok()
            },
        );
        let (ev, _) = drain();
        stop();
        let st: Vec<_> = ev.iter().map(|e| e.status).collect();
        assert_eq!(
            st,
            [Status::Panic, Status::Error, Status::Fatal, Status::Exit]
        );
        assert_eq!(
            ev[0].error.as_deref(),
            Some("Rust handler for route \"a\" panicked: boom")
        );
        assert_eq!(ev[2].error.as_deref(), Some("PHP fatal error"));
    }

    #[test]
    fn errors_noted_inside_a_php_callback_do_not_mark_the_callback() {
        // PHP code in the callback hits an Oxidize\Shared error and catches it.
        start(false, 0);
        let a = begin("route", "a".into(), 0, None);
        let b = begin("php.service", "S::m".into(), 0, None);
        note_error("shared store: segment missing");
        end(b, ok());
        end(a, ok());
        let (ev, _) = drain();
        stop();
        assert_eq!(ev[1].status, Status::Ok);
        assert_eq!(ev[1].error, None);
        assert_eq!(ev[0].status, Status::Ok);
    }

    #[test]
    fn a_jump_out_of_children_closes_them_with_the_parent() {
        start(false, 0);
        let a = begin("route", "a".into(), 0, None);
        let _lost = begin("php.service", "S::m".into(), 0, None); // never ended (bailout)
        end(a, ok());
        let b = begin("route", "b".into(), 0, None);
        end(b, ok());
        let (ev, _) = drain();
        stop();
        assert_eq!(ev[2].parent, None);
        assert_eq!(ev[2].depth, 0);
    }

    #[test]
    fn capped_at_max_events() {
        start(false, 0);
        for _ in 0..MAX_EVENTS + 5 {
            let t = begin("shared", "get k".into(), 1, None);
            end(t, ok());
        }
        let (ev, dropped) = drain();
        stop();
        assert_eq!(ev.len(), MAX_EVENTS);
        assert_eq!(dropped, 5);
    }

    #[test]
    fn php_call_records_sizes_previews_and_errors() {
        start(true, 10);
        let r: Result<Value, ServiceError> = php_call(
            "php.service",
            || "S::m".into(),
            vec![Value::from("abcdefghijklmnop"), Value::from(1)],
            |args| Ok(Value::from(args.len())),
            |v| Some(v),
        );
        assert_eq!(r.unwrap(), Value::from(2));
        let e: Result<Value, ServiceError> = php_call(
            "php.service",
            || "S::fail".into(),
            vec![],
            |_| {
                Err(ServiceError::Call {
                    id: "S".into(),
                    method: "fail".into(),
                    message: "nope".into(),
                })
            },
            |v| Some(v),
        );
        assert!(e.is_err());
        let (ev, _) = drain();
        stop();
        // ["abcdefghijklmnop",1] = 22 bytes of JSON
        assert_eq!(ev[0].arg_bytes, 22);
        assert_eq!(ev[0].result_bytes, 1);
        assert_eq!(ev[0].args.as_deref(), Some("[\"abcdefgh…"));
        assert_eq!(ev[0].result.as_deref(), Some("2"));
        assert_eq!(ev[1].status, Status::Error);
        assert!(ev[1].error.as_deref().unwrap().contains("nope"));
    }

    #[test]
    fn previews_only_with_contents() {
        start(false, 512);
        let _: Result<Value, ServiceError> = php_call(
            "php.service",
            || "S::m".into(),
            vec![Value::from("x")],
            |_| Ok(Value::Null),
            |v| Some(v),
        );
        let (ev, _) = drain();
        stop();
        assert_eq!(ev[0].args, None);
        assert_eq!(ev[0].result, None);
    }

    #[test]
    fn cut_respects_char_boundaries() {
        assert_eq!(cut("żółw".into(), 3), "ż…");
        assert_eq!(cut("abc".into(), 3), "abc");
    }

    #[test]
    fn drain_rows_shape() {
        start(false, 0);
        let t = begin("route", "hello".into(), 4, None);
        end(
            t,
            Outcome {
                http_status: Some(200),
                ..ok()
            },
        );
        let j = serde_json::to_value(drain_rows()).unwrap();
        stop();
        assert_eq!(j["dropped"], 0);
        assert_eq!(j["events"][0]["kind"], "route");
        assert_eq!(j["events"][0]["status"], "ok");
        assert_eq!(j["events"][0]["http_status"], 200);
        assert_eq!(j["events"][0]["parent"], Value::Null);
    }
}
