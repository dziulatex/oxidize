//! Prometheus metrics of the mode B server, in the text exposition format
//! (served on the admin listener, `admin.rs`).
//!
//! Hand-rolled on atomics instead of a metrics crate: the set is fixed and
//! small, the hot path is one relaxed `fetch_add` per counter (no locks, no
//! label hashing: a native route's slot is resolved when the router is
//! built), and the server gains no dependency tree. The counters are
//! process-wide (`METRICS`), like the existing `scope_refusals()`; per
//! transport state (php-fpm scope slots, the embedded pool) is read from the
//! transport when the metrics are scraped ([`TransportStats`]).

use std::fmt::Write as _;
use std::sync::atomic::{AtomicI64, AtomicU64, Ordering};
use std::sync::LazyLock;
use std::time::Duration;

/// Upper bounds (microseconds) of the latency histograms: 0.5 ms .. 10 s.
const LATENCY_US: [u64; 14] = [
    500, 1_000, 2_500, 5_000, 10_000, 25_000, 50_000, 100_000, 250_000, 500_000, 1_000_000,
    2_500_000, 5_000_000, 10_000_000,
];
/// Upper bounds of the PHP-calls-per-request histogram.
const CALLS: [u64; 9] = [0, 1, 2, 3, 5, 10, 20, 50, 100];

/// A histogram with fixed bounds; values are integers (divided by `divisor`
/// into the exposed unit).
pub struct Histogram {
    bounds: &'static [u64],
    /// One counter per bound plus +Inf (not cumulative; summed when rendered).
    buckets: Box<[AtomicU64]>,
    sum: AtomicU64,
    count: AtomicU64,
    divisor: f64,
}

impl Histogram {
    fn new(bounds: &'static [u64], divisor: f64) -> Self {
        Self {
            bounds,
            buckets: (0..=bounds.len()).map(|_| AtomicU64::new(0)).collect(),
            sum: AtomicU64::new(0),
            count: AtomicU64::new(0),
            divisor,
        }
    }

    fn latency() -> Self {
        Self::new(&LATENCY_US, 1e6)
    }

    pub fn observe(&self, value: u64) {
        let i = self.bounds.partition_point(|b| *b < value);
        self.buckets[i].fetch_add(1, Ordering::Relaxed);
        self.sum.fetch_add(value, Ordering::Relaxed);
        self.count.fetch_add(1, Ordering::Relaxed);
    }

    pub fn observe_duration(&self, d: Duration) {
        self.observe(d.as_micros().min(u64::MAX as u128) as u64);
    }

    pub fn count(&self) -> u64 {
        self.count.load(Ordering::Relaxed)
    }

    fn render(&self, out: &mut String, name: &str, labels: &str) {
        let sep = if labels.is_empty() { "" } else { "," };
        let mut cumulative = 0;
        for (i, bound) in self.bounds.iter().enumerate() {
            cumulative += self.buckets[i].load(Ordering::Relaxed);
            let le = *bound as f64 / self.divisor;
            let _ = writeln!(
                out,
                "{name}_bucket{{{labels}{sep}le=\"{le}\"}} {cumulative}"
            );
        }
        cumulative += self.buckets[self.bounds.len()].load(Ordering::Relaxed);
        let _ = writeln!(
            out,
            "{name}_bucket{{{labels}{sep}le=\"+Inf\"}} {cumulative}"
        );
        let sum = self.sum.load(Ordering::Relaxed) as f64 / self.divisor;
        let braced = if labels.is_empty() {
            String::new()
        } else {
            format!("{{{labels}}}")
        };
        let _ = writeln!(out, "{name}_sum{braced} {sum}");
        let _ = writeln!(out, "{name}_count{braced} {cumulative}");
    }
}

#[derive(Default)]
pub struct Counter(AtomicU64);

