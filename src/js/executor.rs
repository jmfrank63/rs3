//! A bounded pool of dedicated JS threads, so actix workers never run V8.
//! Each worker has its own watchdog thread that terminates a job running
//! longer than the timeout. This module is free of actix-web.
use std::sync::Arc;
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender};
use std::time::{Duration, Instant};

use tokio::sync::mpsc::error::TrySendError;
use tokio::sync::{Mutex, mpsc, oneshot};

use super::oplog::OpLog;
use super::ops::ExecCtx;
use super::runtime::run_script;
use super::{ExecError, JobState, JsSettings};
use crate::raft::Node;
use crate::store::Store;

type Reply = Result<String, ExecError>;
type Job = Box<dyn FnOnce() -> Reply + Send + 'static>;

struct Envelope {
    run: Job,
    /// The job's shared state: its termination group and flags.
    job: Arc<JobState>,
    /// Names the job in the timeout log line.
    label: String,
    /// Signalled when a worker picks the job up, which starts the backstop.
    started: oneshot::Sender<()>,
    reply: oneshot::Sender<Reply>,
}

/// The per-job limits the executor applies, taken from `JsSettings` once.
#[derive(Clone, Copy, Debug)]
struct Limits {
    /// PATCH levels one job may run, counting the PATCHed key.
    max_patch_depth: u32,
    /// How long one job may run once a worker picked it up, in milliseconds.
    timeout_ms: u64,
    /// V8 heap limit of every runtime, in bytes.
    heap_limit_bytes: usize,
}

impl Limits {
    /// Clamp `max_patch_depth` to 1..=64: 1 allows no nested PATCH, and 64 is
    /// the depth verified on the smallest worker stack (2 MiB). Far above it
    /// V8's own stack guard would end the chain first: a nested runtime that
    /// cannot start for lack of stack is a script error (422 js_error when
    /// uncaught), not a host fault. Clamp
    /// `timeout_ms` to at least 1 ms, like the other zero settings.
    fn from_settings(settings: &JsSettings) -> Limits {
        Limits {
            max_patch_depth: settings.max_patch_depth.clamp(1, 64),
            timeout_ms: settings.timeout_ms.max(1),
            heap_limit_bytes: settings.heap_limit_bytes.max(super::MIN_HEAP_LIMIT_BYTES),
        }
    }
}

/// The smallest worker stack: smaller configured values are raised to it. In
/// the stack spike a 512 KiB stack aborted the process at depth 4, 1 MiB was
/// the minimum that held, and 2 MiB held up to depth 64 (the depth clamp).
const MIN_STACK_BYTES: usize = 2 * 1024 * 1024;

/// The stack each worker thread gets: `settings.stack_bytes`, but at least
/// `MIN_STACK_BYTES`.
fn effective_stack_bytes(settings: &JsSettings) -> usize {
    settings.stack_bytes.max(MIN_STACK_BYTES)
}

/// A command from a worker to its watchdog thread.
enum Cmd {
    /// Watch this job: time it out at the deadline, moved by at most the credit for cluster waits.
    Arm(Arc<JobState>, Instant, Duration),
    /// The job is over: stop watching it.
    Disarm,
}

/// How often the watchdog terminates a timed-out job's isolates again while
/// the job is still armed. A termination that lands while an op builds a
/// thrown error is cancelled by deno_core, so one shot is not enough.
const REFIRE: Duration = Duration::from_millis(50);

/// How long past `timeout_ms` a caller waits for a worker's reply before the
/// backstop answers `ExecError::Timeout` on its own. It covers stalls inside
/// Rust code, which V8 termination cannot interrupt.
const BACKSTOP_GRACE: Duration = Duration::from_secs(2);

/// How long a job may wait for the cluster beyond its timeout: at most this many timeouts more, so
/// a script that only waits for commits, or retries without a quorum, still ends.
const WAIT_CREDIT: u32 = 10;

fn wait_credit(timeout: Duration) -> Duration {
    timeout.saturating_mul(WAIT_CREDIT)
}

/// A worker's watchdog. Idle, it waits for `Arm`. Armed, it waits until the
/// deadline, then fires the job (time it out, terminate every registered
/// isolate) and fires again every `REFIRE` while the job stays armed. `Disarm`
/// returns it to idle; it returns once its worker is gone. It never panics.
fn watchdog_loop(rx: Receiver<Cmd>) {
    let mut armed: Option<(Arc<JobState>, Instant, Duration)> = None;
    loop {
        let msg = match &armed {
            None => rx.recv().map_err(|_| RecvTimeoutError::Disconnected),
            Some((job, deadline, credit)) => rx.recv_timeout(if job.timed_out() {
                REFIRE
            } else {
                job.remaining(*deadline, *credit)
            }),
        };
        match msg {
            Ok(Cmd::Arm(job, deadline, credit)) => armed = Some((job, deadline, credit)),
            Ok(Cmd::Disarm) => armed = None,
            Err(RecvTimeoutError::Timeout) => {
                if let Some((job, deadline, credit)) = &armed {
                    // Time the job spent waiting for the cluster moved its deadline.
                    if !job.timed_out() && !job.remaining(*deadline, *credit).is_zero() {
                        continue;
                    }
                    job.fire();
                    // The worker finished first: nothing is left to terminate.
                    if !job.timed_out() {
                        armed = None;
                    }
                }
            }
            Err(RecvTimeoutError::Disconnected) => return,
        }
    }
}

