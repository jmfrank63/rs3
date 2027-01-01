//! Generation goals: durable creation, batched commits, status and recovery.
//!
//! The journal stream of a goal is the source of truth for its progress and end.
//! The `goals` table holds only what the stream cannot: priority and budget. It
//! is written in the same transaction as the stream's start record, so a goal
//! exists completely or not at all. A goal's id is its stream id.
use std::cmp::Reverse;
use std::collections::{BTreeMap, HashMap};
use std::num::{NonZeroU32, NonZeroUsize};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, OnceLock, PoisonError};
use std::time::Duration;

use redb::{Database, ReadableDatabase, ReadableTable, TableDefinition};

use crate::code;
use crate::git;
use crate::journal::ThinkingState;
use crate::journal::{
    Journal, JournalError, Record, ScriptFailure, dump_table, rows_in, seal_in, storage,
};
use crate::js::ExecError;
use crate::js::executor::JsExecutor;
use crate::js::oplog::{LogStop, OpLog};
use crate::lease::{self, Fence};
use crate::model::{Candle, Engine, FakeModel, Generation, Model, TEMPERATURE, TOP_P, final_text};
use crate::raft::{Node, seal as sealing};
use crate::sessions::{self, SESSIONS, Turn, TurnOutcome};
use crate::snapshots;
use crate::store::{Command, GoalEvent, Response, Store};
use crate::{checker, sandbox};

const GOALS: TableDefinition<u64, (i64, u64)> = TableDefinition::new("goals");

/// Tokens committed per transaction.
const BATCH: u64 = 8;

/// How long a coding goal's tests may run.
const SANDBOX_TIMEOUT: Duration = Duration::from_secs(5);

/// The most tokens a candle goal's prompt and output may hold together.
const CONTEXT: u64 = 4096;

/// Test-only fault injection for crash and conflict tests; no effect in release builds.
#[cfg(debug_assertions)]
fn fault(name: &str) -> bool {
    std::env::var("RS3_TEST_FAULT").ok().as_deref() == Some(name)
}

#[cfg(not(debug_assertions))]
fn fault(_name: &str) -> bool {
    false
}

#[cfg(debug_assertions)]
fn fault_exit(name: &str) {
    if fault(name) {
        std::process::exit(86);
    }
}

#[cfg(not(debug_assertions))]
fn fault_exit(_name: &str) {}

/// The start record of a candle generation over `prompt_tokens`; `Err` says the prompt and
/// `budget` do not fit the context.
fn candle_start(
    candle: &Candle,
    seed: u64,
    prompt_tokens: Vec<u32>,
    budget: u64,
) -> Result<Record, String> {
    if prompt_tokens.len() as u64 + budget > CONTEXT {
        return Err(format!(
            "prompt and budget must fit in {CONTEXT} tokens, got {} and {budget}",
            prompt_tokens.len()
        ));
    }
    Ok(Record::InferenceStart {
        engine: "candle".into(),
        model_hash: candle.model_hash.clone(),
        tokenizer_hash: candle.tokenizer_hash.clone(),
        sampler: serde_json::json!({ "seed": seed, "temperature": TEMPERATURE, "top_p": TOP_P })
            .to_string(),
        rng_state: Vec::new(),
        prompt_tokens,
    })
}

/// One hash for a model and its tokenizer, each length-framed.
fn combined_hash(candle: &Candle) -> String {
    let mut hasher = blake3::Hasher::new();
    for part in [&candle.model_hash, &candle.tokenizer_hash] {
        hasher.update(&(part.len() as u64).to_le_bytes());
        hasher.update(part.as_bytes());
    }
    hasher.finalize().to_hex().to_string()
}

/// What a client asks for.
pub struct GoalSpec {
    pub priority: i64,
    pub budget: u64,
    pub seed: u64,
    pub prompt: String,
}

/// Fix attempts and token budget of a coding goal that does not say.
pub const DEFAULT_ITERATIONS: u32 = 5;
pub const DEFAULT_CODE_BUDGET: u64 = 2048;

/// What a client asks for when it wants a coding goal.
pub struct CodeSpec {
    pub task: String,
    pub spec: String,
    pub max_iterations: u32,
    pub budget: u64,
    pub seed: u64,
}

/// A goal that is queued or running.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Goal {
    pub id: u64,
    pub priority: i64,
    pub budget: u64,
}

/// What a client sees of a goal. The output holds committed tokens only.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GoalStatus {
    pub status: &'static str,
    pub output: Option<String>,
    pub error: Option<&'static str>,
    /// Why generation ended (`eos` or `budget`); `None` while it has not.
    pub reason: Option<String>,
    /// The node the goal is assigned to; `None` on a single node or while unassigned.
    pub node: Option<u64>,
    /// For a coding goal: its `outcome` and `iterations`, derived from committed records only.
    pub code: Option<serde_json::Value>,
}

/// How long a worker waits before it tries a cluster command again.
const RETRY_PAUSE: Duration = Duration::from_millis(100);

/// The status and error of a goal that has no durable result.
fn flags(
    cancelled: bool,
    running: bool,
    failed: bool,
    done: bool,
    progress: bool,
) -> (&'static str, Option<&'static str>) {
    match (cancelled, done, failed, running, progress) {
        (true, ..) => ("cancelled", None),
        (_, true, ..) => ("done", None),
        (_, _, true, ..) => ("failed", Some("storage_failure")),
        (_, _, _, true, _) => ("running", None),
        (.., true) => ("paused", None),
        _ => ("queued", None),
    }
}

#[derive(Default)]
struct Sched {
    queue: Vec<Goal>,
    /// Running goals and their priorities.
    running: HashMap<u64, i64>,
    /// The worker count; 0 until `start_workers`, which then counts as unlimited.
    workers: usize,
    failures: HashMap<u64, String>,
}

struct Inner {
    db: Arc<Database>,
    journal: Journal,
    sched: Mutex<Sched>,
    /// Signalled when a goal is queued.
    wake: Condvar,
    /// Seconds one token takes.
    token_secs: f64,
    /// What script goals run against; unset until `enable_scripts`.
    scripts: OnceLock<(Store, JsExecutor)>,
    /// The model goals run on; unset means the fake one.
    engine: OnceLock<Engine>,
    /// This node's id in a cluster; `None` on a single node.
    me: Option<u64>,
    /// The Raft node goal commands go through; unset until `connect`.
    cluster: OnceLock<Arc<Node>>,
    /// Where this node keeps its fragment files; set with `cluster`.
    fragments: OnceLock<PathBuf>,
    /// Tokens this node has generated, including any it generated again.
    generated: AtomicU64,
}

/// The seed of one iteration's sandbox run: the goal's seed and the iteration, hashed.
fn run_seed(goal_seed: u64, iteration: u32) -> u64 {
    let mut hasher = blake3::Hasher::new();
    hasher.update(&goal_seed.to_le_bytes());
    hasher.update(&iteration.to_le_bytes());
    let hash = hasher.finalize();
    u64::from_le_bytes(hash.as_bytes()[..8].try_into().unwrap_or_default())
}

/// The seed a coding goal's start record carries.
fn code_seed(records: &[Record]) -> u64 {
    match records.first() {
        Some(Record::CodeStart { seed, .. }) => *seed,
        _ => 0,
    }
}

/// Add the committed `commit` and `repository` fields to a coding goal's view.
fn code_with_commit(records: &[Record], mut view: serde_json::Value) -> serde_json::Value {
    let committed = records.iter().rev().find_map(|record| match record {
        Record::CommitResult { repository, commit } => Some((repository.clone(), commit.clone())),
        _ => None,
    });
    if let Some(fields) = view.as_object_mut() {
        let (commit, repository) = match committed {
            Some((repository, commit)) => (commit.into(), format!("/git/{repository}").into()),
            None => (serde_json::Value::Null, serde_json::Value::Null),
        };
        fields.insert("commit".into(), commit);
        fields.insert("repository".into(), repository);
    }
    view
}

/// The start record of a fake-model generation from `seed` and `prompt`.
pub(crate) fn inference_start(seed: u64, prompt: &str) -> Record {
    Record::InferenceStart {
        engine: "fake".into(),
        model_hash: "fake".into(),
        tokenizer_hash: "fake".into(),
        sampler: serde_json::json!({ "seed": seed }).to_string(),
        rng_state: FakeModel.start_state(seed, prompt),
        prompt_tokens: prompt.bytes().map(u32::from).collect(),
    }
}

/// A goal row: id, then priority and budget.
pub(crate) type Row = (u64, (i64, u64));

/// Every goal row as of `txn`.
pub(crate) fn dump_in(txn: &redb::ReadTransaction) -> Result<Vec<Row>, JournalError> {
    dump_table(txn, GOALS, |k, v| (k, v))
}

/// Make the goals table in `txn` hold exactly `rows`.
pub(crate) fn replace_in(txn: &redb::WriteTransaction, rows: &[Row]) -> Result<(), JournalError> {
    txn.delete_table(GOALS).map_err(storage)?;
    let mut table = txn.open_table(GOALS).map_err(storage)?;
    for (id, row) in rows {
        table.insert(*id, *row).map_err(storage)?;
    }
    Ok(())
}

/// Add the stream of goal `start` and row in `txn` under the next free id. The stream is written
/// first, so a refusal leaves no row behind.
pub(crate) fn create_in(
    txn: &redb::WriteTransaction,
    journal: &Journal,
    priority: i64,
    budget: u64,
    start: &Record,
) -> Result<u64, JournalError> {
    let mut table = txn.open_table(GOALS).map_err(storage)?;
    let id = table
        .last()
        .map_err(storage)?
        .map_or(1, |(key, _)| key.value() + 1);
    journal.append_in(txn, id, 0, start)?;
    table.insert(id, (priority, budget)).map_err(storage)?;
    Ok(id)
}

/// End goal `id` in `txn`, taking over its lease so a running worker is fenced out. Returns
/// false, writing nothing, when the goal has ended, is corrupt or does not exist.
pub(crate) fn cancel_in(
    txn: &redb::WriteTransaction,
    journal: &Journal,
    id: u64,
) -> Result<bool, JournalError> {
    // The transaction holds the writer, so the read sees the latest committed state.
    let seq = match journal.read(id) {
        Ok(records) if records.last().is_some_and(|last| !last.ends_stream()) => {
            records.len() as u64
        }
        Ok(_) | Err(JournalError::Corrupt { .. }) => return Ok(false),
        Err(e) => return Err(e),
    };
    lease::claim_in(txn, id, None)?;
    journal.append_in(txn, id, seq, &Record::Cancelled)?;
    Ok(true)
}

/// What a node holds of one stream.
#[derive(Debug, PartialEq, Eq)]
pub enum Holds {
    /// The stream's records, not dropped yet or never sealed.
    Full,
    /// Only fragment `index` of a stream of `len` bytes, split into `data` plus `parity`.
    Fragment {
        index: usize,
        len: usize,
        data: usize,
        parity: usize,
    },
    /// Sealed, its records dropped, and no valid fragment of its own.
    None,
}

/// Shared handle to the goals of one database.
#[derive(Clone)]
pub struct Goals(Arc<Inner>);

fn snapshot_put_answer(answer: Response) -> Result<snapshots::PutOutcome, JournalError> {
    match answer {
        Response::SnapshotStored(meta) => Ok(snapshots::PutOutcome::Stored(meta)),
        Response::Refused(code) if code == "snapshot_exists" => Ok(snapshots::PutOutcome::Conflict),
        other => Err(JournalError::Storage(format!(
            "unexpected answer: {other:?}"
        ))),
    }
}

fn snapshot_remove_answer(answer: Response) -> Result<snapshots::RemoveOutcome, JournalError> {
    match answer {
        Response::SnapshotRemoved(meta) => Ok(snapshots::RemoveOutcome::Removed(meta)),
        Response::Refused(code) if code == "not_found" => Ok(snapshots::RemoveOutcome::Missing),
        other => Err(JournalError::Storage(format!(
            "unexpected answer: {other:?}"
        ))),
    }
}

impl Goals {
    /// Use `db` for goals, queueing every goal that has not ended. A goal whose
    /// stream fails verification is logged once and left out.
    /// Workers emit `rate` tokens per second.
    pub fn open(db: Arc<Database>, rate: NonZeroU32) -> Result<Self, JournalError> {
        Self::build(db, rate, None)
    }

    /// Like `open` for node `me` of a cluster: only goals assigned to `me` are queued, and goal
    /// commands go through Raft once `connect` has run. `store` tells this node's goals of the
    /// goals assigned to it and cancelled.
    pub fn open_in_cluster(
        db: Arc<Database>,
        rate: NonZeroU32,
        me: u64,
        store: &Store,
    ) -> Result<Self, JournalError> {
        let goals = Self::build(db, rate, Some(me))?;
        let weak = Arc::downgrade(&goals.0);
        store.on_goal_event(move |event| {
            if let Some(inner) = weak.upgrade() {
                Self(inner).on_event(&event);
            }
        });
        Ok(goals)
    }

    /// The `Assign` commands that hand every live goal without a live owner to the live member
    /// with the fewest goals, counting its own picks; ties go to the lowest id. A goal whose owner
    /// is not in `live` is moved with its current token, so a replayed plan changes nothing. Ended
    /// and corrupt goals are ignored.
    pub fn plan_assignments(&self, live: &[u64]) -> Result<Vec<Command>, JournalError> {
        let mut load: BTreeMap<u64, usize> = live.iter().map(|&m| (m, 0)).collect();
        let mut orphans = Vec::new();
        for task in self.0.journal.live_streams()? {
            let owner = lease::owner(&self.0.db, task)?;
            let declined = lease::declined(&self.0.db, task)?;
            match owner.filter(|node| !declined.contains(node)) {
                Some(node) if load.contains_key(&node) => *load.entry(node).or_default() += 1,
                _ => orphans.push((task, declined)),
            }
        }
        let mut plan = Vec::new();
        for (task, declined) in orphans {
            let pick = load.iter().filter(|(id, _)| !declined.contains(id));
            let Some((&node, _)) = pick.min_by_key(|&(&id, &n)| (n, id)) else {
                continue;
            };
            load.insert(node, load[&node] + 1);
            plan.push(Command::Assign {
                task,
                node,
                expect_token: lease::token(&self.0.db, task)?,
            });
        }
        Ok(plan)
    }

    /// How many tokens this node has generated so far, tokens it had to generate again included.
    pub fn generated_tokens(&self) -> u64 {
        self.0.generated.load(Ordering::Relaxed)
    }

    /// Send goal commands through `node`, whose fragment files are in `fragments`. Until then
    /// they answer `Unavailable`.
    pub fn connect(&self, node: Arc<Node>, fragments: PathBuf) {
        let _ = self.0.fragments.set(fragments);
        let _ = self.0.cluster.set(node);
    }