impl Counter {
    pub fn inc(&self) {
        self.0.fetch_add(1, Ordering::Relaxed);
    }
    pub fn get(&self) -> u64 {
        self.0.load(Ordering::Relaxed)
    }
}

/// What kind of handler answered a request.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    /// A Rust route served by this server.
    Native,
    /// Forwarded to PHP (php-fpm or embedded).
    Proxied,
    /// Answered by the server itself: `/_oxidize/*` refusals, the admin endpoint.
    Internal,
    /// Refused before routing (too many requests at once).
    Other,
}

impl Kind {
    fn label(self) -> &'static str {
        match self {
            Kind::Native => "native",
            Kind::Proxied => "proxied",
            Kind::Internal => "internal",
            Kind::Other => "other",
        }
    }
}

/// A route's slot in [`Metrics`], put on the response by its handler.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RouteTag(pub usize);

struct RouteStats {
    route: &'static str,
    kind: Kind,
    /// Responses per status class (1xx .. 5xx).
    classes: [AtomicU64; 5],
    latency: Histogram,
}

/// The process-wide metrics.
pub struct Metrics {
    routes: Vec<RouteStats>,
    pub in_flight: AtomicI64,
    pub php_calls: Histogram,
    pub body_too_large: Counter,
    pub body_timeout: Counter,
    pub too_many_requests: Counter,
    /// Connections closed right after accept: `OXIDIZE_MAX_CONNECTIONS` reached.
    pub too_many_connections: Counter,
    pub replays_granted: Counter,
    pub replays_refused: Counter,
    pub replays_failed: Counter,
    pub panics: Counter,
    pub scope_opens_fpm: Counter,
    pub scope_opens_embed: Counter,
    pub scope_open_wait_fpm: Histogram,
    pub scope_open_wait_embed: Histogram,
    pub scope_time_limit: Counter,
    pub scope_shutdown_cuts: Counter,
    pub scope_busy: Counter,
    pub scope_violations: Counter,
    pub access_map_failures: Counter,
}

pub const PROXIED: RouteTag = RouteTag(0);
pub const INTERNAL: RouteTag = RouteTag(1);
pub const OTHER: RouteTag = RouteTag(2);

/// The metrics, with one slot per registered Rust route.
pub static METRICS: LazyLock<Metrics> = LazyLock::new(Metrics::new);

impl Metrics {
    fn new() -> Self {
        let slot = |route, kind| RouteStats {
            route,
            kind,
            classes: Default::default(),
            latency: Histogram::latency(),
        };
        let mut routes = vec![
            slot("", Kind::Proxied),
            slot("", Kind::Internal),
            slot("", Kind::Other),
        ];
        let mut seen = std::collections::HashSet::new();
        for r in oxidize::registry::routes() {
            if seen.insert(r.name) {
                routes.push(slot(r.name, Kind::Native));
            }
        }
        Self {
            routes,
            in_flight: AtomicI64::new(0),
            php_calls: Histogram::new(&CALLS, 1.0),
            body_too_large: Counter::default(),
            body_timeout: Counter::default(),
            too_many_requests: Counter::default(),
            too_many_connections: Counter::default(),
            replays_granted: Counter::default(),
            replays_refused: Counter::default(),
            replays_failed: Counter::default(),
            panics: Counter::default(),
            scope_opens_fpm: Counter::default(),
            scope_opens_embed: Counter::default(),
            scope_open_wait_fpm: Histogram::latency(),
            scope_open_wait_embed: Histogram::latency(),
            scope_time_limit: Counter::default(),
            scope_shutdown_cuts: Counter::default(),
            scope_busy: Counter::default(),
            scope_violations: Counter::default(),
            access_map_failures: Counter::default(),
        }
    }

    /// The slot of a native route (resolved once, when the router is built).
    pub fn route_tag(&self, name: &str) -> RouteTag {
        self.routes
            .iter()
            .position(|r| r.kind == Kind::Native && r.route == name)
            .map_or(OTHER, RouteTag)
    }