/// Handle to the JS thread pool. Clones are cheap and share the same pool;
/// the workers exit once every handle is dropped.
#[derive(Clone, Debug)]
pub struct JsExecutor {
    tx: mpsc::Sender<Envelope>,
    limits: Limits,
}

/// Cancels its job when dropped, so a caller that goes away (for example a
/// PATCH client disconnecting) stops a queued or running job. Disarmed once
/// the caller has its answer.
struct CancelOnDrop {
    job: Arc<JobState>,
    armed: bool,
}

impl CancelOnDrop {
    fn new(job: Arc<JobState>) -> Self {
        Self { job, armed: true }
    }

    fn disarm(&mut self) {
        self.armed = false;
    }
}

impl Drop for CancelOnDrop {
    fn drop(&mut self) {
        if self.armed {
            self.job.cancel();
        }
    }
}

impl JsExecutor {
    /// Spawn `settings.workers` threads named `rs3-js-{i}` with
    /// `settings.stack_bytes` of stack, each running its own tokio
    /// current_thread runtime, and each spawning its own watchdog thread named
    /// `rs3-js-{i}-wd`. Zero workers or zero queue capacity are clamped to 1,
    /// `stack_bytes` to at least `MIN_STACK_BYTES` (2 MiB, see there),
    /// `max_patch_depth` to 1..=64 and `timeout_ms` to at least 1.
    /// Returns once every worker has started its watchdog and built its
    /// runtime, or the first spawn or runtime-build error.
    pub fn start(settings: &JsSettings) -> std::io::Result<JsExecutor> {
        let workers = settings.workers.max(1);
        let capacity = settings.queue_capacity.max(1);
        let limits = Limits::from_settings(settings);
        let (tx, rx) = mpsc::channel(capacity);
        let rx = Arc::new(Mutex::new(rx));
        let (ready_tx, ready_rx) = std::sync::mpsc::channel::<std::io::Result<()>>();
        for i in 0..workers {
            let name = format!("rs3-js-{i}");
            let rx = Arc::clone(&rx);
            let ready = ready_tx.clone();
            let wd_name = format!("{name}-wd");
            std::thread::Builder::new()
                .name(name.clone())
                .stack_size(effective_stack_bytes(settings))
                .spawn(move || {
                    // The unprotected V8 platform lets any thread create isolates, so the
                    // watchdog needs no ancestry from the platform-initialising main thread.
                    let (wd_tx, wd_rx) = std::sync::mpsc::channel::<Cmd>();
                    let spawned = std::thread::Builder::new()
                        .name(wd_name.clone())
                        .spawn(move || watchdog_loop(wd_rx));
                    if let Err(e) = spawned {
                        let _ = ready.send(Err(std::io::Error::new(
                            e.kind(),
                            format!("cannot spawn JS watchdog {wd_name}: {e}"),
                        )));
                        return;
                    }
                    let built = tokio::runtime::Builder::new_current_thread()
                        .enable_all()
                        .build();
                    match built {
                        Ok(rt) => {
                            // start() may already have returned on another worker's error.
                            let _ = ready.send(Ok(()));
                            drop(ready);
                            worker_loop(&rx, &rt, &wd_tx, limits);
                        }
                        Err(e) => {
                            let _ = ready.send(Err(std::io::Error::new(
                                e.kind(),
                                format!("cannot build JS worker runtime: {e}"),
                            )));
                        }
                    }
                })
                .map_err(|e| {
                    std::io::Error::new(e.kind(), format!("cannot spawn JS worker {name}: {e}"))
                })?;
        }
        drop(ready_tx);
        for _ in 0..workers {
            match ready_rx.recv() {
                Ok(Ok(())) => {}
                Ok(Err(e)) => return Err(e),
                Err(_) => {
                    return Err(std::io::Error::other(
                        "JS worker exited before reporting ready",
                    ));
                }
            }
        }
        Ok(JsExecutor { tx, limits })
    }

