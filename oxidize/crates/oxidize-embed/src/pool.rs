//! `PhpWorker`: the pool of PHP threads and its public API.

use crate::engine::{self, Control, Job, PoolSpec, Reply, ThreadReady};
use crate::scope::{Link, PhpScope, ScopeOpen, ScopeRequest};
use crate::{EmbedConfig, EmbedError, HttpReply, HttpRequest, PhpControl};
use crossbeam_channel::Sender;
use oxidize::{ServiceBackend, ServiceError};
use serde_json::{json, Value};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{mpsc, Arc, Mutex};
use std::thread::{JoinHandle, ThreadId};
use tokio::sync::oneshot;

static RUNNING: AtomicBool = AtomicBool::new(false);

/// Counters shared with the PHP threads.
#[derive(Default)]
pub(crate) struct Stats {
    pub restarts: AtomicU64,
    /// PHP threads running a job right now.
    pub busy: std::sync::atomic::AtomicUsize,
}

struct PhpThread {
    id: ThreadId,
    control: Sender<Control>,
}

/// The embedded PHP engine: N PHP threads, each with a booted Symfony kernel.
pub struct PhpWorker {
    jobs: std::sync::RwLock<Option<Sender<Job>>>,
    threads: Vec<PhpThread>,
    main: Mutex<Option<JoinHandle<()>>>,
    stats: Arc<Stats>,
    /// One pool-wide control operation at a time.
    rolling: Mutex<()>,
}

impl PhpWorker {
    /// Starts the PHP threads and boots their kernels; returns once all are ready.
    pub fn start(config: EmbedConfig) -> Result<Self, EmbedError> {
        if RUNNING.swap(true, Ordering::SeqCst) {
            return Err(EmbedError::AlreadyRunning);
        }
        let threads = match (ext_php_rs::PHP_ZTS, config.threads) {
            (false, n) => {
                if n > 1 {
                    tracing::warn!(
                        "libphp is not thread-safe (NTS): using 1 PHP thread instead of {n}"
                    );
                }
                1
            }
            (true, 0) => std::thread::available_parallelism().map_or(1, |n| n.get()),
            (true, n) => n,
        };
        let spec = PoolSpec {
            config_json: config.to_json(),
            threads,
            stack_size: config.stack_size,
            sapi_name: config.sapi_name.clone(),
        };
        // Bounded: past `queue` waiting jobs new ones are refused (EmbedError::Busy).
        let (jobs, rx) = crossbeam_channel::bounded(config.queue.max(1));
        let (ready_tx, ready_rx) = mpsc::channel();
        let stats = Arc::new(Stats::default());
        let thread_stats = stats.clone();
        let spawned = std::thread::Builder::new()
            .name("oxidize-php-0".into())
            .stack_size(config.stack_size)
            .spawn(move || {
                engine::run_pool(spec, rx, ready_tx, thread_stats);
                RUNNING.store(false, Ordering::SeqCst);
            });
        let main = match spawned {
            Ok(t) => t,
            Err(e) => {
                RUNNING.store(false, Ordering::SeqCst);
                return Err(EmbedError::Boot(format!(
                    "cannot spawn the PHP thread: {e}"
                )));
            }
        };
        let mut ready: Vec<PhpThread> = Vec::with_capacity(threads);
        let mut failure = None;
        while ready.len() < threads {
            match ready_rx.recv() {
                Ok(Ok(ThreadReady { id, control })) => ready.push(PhpThread { id, control }),
                Ok(Err(e)) => {
                    failure = Some(e);
                    break;
                }
                Err(_) => {
                    failure = Some(EmbedError::Boot("the PHP engine did not start".into()));
                    break;
                }
            }
        }
        if let Some(e) = failure {
            drop(jobs);
            drop(ready);
            let _ = main.join();
            return Err(e);
        }
        Ok(Self {
            jobs: std::sync::RwLock::new(Some(jobs)),
            threads: ready,
            main: Mutex::new(Some(main)),
            stats,
            rolling: Mutex::new(()),
        })
    }

    /// Number of PHP threads.
    pub fn threads(&self) -> usize {
        self.threads.len()
    }

    /// How many times an engine request was restarted (fatal errors, `restart_engine`).
    pub fn restarts(&self) -> u64 {
        self.stats.restarts.load(Ordering::Relaxed)
    }