    /// Counts one answered request.
    pub fn observe(&self, tag: RouteTag, status: u16, took: Duration) {
        let Some(r) = self.routes.get(tag.0) else {
            return;
        };
        let class = (status / 100).clamp(1, 5) as usize - 1;
        r.classes[class].fetch_add(1, Ordering::Relaxed);
        r.latency.observe_duration(took);
    }

    /// Requests answered so far for a route slot and status class (1..=5).
    pub fn requests(&self, tag: RouteTag, class: usize) -> u64 {
        self.routes
            .get(tag.0)
            .map_or(0, |r| r.classes[class - 1].load(Ordering::Relaxed))
    }

    /// The text exposition of every metric, `state` being what is read at
    /// scrape time.
    pub fn render(&self, state: &ScrapeState) -> String {
        let mut out = String::with_capacity(8192);
        let head = |out: &mut String, name: &str, kind: &str, help: &str| {
            let _ = writeln!(out, "# HELP {name} {help}\n# TYPE {name} {kind}");
        };
        head(
            &mut out,
            "oxidize_build_info",
            "gauge",
            "Version of oxidize-server and of its bundle protocol.",
        );
        let _ = writeln!(
            out,
            "oxidize_build_info{{version=\"{}\",protocol=\"{}\"}} 1",
            env!("CARGO_PKG_VERSION"),
            oxidize::PROTOCOL_VERSION
        );
        head(&mut out, "oxidize_http_requests_total", "counter", "Answered requests by Rust route, handler kind (native, proxied, internal, other) and status class.");
        for r in &self.routes {
            for (i, c) in r.classes.iter().enumerate() {
                let n = c.load(Ordering::Relaxed);
                if n > 0 || (r.kind == Kind::Native && i == 1) {
                    let _ = writeln!(
                        out,
                        "oxidize_http_requests_total{{route=\"{}\",kind=\"{}\",class=\"{}xx\"}} {n}",
                        escape(r.route),
                        r.kind.label(),
                        i + 1
                    );
                }
            }
        }
        head(
            &mut out,
            "oxidize_http_request_duration_seconds",
            "histogram",
            "Time from the request head to the response, by Rust route and handler kind.",
        );
        for r in &self.routes {
            if r.latency.count() > 0 || r.kind == Kind::Native {
                let labels = format!("route=\"{}\",kind=\"{}\"", escape(r.route), r.kind.label());
                r.latency
                    .render(&mut out, "oxidize_http_request_duration_seconds", &labels);
            }
        }
        head(
            &mut out,
            "oxidize_http_requests_in_flight",
            "gauge",
            "Requests being served right now.",
        );
        let _ = writeln!(
            out,
            "oxidize_http_requests_in_flight {}",
            self.in_flight.load(Ordering::Relaxed).max(0)
        );
        head(&mut out, "oxidize_http_rejections_total", "counter", "Requests refused by the server's limits: 413 body too large, 408 body timeout, 503 too many requests at once, connections closed at OXIDIZE_MAX_CONNECTIONS.");
        for (reason, c) in [
            ("body_too_large", &self.body_too_large),
            ("body_timeout", &self.body_timeout),
            ("too_many_requests", &self.too_many_requests),
            ("too_many_connections", &self.too_many_connections),
        ] {
            let _ = writeln!(
                out,
                "oxidize_http_rejections_total{{reason=\"{reason}\"}} {}",
                c.get()
            );
        }
        head(&mut out, "oxidize_php_calls_per_request", "histogram", "PHP service and state calls (ctx.service, session, user, DBAL, ...) made by one native request.");
        self.php_calls
            .render(&mut out, "oxidize_php_calls_per_request", "");
        head(
            &mut out,
            "oxidize_scope_opens_total",
            "counter",
            "Request scopes opened, by transport.",
        );
        let _ = writeln!(
            out,
            "oxidize_scope_opens_total{{transport=\"fpm\"}} {}",
            self.scope_opens_fpm.get()
        );
        let _ = writeln!(
            out,
            "oxidize_scope_opens_total{{transport=\"embed\"}} {}",
            self.scope_opens_embed.get()
        );
        head(
            &mut out,
            "oxidize_scope_open_wait_seconds",
            "histogram",
            "Time to open a request scope (slot, PHP worker or thread, firewall), by transport.",
        );
        self.scope_open_wait_fpm.render(
            &mut out,
            "oxidize_scope_open_wait_seconds",
            "transport=\"fpm\"",
        );
        self.scope_open_wait_embed.render(
            &mut out,
            "oxidize_scope_open_wait_seconds",
            "transport=\"embed\"",
        );
        head(&mut out, "oxidize_scope_fallbacks_total", "counter", "php-fpm request scopes that could not be opened and fell back to per-call PHP requests.");
        let _ = writeln!(
            out,
            "oxidize_scope_fallbacks_total {}",
            state.transport.scope_fallbacks
        );
        head(
            &mut out,
            "oxidize_scope_refusals_total",
            "counter",
            "scope = \"required\" requests answered 503 because no request scope could be opened.",
        );
        let _ = writeln!(out, "oxidize_scope_refusals_total {}", state.scope_refusals);
        head(&mut out, "oxidize_scope_busy_total", "counter", "Guarded requests answered 503 because no PHP worker or thread could authorize them in time.");
        let _ = writeln!(out, "oxidize_scope_busy_total {}", self.scope_busy.get());
        head(
            &mut out,
            "oxidize_scope_time_limit_total",
            "counter",
            "Request scopes cut at OXIDIZE_SCOPE_MAX_MS.",
        );
        let _ = writeln!(
            out,
            "oxidize_scope_time_limit_total {}",
            self.scope_time_limit.get()
        );
        head(
            &mut out,
            "oxidize_scope_shutdown_cuts_total",
            "counter",
            "Request scopes cut because the graceful shutdown timed out.",
        );
        let _ = writeln!(
            out,
            "oxidize_scope_shutdown_cuts_total {}",
            self.scope_shutdown_cuts.get()
        );
        head(&mut out, "oxidize_scope_protocol_violations_total", "counter", "php-fpm request scopes ended on a protocol violation (a frame without the nonce, a reply out of sequence).");
        let _ = writeln!(
            out,
            "oxidize_scope_protocol_violations_total {}",
            self.scope_violations.get()
        );
        if let Some((used, max)) = state.transport.fpm_slots {
            head(
                &mut out,
                "oxidize_fpm_scope_slots_in_use",
                "gauge",
                "php-fpm request scopes holding a worker right now.",
            );
            let _ = writeln!(out, "oxidize_fpm_scope_slots_in_use {used}");
            head(
                &mut out,
                "oxidize_fpm_scope_slots_max",
                "gauge",
                "OXIDIZE_FPM_SCOPES.",
            );
            let _ = writeln!(out, "oxidize_fpm_scope_slots_max {max}");
        }
        if let Some(e) = &state.transport.embed {
            head(
                &mut out,
                "oxidize_embed_threads",
                "gauge",
                "PHP threads of the embedded engine.",
            );
            let _ = writeln!(out, "oxidize_embed_threads {}", e.threads);
            head(
                &mut out,
                "oxidize_embed_threads_busy",
                "gauge",
                "PHP threads running a job (a request, a scope, a call) right now.",
            );
            let _ = writeln!(out, "oxidize_embed_threads_busy {}", e.busy);
            head(
                &mut out,
                "oxidize_embed_queue_depth",
                "gauge",
                "Jobs waiting for a PHP thread (at most OXIDIZE_PHP_QUEUE).",
            );
            let _ = writeln!(out, "oxidize_embed_queue_depth {}", e.queued);
            head(
                &mut out,
                "oxidize_embed_engine_restarts_total",
                "counter",
                "Engine requests restarted (PHP fatal errors, restart_engine).",
            );
            let _ = writeln!(out, "oxidize_embed_engine_restarts_total {}", e.restarts);
        }
        head(&mut out, "oxidize_authorize_replays_total", "counter", "Authorization replays on the per-call path, by outcome (granted, refused: Symfony's own answer relayed, error).");
        for (outcome, c) in [
            ("granted", &self.replays_granted),
            ("refused", &self.replays_refused),
            ("error", &self.replays_failed),
        ] {
            let _ = writeln!(
                out,
                "oxidize_authorize_replays_total{{outcome=\"{outcome}\"}} {}",
                c.get()
            );
        }
        head(
            &mut out,
            "oxidize_handler_panics_total",
            "counter",
            "Native handlers that panicked (answered 500).",
        );
        let panics = self.panics.get() + oxidize::registry::handler_panics();
        let _ = writeln!(out, "oxidize_handler_panics_total {panics}");
        head(
            &mut out,
            "oxidize_protocol_mismatches_total",
            "counter",
            "Internal replies from a bundle speaking another protocol version.",
        );
        let _ = writeln!(
            out,
            "oxidize_protocol_mismatches_total {}",
            state.protocol_mismatches
        );
        head(&mut out, "oxidize_access_map_loaded", "gauge", "Whether the access_control rules are loaded (1) or not (0: every native request is authorized).");
        let _ = writeln!(
            out,
            "oxidize_access_map_loaded {}",
            u8::from(state.access_map_loaded)
        );
        head(
            &mut out,
            "oxidize_access_map_failures_total",
            "counter",
            "Failed fetches of the access_control rules.",
        );
        let _ = writeln!(
            out,
            "oxidize_access_map_failures_total {}",
            self.access_map_failures.get()
        );
        head(
            &mut out,
            "oxidize_ready",
            "gauge",
            "Whether the readiness check passes (1) or not (0).",
        );
        let _ = writeln!(out, "oxidize_ready {}", u8::from(state.ready));
        head(
            &mut out,
            "oxidize_draining",
            "gauge",
            "Whether a graceful shutdown is in progress.",
        );
        let _ = writeln!(out, "oxidize_draining {}", u8::from(state.draining));
        out
    }
}