    /// Run `f` as the job `job`, labelled `label` in the timeout log line, on a
    /// JS worker with its tokio runtime entered, and return its classified
    /// result. When `wait_for_room` is false and the queue is full, the job is
    /// refused with `ExecError::Busy` immediately; when true, the caller waits
    /// for a queue slot. A caller that drops the returned future cancels the
    /// job (a queued job never starts; a running job's isolates terminate).
    /// The job is armed when a worker picks it up: past `timeout_ms` the
    /// watchdog terminates every runtime registered in `job` and the job
    /// answers `ExecError::Timeout`. A panicking job answers
    /// `ExecError::Internal`; a closed pool or a dropped reply answers
    /// `ExecError::Unavailable`.
    ///
    /// Backstop: once a worker picked the job up, the caller waits at most
    /// `timeout_ms` plus `BACKSTOP_GRACE` for the reply. Past that it logs one
    /// line and answers `ExecError::Timeout` itself, for a worker stuck inside
    /// Rust code. The worker still finishes the job, its reply is dropped, and
    /// it then serves the next job. Queue wait is not timed: a deadline counted
    /// from enqueue would answer 504 for queued jobs that still run, and
    /// write, later.
    pub(crate) async fn run_job<F>(
        &self,
        job: Arc<JobState>,
        label: String,
        f: F,
        wait_for_room: bool,
    ) -> Reply
    where
        F: FnOnce() -> Reply + Send + 'static,
    {
        let (started, started_rx) = oneshot::channel();
        let (reply, mut reply_rx) = oneshot::channel();
        let waits = Arc::clone(&job);
        let mut cancel = CancelOnDrop::new(Arc::clone(&job));
        let envelope = Envelope {
            run: Box::new(f),
            job,
            label,
            started,
            reply,
        };
        if wait_for_room {
            self.tx.send(envelope).await.map_err(|_| {
                cancel.disarm();
                ExecError::Unavailable
            })?;
        } else {
            match self.tx.try_send(envelope) {
                Ok(()) => {}
                Err(TrySendError::Full(_)) => {
                    cancel.disarm();
                    return Err(ExecError::Busy);
                }
                Err(TrySendError::Closed(_)) => {
                    cancel.disarm();
                    return Err(ExecError::Unavailable);
                }
            }
        }
        // An Err means the envelope was dropped unrun; the reply then fails
        // too and answers Unavailable below.
        let _ = started_rx.await;
        let limit = Duration::from_millis(self.limits.timeout_ms).saturating_add(BACKSTOP_GRACE);
        // Time the job spent waiting for the cluster extends the backstop as well.
        let deadline = Instant::now() + limit;
        let credit = wait_credit(Duration::from_millis(self.limits.timeout_ms));
        let mut outcome = None;
        while !waits.remaining(deadline, credit).is_zero() {
            match tokio::time::timeout(waits.remaining(deadline, credit), &mut reply_rx).await {
                Ok(Ok(result)) => {
                    outcome = Some(result);
                    break;
                }
                Ok(Err(_)) => {
                    outcome = Some(Err(ExecError::Unavailable));
                    break;
                }
                Err(_) => {}
            }
        }
        if let Some(result) = outcome {
            cancel.disarm();
            return result;
        }
        eprintln!(
            "error: JS worker did not reply within {} ms",
            limit.as_millis()
        );
        cancel.disarm();
        Err(ExecError::Timeout {
            limit_ms: self.limits.timeout_ms,
        })
    }

    /// Run `job` on a JS worker with its tokio runtime entered and return its
    /// result. A full queue answers `ExecError::Busy` immediately. Every job
    /// is armed, so a closure that runs longer than `timeout_ms` answers
    /// `ExecError::Timeout` (it has no runtimes in its job's termination
    /// group, so nothing is terminated), and the backstop of `run_job`,
    /// counted from pickup, answers for a closure that never returns in time.
    /// A panicking job answers `ExecError::Internal`; a closed pool answers
    /// `ExecError::Unavailable`.
    pub async fn run<F>(&self, job: F) -> Result<String, ExecError>
    where
        F: FnOnce() -> Result<String, ExecError> + Send + 'static,
    {
        self.run_job(Arc::default(), "job".to_owned(), job, false)
            .await
    }

    /// Run `source` as a script named `name` against `store`. The runtime is
    /// created and dropped on the worker; only the owned result crosses back.
    /// Every level of the job shares one `JobState`, which is also the job's
    /// termination group, and the result is classified from it once, by
    /// `classify`.
    pub async fn execute(
        &self,
        store: Store,
        name: String,
        source: String,
    ) -> Result<String, ExecError> {
        self.execute_with(store, name, source, None, None, false)
            .await
    }

    /// Like `execute`, on a node of `cluster`: the script's writes commit through Raft.
    pub async fn execute_in_cluster(
        &self,
        store: Store,
        name: String,
        source: String,
        cluster: Arc<Node>,
    ) -> Result<String, ExecError> {
        self.execute_with(store, name, source, None, Some(cluster), false)
            .await
    }

    /// Like `execute`, and every op is replayed from or appended to `log`, one
    /// ordered log across all PATCH levels. The caller reads `log.stopped()`
    /// after the run: a fenced or diverged log decides the outcome, whatever
    /// the script returned.
    pub async fn execute_logged(
        &self,
        store: Store,
        name: String,
        source: String,
        log: Arc<OpLog>,
    ) -> Result<String, ExecError> {
        self.execute_with(store, name, source, Some(log), None, true)
            .await
    }

    async fn execute_with(
        &self,
        store: Store,
        name: String,
        source: String,
        log: Option<Arc<OpLog>>,
        cluster: Option<Arc<Node>>,
        wait_for_room: bool,
    ) -> Result<String, ExecError> {
        let job = Arc::new(JobState::default());
        let mut ctx = ExecCtx::new(store, Arc::clone(&job), &name, self.limits.max_patch_depth);
        ctx.heap_limit_bytes = self.limits.heap_limit_bytes;
        ctx.log = log;
        ctx.cluster = cluster;
        self.run_job(
            job,
            name.clone(),
            move || run_script(ctx, &name, source),
            wait_for_room,
        )
        .await
    }

    /// An executor whose pool is already gone: every call answers
    /// `ExecError::Unavailable`.
    #[cfg(test)]
    pub(crate) fn closed() -> JsExecutor {
        let (tx, rx) = mpsc::channel(1);
        drop(rx);
        JsExecutor {
            tx,
            limits: Limits::from_settings(&JsSettings::default()),
        }
    }
}