    /// PHP threads running a job (a request, a scope, a call) right now.
    pub fn busy(&self) -> usize {
        self.stats.busy.load(Ordering::Relaxed)
    }

    /// Jobs waiting for a PHP thread.
    pub fn queued(&self) -> usize {
        self.jobs
            .read()
            .unwrap_or_else(|p| p.into_inner())
            .as_ref()
            .map_or(0, Sender::len)
    }

    /// Whether the engine runs (not shut down, its threads alive).
    pub fn alive(&self) -> bool {
        let running = self
            .main
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .as_ref()
            .is_some_and(|h| !h.is_finished());
        running
            && self
                .jobs
                .read()
                .unwrap_or_else(|p| p.into_inner())
                .is_some()
    }

    /// Stops the engine: new jobs are refused ([`EmbedError::Stopped`]), the
    /// queued ones finish, the PHP threads end and the engine shuts down;
    /// returns once it has. Blocking; idempotent. (Dropping the worker does
    /// the same.)
    pub fn shutdown(&self) {
        drop(self.jobs.write().unwrap_or_else(|p| p.into_inner()).take());
        let main = self.main.lock().unwrap_or_else(|p| p.into_inner()).take();
        if let Some(main) = main {
            let _ = main.join();
        }
    }

    fn on_php_thread(&self) -> bool {
        let me = std::thread::current().id();
        self.threads.iter().any(|t| t.id == me)
    }

    fn send(&self, job: Job) -> Result<(), EmbedError> {
        self.jobs
            .read()
            .unwrap_or_else(|p| p.into_inner())
            .as_ref()
            .ok_or(EmbedError::Stopped)?
            .try_send(job)
            .map_err(|e| match e {
                crossbeam_channel::TrySendError::Full(_) => EmbedError::Busy,
                crossbeam_channel::TrySendError::Disconnected(_) => EmbedError::Stopped,
            })
    }

    async fn ask<T>(
        &self,
        make: impl FnOnce(Reply<Result<T, EmbedError>>) -> Job,
    ) -> Result<T, EmbedError> {
        let (tx, rx) = oneshot::channel();
        self.send(make(Reply::Async(tx)))?;
        rx.await.unwrap_or(Err(EmbedError::Stopped))
    }

    fn ask_blocking<T>(
        &self,
        make: impl FnOnce(Reply<Result<T, EmbedError>>) -> Job,
    ) -> Result<T, EmbedError> {
        if self.on_php_thread() {
            return Err(EmbedError::OnPhpThread);
        }
        let (tx, rx) = mpsc::sync_channel(1);
        self.send(make(Reply::Blocking(tx)))?;
        rx.recv().unwrap_or(Err(EmbedError::Stopped))
    }

    /// Runs one request through Symfony on a free PHP thread.
    pub async fn handle_http(&self, request: HttpRequest) -> Result<HttpReply, EmbedError> {
        self.ask(|reply| Job::Http(request, reply)).await
    }

    /// [`handle_http`](Self::handle_http) for blocking threads (not a PHP thread).
    pub fn handle_http_blocking(&self, request: HttpRequest) -> Result<HttpReply, EmbedError> {
        self.ask_blocking(|reply| Job::Http(request, reply))
    }

    /// Checks out a PHP thread for a whole Rust request (blocking: waits while
    /// every thread is busy). See [`crate::scope`].
    pub fn open_scope(&self, request: ScopeRequest) -> Result<ScopeOpen, EmbedError> {
        self.open_scope_within(request, None)
    }

    /// [`open_scope`](Self::open_scope) that waits at most `timeout` for a
    /// PHP thread to open (or refuse) the scope; then
    /// [`EmbedError::OpenTimeout`]. A thread that picks the abandoned scope up
    /// later finds nobody listening and ends its request right away.
    pub fn open_scope_within(
        &self,
        request: ScopeRequest,
        timeout: Option<std::time::Duration>,
    ) -> Result<ScopeOpen, EmbedError> {
        if self.on_php_thread() {
            return Err(EmbedError::OnPhpThread);
        }
        let (calls_tx, calls_rx) = crossbeam_channel::bounded(crate::scope::CALLS_CAPACITY);
        let (replies_tx, replies_rx) = crossbeam_channel::bounded(crate::scope::REPLIES_CAPACITY);
        let abandoned = Arc::new(AtomicBool::new(false));
        let max_duration = request.max_duration;
        let nonce = crate::scope::random_nonce()?;
        self.send(Job::Scope(
            request,
            Link {
                calls: calls_rx,
                replies: replies_tx,
                nonce,
                abandoned: abandoned.clone(),
            },
        ))?;
        PhpScope::wait_open(calls_tx, replies_rx, timeout, max_duration, &abandoned)
    }