/// Label values: `\`, `"` and newlines escaped.
fn escape(v: &str) -> String {
    v.replace('\\', "\\\\")
        .replace('"', "\\\"")
        .replace('\n', "\\n")
}

/// State of a PHP transport read at scrape time (`PhpTransport::stats`).
#[derive(Clone, Debug, Default)]
pub struct TransportStats {
    /// php-fpm scopes that fell back to per-call requests (`FpmScopes::fallbacks`).
    pub scope_fallbacks: u64,
    /// php-fpm scope slots (in use, max).
    pub fpm_slots: Option<(usize, usize)>,
    /// The embedded pool.
    pub embed: Option<EmbedStats>,
}

#[derive(Clone, Debug, Default)]
pub struct EmbedStats {
    pub threads: usize,
    pub busy: usize,
    pub queued: usize,
    pub restarts: u64,
}

/// Everything read at scrape time besides the counters.
#[derive(Clone, Debug, Default)]
pub struct ScrapeState {
    pub transport: TransportStats,
    pub scope_refusals: u64,
    pub protocol_mismatches: u64,
    pub access_map_loaded: bool,
    pub ready: bool,
    pub draining: bool,
}

/// Counts the PHP calls of one native request (`oxidize_php_calls_per_request`):
/// wraps the PHP backend of the handler's chain.
pub struct CountCalls<'a> {
    inner: &'a dyn oxidize::ServiceBackend,
    calls: std::sync::atomic::AtomicU64,
}