/// The one classification point of a job's result, applied by the worker
/// after the run. The precedence is D-04: a host fault (500 internal) beats a
/// timeout (504 js_timeout), which beats a depth stop (422 js_depth_limit),
/// which beats the script's own result. `timed_out` is the outcome of
/// `JobState::finish`, so a job the watchdog fired first answers a timeout
/// even if it computed a value. Every decision is taken from the job's flags,
/// never from a message, so a stop answers the same whether or not the script
/// caught the error. Nested `run_script` calls never classify.
fn classify(
    job: &JobState,
    timed_out: bool,
    timeout_ms: u64,
    heap_limit_bytes: usize,
    result: Reply,
) -> Reply {
    match result {
        Err(ExecError::Internal(_)) => result,
        _ if job.host_fault() => Err(ExecError::Internal("a nested JS runtime failed".into())),
        _ if timed_out => Err(ExecError::Timeout {
            limit_ms: timeout_ms,
        }),
        _ if job.heap_stopped() => Err(ExecError::HeapLimit {
            limit_bytes: heap_limit_bytes,
        }),
        _ if job.cancelled() => Err(ExecError::Cancelled),
        _ => match job.depth_stop() {
            Some(stop) => Err(ExecError::DepthLimit {
                limit: stop.limit,
                chain: stop.chain.clone(),
            }),
            None => result,
        },
    }
}