    /// The records of stream `id`. A sealed stream whose stored records were dropped is rebuilt
    /// from fragments, this node's and its peers', so the answer is the same either way.
    fn records(&self, id: u64) -> Result<Vec<Record>, JournalError> {
        let journal = &self.0.journal;
        let txn = journal.begin_read()?;
        let (seal, rows) = (seal_in(&txn, id)?, rows_in(&txn, id)?);
        let Some(seal) = seal.filter(|_| rows.is_empty()) else {
            return journal.read(id);
        };
        let unavailable =
            |reason: String| JournalError::FragmentsUnavailable { stream: id, reason };
        let (Some(node), Some(dir), Some(me)) =
            (self.0.cluster.get(), self.0.fragments.get(), self.0.me)
        else {
            return Err(unavailable("node is not connected".into()));
        };
        let found = node
            .handle()
            .block_on(sealing::gather(node, dir, me, id, &seal));
        let rows = crate::seal::decode(id, seal.len as u64, seal.data, seal.parity, &found)
            .map_err(|e| unavailable(e.to_string()))?;
        journal.read_rows(id, &rows)
    }

    /// What this node holds of stream `id`, or `None` when there is no such stream.
    pub fn holds(&self, id: u64) -> Result<Option<Holds>, JournalError> {
        if !self.0.journal.exists(id)? {
            return Ok(None);
        }
        let txn = self.0.journal.begin_read()?;
        let (seal, rows) = (seal_in(&txn, id)?, rows_in(&txn, id)?);
        let (Some(seal), true) = (seal, rows.is_empty()) else {
            return Ok(Some(Holds::Full));
        };
        let held = self
            .0
            .me
            .and_then(|me| seal.members.iter().position(|m| *m == me))
            .zip(self.0.fragments.get())
            .filter(|(index, dir)| sealing::local(dir, id, &seal, *index).is_some());
        Ok(Some(match held {
            Some((index, _)) => Holds::Fragment {
                index,
                len: seal.len,
                data: seal.data,
                parity: seal.parity,
            },
            None => Holds::None,
        }))
    }

    fn build(db: Arc<Database>, rate: NonZeroU32, me: Option<u64>) -> Result<Self, JournalError> {
        let journal = Journal::new(db.clone())?;
        let txn = db.begin_write().map_err(storage)?;
        txn.open_table(GOALS).map_err(storage)?;
        txn.open_table(SESSIONS).map_err(storage)?;
        txn.commit().map_err(storage)?;
        let goals = Self(Arc::new(Inner {
            db,
            journal,
            sched: Mutex::default(),
            wake: Condvar::new(),
            token_secs: 1.0 / f64::from(rate.get()),
            scripts: OnceLock::new(),
            engine: OnceLock::new(),
            me,
            cluster: OnceLock::new(),
            fragments: OnceLock::new(),
            generated: AtomicU64::new(0),
        }));
        goals.resync()?;
        Ok(goals)
    }

    /// Make the queue hold exactly the live goals that run here and are not already running.
    /// Sealed goals have ended, and their records may be dropped, so they are not read.
    fn resync(&self) -> Result<(), JournalError> {
        let mut queue = Vec::new();
        for goal in self.all()? {
            if self.0.journal.seal(goal.id)?.is_some() {
                continue;
            }
            match self.0.journal.read(goal.id) {
                Ok(records) if records.last().is_some_and(|last| !last.ends_stream()) => {
                    if self.mine(goal.id)? {
                        queue.push(goal);
                    }
                }
                Ok(_) => {}
                Err(e @ JournalError::Corrupt { .. }) => eprintln!("error: goal {}: {e}", goal.id),
                Err(e) => return Err(e),
            }
        }
        let mut sched = self.sched();
        queue.retain(|g| !sched.running.contains_key(&g.id));
        sched.queue = queue;
        self.0.wake.notify_all();
        Ok(())
    }

    fn all(&self) -> Result<Vec<Goal>, JournalError> {
        let txn = self.0.db.begin_read().map_err(storage)?;
        let table = txn.open_table(GOALS).map_err(storage)?;
        let mut goals = Vec::new();
        for entry in table.iter().map_err(storage)? {
            let (id, row) = entry.map_err(storage)?;
            goals.push(Goal {
                id: id.value(),
                priority: row.value().0,
                budget: row.value().1,
            });
        }
        Ok(goals)
    }

    fn sched(&self) -> MutexGuard<'_, Sched> {
        self.0.sched.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Whether this node runs goal `id`: always on a single node, else when it is assigned here.
    fn mine(&self, id: u64) -> Result<bool, JournalError> {
        Ok(self.0.me.is_none() || lease::owner(&self.0.db, id)? == self.0.me)
    }

    /// Queue goal `id` unless it is queued or running. Never proposes: it runs on the apply thread.
    fn on_event(&self, event: &GoalEvent) {
        match *event {
            GoalEvent::Assigned { task, node } if Some(node) == self.0.me => {
                let goal = self
                    .all()
                    .ok()
                    .and_then(|all| all.into_iter().find(|g| g.id == task));
                let mut sched = self.sched();
                if let Some(goal) = goal
                    && !sched.running.contains_key(&task)
                    && !sched.queue.iter().any(|g| g.id == task)
                {
                    sched.queue.push(goal);
                    self.0.wake.notify_one();
                }
            }
            GoalEvent::Cancelled { task } => self.sched().queue.retain(|g| g.id != task),
            GoalEvent::Installed => {
                if let Err(e) = self.resync() {
                    eprintln!("error: goal queue after snapshot install: {e}");
                }
            }
            GoalEvent::Assigned { .. } => {}
        }
    }

    /// Run `cmd` through Raft and wait for this node to apply it. A cluster that cannot answer
    /// now is `Unavailable`, and so is a node that has not been connected.
    fn propose(&self, cmd: Command) -> Result<Response, JournalError> {
        let node = self
            .0
            .cluster
            .get()
            .ok_or_else(|| JournalError::Unavailable("node is not connected".into()))?;
        match node.propose_blocking(cmd) {
            Ok(Ok(response)) => Ok(response),
            Ok(Err(e)) => Err(JournalError::Storage(e)),
            Err(e) => Err(JournalError::Unavailable(e.to_string())),
        }
    }

    /// Run script goals against `store` on `js`. Call it once, before the
    /// workers start; a script goal that runs earlier fails in memory only.
    pub fn enable_scripts(&self, store: Store, js: JsExecutor) {
        let _ = self.0.scripts.set((store, js));
    }

    /// Run goals on `engine` instead of the fake model. Call it once, before the workers start.
    pub fn set_engine(&self, engine: Engine) {
        let _ = self.0.engine.set(engine);
    }

    /// Create a goal and queue it. The caller validates the budget.
    pub fn create(&self, spec: GoalSpec) -> Result<u64, JournalError> {
        let start = self.start_record(&spec).map_err(JournalError::Storage)?;
        self.insert_goal(spec.priority, spec.budget, &start)
    }

    /// Create a goal from a start record made by `start_record`.
    pub fn create_from(
        &self,
        priority: i64,
        budget: u64,
        start: &Record,
    ) -> Result<u64, JournalError> {
        self.insert_goal(priority, budget, start)
    }

    /// The start record of `spec` on this node's model. `Err` says why the goal cannot be run.
    pub fn start_record(&self, spec: &GoalSpec) -> Result<Record, String> {
        let Some(Engine::Candle(candle)) = self.0.engine.get() else {
            return Ok(inference_start(spec.seed, &spec.prompt));
        };
        let prompt_tokens = candle.prompt_tokens(&spec.prompt)?;
        candle_start(candle, spec.seed, prompt_tokens, spec.budget)
    }

    /// The engine name and model hash a coding goal on this node records; `None` for a node with
    /// neither replies nor a model.
    fn code_engine(&self) -> Option<(&'static str, String)> {
        match self.0.engine.get() {
            Some(Engine::Replay { hash, .. }) => Some(("replay", hash.clone())),
            Some(Engine::Candle(c)) => Some(("candle", combined_hash(c))),
            _ => None,
        }
    }

    /// The text of a coding reply's tokens on this node's engine: UTF-8 bytes for replies, and for
    /// the model the answer after any `<think>` block.
    fn decode_reply(&self, tokens: &[u32]) -> String {
        match self.0.engine.get() {
            Some(Engine::Candle(c)) => final_text(&c.render(tokens, true)).to_string(),
            _ => String::from_utf8_lossy(&tokens.iter().map(|t| *t as u8).collect::<Vec<_>>())
                .into_owned(),
        }
    }

    /// The start record of a coding goal on this node's engine. `Err` says why it cannot run.
    pub fn code_start(&self, spec: CodeSpec) -> Result<Record, String> {
        let Some((engine, model_hash)) = self.code_engine() else {
            return Err("coding goals need MODEL.REPLIES or MODEL.PATH".into());
        };
        if spec.budget > CONTEXT {
            return Err(format!(
                "budget must fit in {CONTEXT} tokens, got {}",
                spec.budget
            ));
        }
        Ok(Record::CodeStart {
            task: spec.task,
            spec: spec.spec,
            max_iterations: spec.max_iterations,
            budget: spec.budget,
            seed: spec.seed,
            engine: engine.into(),
            model_hash,
            checker_hash: checker::hash(),
        })
    }

    /// Create a goal that runs `source` as the script `name`, and queue it.
    pub fn create_script(
        &self,
        priority: i64,
        name: String,
        source: String,
    ) -> Result<u64, JournalError> {
        self.insert_goal(priority, 0, &Record::ScriptStart { name, source })
    }

    fn insert_goal(&self, priority: i64, budget: u64, start: &Record) -> Result<u64, JournalError> {
        if self.0.me.is_some() {
            // The leader assigns it; nothing runs until then.
            return match self.propose(Command::CreateGoal {
                priority,
                budget,
                start: start.clone(),
            })? {
                Response::GoalCreated(id) => Ok(id),
                other => Err(JournalError::Storage(format!(
                    "unexpected answer: {other:?}"
                ))),
            };
        }
        let txn = self.0.db.begin_write().map_err(storage)?;
        let id = create_in(&txn, &self.0.journal, priority, budget, start)?;
        txn.commit().map_err(storage)?;
        self.enqueue(Goal {
            id,
            priority,
            budget,
        });
        Ok(id)
    }

    /// Queue a goal that was just made durable, and make room for it if it outranks a running one.
    fn enqueue(&self, goal: Goal) {
        self.sched().queue.push(goal);
        self.0.wake.notify_one();
        self.preempt();
    }

    /// Add an empty session and answer its id.
    pub fn create_session(&self) -> Result<u64, JournalError> {
        if self.0.me.is_some() {
            return match self.propose(Command::CreateSession)? {
                Response::SessionCreated(id) => Ok(id),
                other => Err(JournalError::Storage(format!(
                    "unexpected answer: {other:?}"
                ))),
            };
        }
        let txn = self.0.db.begin_write().map_err(storage)?;
        let id = sessions::create_in(&txn)?;
        txn.commit().map_err(storage)?;
        Ok(id)
    }

    /// The start record of a new turn on the candle engine: the earlier turns' prompts and final
    /// answers, then `prompt`, as tokens fixed now because applying a command cannot tokenize.
    /// `None` for a fake engine, a `/run` prompt, or a turn that is not the session's next.
    fn turn_start(
        &self,
        session: u64,
        turn: u64,
        prompt: &str,
    ) -> Result<Result<Option<Record>, String>, JournalError> {
        if let Some((task, spec)) = sessions::code_prompt(prompt) {
            if task.is_empty() {
                return Ok(Err("task must not be empty".into()));
            }
            return Ok(self
                .code_start(CodeSpec {
                    task: task.into(),
                    spec: spec.into(),
                    max_iterations: DEFAULT_ITERATIONS,
                    budget: DEFAULT_CODE_BUDGET,
                    seed: sessions::seed(session, turn),
                })
                .map(Some));
        }
        let Some(Engine::Candle(candle)) = self.0.engine.get() else {
            return Ok(Ok(None));
        };
        if sessions::script_key(prompt).is_some() {
            return Ok(Ok(None));
        }
        let Some(turns) = self.session(session)? else {
            return Ok(Ok(None));
        };
        if turns.len() as u64 != turn {
            return Ok(Ok(None));
        }
        let mut history = Vec::new();
        // A coding turn has no chat reply, so later plain turns do not see it.
        for earlier in turns
            .iter()
            .filter(|t| sessions::code_prompt(&t.prompt).is_none())
        {
            let output = self
                .status(earlier.goal)?
                .and_then(|status| status.output)
                .ok_or_else(|| {
                    JournalError::Storage(format!("goal {} has no output", earlier.goal))
                })?;
            history.push((earlier.prompt.clone(), final_text(&output).to_owned()));
        }
        let tokens = candle
            .chat_tokens(&history, prompt)
            .map_err(JournalError::Storage)?;
        Ok(candle_start(
            candle,
            sessions::seed(session, turn),
            tokens,
            sessions::TURN_BUDGET,
        )
        .map(Some))
    }

    /// Start turn `turn` of `session`. Only a new turn creates (and queues) a goal; a refusal
    /// or a resent turn writes nothing.
    pub fn start_turn(
        &self,
        session: u64,
        turn: u64,
        prompt: String,
    ) -> Result<TurnOutcome, JournalError> {
        let start = match self.turn_start(session, turn, &prompt)? {
            Ok(start) => start,
            Err(why) => return Ok(TurnOutcome::TooLong(why)),
        };
        if self.0.me.is_some() {
            return self.propose_turn(session, turn, prompt, start);
        }
        let txn = self.0.db.begin_write().map_err(storage)?;
        let outcome = sessions::start_turn_in(&txn, &self.0.journal, session, turn, prompt, start)?;
        if let TurnOutcome::New(id) = outcome {
            txn.commit().map_err(storage)?;
            self.enqueue(Goal {
                id,
                priority: 0,
                budget: sessions::TURN_BUDGET,
            });
        }
        Ok(outcome)
    }

    /// Start a turn through Raft. The leader assigns a new turn's goal; a resend through any node
    /// answers the same one, so a new turn and a recorded one both come back as `Existing`.
    fn propose_turn(
        &self,
        session: u64,
        turn: u64,
        prompt: String,
        start: Option<Record>,
    ) -> Result<TurnOutcome, JournalError> {
        match self.propose(Command::StartTurn {
            session,
            turn,
            prompt,
            start,
        })? {
            Response::TurnStarted(goal) => Ok(TurnOutcome::Existing(goal)),
            Response::Refused(code) => match code.as_str() {
                "turn_conflict" => Ok(TurnOutcome::Conflict),
                "not_found" => Ok(TurnOutcome::NotFound),
                "unknown_script" => Ok(TurnOutcome::UnknownScript),
                other => Err(JournalError::Storage(format!(
                    "unexpected refusal: {other}"
                ))),
            },
            other => Err(JournalError::Storage(format!(
                "unexpected answer: {other:?}"
            ))),
        }
    }