impl<'a> CountCalls<'a> {
    pub fn new(inner: &'a dyn oxidize::ServiceBackend) -> Self {
        Self {
            inner,
            calls: AtomicU64::new(0),
        }
    }

    /// Records the count in the histogram.
    pub fn record(&self) {
        METRICS
            .php_calls
            .observe(self.calls.load(Ordering::Relaxed));
    }
}

impl oxidize::ServiceBackend for CountCalls<'_> {
    fn has(&self, id: &str) -> bool {
        self.inner.has(id)
    }
    fn call(
        &self,
        id: &str,
        method: &str,
        args: Vec<serde_json::Value>,
    ) -> Result<serde_json::Value, oxidize::ServiceError> {
        self.calls.fetch_add(1, Ordering::Relaxed);
        self.inner.call(id, method, args)
    }
    fn native(&self, type_id: std::any::TypeId) -> Option<Box<dyn std::any::Any>> {
        self.inner.native(type_id)
    }
    fn unavailable(&self) -> Option<String> {
        self.inner.unavailable()
    }
    fn state(
        &self,
        op: &str,
        args: Vec<serde_json::Value>,
    ) -> Result<Option<serde_json::Value>, oxidize::ServiceError> {
        self.calls.fetch_add(1, Ordering::Relaxed);
        self.inner.state(op, args)
    }
    fn end_scope(&self) -> Result<bool, oxidize::ServiceError> {
        self.inner.end_scope()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn histograms_are_cumulative_with_sum_and_count() {
        let h = Histogram::new(&CALLS, 1.0);
        for v in [0, 1, 1, 4, 1000] {
            h.observe(v);
        }
        let mut out = String::new();
        h.render(&mut out, "x", "");
        assert!(out.contains("x_bucket{le=\"0\"} 1\n"), "{out}");
        assert!(out.contains("x_bucket{le=\"1\"} 3\n"), "{out}");
        assert!(out.contains("x_bucket{le=\"3\"} 3\n"), "{out}");
        assert!(out.contains("x_bucket{le=\"5\"} 4\n"), "{out}");
        assert!(out.contains("x_bucket{le=\"100\"} 4\n"), "{out}");
        assert!(out.contains("x_bucket{le=\"+Inf\"} 5\n"), "{out}");
        assert!(out.contains("x_sum 1006\n"), "{out}");
        assert!(out.contains("x_count 5\n"), "{out}");
    }

    #[test]
    fn latency_is_exposed_in_seconds() {
        let h = Histogram::latency();
        h.observe_duration(Duration::from_millis(3));
        let mut out = String::new();
        h.render(&mut out, "d", "route=\"r\"");
        assert!(
            out.contains("d_bucket{route=\"r\",le=\"0.0025\"} 0\n"),
            "{out}"
        );
        assert!(
            out.contains("d_bucket{route=\"r\",le=\"0.005\"} 1\n"),
            "{out}"
        );
        assert!(out.contains("d_sum{route=\"r\"} 0.003\n"), "{out}");
    }

    #[test]
    fn status_classes_are_clamped_and_label_values_escaped() {
        let m = Metrics::new();
        m.observe(PROXIED, 204, Duration::ZERO);
        m.observe(PROXIED, 999, Duration::ZERO);
        m.observe(PROXIED, 42, Duration::ZERO);
        assert_eq!(m.requests(PROXIED, 2), 1);
        assert_eq!(m.requests(PROXIED, 5), 1);
        assert_eq!(m.requests(PROXIED, 1), 1);
        assert_eq!(m.route_tag("no such route"), OTHER);
        assert_eq!(escape("a\"b\\c\n"), "a\\\"b\\\\c\\n");
        let text = m.render(&ScrapeState::default());
        assert!(text.contains(
            "oxidize_http_requests_total{route=\"\",kind=\"proxied\",class=\"2xx\"} 1\n"
        ));
        assert!(
            !text.contains("oxidize_fpm_scope_slots_in_use"),
            "no php-fpm scopes"
        );
    }
}