    /// Calls `$id->$method(...$args)` through `ServiceBridge::call`, outside
    /// any request; returns the envelope `{"ok": true, "value": ..}` or
    /// `{"ok": false, "error": ".."}`.
    pub async fn call_service(
        &self,
        id: &str,
        method: &str,
        args: Vec<Value>,
    ) -> Result<Value, EmbedError> {
        let payload = json!({ "op": "call", "id": id, "method": method, "args": args }).to_string();
        self.ask(|reply| Job::Service(payload, reply)).await
    }

    /// [`call_service`](Self::call_service) for blocking threads.
    pub fn call_service_blocking(
        &self,
        id: &str,
        method: &str,
        args: Vec<Value>,
    ) -> Result<Value, EmbedError> {
        let payload = json!({ "op": "call", "id": id, "method": method, "args": args }).to_string();
        self.ask_blocking(|reply| Job::Service(payload, reply))
    }

    /// `ServiceBridge::has($id)`: whether Rust may call this service.
    pub async fn has_service(&self, id: &str) -> Result<bool, EmbedError> {
        let payload = json!({ "op": "has", "id": id }).to_string();
        let envelope = self.ask(|reply| Job::Service(payload, reply)).await?;
        Ok(envelope["value"].as_bool().unwrap_or(false))
    }

    /// [`has_service`](Self::has_service) for blocking threads.
    pub fn has_service_blocking(&self, id: &str) -> Result<bool, EmbedError> {
        let payload = json!({ "op": "has", "id": id }).to_string();
        let envelope = self.ask_blocking(|reply| Job::Service(payload, reply))?;
        Ok(envelope["value"].as_bool().unwrap_or(false))
    }

    /// `ServiceBridge::state($op, $args)` outside any request (no session, no
    /// user); returns the envelope. Inside a request use a scope.
    pub async fn state(&self, op: &str, args: Vec<Value>) -> Result<Value, EmbedError> {
        let payload = json!({ "op": "state", "state": op, "args": args }).to_string();
        self.ask(|reply| Job::Service(payload, reply)).await
    }

    /// [`state`](Self::state) for blocking threads.
    pub fn state_blocking(&self, op: &str, args: Vec<Value>) -> Result<Value, EmbedError> {
        let payload = json!({ "op": "state", "state": op, "args": args }).to_string();
        self.ask_blocking(|reply| Job::Service(payload, reply))
    }

    /// The app's `access_control` rules (the bundle's `AccessMapExporter`),
    /// as the envelope `{"ok": true, "value": {"version", "rules"}}`.
    pub async fn access_map(&self) -> Result<Value, EmbedError> {
        let payload = json!({ "op": "access_map" }).to_string();
        self.ask(|reply| Job::Service(payload, reply)).await
    }

    /// Evaluates PHP code (a statement list, like `eval()`) on a free thread
    /// and returns its `return` value as JSON. For diagnostics and tests.
    pub async fn eval(&self, code: &str) -> Result<Value, EmbedError> {
        let code = code.to_string();
        self.ask(|reply| Job::Eval(code, reply)).await
    }

    /// [`eval`](Self::eval) for blocking threads.
    pub fn eval_blocking(&self, code: &str) -> Result<Value, EmbedError> {
        let code = code.to_string();
        self.ask_blocking(|reply| Job::Eval(code, reply))
    }

    /// Runs `code` on every PHP thread, one after the other, through each
    /// thread's own queue (a plain eval job could land on any thread), e.g.
    /// to read per-thread state. Each thread runs it between two jobs.
    pub fn eval_on_each_thread(&self, code: &str) -> Vec<Result<Value, EmbedError>> {
        self.threads
            .iter()
            .map(|t| run_on(t, Ctl::Eval(code.to_string())))
            .collect()
    }