    /// The turns of `session`, or `None` when there is no such session.
    pub fn session(&self, id: u64) -> Result<Option<Vec<Turn>>, JournalError> {
        sessions::read_in(&self.0.db.begin_read().map_err(storage)?, id)
    }

    /// The status of goal `id`, or `None` when there is no such goal.
    pub fn status(&self, id: u64) -> Result<Option<GoalStatus>, JournalError> {
        // Read the flags before the stream: the other order can report a goal
        // that finished in between as queued.
        let node = if self.0.me.is_some() {
            lease::owner(&self.0.db, id)?
        } else {
            None
        };
        let (running, failed) = {
            let sched = self.sched();
            (
                // Assigned elsewhere and not ended: running there.
                sched.running.contains_key(&id) || node.is_some_and(|n| Some(n) != self.0.me),
                sched.failures.contains_key(&id),
            )
        };
        let records = match self.records(id) {
            Ok(records) => records,
            Err(JournalError::Corrupt { .. }) => {
                return Ok(Some(GoalStatus {
                    status: "failed",
                    output: None,
                    error: Some("journal_corrupt"),
                    reason: None,
                    node,
                    code: None,
                }));
            }
            Err(e) => return Err(e),
        };
        let progress = records.len() > 1;
        let cancelled = matches!(records.last(), Some(Record::Cancelled));
        let code = code::view(&records, &|t| self.decode_reply(t))
            .map(|view| code_with_commit(&records, view));
        let (status, error, output, reason) = match records.last() {
            Some(Record::CodeEnd { outcome }) if outcome == "commit_conflict" => {
                ("failed", Some("commit_conflict"), None, None)
            }
            Some(Record::CodeEnd { .. }) => ("done", None, None, None),
            _ if code.is_some() => {
                let (status, error) = flags(cancelled, running, failed, false, progress);
                (status, error, None, None)
            }
            Some(Record::ScriptEnd { outcome: Ok(value) }) => {
                ("done", None, Some(value.clone()), None)
            }
            Some(Record::ScriptEnd { outcome: Err(f) }) => ("failed", Some(f.code()), None, None),
            _ if matches!(records.first(), Some(Record::ScriptStart { .. })) => {
                let (status, error) = flags(cancelled, running, failed, false, progress);
                (status, error, None, None)
            }
            _ => {
                let Some(state) = Journal::rebuild(id, records)? else {
                    return Ok(None);
                };
                let (status, error) =
                    flags(cancelled, running, failed, state.ended.is_some(), progress);
                let output = self.render(&state);
                (status, error, output, state.ended.filter(|_| !cancelled))
            }
        };
        Ok(Some(GoalStatus {
            status,
            output,
            error,
            reason,
            node,
            code,
        }))
    }

    /// The commit id `repository`'s `refs/heads/main` names, or `None` when absent.
    pub fn git_head(&self, repository: &str) -> Result<Option<String>, JournalError> {
        git::head(&self.0.db, repository)
    }

    /// The compressed loose object `id` of `repository`, or `None` when absent.
    pub fn git_object(&self, repository: &str, id: &str) -> Result<Option<Vec<u8>>, JournalError> {
        git::object(&self.0.db, repository, id)
    }

    /// Store snapshot `name` with the validated `bundle`: identical bytes are idempotent and
    /// different bytes under an existing name are a conflict.
    pub fn snapshot_put(
        &self,
        name: &str,
        bundle: &[u8],
    ) -> Result<snapshots::PutOutcome, JournalError> {
        if self.0.me.is_some() {
            return self.cluster_snapshot_put(name, bundle);
        }
        self.local_snapshot_put(name, bundle)
    }

    fn cluster_snapshot_put(
        &self,
        name: &str,
        bundle: &[u8],
    ) -> Result<snapshots::PutOutcome, JournalError> {
        let encoded = snapshots::encode_bundle(bundle);
        let answer = self.propose(Command::PutSnapshot {
            name: name.to_owned(),
            bundle: encoded,
        })?;
        snapshot_put_answer(answer)
    }

    fn local_snapshot_put(
        &self,
        name: &str,
        bundle: &[u8],
    ) -> Result<snapshots::PutOutcome, JournalError> {
        let txn = self.0.db.begin_write().map_err(storage)?;
        match snapshots::put_in(&txn, name, bundle)? {
            snapshots::PutOutcome::Stored(meta) => {
                txn.commit().map_err(storage)?;
                Ok(snapshots::PutOutcome::Stored(meta))
            }
            snapshots::PutOutcome::Conflict => Ok(snapshots::PutOutcome::Conflict),
        }
    }

    /// Remove snapshot `name`.
    pub fn snapshot_remove(&self, name: &str) -> Result<snapshots::RemoveOutcome, JournalError> {
        if self.0.me.is_some() {
            return self.cluster_snapshot_remove(name);
        }
        self.local_snapshot_remove(name)
    }

    fn cluster_snapshot_remove(
        &self,
        name: &str,
    ) -> Result<snapshots::RemoveOutcome, JournalError> {
        let answer = self.propose(Command::RemoveSnapshot {
            name: name.to_owned(),
        })?;
        snapshot_remove_answer(answer)
    }

    fn local_snapshot_remove(&self, name: &str) -> Result<snapshots::RemoveOutcome, JournalError> {
        let txn = self.0.db.begin_write().map_err(storage)?;
        match snapshots::remove_in(&txn, name)? {
            Some(meta) => {
                txn.commit().map_err(storage)?;
                Ok(snapshots::RemoveOutcome::Removed(meta))
            }
            None => Ok(snapshots::RemoveOutcome::Missing),
        }
    }

    /// Metadata of snapshot `name`, or `None` when absent.
    pub fn snapshot_meta(
        &self,
        name: &str,
    ) -> Result<Option<snapshots::SnapshotMeta>, JournalError> {
        snapshots::meta(&self.0.db, name)
    }

    /// Bundle bytes of snapshot `name`, or `None` when absent.
    pub fn snapshot_bundle(&self, name: &str) -> Result<Option<Vec<u8>>, JournalError> {
        snapshots::bundle(&self.0.db, name)
    }

    /// Every snapshot's metadata, sorted by name.
    pub fn snapshot_list(&self) -> Result<Vec<snapshots::SnapshotMeta>, JournalError> {
        snapshots::list(&self.0.db)
    }

    /// The text of a generation's committed tokens, or `None` when this node lacks its model.
    fn render(&self, state: &ThinkingState) -> Option<String> {
        if state.engine != "candle" {
            return Some(FakeModel.render(&state.tokens));
        }
        match self.0.engine.get() {
            Some(Engine::Candle(c)) => Some(c.render(&state.tokens, state.ended.is_some())),
            _ => None,
        }
    }

    /// End goal `id` durably. The cancel takes over the goal's lease and writes
    /// the end record in one transaction, so a worker cannot claim in between
    /// and its next commit is refused. A goal that has already ended, or whose
    /// stream is corrupt, is left as it is. Returns the goal's status.
    pub fn cancel(&self, id: u64) -> Result<Option<GoalStatus>, JournalError> {
        if self.0.me.is_some() {
            self.propose(Command::CancelGoal { id })?;
            return self.status(id);
        }
        let txn = self.0.db.begin_write().map_err(storage)?;
        if cancel_in(&txn, &self.0.journal, id)? {
            txn.commit().map_err(storage)?;
            self.sched().queue.retain(|g| g.id != id);
        }
        self.status(id)
    }

    /// Commit the next batch of `goal` in one transaction, under `fence`. Returns whether the
    /// goal has ended; a stale fence is refused as `Fenced` and commits nothing.
    pub fn step(&self, goal: &Goal, fence: &Fence) -> Result<bool, JournalError> {
        self.step_with(goal, fence, &mut None)
    }