/// Take jobs until every sender is dropped. Each job runs with the tokio
/// runtime entered, so every JsRuntime is created inside a tokio context, and
/// under catch_unwind, which catches panics in job code that runs outside V8
/// callbacks and answers them as an internal error. A panic inside an op
/// callback (any `op_rs3_*` op, including the nested runtime `op_rs3_patch`
/// runs) unwinds across V8 frames and aborts the whole process; catch_unwind
/// cannot stop that, which is why ops never panic (ROBU-04).
///
/// Per job the worker signals the caller that the job started (which starts
/// the caller's backstop), arms its watchdog (deadline = pickup + `timeout_ms`),
/// runs the job, marks it finished (`JobState::finish`, which reports whether
/// the watchdog fired first), disarms the watchdog before taking the next job,
/// logs a timeout once through the job's sink, and replies with the result as
/// `classify` decides it.
fn worker_loop(
    rx: &Mutex<mpsc::Receiver<Envelope>>,
    rt: &tokio::runtime::Runtime,
    watchdog: &Sender<Cmd>,
    limits: Limits,
) {
    let timeout = Duration::from_millis(limits.timeout_ms);
    loop {
        let Some(env) = rt.block_on(async { rx.lock().await.recv().await }) else {
            return;
        };
        let Envelope {
            run,
            job,
            label,
            started,
            reply,
        } = env;
        if job.cancelled() {
            let _ = reply.send(Err(ExecError::Cancelled));
            continue;
        }
        // Starts the caller's backstop; the caller may have gone away.
        let _ = started.send(());
        // A deadline past what Instant can hold is no deadline at all.
        if let Some(deadline) = Instant::now().checked_add(timeout)
            && watchdog
                .send(Cmd::Arm(Arc::clone(&job), deadline, wait_credit(timeout)))
                .is_err()
        {
            eprintln!("error: JS watchdog is gone; {label:?} runs without a timeout");
        }
        let result = {
            // The guard must be dropped before the next block_on.
            let _enter = rt.enter();
            std::panic::catch_unwind(std::panic::AssertUnwindSafe(run))
                .unwrap_or_else(|_| Err(ExecError::Internal("js worker panicked".into())))
        };
        let timed_out = job.finish();
        // Disarm before the next job, so a late fire never reaches it. A gone
        // watchdog was already reported when arming failed.
        let _ = watchdog.send(Cmd::Disarm);
        if timed_out {
            job.log_error(format_args!(
                "error: js timeout in {label:?} after {} ms",
                limits.timeout_ms
            ));
        }
        // The caller may have gone away; that is fine.
        let _ = reply.send(classify(
            &job,
            timed_out,
            limits.timeout_ms,
            limits.heap_limit_bytes,
            result,
        ));
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::time::Duration;

    use tokio::sync::mpsc::error::TrySendError;
    use tokio::sync::oneshot;

    use super::{Envelope, JsExecutor, Limits, MIN_STACK_BYTES, classify, effective_stack_bytes};
    use crate::js::{
        DepthStop, ExecError, JobState, JsSettings, block_on, dedicated_executor, init_platform,
        test_executor,
    };
    use crate::store::Store;

    const MIB16: usize = 16 * 1024 * 1024;

    fn dedicated(workers: usize, queue_capacity: usize) -> JsExecutor {
        JsExecutor::start(&JsSettings {
            workers,
            queue_capacity,
            stack_bytes: MIB16,
            ..JsSettings::default()
        })
        .expect("dedicated executor")
    }

    #[test]
    fn job_runs_on_a_named_js_thread() {
        let name = block_on(
            test_executor().run(|| Ok(std::thread::current().name().unwrap_or("").to_owned())),
        )
        .expect("job result");
        assert!(name.starts_with("rs3-js-"), "ran on {name:?}");
    }

    #[test]
    fn worker_survives_panicking_jobs() {
        let exec = dedicated(2, 4);
        for _ in 0..3 {
            let r = block_on(
                exec.run(|| -> Result<String, ExecError> { panic!("deliberate job panic") }),
            );
            match r {
                Err(ExecError::Internal(m)) => assert!(m.contains("panicked"), "{m}"),
                other => panic!("expected Internal, got {other:?}"),
            }
        }
        for i in 0..4 {
            assert_eq!(
                block_on(exec.run(move || Ok(format!("ok {i}")))),
                Ok(format!("ok {i}"))
            );
        }
    }

    #[test]
    fn execute_runs_a_script_against_its_store() {
        let store = Store::new();
        store.insert("num".into(), "5".into());
        assert_eq!(
            block_on(test_executor().execute(
                store,
                "t".into(),
                "Number(Deno.core.ops.op_rs3_get('num')) * 24".into()
            )),
            Ok("120".to_owned())
        );
    }

    #[test]
    fn stores_on_one_executor_are_isolated() {
        let a = Store::new();
        a.insert("num".into(), "1".into());
        let b = Store::new();
        b.insert("num".into(), "2".into());
        b.insert("only_b".into(), "yes".into());
        let src = "Deno.core.ops.op_rs3_get('num') + '|' + (() => { \
                   try { return Deno.core.ops.op_rs3_get('only_b'); } \
                   catch (e) { return e.message; } })()";
        let exec = test_executor();
        std::thread::scope(|s| {
            for i in 0..8 {
                let (store, want) = if i % 2 == 0 {
                    (a.clone(), "1|key not found: only_b")
                } else {
                    (b.clone(), "2|yes")
                };
                let exec = exec.clone();
                s.spawn(move || {
                    let got = block_on(exec.execute(store, format!("job{i}"), src.to_owned()));
                    assert_eq!(got, Ok(want.to_owned()), "job {i}");
                });
            }
        });
    }

    #[test]
    fn full_queue_answers_busy_and_a_waiter_is_admitted() {
        let exec = dedicated(1, 1);
        std::thread::scope(|s| {
            // Created inside the scope so a failed assertion drops gate_tx,
            // which unblocks job 0 and lets the scope finish instead of hanging.
            let (started_tx, started_rx) = std::sync::mpsc::channel::<()>();
            let (gate_tx, gate_rx) = std::sync::mpsc::channel::<()>();
            // Job 0 occupies the only worker until the gate opens.
            let first = {
                let exec = exec.clone();
                s.spawn(move || {
                    block_on(exec.run(move || {
                        started_tx.send(()).expect("signal started");
                        gate_rx.recv().expect("gate released");
                        Ok("job 0".to_owned())
                    }))
                })
            };
            started_rx.recv().expect("job 0 started");
            // Job 1 takes the single queue slot.
            let (reply1, reply1_rx) = oneshot::channel();
            let queued = exec.tx.try_send(Envelope {
                run: Box::new(|| Ok("job 1".to_owned())),
                job: Arc::default(),
                label: "job 1".to_owned(),
                started: oneshot::channel().0,
                reply: reply1,
            });
            assert!(queued.is_ok(), "the queue slot was not free");
            // The queue is now full: a PATCH-style caller is refused at once.
            let start = std::time::Instant::now();
            assert_eq!(
                block_on(exec.run(|| Ok("rejected".to_owned()))),
                Err(ExecError::Busy)
            );
            assert!(start.elapsed() < Duration::from_millis(500));
            // The same try_send still refuses above capacity (the channel itself
            // stays bounded).
            let (probe, _probe_rx) = oneshot::channel();
            let refused = exec.tx.try_send(Envelope {
                run: Box::new(|| Ok(String::new())),
                job: Arc::default(),
                label: "probe".to_owned(),
                started: oneshot::channel().0,
                reply: probe,
            });
            assert!(
                matches!(refused, Err(TrySendError::Full(_))),
                "queue accepted more than its capacity"
            );
            // A caller that waits for room is admitted once the worker frees up.
            let waiter = {
                let exec = exec.clone();
                s.spawn(move || {
                    block_on(exec.run_job(
                        Arc::default(),
                        "waiter".to_owned(),
                        || Ok("job 2".to_owned()),
                        true,
                    ))
                })
            };
            gate_tx.send(()).expect("release gate");
            assert_eq!(first.join().expect("job 0 thread"), Ok("job 0".to_owned()));
            assert_eq!(
                block_on(reply1_rx).expect("job 1 reply"),
                Ok("job 1".to_owned())
            );
            assert_eq!(waiter.join().expect("job 2 thread"), Ok("job 2".to_owned()));
            // One worker runs jobs in queue order, so had the abandoned job been
            // queued it would have run before this one.
            assert_eq!(
                block_on(exec.run(|| Ok("job 3".to_owned()))),
                Ok("job 3".to_owned())
            );
        });
    }

    #[test]
    fn closed_executor_is_unavailable() {
        assert_eq!(
            block_on(JsExecutor::closed().execute(Store::new(), "t".into(), "1".into())),
            Err(ExecError::Unavailable)
        );
    }

    #[test]
    fn stack_bytes_are_clamped() {
        // Pure: computes the clamp, never spawns a thread with a small stack.
        let with = |stack_bytes| JsSettings {
            stack_bytes,
            ..JsSettings::default()
        };
        assert_eq!(MIN_STACK_BYTES, 2 * 1024 * 1024);
        assert_eq!(effective_stack_bytes(&with(0)), 2 * 1024 * 1024);
        assert_eq!(
            effective_stack_bytes(&with(2 * 1024 * 1024)),
            2 * 1024 * 1024
        );
        assert_eq!(effective_stack_bytes(&with(MIB16)), MIB16);
    }

    #[test]
    fn zero_settings_are_clamped() {
        init_platform();
        let exec = dedicated(0, 0);
        assert_eq!(
            block_on(exec.execute(Store::new(), "t".into(), "6 * 7".into())),
            Ok("42".to_owned())
        );
    }

    #[test]
    fn every_job_gets_a_fresh_runtime() {
        let store = Store::new();
        let exec = test_executor();
        for _ in 0..2 {
            assert_eq!(
                block_on(exec.execute(store.clone(), "t".into(), "let q = 1; q".into())),
                Ok("1".to_owned())
            );
        }
    }

    #[test]
    fn max_patch_depth_is_clamped() {
        for (given, want) in [(0, 1), (1, 1), (4, 4), (64, 64), (65, 64), (u32::MAX, 64)] {
            let settings = JsSettings {
                max_patch_depth: given,
                ..JsSettings::default()
            };
            assert_eq!(
                Limits::from_settings(&settings).max_patch_depth,
                want,
                "max_patch_depth {given}"
            );
        }
    }

    #[test]
    fn classify_precedence_host_fault_then_depth_then_result() {
        let stop = || DepthStop {
            limit: 4,
            chain: vec!["a".to_owned(), "b".to_owned()],
        };
        let depth = || {
            Err(ExecError::DepthLimit {
                limit: 4,
                chain: vec!["a".to_owned(), "b".to_owned()],
            })
        };
        let script = || {
            Err(ExecError::Script {
                message: "Uncaught Error: x".to_owned(),
            })
        };
        let internal = |m: &str| Err(ExecError::Internal(m.to_owned()));
        // Host fault beats depth stop beats the result.
        let both = JobState::default();
        both.note_host_fault();
        both.stop_depth(stop());
        assert!(matches!(
            classify(&both, false, 5000, MIB16, Ok("x".to_owned())),
            Err(ExecError::Internal(_))
        ));
        // Depth stop alone overrides a value and a script error.
        let stopped = JobState::default();
        stopped.stop_depth(stop());
        assert_eq!(
            classify(&stopped, false, 5000, MIB16, Ok("x".to_owned())),
            depth()
        );
        assert_eq!(classify(&stopped, false, 5000, MIB16, script()), depth());
        // An Internal result stays Internal, with its own detail.
        assert_eq!(
            classify(&stopped, false, 5000, MIB16, internal("boom")),
            internal("boom")
        );
        // Neither flag: the result is unchanged.
        let clean = JobState::default();
        assert_eq!(
            classify(&clean, false, 5000, MIB16, Ok("x".to_owned())),
            Ok("x".to_owned())
        );
        assert_eq!(classify(&clean, false, 5000, MIB16, script()), script());
        assert_eq!(
            classify(&clean, false, 5000, MIB16, internal("boom")),
            internal("boom")
        );
    }

    #[test]
    fn classify_precedence_with_timeout() {
        let stop = || DepthStop {
            limit: 4,
            chain: vec!["a".to_owned(), "b".to_owned()],
        };
        let timeout = Err(ExecError::Timeout { limit_ms: 300 });
        // A host fault beats a timeout.
        let faulted = JobState::default();
        faulted.note_host_fault();
        assert!(matches!(
            classify(&faulted, true, 300, MIB16, Ok("x".to_owned())),
            Err(ExecError::Internal(_))
        ));
        // A timeout beats a depth stop.
        let stopped = JobState::default();
        stopped.stop_depth(stop());
        assert_eq!(
            classify(&stopped, true, 300, MIB16, Ok("x".to_owned())),
            timeout
        );
        // A value computed after the stop does not survive it.
        let clean = JobState::default();
        assert_eq!(
            classify(&clean, true, 300, MIB16, Ok("x".to_owned())),
            timeout
        );
        // An Internal result stays Internal.
        assert_eq!(
            classify(
                &clean,
                true,
                300,
                MIB16,
                Err(ExecError::Internal("boom".to_owned()))
            ),
            Err(ExecError::Internal("boom".to_owned()))
        );
    }

    #[test]
    fn classify_precedence_with_heap_limit() {
        let stop = || DepthStop {
            limit: 4,
            chain: vec!["a".to_owned()],
        };
        let heap = Err(ExecError::HeapLimit { limit_bytes: MIB16 });
        let timeout = Err(ExecError::Timeout { limit_ms: 300 });
        let stopped = JobState::default();
        stopped.stop_heap();
        assert!(stopped.heap_stopped());
        // Heap limit beats a depth stop and a script result.
        let both = JobState::default();
        both.stop_depth(stop());
        both.stop_heap();
        assert_eq!(
            classify(&both, false, 5000, MIB16, Ok("x".to_owned())),
            heap
        );
        // Timeout beats heap limit; host fault beats both.
        let timed = JobState::default();
        timed.stop_heap();
        assert_eq!(
            classify(&timed, true, 300, MIB16, Ok("x".to_owned())),
            timeout
        );
        let faulted = JobState::default();
        faulted.stop_heap();
        faulted.note_host_fault();
        assert!(matches!(
            classify(&faulted, true, 300, MIB16, Ok("x".to_owned())),
            Err(ExecError::Internal(_))
        ));
    }

    /// A dedicated one-worker executor with a `timeout_ms` limit.
    fn timeout_exec(timeout_ms: u64) -> JsExecutor {
        dedicated_executor(JsSettings {
            workers: 1,
            queue_capacity: 4,
            timeout_ms,
            ..JsSettings::default()
        })
    }

    /// Run `source`, failing instead of hanging when no answer comes within 30 s.
    fn exec_js(exec: &JsExecutor, source: &str) -> Result<String, ExecError> {
        let job = exec.execute(Store::new(), "t".into(), source.to_owned());
        block_on(async { tokio::time::timeout(Duration::from_secs(30), job).await })
            .expect("the job never answered")
    }

    #[test]
    fn timed_out_worker_serves_next_job() {
        let exec = timeout_exec(300);
        for round in 0..3 {
            assert_eq!(
                exec_js(&exec, "while(true){}"),
                Err(ExecError::Timeout { limit_ms: 300 }),
                "round {round}"
            );
            assert_eq!(exec_js(&exec, "1+1"), Ok("2".to_owned()), "round {round}");
        }
    }

    #[test]
    fn late_watchdog_never_hits_next_job() {
        let exec = timeout_exec(250);
        for (round, d) in [235, 245, 250, 255, 265]
            .iter()
            .cycle()
            .take(12)
            .enumerate()
        {
            let src = format!("const end = Date.now() + {d}; while (Date.now() < end) {{}}");
            let near = exec_js(&exec, &src);
            assert!(
                near == Ok("undefined".to_owned())
                    || near == Err(ExecError::Timeout { limit_ms: 250 }),
                "round {round} ({d} ms): {near:?}"
            );
            assert_eq!(
                exec_js(&exec, "1+1"),
                Ok("2".to_owned()),
                "canary after round {round} ({d} ms)"
            );
        }
    }

    #[test]
    fn backstop_answers_timeout_when_the_worker_never_replies() {
        // A stall inside Rust that terminate_execution cannot interrupt.
        let exec = timeout_exec(100);
        let start = std::time::Instant::now();
        let r = block_on(exec.run(|| {
            std::thread::sleep(Duration::from_millis(2400));
            Ok("late".to_owned())
        }));
        let elapsed = start.elapsed();
        assert_eq!(r, Err(ExecError::Timeout { limit_ms: 100 }));
        assert!(
            elapsed >= Duration::from_millis(2100) && elapsed < Duration::from_millis(2400),
            "{elapsed:?}"
        );
        // The stalled worker finishes, drops its reply and serves the next job.
        assert_eq!(
            block_on(exec.run(|| Ok("next".to_owned()))),
            Ok("next".to_owned())
        );
    }

    #[test]
    fn default_settings_follow_d06() {
        let s = JsSettings::default();
        assert!(s.workers >= 1);
        assert_eq!(s.queue_capacity, s.workers * 16);
        assert_eq!(s.stack_bytes, 16 * 1024 * 1024);
        assert_eq!(s.max_patch_depth, 4);
        assert_eq!(s.timeout_ms, 5000);
        assert_eq!(s.heap_limit_bytes, 64 * 1024 * 1024);
    }

    #[test]
    fn timeout_ms_is_clamped() {
        for (given, want) in [(0, 1), (1, 1), (5000, 5000)] {
            let settings = JsSettings {
                timeout_ms: given,
                ..JsSettings::default()
            };
            assert_eq!(
                Limits::from_settings(&settings).timeout_ms,
                want,
                "timeout_ms {given}"
            );
        }
    }

    #[test]
    fn heap_limit_is_clamped_to_the_minimum() {
        for (given, want) in [
            (0, super::super::MIN_HEAP_LIMIT_BYTES),
            (1, super::super::MIN_HEAP_LIMIT_BYTES),
            (
                super::super::MIN_HEAP_LIMIT_BYTES,
                super::super::MIN_HEAP_LIMIT_BYTES,
            ),
            (64 * 1024 * 1024, 64 * 1024 * 1024),
        ] {
            let settings = JsSettings {
                heap_limit_bytes: given,
                ..JsSettings::default()
            };
            assert_eq!(
                Limits::from_settings(&settings).heap_limit_bytes,
                want,
                "heap_limit_bytes {given}"
            );
        }
    }

    #[test]
    fn heap_limit_stops_an_allocating_script_and_worker_serves_next_job() {
        let limit = super::super::MIN_HEAP_LIMIT_BYTES;
        let exec = dedicated_executor(JsSettings {
            workers: 1,
            queue_capacity: 4,
            heap_limit_bytes: limit,
            ..JsSettings::default()
        });
        let store = Store::new();
        let source = "Deno.core.ops.op_rs3_insert('{\"marker\":\"1\"}'); \
                      let a = []; while (true) a.push('x'.repeat(1 << 20)); 'never'";
        let result = block_on(async {
            tokio::time::timeout(
                Duration::from_secs(30),
                exec.execute(store.clone(), "grow".into(), source.into()),
            )
            .await
            .expect("the heap-limited job never answered")
        });
        assert_eq!(result, Err(ExecError::HeapLimit { limit_bytes: limit }));
        assert_eq!(store.get("marker"), Ok("1".to_owned()));
        assert_eq!(exec_js(&exec, "1+1"), Ok("2".to_owned()));
    }

    #[test]
    fn heap_limit_in_a_nested_runtime_stops_the_whole_job() {
        let limit = super::super::MIN_HEAP_LIMIT_BYTES;
        let exec = dedicated_executor(JsSettings {
            workers: 1,
            queue_capacity: 4,
            heap_limit_bytes: limit,
            ..JsSettings::default()
        });
        let store = Store::new();
        store.insert(
            "inner".into(),
            "let a = []; while (true) a.push('x'.repeat(1 << 20))".into(),
        );
        let source = "try { Deno.core.ops.op_rs3_patch('inner') } catch (e) {} \
                      Deno.core.ops.op_rs3_insert('{\"after\":\"1\"}'); 'done'";
        let result = block_on(async {
            tokio::time::timeout(
                Duration::from_secs(30),
                exec.execute(store.clone(), "outer".into(), source.into()),
            )
            .await
            .expect("the heap-limited job never answered")
        });
        assert_eq!(result, Err(ExecError::HeapLimit { limit_bytes: limit }));
        assert!(store.get("after").is_err());
        assert_eq!(exec_js(&exec, "1+1"), Ok("2".to_owned()));
    }

    #[test]
    fn dropping_a_queued_job_future_cancels_it_before_it_runs() {
        let exec = dedicated(1, 1);
        let (started_tx, started_rx) = std::sync::mpsc::channel::<()>();
        let (gate_tx, gate_rx) = std::sync::mpsc::channel::<()>();
        let first = {
            let exec = exec.clone();
            std::thread::spawn(move || {
                block_on(exec.run(move || {
                    let _ = started_tx.send(());
                    let _ = gate_rx.recv();
                    Ok("first".to_owned())
                }))
            })
        };
        started_rx.recv().expect("first job started");
        let store = Store::new();
        let queued_store = store.clone();
        let queued = {
            let exec = exec.clone();
            std::thread::spawn(move || {
                block_on(async {
                    tokio::time::timeout(
                        Duration::from_millis(100),
                        exec.execute(
                            queued_store,
                            "q".into(),
                            "Deno.core.ops.op_rs3_insert('{\"queued\":\"1\"}'); 'q'".into(),
                        ),
                    )
                    .await
                })
            })
        };
        assert!(
            queued.join().expect("queued thread").is_err(),
            "the queued job answered while the worker was blocked"
        );
        gate_tx.send(()).expect("release first job");
        assert_eq!(first.join().expect("first thread"), Ok("first".to_owned()));
        assert!(store.get("queued").is_err(), "cancelled queued job ran");
        assert_eq!(exec_js(&exec, "1+1"), Ok("2".to_owned()));
    }

    /// The depth error for `limit` and `chain`.
    fn depth_err(limit: u32, chain: &[&str]) -> Result<String, ExecError> {
        Err(ExecError::DepthLimit {
            limit,
            chain: chain.iter().map(|k| (*k).to_owned()).collect(),
        })
    }

    #[test]
    fn max_patch_depth_from_settings() {
        init_platform();
        let with_depth = |max_patch_depth| {
            JsExecutor::start(&JsSettings {
                workers: 1,
                queue_capacity: 4,
                max_patch_depth,
                ..JsSettings::default()
            })
            .expect("dedicated executor")
        };
        let store = Store::new();
        store.insert("k1".into(), "Deno.core.ops.op_rs3_patch('k2')".into());
        store.insert("k2".into(), "Deno.core.ops.op_rs3_patch('k3')".into());
        store.insert("k3".into(), "3".into());
        store.insert("inner".into(), "1".into());
        let k1 = "Deno.core.ops.op_rs3_patch('k2')".to_owned();
        assert_eq!(
            block_on(with_depth(2).execute(store.clone(), "k1".into(), k1)),
            depth_err(2, &["k1", "k2", "k3"])
        );
        // 1 runs the script but refuses any nested PATCH; 0 is clamped to 1.
        for given in [1, 0] {
            let src = "Deno.core.ops.op_rs3_patch('inner')".to_owned();
            assert_eq!(
                block_on(with_depth(given).execute(store.clone(), "t".into(), src)),
                depth_err(1, &["t", "inner"]),
                "max_patch_depth {given}"
            );
        }
    }

    #[test]
    fn minimum_stack_runs_the_max_depth_chain() {
        // stack_bytes 0 is raised to the 2 MiB floor, which must still run the
        // default maximum depth (test, k1, k2, k3) with a leaf that recurses
        // until V8's stack guard throws.
        let exec = dedicated_executor(JsSettings {
            workers: 1,
            queue_capacity: 4,
            stack_bytes: 0,
            ..JsSettings::default()
        });
        let store = Store::new();
        store.insert("k1".into(), "Deno.core.ops.op_rs3_patch('k2')".into());
        store.insert("k2".into(), "Deno.core.ops.op_rs3_patch('k3')".into());
        store.insert(
            "k3".into(),
            "function f(n) { return f(n + 1) + 1; } \
             try { f(0); 'no throw' } catch (e) { e instanceof RangeError }"
                .into(),
        );
        assert_eq!(
            block_on(exec.execute(
                store,
                "test".into(),
                "Deno.core.ops.op_rs3_patch('k1')".into()
            )),
            Ok("true".to_owned())
        );
    }

    #[test]
    fn max_depth_leaf_recursion_is_a_catchable_range_error() {
        // Four levels (test, k1, k2, k3), the default maximum, with a leaf that
        // recurses until V8's stack guard throws, on the default 16 MiB stack.
        let store = Store::new();
        store.insert("k1".into(), "Deno.core.ops.op_rs3_patch('k2')".into());
        store.insert("k2".into(), "Deno.core.ops.op_rs3_patch('k3')".into());
        store.insert(
            "k3".into(),
            "function f(n) { return f(n + 1) + 1; } \
             try { f(0); 'no throw' } catch (e) { e instanceof RangeError }"
                .into(),
        );
        assert_eq!(
            block_on(test_executor().execute(
                store,
                "test".into(),
                "Deno.core.ops.op_rs3_patch('k1')".into()
            )),
            Ok("true".to_owned())
        );
    }
}