    /// Runs a control operation on the pool, rolling across the threads (see
    /// [`PhpControl`]); returns one result per thread that ran it. Blocking.
    pub fn control(&self, op: PhpControl) -> Result<Vec<String>, EmbedError> {
        if self.on_php_thread() {
            return Err(EmbedError::OnPhpThread);
        }
        let _one_at_a_time = self.rolling.lock().unwrap_or_else(|p| p.into_inner());
        match op {
            PhpControl::OpcacheReset | PhpControl::ClearCache => {
                // Everyone else pauses (finishing its current job first): no
                // thread runs code from a cache directory being replaced, and
                // for OPcache no other thread is inside an engine request when
                // the reset happens. Requests queue meanwhile; none fails.
                let opcache = op == PhpControl::OpcacheReset;
                let mut resumes = Vec::new();
                for t in &self.threads[1..] {
                    let (paused_tx, paused_rx) = mpsc::sync_channel(1);
                    let (resume_tx, resume_rx) = mpsc::channel();
                    let then = (!opcache).then_some(PhpControl::RebootKernel);
                    t.control
                        .send(Control::Pause {
                            paused: paused_tx,
                            resume: resume_rx,
                            out_of_request: opcache,
                            then,
                        })
                        .map_err(|_| EmbedError::Stopped)?;
                    paused_rx.recv().map_err(|_| EmbedError::Stopped)?;
                    resumes.push(resume_tx);
                }
                let result = run_on(&self.threads[0], Ctl::Run(op));
                drop(resumes); // every paused thread resumes (and reboots)
                Ok(vec![text(result?)])
            }
            _ => self
                .threads
                .iter()
                .map(|t| run_on(t, Ctl::Run(op)).map(text))
                .collect(),
        }
    }
}

fn text(v: Value) -> String {
    match v {
        Value::String(s) => s,
        other => other.to_string(),
    }
}

enum Ctl {
    Run(PhpControl),
    Eval(String),
}

/// Sends one control message to one thread and waits for its answer.
fn run_on(thread: &PhpThread, what: Ctl) -> Result<Value, EmbedError> {
    let (tx, rx) = mpsc::sync_channel(1);
    let msg = match what {
        Ctl::Run(op) => Control::Run(op, tx),
        Ctl::Eval(code) => Control::Eval(code, tx),
    };
    thread.control.send(msg).map_err(|_| EmbedError::Stopped)?;
    rx.recv().unwrap_or(Err(EmbedError::Stopped))
}

impl Drop for PhpWorker {
    fn drop(&mut self) {
        // Ends the job loops; the engine shuts down.
        drop(
            self.jobs
                .get_mut()
                .unwrap_or_else(|p| p.into_inner())
                .take(),
        );
        self.threads.clear();
        if let Some(main) = self
            .main
            .get_mut()
            .unwrap_or_else(|p| p.into_inner())
            .take()
        {
            let _ = main.join();
        }
    }
}

/// For natively served handlers outside a scope (`ctx.service(..)`), on blocking threads.
impl ServiceBackend for PhpWorker {
    fn has(&self, id: &str) -> bool {
        self.has_service_blocking(id).unwrap_or(false)
    }

    fn call(&self, id: &str, method: &str, args: Vec<Value>) -> Result<Value, ServiceError> {
        let err = |message: String| ServiceError::Call {
            id: id.into(),
            method: method.into(),
            message,
        };
        let envelope = self
            .call_service_blocking(id, method, args)
            .map_err(|e| err(e.to_string()))?;
        match envelope["ok"].as_bool() {
            Some(true) => Ok(envelope.get("value").cloned().unwrap_or(Value::Null)),
            Some(false) => Err(err(envelope["error"]
                .as_str()
                .unwrap_or("unknown error")
                .to_string())),
            None => Err(ServiceError::Codec(
                "malformed reply from ServiceBridge".into(),
            )),
        }
    }

    fn state(&self, op: &str, args: Vec<Value>) -> Result<Option<Value>, ServiceError> {
        let err = |message: String| ServiceError::Call {
            id: "php.state".into(),
            method: op.into(),
            message,
        };
        let envelope = self
            .state_blocking(op, args)
            .map_err(|e| err(e.to_string()))?;
        match envelope["ok"].as_bool() {
            Some(true) => Ok(Some(envelope.get("value").cloned().unwrap_or(Value::Null))),
            Some(false) => Err(err(envelope["error"]
                .as_str()
                .unwrap_or("unknown error")
                .to_string())),
            None => Err(ServiceError::Codec(
                "malformed reply from ServiceBridge::state".into(),
            )),
        }
    }
}