    /// `step`, keeping a candle goal's decoding state in `generation` between calls of one drive.
    fn step_with<'a>(
        &'a self,
        goal: &Goal,
        fence: &Fence,
        generation: &mut Option<Generation<'a>>,
    ) -> Result<bool, JournalError> {
        let records = self.0.journal.read(goal.id)?;
        if matches!(records.first(), Some(Record::CodeStart { .. })) {
            let result = self.step_code(goal, fence, &records, generation);
            if result.is_err() {
                *generation = None;
            }
            return result;
        }
        let state = Journal::rebuild(goal.id, records)?
            .ok_or_else(|| JournalError::Storage(format!("goal {} has no stream", goal.id)))?;
        if state.ended.is_some() {
            return Ok(true);
        }
        if state.engine != "candle" {
            return self.step_fake(goal, fence, state);
        }
        let result = self.step_candle(goal, fence, &state, generation);
        if result.is_err() {
            // Whatever failed, the committed stream is the truth: rebuild from it on retry.
            *generation = None;
        }
        result
    }

    /// The next step of a coding goal, derived from its committed records and committed in one
    /// write: a model call, a batch of its reply, a check, a run, or the end.
    fn step_code<'a>(
        &'a self,
        goal: &Goal,
        fence: &Fence,
        records: &[Record],
        generation: &mut Option<Generation<'a>>,
    ) -> Result<bool, JournalError> {
        let state = code::fold(records, &|t| self.decode_reply(t))
            .ok_or_else(|| JournalError::Storage("not a code goal".into()))?;
        if state.next == code::Next::End(code::Outcome::Success) {
            return self.commit_code_success(goal, fence, records, &state);
        }
        let modelled = match self.0.engine.get() {
            Some(Engine::Replay { replies, .. }) => state.step(replies, BATCH as usize),
            Some(Engine::Candle(candle)) => {
                self.candle_code_step(candle, records, &state, generation)?
            }
            _ => return Err(JournalError::Storage("this node has no model".into())),
        };
        let next = match (modelled, &state.next) {
            (Some(next), _) => next,
            (None, code::Next::Check(files)) => {
                let found =
                    checker::check(files).map_err(|e| JournalError::Storage(e.to_string()))?;
                vec![Record::Check {
                    diagnostics: found.diagnostics,
                    js: found.js,
                }]
            }
            (None, code::Next::Run(js)) => {
                let seed = run_seed(code_seed(records), state.iterations.len() as u32);
                vec![Record::Run(sandbox::run(js, seed, SANDBOX_TIMEOUT))]
            }
            (None, _) => return Ok(true),
        };
        let count: u64 = next
            .iter()
            .map(|r| match r {
                Record::Tokens { tokens, .. } => tokens.len() as u64,
                _ => 0,
            })
            .sum();
        std::thread::sleep(Duration::from_secs_f64(count as f64 * self.0.token_secs));
        let more = self.commit_records(goal.id, fence, records.len() as u64, next)?;
        self.0.generated.fetch_add(count, Ordering::Relaxed);
        Ok(more)
    }

    /// The commit records of a passing coding goal: intent, idempotent repository action, result
    /// and the end, each after the one before it is committed.
    fn commit_code_success(
        &self,
        goal: &Goal,
        fence: &Fence,
        records: &[Record],
        state: &code::Loop,
    ) -> Result<bool, JournalError> {
        let seq = records.len() as u64;
        if matches!(records.last(), Some(Record::CodeEnd { .. })) {
            return Ok(true);
        }
        if records
            .iter()
            .any(|record| matches!(record, Record::CommitResult { .. }))
        {
            return self.commit_records(
                goal.id,
                fence,
                seq,
                vec![Record::CodeEnd {
                    outcome: "success".into(),
                }],
            );
        }
        let intent = records.iter().find_map(|record| match record {
            Record::CommitIntent {
                repository,
                commit,
                files,
            } => Some((repository, commit, files)),
            _ => None,
        });
        let (repository, commit, files) = match intent {
            Some((repository, commit, files)) => {
                (repository.clone(), commit.clone(), files.clone())
            }
            None => {
                let files = state.final_files().to_vec();
                let plan =
                    git::build(goal.id, state.task(), &files).map_err(JournalError::Storage)?;
                let record = Record::CommitIntent {
                    repository: plan.repository,
                    commit: plan.commit,
                    files,
                };
                let more = self.commit_records(goal.id, fence, seq, vec![record])?;
                fault_exit("git_after_intent");
                return Ok(more);
            }
        };
        let plan = git::build(goal.id, state.task(), &files).map_err(JournalError::Storage)?;
        if plan.repository != repository || plan.commit != commit {
            return self.commit_records(
                goal.id,
                fence,
                seq,
                vec![Record::CodeEnd {
                    outcome: "commit_conflict".into(),
                }],
            );
        }
        if fault("git_conflict")
            || self.write_repo(&repository, &commit, &plan.objects)? == git::Written::Conflict
        {
            return self.commit_records(
                goal.id,
                fence,
                seq,
                vec![Record::CodeEnd {
                    outcome: "commit_conflict".into(),
                }],
            );
        }
        fault_exit("git_after_action");
        let mut more = vec![Record::CommitResult { repository, commit }];
        more.push(Record::CodeEnd {
            outcome: "success".into(),
        });
        self.commit_records(goal.id, fence, seq, more)
    }

    /// Carry out the idempotent repository action, directly or through Raft.
    fn write_repo(
        &self,
        repository: &str,
        commit: &str,
        objects: &[(String, Vec<u8>)],
    ) -> Result<git::Written, JournalError> {
        if self.0.me.is_some() {
            return match self.propose(Command::CommitRepo {
                repository: repository.to_owned(),
                commit: commit.to_owned(),
                objects: objects.to_vec(),
            })? {
                Response::RepoCommitted => Ok(git::Written::Ok),
                Response::Refused(code) if code == "commit_conflict" => Ok(git::Written::Conflict),
                Response::Refused(code) => Err(JournalError::Unavailable(code)),
                other => Err(JournalError::Storage(format!(
                    "unexpected answer: {other:?}"
                ))),
            };
        }
        let txn = self.0.db.begin_write().map_err(storage)?;
        match git::write_in(&txn, repository, commit, objects)? {
            written @ git::Written::Ok => {
                txn.commit().map_err(storage)?;
                Ok(written)
            }
            written @ git::Written::Conflict => Ok(written),
        }
    }

    /// The records of a coding goal's next model step on the candle engine: a model call with its
    /// prompt tokens, a batch of the open reply sampled from `generation`, or the end. `None`
    /// for a check, a run or a finished stream.
    fn candle_code_step<'a>(
        &'a self,
        candle: &'a Candle,
        records: &[Record],
        state: &code::Loop,
        generation: &mut Option<Generation<'a>>,
    ) -> Result<Option<Vec<Record>>, JournalError> {
        match &state.next {
            code::Next::Call {
                iteration,
                attempt,
                prompt,
            } => {
                *generation = None;
                let prompt_tokens = candle.encode(prompt).map_err(JournalError::Storage)?;
                if prompt_tokens.len() as u64 + state.budget > CONTEXT {
                    // With no canned replies, a call is the end of the goal: llm_error.
                    return Ok(state.step(&[], 0));
                }
                Ok(Some(vec![Record::ReplyStart {
                    iteration: *iteration,
                    attempt: *attempt,
                    prompt: prompt.clone(),
                    prompt_tokens,
                }]))
            }
            code::Next::Generate => self
                .candle_code_batch(candle, records, state, generation)
                .map(Some),
            _ => Ok(state.step(&[], 0)),
        }
    }

    /// The records of the open reply's next batch, sampled from `generation` (opened from the
    /// committed records when it is not live).
    fn candle_code_batch<'a>(
        &'a self,
        candle: &'a Candle,
        records: &[Record],
        state: &code::Loop,
        generation: &mut Option<Generation<'a>>,
    ) -> Result<Vec<Record>, JournalError> {
        let live = match generation {
            Some(live) => live,
            None => {
                let open = records.iter().rev().find_map(|r| match r {
                    Record::ReplyStart { prompt_tokens, .. } => Some(prompt_tokens),
                    _ => None,
                });
                let committed = state.iterations.last().map_or(&[][..], |i| &i.reply);
                let seed = run_seed(code_seed(records), state.calls as u32);
                let made =
                    Generation::new(candle, seed, open.map_or(&[][..], Vec::as_slice), committed)
                        .map_err(JournalError::Storage)?;
                generation.insert(made)
            }
        };
        let room = (state.budget as usize).saturating_sub(state.open);
        let mut tokens = Vec::new();
        let mut eos = false;
        while tokens.len() < room.min(BATCH as usize) && !eos {
            let token = live.next_token().map_err(JournalError::Storage)?;
            tokens.push(token);
            eos = candle.is_eos(token);
        }
        let ends = eos || tokens.len() == room;
        let reason = if eos { "eos" } else { "budget" };
        let mut next = vec![Record::Tokens {
            tokens,
            rng_state: Vec::new(),
        }];
        if ends {
            *generation = None;
            next.push(Record::ReplyEnd {
                reason: reason.into(),
            });
        }
        Ok(next)
    }

    /// The next batch of a fake-model goal, after the time the model needs for it.
    fn step_fake(
        &self,
        goal: &Goal,
        fence: &Fence,
        state: ThinkingState,
    ) -> Result<bool, JournalError> {
        let done = state.tokens.len() as u64;
        let count = BATCH.min(goal.budget.saturating_sub(done));
        let mut rng = state.rng_state.clone();
        let mut tokens = Vec::new();
        for _ in 0..count {
            let (token, next) = FakeModel.step(&rng);
            tokens.push(token);
            rng = next;
        }
        self.0.generated.fetch_add(count, Ordering::Relaxed);
        let finished = done + count >= goal.budget;
        std::thread::sleep(Duration::from_secs_f64(count as f64 * self.0.token_secs));
        let end = finished.then_some("budget");
        self.commit(goal, fence, &state, tokens, rng, end)
    }

    /// The next batch of a candle goal: sample up to `BATCH` tokens, stopping at eos or the budget.
    fn step_candle<'a>(
        &'a self,
        goal: &Goal,
        fence: &Fence,
        state: &ThinkingState,
        generation: &mut Option<Generation<'a>>,
    ) -> Result<bool, JournalError> {
        let Some(Engine::Candle(candle)) = self.0.engine.get() else {
            return Err(JournalError::Storage("this node has no model".into()));
        };
        let live = match generation {
            Some(live) => live,
            None => {
                let seed = serde_json::from_str::<serde_json::Value>(&state.sampler)
                    .ok()
                    .and_then(|v| v["seed"].as_u64())
                    .ok_or_else(|| JournalError::Storage("unreadable sampler".into()))?;
                let made = Generation::new(candle, seed, &state.prompt_tokens, &state.tokens)
                    .map_err(JournalError::Storage)?;
                generation.insert(made)
            }
        };
        let done = state.tokens.len() as u64;
        let count = BATCH.min(goal.budget.saturating_sub(done));
        let mut tokens = Vec::new();
        let mut end = None;
        while (tokens.len() as u64) < count && end.is_none() {
            let token = live.next_token().map_err(JournalError::Storage)?;
            self.0.generated.fetch_add(1, Ordering::Relaxed);
            tokens.push(token);
            end = candle.is_eos(token).then_some("eos");
        }
        let end = end.or((done + tokens.len() as u64 >= goal.budget).then_some("budget"));
        self.commit(goal, fence, state, tokens, Vec::new(), end)
    }

    /// Commit `tokens`, and the end of the goal when `end` says why it ended, in one write.
    fn commit(
        &self,
        goal: &Goal,
        fence: &Fence,
        state: &ThinkingState,
        tokens: Vec<u32>,
        rng_state: Vec<u8>,
        end: Option<&str>,
    ) -> Result<bool, JournalError> {
        let mut records = vec![Record::Tokens { tokens, rng_state }];
        records.extend(end.map(|reason| Record::InferenceEnd {
            reason: reason.into(),
        }));
        self.commit_records(goal.id, fence, state.next_seq, records)
    }

    /// Commit `records` from `seq` on in one write under `fence`; returns whether the stream has
    /// ended.
    fn commit_records(
        &self,
        id: u64,
        fence: &Fence,
        seq: u64,
        records: Vec<Record>,
    ) -> Result<bool, JournalError> {
        if self.0.me.is_some() {
            return self.append(id, fence, seq, records);
        }
        let txn = self.0.db.begin_write().map_err(storage)?;
        lease::check_in(&txn, fence)?;
        for (seq, record) in (seq..).zip(&records) {
            self.0.journal.append_in(&txn, id, seq, record)?;
        }
        txn.commit().map_err(storage)?;
        Ok(records.last().is_some_and(Record::ends_stream))
    }

    /// Append `records` through Raft under `fence`; returns whether the goal had ended or now has.
    fn append(
        &self,
        id: u64,
        fence: &Fence,
        seq: u64,
        records: Vec<Record>,
    ) -> Result<bool, JournalError> {
        let ends = records.last().is_some_and(Record::ends_stream);
        match self.propose(Command::Append {
            task: id,
            token: fence.token,
            seq,
            records,
        })? {
            Response::Appended => Ok(ends),
            Response::Fenced {
                task,
                held,
                current,
            } => Err(JournalError::Fenced {
                task,
                held,
                current,
            }),
            // This node's copy was behind; the caller reads again and retries.
            Response::Refused(code) => Err(JournalError::Unavailable(code)),
            other => Err(JournalError::Storage(format!(
                "unexpected answer: {other:?}"
            ))),
        }
    }

    /// When every worker is busy and a queued goal outranks the lowest running
    /// one, take over that goal's lease. Its worker's next commit is then
    /// refused as fenced, so it stops, and `run` queues the goal again. A
    /// failed claim is logged only: the queued goal is already durable.
    fn preempt(&self) {
        let victim = {
            let sched = self.sched();
            let queued = sched.queue.iter().map(|g| g.priority).max();
            let lowest = sched.running.iter().min_by_key(|&(_, &p)| p);
            match (queued, lowest) {
                (Some(q), Some((&id, &p))) if sched.running.len() >= sched.workers && q > p => {
                    Some(id)
                }
                _ => None,
            }
        };
        if let Some(id) = victim
            && let Err(e) = lease::claim(&self.0.db, id)
        {
            eprintln!("error: goal {id}: {e}");
        }
    }

    fn take(sched: &mut Sched) -> Option<Goal> {
        let next = (0..sched.queue.len())
            .max_by_key(|&i| (sched.queue[i].priority, Reverse(sched.queue[i].id)))?;
        let goal = sched.queue.remove(next);
        sched.running.insert(goal.id, goal.priority);
        Some(goal)
    }

    /// The journal the goals write to.
    pub fn journal(&self) -> &Journal {
        &self.0.journal
    }

    /// Take the next queued goal and mark it running. Pair it with `run`.
    pub fn next_goal(&self) -> Option<Goal> {
        Self::take(&mut self.sched())
    }

    /// Start `workers` threads that run queued goals for the life of the
    /// process. There is no shutdown: the threads end with the process.
    pub fn start_workers(&self, workers: NonZeroUsize) {
        self.sched().workers = workers.get();
        for _ in 0..workers.get() {
            let goals = self.clone();
            std::thread::spawn(move || {
                loop {
                    let mut sched = goals.sched();
                    let goal = loop {
                        if let Some(goal) = Self::take(&mut sched) {
                            break goal;
                        }
                        sched = goals
                            .0
                            .wake
                            .wait(sched)
                            .unwrap_or_else(PoisonError::into_inner);
                    };
                    drop(sched);
                    goals.run(goal);
                }
            });
        }
    }

    /// Run the script of `goal` against its op log, then end its stream with
    /// the outcome. A fenced stop ends nothing: the new holder carries on. A
    /// host failure is a storage error, so the goal resumes on the next start.
    fn run_script(
        &self,
        goal: &Goal,
        fence: Fence,
        name: &str,
        source: &str,
        records: &[Record],
    ) -> Result<(), JournalError> {
        let Some((store, js)) = self.0.scripts.get() else {
            return Err(JournalError::Storage("scripts are not enabled".into()));
        };
        let mut log = OpLog::new(self.0.db.clone(), self.0.journal.clone(), fence, records);
        if self.0.me.is_some() {
            let goals = self.clone();
            log = log.in_cluster(Arc::new(move |cmd| goals.propose(cmd)));
        }
        let log = Arc::new(log);
        let result = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .map_err(|e| JournalError::Storage(e.to_string()))?
            .block_on(js.execute_logged(
                store.clone(),
                name.to_owned(),
                source.to_owned(),
                log.clone(),
            ));
        let outcome = match (log.stopped(), result) {
            (Some(LogStop::Fenced), _) => return Ok(()),
            (Some(LogStop::Diverged), _) => Err(ScriptFailure::ReplayDiverged),
            (Some(LogStop::Unavailable), _) => {
                return Err(JournalError::Unavailable("op not committed".into()));
            }
            (None, Err(ExecError::Internal(e))) => return Err(JournalError::Storage(e)),
            (None, Err(ExecError::Unavailable)) => {
                return Err(JournalError::Storage(ExecError::Unavailable.to_string()));
            }
            (None, Err(ExecError::Timeout { .. })) => Err(ScriptFailure::JsTimeout),
            (None, Err(ExecError::HeapLimit { .. })) => Err(ScriptFailure::JsHeapLimit),
            (None, Ok(_) | Err(ExecError::Script { .. } | ExecError::DepthLimit { .. }))
                if !log.fully_replayed() =>
            {
                eprintln!("error: goal {}: the script does not match its log", goal.id);
                Err(ScriptFailure::ReplayDiverged)
            }
            (None, Ok(value)) => Ok(value),
            (None, Err(_)) => Err(ScriptFailure::JsError),
        };
        log.end(outcome)
    }

    /// Run `f` until the cluster can answer: wait out `Unavailable` and try again. Before each
    /// retry this node waits until it has applied everything committed, so `f` does not redo a
    /// write whose answer was lost. While there is no quorum, it keeps waiting.
    fn retry<T>(&self, mut f: impl FnMut() -> Result<T, JournalError>) -> Result<T, JournalError> {
        loop {
            match f() {
                Err(JournalError::Unavailable(_)) => {
                    std::thread::sleep(RETRY_PAUSE);
                    if let Some(node) = self.0.cluster.get() {
                        while node.handle().block_on(node.read_barrier()).is_err() {
                            std::thread::sleep(RETRY_PAUSE);
                        }
                    }
                }
                done => return done,
            }
        }
    }

    /// Run `goal` on node `me`: claim it through Raft, then step it until it ends. A cluster that
    /// cannot answer, or a copy that lags, is waited out and retried from the committed state.
    fn drive_cluster(&self, goal: &Goal, me: u64) -> Result<(), JournalError> {
        let records = self.0.journal.read(goal.id)?;
        if records.last().is_some_and(Record::ends_stream) {
            return Ok(());
        }
        let claim = Command::Claim {
            task: goal.id,
            node: me,
        };
        let fence = match self.retry(|| self.propose(claim.clone()))? {
            Response::Claimed { token } => Fence {
                task: goal.id,
                token,
            },
            Response::Refused(_) => return Ok(()),
            other => {
                return Err(JournalError::Storage(format!(
                    "unexpected answer: {other:?}"
                )));
            }
        };
        if matches!(records.first(), Some(Record::ScriptStart { .. })) {
            // Each try replays the committed log, which a failed commit may have extended.
            return self.retry(|| {
                let records = self.0.journal.read(goal.id)?;
                match records.first() {
                    Some(Record::ScriptStart { name, source }) => {
                        self.run_script(goal, fence.clone(), name, source, &records)
                    }
                    _ => Ok(()),
                }
            });
        }
        let mut generation = None;
        while !self.retry(|| self.step_with(goal, &fence, &mut generation))? {}
        Ok(())
    }

    fn drive(&self, goal: &Goal) -> Result<(), JournalError> {
        if let Some(me) = self.0.me {
            return self.drive_cluster(goal, me);
        }
        let fence = lease::claim(&self.0.db, goal.id)?;
        // A takeover between `take` and this claim was just overwritten.
        self.preempt();
        let records = self.0.journal.read(goal.id)?;
        if records.last().is_some_and(Record::ends_stream) {
            return Ok(());
        }
        if let Some(Record::ScriptStart { name, source }) = records.first() {
            return self.run_script(goal, fence, name, source, &records);
        }
        let mut generation = None;
        while !self.step_with(goal, &fence, &mut generation)? {}
        Ok(())
    }

    /// Whether this node can run goal `id`: a candle goal needs this node's candle model and
    /// tokenizer to be the ones it started on.
    fn runnable(&self, id: u64) -> Result<bool, JournalError> {
        Ok(match self.0.journal.read(id)?.first() {
            Some(Record::InferenceStart {
                engine,
                model_hash,
                tokenizer_hash,
                ..
            }) if engine == "candle" => matches!(
                self.0.engine.get(),
                Some(Engine::Candle(c))
                    if c.model_hash == *model_hash && c.tokenizer_hash == *tokenizer_hash
            ),
            Some(Record::CodeStart {
                engine,
                model_hash,
                checker_hash,
                ..
            }) => {
                *checker_hash == checker::hash()
                    && self
                        .code_engine()
                        .is_some_and(|(name, hash)| name == engine && hash == *model_hash)
            }
            _ => true,
        })
    }

    /// Claim `goal`, then step it until it ends. A worker whose lease was taken
    /// over stops quietly, and the goal is queued again, paused. A storage
    /// failure is logged once and kept in memory only, so the goal resumes on
    /// the next start.
    pub fn run(&self, goal: Goal) {
        let requeue = match self.runnable(goal.id) {
            Ok(true) => match self.drive(&goal) {
                Err(e) if !matches!(e, JournalError::Fenced { .. }) => Err(e),
                _ => self.0.journal.read(goal.id).and_then(|records| {
                    // Queue it again only while it is live and still assigned here.
                    if records.last().is_some_and(|last| !last.ends_stream()) {
                        self.mine(goal.id)
                    } else {
                        Ok(false)
                    }
                }),
            },
            // Not claimed or queued: tell the cluster this node cannot run it, so the plan
            // moves it to a node with the model. A refused decline changes nothing.
            Ok(false) => {
                if let Some(me) = self.0.me {
                    let _ = self.retry(|| {
                        self.propose(Command::Decline {
                            task: goal.id,
                            node: me,
                        })
                    });
                }
                Ok(false)
            }
            Err(e) => Err(e),
        };
        let mut sched = self.sched();
        sched.running.remove(&goal.id);
        match requeue {
            Ok(true) => {
                sched.queue.push(goal);
                self.0.wake.notify_one();
            }
            Ok(false) => {}
            Err(e) => {
                eprintln!("error: goal {}: {e}", goal.id);
                sched.failures.insert(goal.id, e.to_string());
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::storage::{TempDir, open};
    use std::path::Path;

    const FAST: NonZeroU32 = NonZeroU32::new(1_000_000).unwrap();
    const HEADS: TableDefinition<u64, &[u8]> = TableDefinition::new("journal_heads");
    const RECORDS: TableDefinition<(u64, u64), &[u8]> = TableDefinition::new("journal_records");

    fn spec(budget: u64, seed: u64) -> GoalSpec {
        GoalSpec {
            priority: 0,
            budget,
            seed,
            prompt: "hello".into(),
        }
    }

    fn assign_to(db: &Database, task: u64, node: u64) {
        let txn = db.begin_write().unwrap();
        lease::claim_in(&txn, task, Some(node)).unwrap();
        txn.commit().unwrap();
    }

    fn picks(plan: Vec<Command>) -> Vec<(u64, u64)> {
        plan.into_iter()
            .map(|c| match c {
                Command::Assign {
                    task,
                    node,
                    expect_token: 0,
                } => (task, node),
                other => panic!("{other:?}"),
            })
            .collect()
    }

    #[test]
    fn plan_moves_goals_of_a_lost_node_to_the_least_loaded_live_node() {
        let dir = TempDir::new();
        let db = open(&dir.path().join("db")).unwrap();
        let goals = Goals::open(db.clone(), FAST).unwrap();
        for seed in 0..4 {
            goals.create(spec(5, seed)).unwrap();
        }
        for (task, node) in [(1, 1), (2, 2), (3, 1), (4, 2)] {
            assign_to(&db, task, node);
        }
        assert!(goals.plan_assignments(&[1, 2, 3]).unwrap().is_empty());
        let plan = goals.plan_assignments(&[2, 3]).unwrap();
        let moves: Vec<_> = plan
            .iter()
            .map(|c| match c {
                Command::Assign {
                    task,
                    node,
                    expect_token,
                } => (*task, *node, *expect_token),
                other => panic!("{other:?}"),
            })
            .collect();
        assert_eq!(moves, vec![(1, 3, 1), (3, 3, 1)]);
        // Once the plan is applied nothing is left to move.
        assign_to(&db, 1, 3);
        assign_to(&db, 3, 3);
        assert!(goals.plan_assignments(&[2, 3]).unwrap().is_empty());
    }

    #[test]
    fn plan_spreads_unassigned_goals_one_per_member_lowest_id_first() {
        let dir = TempDir::new();
        let goals = goals_at(&dir.path().join("db"));
        for seed in 0..3 {
            goals.create(spec(5, seed)).unwrap();
        }
        let plan = picks(goals.plan_assignments(&[3, 1, 2]).unwrap());
        assert_eq!(plan, vec![(1, 1), (2, 2), (3, 3)]);
        assert_eq!(goals.plan_assignments(&[]).unwrap().len(), 0);
    }

    #[test]
    fn plan_respects_existing_load_and_ignores_ended_goals() {
        let dir = TempDir::new();
        let db = open(&dir.path().join("db")).unwrap();
        let goals = Goals::open(db.clone(), FAST).unwrap();
        for seed in 0..5 {
            goals.create(spec(5, seed)).unwrap();
        }
        assign_to(&db, 1, 1);
        assign_to(&db, 2, 1);
        assign_to(&db, 3, 9); // node 9 is live with one goal
        goals.cancel(5).unwrap();
        // Goal 4 is the only live unassigned goal; node 2 carries less than node 1.
        let plan = picks(goals.plan_assignments(&[1, 2, 9]).unwrap());
        assert_eq!(plan, vec![(4, 2)]);
    }

    fn decline(db: &Database, task: u64, node: u64) {
        let txn = db.begin_write().unwrap();
        lease::decline_in(&txn, task, node).unwrap();
        txn.commit().unwrap();
    }

    #[test]
    fn plan_moves_a_goal_off_a_live_owner_that_declined_it() {
        let dir = TempDir::new();
        let db = open(&dir.path().join("db")).unwrap();
        let goals = Goals::open(db.clone(), FAST).unwrap();
        for seed in 0..3 {
            goals.create(spec(5, seed)).unwrap();
        }
        for (task, node) in [(1, 1), (2, 1), (3, 2)] {
            assign_to(&db, task, node);
        }
        assert!(goals.plan_assignments(&[1, 2]).unwrap().is_empty());
        decline(&db, 1, 1);
        // Goal 1 no longer counts against node 1, so node 1 holds one goal and node 2 one:
        // the lowest id of the tie, node 1, has declined, so the goal goes to node 2.
        let plan = goals.plan_assignments(&[1, 2]).unwrap();
        assert_eq!(
            plan,
            vec![Command::Assign {
                task: 1,
                node: 2,
                expect_token: 1
            }]
        );
    }

    #[test]
    fn plan_is_empty_when_every_live_node_declined() {
        let dir = TempDir::new();
        let db = open(&dir.path().join("db")).unwrap();
        let goals = Goals::open(db.clone(), FAST).unwrap();
        goals.create(spec(5, 0)).unwrap();
        assign_to(&db, 1, 1);
        decline(&db, 1, 1);
        decline(&db, 1, 2);
        assert!(goals.plan_assignments(&[1, 2]).unwrap().is_empty());
        // A node that has not declined it takes it.
        assert_eq!(
            picks_at(goals.plan_assignments(&[1, 2, 3]).unwrap()),
            vec![(1, 3)]
        );
    }

    fn picks_at(plan: Vec<Command>) -> Vec<(u64, u64)> {
        plan.into_iter()
            .map(|c| match c {
                Command::Assign { task, node, .. } => (task, node),
                other => panic!("{other:?}"),
            })
            .collect()
    }

    fn goals_at(path: &Path) -> Goals {
        Goals::open(open(path).unwrap(), FAST).unwrap()
    }

    /// Run `f` on its own thread and fail the test, never hang it, if it takes
    /// over 20 s. A stuck thread dies with the test process.
    fn within_deadline<T: Send + 'static>(f: impl FnOnce() -> T + Send + 'static) -> T {
        within(20, f)
    }

    /// Like `within_deadline`, with a limit of `secs`.
    fn within<T: Send + 'static>(secs: u64, f: impl FnOnce() -> T + Send + 'static) -> T {
        let (tx, rx) = std::sync::mpsc::channel();
        let thread = std::thread::spawn(move || {
            let _ = tx.send(f());
        });
        match rx.recv_timeout(Duration::from_secs(secs)) {
            Ok(value) => value,
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => panic!("stuck for over {secs} s"),
            Err(_) => std::panic::resume_unwind(thread.join().unwrap_err()),
        }
    }

    fn run(goals: &Goals, goal: Goal) {
        let goals = goals.clone();
        within_deadline(move || goals.run(goal));
    }

    fn step(goals: &Goals, goal: &Goal, fence: &Fence) -> Result<bool, JournalError> {
        let (goals, goal, fence) = (goals.clone(), goal.clone(), fence.clone());
        within_deadline(move || goals.step(&goal, &fence))
    }

    fn drain(goals: &Goals) {
        let goals = goals.clone();
        within_deadline(move || {
            while let Some(goal) = goals.next_goal() {
                goals.run(goal);
            }
        });
    }

    fn status(goals: &Goals, id: u64) -> GoalStatus {
        goals.status(id).unwrap().unwrap()
    }

    fn output(goals: &Goals, id: u64) -> String {
        status(goals, id).output.unwrap()
    }

    fn token_count(text: &str) -> usize {
        text.split_whitespace().count()
    }

    fn tamper_record(db: &Database, key: (u64, u64)) {
        let txn = db.begin_write().unwrap();
        {
            let mut table = txn.open_table(RECORDS).unwrap();
            let mut bytes = table.get(key).unwrap().unwrap().value().to_vec();
            let last = bytes.len() - 1;
            bytes[last] ^= 1;
            table.insert(key, bytes.as_slice()).unwrap();
        }
        txn.commit().unwrap();
    }

    fn flip_head(db: &Database, id: u64) {
        let txn = db.begin_write().unwrap();
        {
            let mut table = txn.open_table(HEADS).unwrap();
            let mut bytes = table.get(id).unwrap().unwrap().value().to_vec();
            bytes[0] ^= 1;
            table.insert(id, bytes.as_slice()).unwrap();
        }
        txn.commit().unwrap();
    }

    fn head_bytes(db: &Database, id: u64) -> Vec<u8> {
        let txn = db.begin_read().unwrap();
        let table = txn.open_table(HEADS).unwrap();
        table.get(id).unwrap().unwrap().value().to_vec()
    }

    fn set_head(db: &Database, id: u64, bytes: &[u8]) {
        let txn = db.begin_write().unwrap();
        txn.open_table(HEADS).unwrap().insert(id, bytes).unwrap();
        txn.commit().unwrap();
    }

    fn undisturbed(budget: u64, seed: u64) -> String {
        let dir = TempDir::new();
        let goals = goals_at(&dir.path().join("db"));
        let id = goals.create(spec(budget, seed)).unwrap();
        drain(&goals);
        output(&goals, id)
    }

    #[test]
    fn a_created_goal_survives_reopen_and_is_queued_again() {
        let dir = TempDir::new();
        let path = dir.path().join("db");
        let id = goals_at(&path).create(spec(5, 1)).unwrap();
        let goals = goals_at(&path);
        assert_eq!(
            status(&goals, id),
            GoalStatus {
                status: "queued",
                output: Some(String::new()),
                error: None,
                reason: None,
                node: None,
                code: None
            }
        );
        assert_eq!(
            goals.next_goal(),
            Some(Goal {
                id,
                priority: 0,
                budget: 5
            })
        );
        assert_eq!(goals.next_goal(), None);
    }

    #[test]
    fn a_running_goal_reports_running() {
        let dir = TempDir::new();
        let goals = goals_at(&dir.path().join("db"));
        let id = goals.create(spec(5, 1)).unwrap();
        let _goal = goals.next_goal().unwrap();
        assert_eq!(status(&goals, id).status, "running");
    }

    #[test]
    fn a_cluster_node_queues_after_a_restart_only_the_goals_assigned_to_it() {
        let dir = TempDir::new();
        let db = open(&dir.path().join("db")).unwrap();
        let id = Goals::open(db.clone(), FAST)
            .unwrap()
            .create(spec(5, 1))
            .unwrap();
        let txn = db.begin_write().unwrap();
        lease::claim_in(&txn, id, Some(2)).unwrap();
        txn.commit().unwrap();
        let on = |node| Goals::open_in_cluster(db.clone(), FAST, node, &Store::new()).unwrap();
        assert_eq!(on(1).next_goal(), None);
        assert_eq!(on(2).next_goal().map(|g| g.id), Some(id));
    }

    #[test]
    fn an_installed_snapshot_queues_goals_assigned_here_and_drops_ended_ones() {
        let dir = TempDir::new();
        let db = open(&dir.path().join("db")).unwrap();
        let other = Goals::open(db.clone(), FAST).unwrap();
        let ended = other.create(spec(5, 1)).unwrap();
        let txn = db.begin_write().unwrap();
        lease::claim_in(&txn, ended, Some(1)).unwrap();
        txn.commit().unwrap();
        let store = Store::new();
        let goals = Goals::open_in_cluster(db.clone(), FAST, 1, &store).unwrap();
        drain(&other);
        let fresh = other.create(spec(5, 2)).unwrap();
        let txn = db.begin_write().unwrap();
        lease::claim_in(&txn, fresh, Some(1)).unwrap();
        txn.commit().unwrap();
        store.publish_all(&[]);
        assert_eq!(goals.next_goal().map(|g| g.id), Some(fresh));
        assert_eq!(goals.next_goal(), None);
    }

    #[test]
    fn ids_count_up_across_reopen() {
        let dir = TempDir::new();
        let path = dir.path().join("db");
        let goals = goals_at(&path);
        assert_eq!(goals.create(spec(1, 1)).unwrap(), 1);
        assert_eq!(goals.create(spec(1, 1)).unwrap(), 2);
        drop(goals);
        assert_eq!(goals_at(&path).create(spec(1, 1)).unwrap(), 3);
    }

    #[test]
    fn a_failed_create_leaves_no_goal_behind() {
        let dir = TempDir::new();
        let db = open(&dir.path().join("db")).unwrap();
        let goals = Goals::open(db.clone(), FAST).unwrap();
        let txn = db.begin_write().unwrap();
        txn.delete_table(HEADS).unwrap();
        txn.open_table(TableDefinition::<&str, &str>::new("journal_heads"))
            .unwrap();
        txn.commit().unwrap();
        assert!(goals.create(spec(5, 1)).is_err());
        let txn = db.begin_write().unwrap();
        txn.delete_table(TableDefinition::<&str, &str>::new("journal_heads"))
            .unwrap();
        txn.open_table(HEADS).unwrap();
        txn.commit().unwrap();
        assert_eq!(goals.create(spec(5, 1)).unwrap(), 1);
    }

    #[test]
    fn budgets_are_met_exactly_and_finished_goals_are_not_requeued() {
        let dir = TempDir::new();
        let path = dir.path().join("db");
        let goals = goals_at(&path);
        let budgets = [1, 8, 9, 20];
        let ids: Vec<u64> = budgets
            .iter()
            .map(|b| goals.create(spec(*b, 3)).unwrap())
            .collect();
        drain(&goals);
        for (id, budget) in ids.iter().zip(budgets) {
            let s = status(&goals, *id);
            assert_eq!(s.status, "done");
            assert_eq!(token_count(&s.output.unwrap()), budget as usize);
        }
        drop(goals);
        assert_eq!(goals_at(&path).next_goal(), None);
    }

    #[test]
    fn a_resumed_goal_matches_an_undisturbed_one() {
        let dir = TempDir::new();
        let path = dir.path().join("db");
        let db = open(&path).unwrap();
        let goals = Goals::open(db.clone(), FAST).unwrap();
        let id = goals.create(spec(20, 9)).unwrap();
        let goal = goals.next_goal().unwrap();
        let fence = lease::claim(&db, id).unwrap();
        assert!(!step(&goals, &goal, &fence).unwrap());
        let first = output(&goals, id);
        assert!(!step(&goals, &goal, &fence).unwrap());
        let second = output(&goals, id);
        drop((goals, db));
        let goals = goals_at(&path);
        drain(&goals);
        let last = output(&goals, id);
        assert!(second.starts_with(&first) && last.starts_with(&second));
        assert_eq!(token_count(&first), 8);
        assert_eq!(token_count(&second), 16);
        assert_eq!(last, undisturbed(20, 9));
    }

    #[test]
    fn a_worker_whose_lease_is_taken_over_stops_quietly() {
        let dir = TempDir::new();
        let db = open(&dir.path().join("db")).unwrap();
        let slow = NonZeroU32::new(80).unwrap();
        let goals = Goals::open(db.clone(), slow).unwrap();
        let id = goals.create(spec(800, 5)).unwrap();
        let goal = goals.next_goal().unwrap();
        let worker = {
            let goals = goals.clone();
            let goal = goal.clone();
            std::thread::spawn(move || goals.run(goal))
        };
        let deadline = std::time::Instant::now() + Duration::from_secs(10);
        while output(&goals, id).is_empty() {
            assert!(std::time::Instant::now() < deadline, "no batch committed");
            std::thread::sleep(Duration::from_millis(5));
        }
        lease::claim(&db, id).unwrap();
        let snapshot = output(&goals, id);
        within_deadline(move || worker.join().unwrap());
        let s = status(&goals, id);
        assert_eq!(s.output.as_deref(), Some(snapshot.as_str()));
        assert!(token_count(&snapshot) < 800);
        assert!(s.status != "failed" && s.status != "running");
        assert_eq!(s.error, None);
        let fence = lease::claim(&db, id).unwrap();
        let stepper = goals.clone();
        within_deadline(move || while !stepper.step(&goal, &fence).unwrap() {});
        assert_eq!(output(&goals, id), undisturbed(800, 5));
    }

    fn spec_at(priority: i64) -> GoalSpec {
        GoalSpec {
            priority,
            ..spec(1, 1)
        }
    }

    fn order(goals: &Goals) -> Vec<u64> {
        std::iter::from_fn(|| goals.next_goal().map(|g| g.id)).collect()
    }

    #[test]
    fn higher_priorities_come_first_and_ties_keep_creation_order() {
        let dir = TempDir::new();
        let path = dir.path().join("db");
        let goals = goals_at(&path);
        for p in [1, 5, 5, 3, -1] {
            goals.create(spec_at(p)).unwrap();
        }
        assert_eq!(order(&goals), [2, 3, 4, 1, 5]);
        drop(goals);
        assert_eq!(order(&goals_at(&path)), [2, 3, 4, 1, 5]);
    }

    #[test]
    fn a_script_goals_priority_counts() {
        let r = rig();
        let low = r.script("1");
        let high = r.goals.create_script(9, "s".into(), "2".into()).unwrap();
        assert_eq!(order(&r.goals), [high, low]);
        assert_eq!(order(&r.reopen().goals), [high, low]);
    }

    #[test]
    fn a_fenced_generation_goal_is_queued_again_and_paused() {
        let dir = TempDir::new();
        let db = open(&dir.path().join("db")).unwrap();
        let slow = NonZeroU32::new(80).unwrap();
        let goals = Goals::open(db.clone(), slow).unwrap();
        let id = goals.create(spec(800, 5)).unwrap();
        let goal = goals.next_goal().unwrap();
        let worker = {
            let goals = goals.clone();
            std::thread::spawn(move || goals.run(goal))
        };
        let deadline = std::time::Instant::now() + Duration::from_secs(10);
        while output(&goals, id).is_empty() {
            assert!(std::time::Instant::now() < deadline, "no batch committed");
            std::thread::sleep(Duration::from_millis(5));
        }
        lease::claim(&db, id).unwrap();
        within_deadline(move || worker.join().unwrap());
        assert_eq!(status(&goals, id).status, "paused");
        let goal = goals.next_goal().unwrap();
        assert_eq!(goal.id, id);
        assert_eq!(status(&goals, id).status, "running");
        run(&goals, goal);
        assert_eq!(status(&goals, id).status, "done");
        assert_eq!(output(&goals, id), undisturbed(800, 5));
        assert_eq!(goals.next_goal(), None);
    }

    // ---- preemption ----

    fn spec_p(priority: i64, seed: u64) -> GoalSpec {
        GoalSpec {
            priority,
            ..spec(20, seed)
        }
    }

    /// Create a goal at `low`, take it and commit one batch under its claim,
    /// then create a goal at `high`. The takeover lands before `run(low)`.
    fn low_then_high(low: i64, high: i64) -> (Goals, Goal, u64) {
        let dir = TempDir::new();
        let db = open(&dir.path().join("db")).unwrap();
        std::mem::forget(dir);
        let goals = Goals::open(db.clone(), FAST).unwrap();
        goals.create(spec_p(low, 1)).unwrap();
        let goal = goals.next_goal().unwrap();
        let fence = lease::claim(&db, goal.id).unwrap();
        assert!(!step(&goals, &goal, &fence).unwrap());
        let high = goals.create(spec_p(high, 2)).unwrap();
        (goals, goal, high)
    }

    fn wait_for(what: &str, cond: impl Fn() -> bool) {
        let deadline = std::time::Instant::now() + Duration::from_secs(20);
        while !cond() {
            assert!(std::time::Instant::now() < deadline, "never: {what}");
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    #[test]
    fn a_higher_goal_takes_the_worker_and_the_lower_one_resumes_after() {
        within(10, || {
            let (goals, low, high) = low_then_high(0, 5);
            run(&goals, low.clone());
            let s = status(&goals, low.id);
            assert_eq!(s.status, "paused");
            assert!(token_count(&s.output.unwrap()) < 20);
            let next = goals.next_goal().unwrap();
            assert_eq!(next.id, high);
            run(&goals, next);
            assert_eq!(status(&goals, high).status, "done");
            assert_ne!(status(&goals, low.id).status, "done");
            drain(&goals);
            assert_eq!(output(&goals, low.id), undisturbed(20, 1));
            assert_eq!(output(&goals, high), undisturbed(20, 2));
        });
    }

    #[test]
    fn an_equal_priority_goal_does_not_preempt() {
        let (goals, low, high) = low_then_high(3, 3);
        run(&goals, low.clone());
        assert_eq!(status(&goals, low.id).status, "done");
        assert_eq!(status(&goals, high).status, "queued");
    }

    #[test]
    fn the_lowest_running_goal_is_the_victim() {
        let dir = TempDir::new();
        let db = open(&dir.path().join("db")).unwrap();
        let goals = Goals::open(db.clone(), FAST).unwrap();
        goals.create(spec_p(3, 1)).unwrap();
        goals.create(spec_p(1, 2)).unwrap();
        let (three, one) = (goals.next_goal().unwrap(), goals.next_goal().unwrap());
        let fence = lease::claim(&db, one.id).unwrap();
        assert!(!step(&goals, &one, &fence).unwrap());
        goals.create(spec_p(5, 3)).unwrap();
        run(&goals, three.clone());
        assert_eq!(status(&goals, three.id).status, "done");
        run(&goals, one.clone());
        assert_eq!(status(&goals, one.id).status, "paused");
    }

    fn slow_goals(rate: u32) -> (Goals, Arc<Database>, TempDir) {
        let dir = TempDir::new();
        let db = open(&dir.path().join("db")).unwrap();
        let goals = Goals::open(db.clone(), NonZeroU32::new(rate).unwrap()).unwrap();
        (goals, db, dir)
    }

    #[test]
    fn a_record_corrupted_while_running_fails_that_goal_and_frees_its_worker() {
        let (goals, db, _dir) = slow_goals(80);
        goals.start_workers(NonZeroUsize::new(1).unwrap());
        let bad = goals.create(spec(100_000, 1)).unwrap();
        wait_for("bad progress", || !output(&goals, bad).is_empty());
        let good = goals.create(spec(20, 2)).unwrap();
        tamper_record(&db, (bad, 0));
        let failed = GoalStatus {
            status: "failed",
            output: None,
            error: Some("journal_corrupt"),
            reason: None,
            node: None,
            code: None,
        };
        assert_eq!(status(&goals, bad), failed);
        wait_for("good done", || status(&goals, good).status == "done");
        assert_eq!(output(&goals, good), undisturbed(20, 2));
        assert_eq!(status(&goals, bad), failed);
    }

    #[test]
    fn a_free_worker_is_not_preempted() {
        let (goals, db, _dir) = slow_goals(80);
        goals.start_workers(NonZeroUsize::new(2).unwrap());
        let low = goals.create(spec_p(0, 1)).unwrap();
        wait_for("low running", || status(&goals, low).status == "running");
        let high = goals.create(spec_p(5, 2)).unwrap();
        wait_for("high done", || status(&goals, high).status == "done");
        assert_eq!(lease::claim(&db, low).unwrap().token, 2);
    }

    #[test]
    fn with_one_worker_the_higher_goal_finishes_first_and_both_come_out_right() {
        within(15, || {
            let (goals, _db, _dir) = slow_goals(80);
            goals.start_workers(NonZeroUsize::new(1).unwrap());
            let low = goals
                .create(GoalSpec {
                    priority: 0,
                    budget: 400,
                    seed: 1,
                    prompt: "hello".into(),
                })
                .unwrap();
            wait_for("low progress", || !output(&goals, low).is_empty());
            let high = goals.create(spec_p(5, 2)).unwrap();
            wait_for("high done", || status(&goals, high).status == "done");
            assert_ne!(status(&goals, low).status, "done");
            assert!(token_count(&output(&goals, low)) < 400);
            wait_for("low done", || status(&goals, low).status == "done");
            assert_eq!(output(&goals, low), undisturbed(400, 1));
            assert_eq!(output(&goals, high), undisturbed(20, 2));
        });
    }

    fn ops(r: &Rig, id: u64) -> usize {
        let records = r.journal.read(id).unwrap();
        records
            .iter()
            .filter(|rec| matches!(rec, Record::OpResult { .. }))
            .count()
    }

    #[test]
    fn a_preempted_script_writes_nothing_more_and_finishes_each_write_once() {
        let r = rig();
        let id = r.script(r#"Deno.core.ops.op_rs3_insert('{"a":"1"}'); 'x'"#);
        let low = r.goals.next_goal().unwrap();
        let high = r.goals.create(spec_p(5, 2)).unwrap();
        run(&r.goals, low);
        assert!(r.store.get("a").is_err());
        assert_eq!(status(&r.goals, id).status, "queued");
        let next = r.goals.next_goal().unwrap();
        assert_eq!(next.id, high);
        run(&r.goals, next);
        drain(&r.goals);
        assert_eq!(status(&r.goals, id), st("done", Some("x"), None));
        assert_eq!(r.store.get("a"), Ok("1".to_owned()));
        assert_eq!(ops(&r, id), 1);
    }

    #[test]
    fn a_preempted_script_does_not_repeat_a_logged_op() {
        let r = rig();
        let id = r.script(
            r#"Deno.core.ops.op_rs3_insert('{"a":"1"}');
               Deno.core.ops.op_rs3_insert('{"b":"2"}'); 'x'"#,
        );
        r.seed(id, &op("op_rs3_insert", &[r#"{"a":"1"}"#], r#"{"a":"1"}"#));
        let low = r.goals.next_goal().unwrap();
        r.goals.create(spec_p(5, 2)).unwrap();
        run(&r.goals, low);
        assert!(r.store.get("b").is_err());
        assert_eq!(status(&r.goals, id).status, "paused");
        drain(&r.goals);
        assert_eq!(status(&r.goals, id), st("done", Some("x"), None));
        assert!(r.store.get("a").is_err());
        assert_eq!(r.store.get("b"), Ok("2".to_owned()));
        assert_eq!(ops(&r, id), 2);
    }

    #[test]
    fn a_preempted_script_that_times_out_is_queued_again_not_failed() {
        let js = dedicated_executor(JsSettings {
            timeout_ms: 100,
            ..JsSettings::default()
        });
        let r = rig_with(js, true);
        let id = r.script("while (true) {}");
        let low = r.goals.next_goal().unwrap();
        r.goals.create(spec_p(5, 2)).unwrap();
        run(&r.goals, low);
        assert_eq!(status(&r.goals, id), st("queued", None, None));
        let last = r.journal.read(id).unwrap().pop().unwrap();
        assert!(!matches!(last, Record::ScriptEnd { .. }));
    }

    #[test]
    fn running_a_finished_goal_changes_nothing() {
        let dir = TempDir::new();
        let goals = goals_at(&dir.path().join("db"));
        let id = goals.create(spec(5, 1)).unwrap();
        let goal = goals.next_goal().unwrap();
        run(&goals, goal.clone());
        let before = status(&goals, id);
        run(&goals, goal);
        assert_eq!(status(&goals, id), before);
        assert_eq!(goals.next_goal(), None);
    }

    #[test]
    fn an_ended_or_cancelled_coding_goal_is_stepped_no_further() {
        let dir = TempDir::new();
        let goals = goals_at(&dir.path().join("db"));
        goals.set_engine(Engine::Replay {
            replies: Arc::new(vec![]),
            hash: "h".into(),
        });
        let code = || CodeSpec {
            task: "t".into(),
            spec: String::new(),
            max_iterations: 2,
            budget: 10,
            seed: 0,
        };
        let new = || {
            let start = goals.code_start(code()).unwrap();
            let id = goals.create_from(0, 10, &start).unwrap();
            (id, goals.next_goal().unwrap())
        };
        let (ended, goal) = new();
        run(&goals, goal.clone());
        let (cancelled, other) = new();
        goals.cancel(cancelled).unwrap();
        for (id, goal) in [(ended, goal), (cancelled, other)] {
            let before = status(&goals, id);
            let fence = lease::claim(&goals.0.db, id).unwrap();
            assert_eq!(step(&goals, &goal, &fence), Ok(true));
            assert_eq!(status(&goals, id), before);
        }
    }

    #[test]
    fn a_passing_coding_goal_commits_in_process_and_reports_its_repository() {
        let dir = TempDir::new();
        let goals = goals_at(&dir.path().join("db"));
        let passing = serde_json::json!({
            "explanation": "x",
            "files": {"a.ts": "function add(a: number, b: number): number { return a + b; }\ntest(\"adds\", () => { expect(add(1, 2)).toEqual(3); });"}
        })
        .to_string();
        goals.set_engine(Engine::Replay {
            replies: Arc::new(vec![passing]),
            hash: "h".into(),
        });
        let start = goals
            .code_start(CodeSpec {
                task: "write add".into(),
                spec: "add".into(),
                max_iterations: 2,
                budget: 2048,
                seed: 0,
            })
            .unwrap();
        let id = goals.create_from(0, 2048, &start).unwrap();
        drain(&goals);
        let goal = status(&goals, id);
        assert_eq!(goal.status, "done");
        let code = goal.code.unwrap();
        assert_eq!(code["outcome"], "success", "{code}");
        assert_eq!(code["repository"], format!("/git/goal-{id}"));
        assert_eq!(code["commit"].as_str().unwrap().len(), 40);
    }

    #[test]
    fn a_conflicting_ref_fails_an_in_process_coding_goal() {
        let dir = TempDir::new();
        let db = open(&dir.path().join("db")).unwrap();
        let goals = Goals::open(db.clone(), FAST).unwrap();
        let other = git::build(1, "other", &[("a.ts".into(), "x".into())]).unwrap();
        let txn = db.begin_write().unwrap();
        git::write_in(&txn, &other.repository, &other.commit, &other.objects).unwrap();
        txn.commit().unwrap();
        let passing = serde_json::json!({
            "explanation": "x",
            "files": {"a.ts": "function add(a: number, b: number): number { return a + b; }\ntest(\"adds\", () => { expect(add(1, 2)).toEqual(3); });"}
        })
        .to_string();
        goals.set_engine(Engine::Replay {
            replies: Arc::new(vec![passing]),
            hash: "h".into(),
        });
        let start = goals
            .code_start(CodeSpec {
                task: "write add".into(),
                spec: "add".into(),
                max_iterations: 1,
                budget: 2048,
                seed: 0,
            })
            .unwrap();
        let id = goals.create_from(0, 2048, &start).unwrap();
        drain(&goals);
        let goal = status(&goals, id);
        assert_eq!(goal.status, "failed");
        assert_eq!(goal.error, Some("commit_conflict"));
        let code = goal.code.unwrap();
        assert_eq!(code["outcome"], "commit_conflict");
        assert!(code["commit"].is_null());
        assert!(code["repository"].is_null());
    }

    #[test]
    fn a_stale_fence_commits_nothing_even_on_the_final_batch() {
        let dir = TempDir::new();
        let db = open(&dir.path().join("db")).unwrap();
        let goals = Goals::open(db.clone(), FAST).unwrap();
        let id = goals.create(spec(8, 2)).unwrap();
        let goal = goals.next_goal().unwrap();
        let stale = lease::claim(&db, id).unwrap();
        lease::claim(&db, id).unwrap();
        assert!(matches!(
            step(&goals, &goal, &stale),
            Err(JournalError::Fenced { .. })
        ));
        let s = status(&goals, id);
        assert_eq!(s.output.as_deref(), Some(""));
        assert_ne!(s.status, "done");
    }

    #[test]
    fn the_seed_decides_the_output() {
        let dir = TempDir::new();
        let goals = goals_at(&dir.path().join("db"));
        let a = goals.create(spec(10, 1)).unwrap();
        let b = goals.create(spec(10, 1)).unwrap();
        let c = goals.create(spec(10, 2)).unwrap();
        drain(&goals);
        assert_eq!(output(&goals, a), output(&goals, b));
        assert_ne!(output(&goals, a), output(&goals, c));
    }

    #[test]
    fn a_corrupt_stream_fails_without_blocking_other_goals() {
        let dir = TempDir::new();
        let path = dir.path().join("db");
        let db = open(&path).unwrap();
        let goals = Goals::open(db.clone(), FAST).unwrap();
        let bad = goals.create(spec(10, 1)).unwrap();
        let good = goals.create(spec(10, 2)).unwrap();
        tamper_record(&db, (bad, 0));
        assert_eq!(
            status(&goals, bad),
            GoalStatus {
                status: "failed",
                output: None,
                error: Some("journal_corrupt"),
                reason: None,
                node: None,
                code: None
            }
        );
        drop((goals, db));
        let goals = goals_at(&path);
        assert_eq!(goals.next_goal().map(|g| g.id), Some(good));
        assert_eq!(goals.next_goal(), None);
    }

    #[test]
    fn a_storage_failure_is_reported_and_resumes_after_restart() {
        let dir = TempDir::new();
        let path = dir.path().join("db");
        let db = open(&path).unwrap();
        let goals = Goals::open(db.clone(), FAST).unwrap();
        let id = goals.create(spec(20, 4)).unwrap();
        let original = head_bytes(&db, id);
        flip_head(&db, id);
        drain(&goals);
        set_head(&db, id, &original);
        assert_eq!(
            status(&goals, id),
            GoalStatus {
                status: "failed",
                output: Some(String::new()),
                error: Some("storage_failure"),
                reason: None,
                node: None,
                code: None
            }
        );
        assert_eq!(goals.next_goal(), None);
        drop((goals, db));
        let goals = goals_at(&path);
        drain(&goals);
        assert_eq!(output(&goals, id), undisturbed(20, 4));
    }

    #[test]
    fn unknown_goals_and_unreadable_storage() {
        let dir = TempDir::new();
        let db = open(&dir.path().join("db")).unwrap();
        let goals = Goals::open(db.clone(), FAST).unwrap();
        assert_eq!(goals.status(7), Ok(None));
        let txn = db.begin_write().unwrap();
        txn.delete_table(HEADS).unwrap();
        txn.open_table(TableDefinition::<&str, &str>::new("journal_heads"))
            .unwrap();
        txn.commit().unwrap();
        assert!(goals.status(1).is_err());
    }

    // ---- script goals ----

    use crate::journal::OpError;
    use crate::js::{JsSettings, block_on, dedicated_executor, test_executor};

    struct Rig {
        _dir: TempDir,
        db: Arc<Database>,
        store: Store,
        goals: Goals,
        journal: Journal,
    }

    fn rig_with(js: JsExecutor, enable: bool) -> Rig {
        let dir = TempDir::new();
        let db = open(&dir.path().join("db")).unwrap();
        let store = Store::durable(db.clone()).unwrap();
        let goals = Goals::open(db.clone(), FAST).unwrap();
        if enable {
            goals.enable_scripts(store.clone(), js);
        }
        let journal = Journal::new(db.clone()).unwrap();
        Rig {
            _dir: dir,
            db,
            store,
            goals,
            journal,
        }
    }

    fn rig() -> Rig {
        rig_with(test_executor(), true)
    }

    impl Rig {
        fn script(&self, source: &str) -> u64 {
            self.goals
                .create_script(0, "s".into(), source.into())
                .unwrap()
        }

        /// Append `record` to the stream of `id`, as an earlier run would have.
        fn seed(&self, id: u64, record: &Record) {
            let next = self.journal.read(id).unwrap().len() as u64;
            self.journal.append(id, next, record).unwrap();
        }

        /// Open the same database again, with scripts enabled.
        fn reopen(self) -> Rig {
            let Rig {
                _dir, db, store, ..
            } = self;
            let goals = Goals::open(db.clone(), FAST).unwrap();
            goals.enable_scripts(store.clone(), test_executor());
            let journal = Journal::new(db.clone()).unwrap();
            Rig {
                _dir,
                db,
                store,
                goals,
                journal,
            }
        }
    }

    fn op(name: &str, args: &[&str], result: &str) -> Record {
        Record::OpResult {
            op: name.into(),
            args: args.iter().map(|a| (*a).to_owned()).collect(),
            result: Ok::<_, OpError>(result.into()),
        }
    }

    fn st(status: &'static str, output: Option<&str>, error: Option<&'static str>) -> GoalStatus {
        GoalStatus {
            status,
            output: output.map(str::to_owned),
            error,
            reason: None,
            node: None,
            code: None,
        }
    }

    #[test]
    fn a_script_goal_runs_to_done_with_its_value_and_writes() {
        let r = rig();
        let id = r.script(
            r#"Deno.core.ops.op_rs3_insert('{"n":"1"}');
               const n = Number(Deno.core.ops.op_rs3_get('n'));
               Deno.core.ops.op_rs3_insert(JSON.stringify({n: String(n + 1)}));
               'finished'"#,
        );
        assert_eq!(r.goals.status(id).unwrap().unwrap().status, "queued");
        drain(&r.goals);
        assert_eq!(status(&r.goals, id), st("done", Some("finished"), None));
        assert_eq!(r.store.get("n"), Ok("2".to_owned()));
    }

    #[test]
    fn a_script_without_ops_ends_with_its_value() {
        let r = rig();
        let id = r.script("6 * 7");
        drain(&r.goals);
        assert_eq!(status(&r.goals, id), st("done", Some("42"), None));
    }

    #[test]
    fn a_crashed_script_does_not_repeat_its_logged_write() {
        let r = rig();
        let id = r.script(
            r#"Deno.core.ops.op_rs3_insert('{"a":"1"}');
               Deno.core.ops.op_rs3_insert('{"b":"2"}');
               'ok'"#,
        );
        // The first run logged its first write, which the store lacks.
        r.seed(id, &op("op_rs3_insert", &[r#"{"a":"1"}"#], r#"{"a":"1"}"#));
        let r = r.reopen();
        drain(&r.goals);
        assert_eq!(status(&r.goals, id), st("done", Some("ok"), None));
        assert!(r.store.get("a").is_err());
        assert_eq!(r.store.get("b"), Ok("2".to_owned()));
    }

    #[test]
    fn a_fully_logged_script_finishes_without_running_anything() {
        let r = rig();
        let id = r.script(r#"Deno.core.ops.op_rs3_insert('{"a":"1"}'); 'ok'"#);
        r.seed(id, &op("op_rs3_insert", &[r#"{"a":"1"}"#], r#"{"a":"1"}"#));
        let r = r.reopen();
        drain(&r.goals);
        assert_eq!(status(&r.goals, id), st("done", Some("ok"), None));
        assert!(r.store.get("a").is_err());
    }

    #[test]
    fn queued_script_goals_survive_reopen_and_finished_ones_do_not() {
        let r = rig();
        let queued = r.script("1");
        let r = r.reopen();
        assert_eq!(r.goals.next_goal().map(|g| g.id), Some(queued));
        run(
            &r.goals,
            Goal {
                id: queued,
                priority: 0,
                budget: 0,
            },
        );
        let r = r.reopen();
        assert_eq!(r.goals.next_goal(), None);
        assert_eq!(status(&r.goals, queued).status, "done");
    }

    #[test]
    fn script_errors_are_durable_failures_with_no_output() {
        let r = rig();
        let thrown = r.script("throw new Error('boom')");
        r.store
            .insert("loop".into(), "Deno.core.ops.op_rs3_patch('loop')".into());
        let deep = r.script("Deno.core.ops.op_rs3_patch('loop')");
        drain(&r.goals);
        let r = r.reopen();
        assert_eq!(r.goals.next_goal(), None);
        for id in [thrown, deep] {
            assert_eq!(status(&r.goals, id), st("failed", None, Some("js_error")));
        }
    }

    #[test]
    fn a_script_that_runs_too_long_fails_with_js_timeout() {
        let js = dedicated_executor(JsSettings {
            timeout_ms: 100,
            ..JsSettings::default()
        });
        let r = rig_with(js, true);
        let id = r.script("while (true) {}");
        drain(&r.goals);
        assert_eq!(status(&r.goals, id), st("failed", None, Some("js_timeout")));
    }

    #[test]
    fn a_script_that_exceeds_the_heap_limit_fails_with_js_heap_limit() {
        let js = dedicated_executor(JsSettings {
            workers: 1,
            queue_capacity: 4,
            heap_limit_bytes: crate::js::MIN_HEAP_LIMIT_BYTES,
            ..JsSettings::default()
        });
        let r = rig_with(js, true);
        let bad = r.script("let a = []; while (true) a.push('x'.repeat(1 << 20))");
        let good = r.script("6 * 7");
        drain(&r.goals);
        assert_eq!(
            status(&r.goals, bad),
            st("failed", None, Some("js_heap_limit"))
        );
        assert_eq!(status(&r.goals, good), st("done", Some("42"), None));
    }

    #[test]
    fn a_script_goal_waits_for_room_when_the_js_queue_is_full() {
        let exec = dedicated_executor(JsSettings {
            workers: 1,
            queue_capacity: 1,
            timeout_ms: 5000,
            ..JsSettings::default()
        });
        let r = rig_with(exec.clone(), true);
        let id = r.script("6 * 7");
        let (started_tx, started_rx) = std::sync::mpsc::channel::<()>();
        let (gate_tx, gate_rx) = std::sync::mpsc::channel::<()>();
        let blocker = {
            let exec = exec.clone();
            std::thread::spawn(move || {
                block_on(exec.run(move || {
                    started_tx.send(()).expect("blocker started");
                    gate_rx.recv().expect("gate released");
                    Ok("blocked".to_owned())
                }))
            })
        };
        started_rx.recv().expect("blocker started");
        // A job that stays queued (cancelled by dropping its future) occupies
        // the single queue slot while the worker is blocked.
        let queued = block_on(async {
            tokio::time::timeout(
                Duration::from_millis(50),
                exec.run(|| Ok("probe".to_owned())),
            )
            .await
        });
        assert!(queued.is_err(), "the probe job was not queued: {queued:?}");
        let (claimed_tx, claimed_rx) = std::sync::mpsc::channel::<()>();
        let goal_thread = {
            let goals = r.goals.clone();
            std::thread::spawn(move || {
                let goal = goals.next_goal().expect("goal queued");
                claimed_tx.send(()).expect("goal claimed");
                goals.run(goal);
            })
        };
        claimed_rx.recv().expect("goal claimed");
        std::thread::sleep(Duration::from_millis(50));
        gate_tx.send(()).expect("release blocker");
        assert_eq!(
            blocker.join().expect("blocker thread"),
            Ok("blocked".to_owned())
        );
        goal_thread.join().expect("goal thread");
        assert_eq!(status(&r.goals, id), st("done", Some("42"), None));
    }

    #[test]
    fn a_script_that_disagrees_with_its_log_fails_with_replay_diverged() {
        let r = rig();
        let mismatch = r.script("Deno.core.ops.op_rs3_get('a')");
        r.seed(mismatch, &op("op_rs3_get", &["b"], "1"));
        let longer = r.script("'short'");
        r.seed(longer, &op("op_rs3_get", &["a"], "1"));
        let writer =
            r.script(r#"Deno.core.ops.op_rs3_get('x'); Deno.core.ops.op_rs3_insert('{"w":"1"}')"#);
        r.seed(writer, &op("op_rs3_get", &["y"], "1"));
        let r = r.reopen();
        drain(&r.goals);
        for id in [mismatch, longer, writer] {
            assert_eq!(
                status(&r.goals, id),
                st("failed", None, Some("replay_diverged"))
            );
        }
        assert!(r.store.get("w").is_err());
        assert_eq!(r.journal.read(longer).unwrap().len(), 3);
    }

    #[test]
    fn a_script_whose_lease_is_taken_over_stops_without_ending() {
        let r = rig();
        let id = r.script(
            r#"Deno.core.ops.op_rs3_insert('{"a":"1"}');
               while (((() => { try { return Deno.core.ops.op_rs3_get('go'); } catch (e) { return ''; } })()) !== '1') {}
               Deno.core.ops.op_rs3_insert('{"late":"1"}'); 'x'"#,
        );
        let goal = r.goals.next_goal().unwrap();
        let worker = {
            let goals = r.goals.clone();
            std::thread::spawn(move || goals.run(goal))
        };
        let deadline = std::time::Instant::now() + Duration::from_secs(10);
        while r.store.get("a").is_err() {
            assert!(std::time::Instant::now() < deadline, "no write");
            std::thread::sleep(Duration::from_millis(5));
        }
        lease::claim(&r.db, id).unwrap();
        r.store.insert("go".into(), "1".into());
        within_deadline(move || worker.join().unwrap());
        let s = status(&r.goals, id);
        assert!(s.error.is_none());
        assert!(r.store.get("late").is_err());
        let last = r.journal.read(id).unwrap().pop().unwrap();
        assert!(!matches!(last, Record::ScriptEnd { .. }));
        assert_eq!(s.status, "paused");
        assert_eq!(r.goals.next_goal().map(|g| g.id), Some(id));
    }

    #[test]
    fn a_script_with_logged_ops_reads_paused_and_finishes_each_write_once() {
        let r = rig();
        let id = r.script(
            r#"Deno.core.ops.op_rs3_insert('{"a":"1"}');
               Deno.core.ops.op_rs3_insert('{"b":"2"}'); 'x'"#,
        );
        assert_eq!(status(&r.goals, id).status, "queued");
        r.seed(id, &op("op_rs3_insert", &[r#"{"a":"1"}"#], r#"{"a":"1"}"#));
        assert_eq!(status(&r.goals, id).status, "paused");
        drain(&r.goals);
        assert_eq!(status(&r.goals, id), st("done", Some("x"), None));
        assert_eq!(r.store.get("b").unwrap(), "2");
    }

    #[test]
    fn a_corrupt_script_record_fails_that_goal_only() {
        let r = rig();
        let bad = r.script("1");
        let good = r.script("2");
        tamper_record(&r.db, (bad, 0));
        let r = r.reopen();
        drain(&r.goals);
        assert_eq!(
            status(&r.goals, bad),
            st("failed", None, Some("journal_corrupt"))
        );
        assert_eq!(status(&r.goals, good), st("done", Some("2"), None));
    }

    #[test]
    fn without_scripts_enabled_a_script_goal_fails_in_memory_and_runs_after_reopen() {
        let r = rig_with(test_executor(), false);
        let id = r.script("'later'");
        drain(&r.goals);
        assert_eq!(
            status(&r.goals, id),
            st("failed", None, Some("storage_failure"))
        );
        let r = r.reopen();
        drain(&r.goals);
        assert_eq!(status(&r.goals, id), st("done", Some("later"), None));
    }

    #[test]
    fn a_closed_js_pool_fails_in_memory_and_the_goal_resumes() {
        let r = rig_with(JsExecutor::closed(), true);
        let id = r.script("'later'");
        drain(&r.goals);
        assert_eq!(
            status(&r.goals, id),
            st("failed", None, Some("storage_failure"))
        );
        let r = r.reopen();
        drain(&r.goals);
        assert_eq!(status(&r.goals, id), st("done", Some("later"), None));
    }

    // ---- cancellation ----

    fn cancelled(output: Option<&str>) -> GoalStatus {
        st("cancelled", output, None)
    }

    fn spawn_run(goals: &Goals, goal: Goal) -> std::thread::JoinHandle<()> {
        let goals = goals.clone();
        std::thread::spawn(move || goals.run(goal))
    }

    fn join(worker: std::thread::JoinHandle<()>) {
        within_deadline(move || worker.join().unwrap());
    }

    #[test]
    fn cancelling_a_running_goal_stops_its_worker_and_keeps_its_output() {
        let (goals, _db, _dir) = slow_goals(80);
        let id = goals.create(spec(400, 1)).unwrap();
        let worker = spawn_run(&goals, goals.next_goal().unwrap());
        wait_for("progress", || !output(&goals, id).is_empty());
        let result = goals.cancel(id).unwrap().unwrap();
        join(worker);
        assert_eq!(result.status, "cancelled");
        assert_eq!(result.error, None);
        assert!(token_count(result.output.as_ref().unwrap()) < 400);
        assert_eq!(status(&goals, id), result);
        assert_eq!(goals.next_goal(), None);
    }

    #[test]
    fn a_cancel_survives_a_reopen() {
        let dir = TempDir::new();
        let path = dir.path().join("db");
        let goals = goals_at(&path);
        let id = goals.create(spec(20, 1)).unwrap();
        let goal = goals.next_goal().unwrap();
        let fence = lease::claim(&goals.0.db, id).unwrap();
        step(&goals, &goal, &fence).unwrap();
        let result = goals.cancel(id).unwrap().unwrap();
        assert!(!result.output.as_ref().unwrap().is_empty());
        drop(goals);
        let goals = goals_at(&path);
        assert_eq!(goals.next_goal(), None);
        assert_eq!(status(&goals, id), result);
    }

    #[test]
    fn cancelling_a_queued_goal_leaves_the_others_queued() {
        let dir = TempDir::new();
        let goals = goals_at(&dir.path().join("db"));
        let a = goals.create(spec(5, 1)).unwrap();
        let b = goals.create(spec(5, 2)).unwrap();
        assert_eq!(goals.cancel(a).unwrap().unwrap(), cancelled(Some("")));
        assert_eq!(goals.next_goal().map(|g| g.id), Some(b));
        assert_eq!(goals.next_goal(), None);
    }

    #[test]
    fn a_goal_cancelled_after_it_was_taken_runs_nothing() {
        let r = rig();
        let id = r.script(r#"Deno.core.ops.op_rs3_insert('{"a":"1"}'); 'x'"#);
        let goal = r.goals.next_goal().unwrap();
        r.goals.cancel(id).unwrap();
        run(&r.goals, goal);
        assert!(r.store.get("a").is_err());
        assert_eq!(status(&r.goals, id), cancelled(None));
        assert_eq!(r.goals.next_goal(), None);
    }

    #[test]
    fn a_generation_goal_cancelled_after_it_was_taken_stays_cancelled() {
        let dir = TempDir::new();
        let goals = goals_at(&dir.path().join("db"));
        let id = goals.create(spec(20, 1)).unwrap();
        let goal = goals.next_goal().unwrap();
        goals.cancel(id).unwrap();
        run(&goals, goal);
        assert_eq!(status(&goals, id), cancelled(Some("")));
        assert_eq!(goals.next_goal(), None);
    }

    #[test]
    fn cancelling_a_running_script_refuses_its_next_op() {
        let r = rig();
        let id = r.script(
            r#"Deno.core.ops.op_rs3_insert('{"a":"1"}');
               while (((() => { try { return Deno.core.ops.op_rs3_get('go'); } catch (e) { return ''; } })()) !== '1') {}
               Deno.core.ops.op_rs3_insert('{"late":"1"}'); 'x'"#,
        );
        let worker = spawn_run(&r.goals, r.goals.next_goal().unwrap());
        wait_for("first write", || r.store.get("a").is_ok());
        r.goals.cancel(id).unwrap();
        r.store.insert("go".into(), "1".into());
        join(worker);
        assert!(r.store.get("late").is_err());
        assert_eq!(status(&r.goals, id), cancelled(None));
        assert_eq!(r.goals.next_goal(), None);
    }

    #[test]
    fn a_cancel_takes_over_the_lease_so_an_earlier_fence_is_stale() {
        let dir = TempDir::new();
        let goals = goals_at(&dir.path().join("db"));
        let id = goals.create(spec(20, 1)).unwrap();
        let goal = goals.next_goal().unwrap();
        let stale = lease::claim(&goals.0.db, id).unwrap();
        goals.cancel(id).unwrap();
        assert!(!matches!(step(&goals, &goal, &stale), Ok(false)));
        assert_eq!(status(&goals, id), cancelled(Some("")));
        assert_eq!(lease::claim(&goals.0.db, id).unwrap().token, 3);
    }

    #[test]
    fn cancelling_twice_ends_the_stream_once() {
        let dir = TempDir::new();
        let goals = goals_at(&dir.path().join("db"));
        let id = goals.create(spec(5, 1)).unwrap();
        let first = goals.cancel(id).unwrap();
        assert_eq!(goals.cancel(id).unwrap(), first);
        let ends = goals.0.journal.read(id).unwrap();
        assert_eq!(ends.iter().filter(|r| r.ends_stream()).count(), 1);
        assert_eq!(lease::claim(&goals.0.db, id).unwrap().token, 2);
    }

    #[test]
    fn a_cancel_changes_no_goal_that_has_already_ended() {
        let r = rig();
        let done = r.goals.create(spec(5, 1)).unwrap();
        let failed = r.script("throw new Error('boom')");
        drain(&r.goals);
        let (d, f) = (status(&r.goals, done), status(&r.goals, failed));
        assert_eq!(d.status, "done");
        assert_eq!(r.goals.cancel(done).unwrap(), Some(d));
        assert_eq!(f.error, Some("js_error"));
        assert_eq!(r.goals.cancel(failed).unwrap(), Some(f));
        assert_eq!(r.goals.cancel(99).unwrap(), None);
    }

    #[test]
    fn cancelling_a_corrupt_goal_leaves_its_bytes_alone() {
        let dir = TempDir::new();
        let db = open(&dir.path().join("db")).unwrap();
        let goals = Goals::open(db.clone(), FAST).unwrap();
        let id = goals.create(spec(5, 1)).unwrap();
        tamper_record(&db, (id, 0));
        let before = head_bytes(&db, id);
        assert_eq!(
            goals.cancel(id).unwrap(),
            Some(st("failed", None, Some("journal_corrupt")))
        );
        assert_eq!(head_bytes(&db, id), before);
    }

    #[test]
    fn a_goal_with_a_storage_failure_can_be_cancelled() {
        let dir = TempDir::new();
        let db = open(&dir.path().join("db")).unwrap();
        let goals = Goals::open(db.clone(), FAST).unwrap();
        let id = goals.create(spec(20, 4)).unwrap();
        let original = head_bytes(&db, id);
        flip_head(&db, id);
        drain(&goals);
        set_head(&db, id, &original);
        assert_eq!(status(&goals, id).status, "failed");
        assert_eq!(goals.cancel(id).unwrap(), Some(cancelled(Some(""))));
    }

    #[test]
    fn cancelling_with_a_broken_journal_table_is_an_error() {
        let dir = TempDir::new();
        let db = open(&dir.path().join("db")).unwrap();
        let goals = Goals::open(db.clone(), FAST).unwrap();
        let txn = db.begin_write().unwrap();
        txn.delete_table(HEADS).unwrap();
        txn.open_table(TableDefinition::<&str, &str>::new("journal_heads"))
            .unwrap();
        txn.commit().unwrap();
        assert!(goals.cancel(1).is_err());
    }

    fn candle_start() -> Record {
        Record::InferenceStart {
            engine: "candle".into(),
            model_hash: "m".into(),
            tokenizer_hash: "t".into(),
            sampler: r#"{"seed":1}"#.into(),
            rng_state: Vec::new(),
            prompt_tokens: vec![1, 2],
        }
    }

    #[test]
    fn a_finished_fake_goal_reports_why_it_ended() {
        let goals = goals_at(&TempDir::new().path().join("db"));
        let id = goals.create(spec(3, 1)).unwrap();
        assert_eq!(status(&goals, id).reason, None);
        drain(&goals);
        assert_eq!(status(&goals, id).reason.as_deref(), Some("budget"));
    }

    #[test]
    fn a_candle_goal_on_a_node_without_its_model_is_left_alone() {
        let dir = TempDir::new();
        let goals = goals_at(&dir.path().join("db"));
        let id = goals.create_from(0, 5, &candle_start()).unwrap();
        drain(&goals);
        // Nothing was claimed, committed or ended, and it is not queued again to spin.
        assert_eq!(
            status(&goals, id),
            GoalStatus {
                status: "queued",
                output: None,
                error: None,
                reason: None,
                node: None,
                code: None
            }
        );
        assert_eq!(goals.records(id).unwrap().len(), 1);
        assert_eq!(goals.next_goal(), None);
    }

    #[test]
    fn snapshot_answer_helpers_map_success_refusal_and_unexpected_answers() {
        let meta = snapshots::SnapshotMeta {
            name: "work".into(),
            size: 3,
            checksum: "abc".into(),
        };
        assert_eq!(
            snapshot_put_answer(Response::SnapshotStored(meta.clone())),
            Ok(snapshots::PutOutcome::Stored(meta.clone()))
        );
        assert_eq!(
            snapshot_put_answer(Response::Refused("snapshot_exists".into())),
            Ok(snapshots::PutOutcome::Conflict)
        );
        assert!(snapshot_put_answer(Response::Refused("other".into())).is_err());
        assert_eq!(
            snapshot_remove_answer(Response::SnapshotRemoved(meta.clone())),
            Ok(snapshots::RemoveOutcome::Removed(meta))
        );
        assert_eq!(
            snapshot_remove_answer(Response::Refused("not_found".into())),
            Ok(snapshots::RemoveOutcome::Missing)
        );
        assert!(snapshot_remove_answer(Response::Refused("other".into())).is_err());
    }
}
