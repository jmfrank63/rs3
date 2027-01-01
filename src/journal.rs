//! Durable, checksummed journal of model inference streams.
//!
//! A stream holds everything needed to restore a model's thinking state on
//! another run: the exact prompt, the model and tokenizer hashes, the sampler
//! configuration, every generated token ID and the random generator state after
//! each batch. Restoring rebuilds that state from the journal, so no committed
//! token has to be generated again.
//!
//! Every record stores a BLAKE3 hash over its stream, sequence number, the
//! previous record's hash and its own body, which chains the records together.
//! `restore` verifies the whole chain. A per-stream head, written in the same
//! transaction as each record, also catches records missing from the end. The
//! chain detects corruption; it is not protection against a deliberate forgery.
//!
//! `append` returns only after the commit has been flushed to disk. `append_in`
//! writes inside a caller's transaction instead, and the caller commits. Both take the
//! sequence number the caller expects to write, so a writer working from a stale
//! view of a stream is refused instead of forking it.
use std::sync::Arc;

use redb::{Database, ReadableDatabase, ReadableTable, TableDefinition};
use serde::{Deserialize, Serialize};

use crate::checker::Diagnostic;
use crate::sandbox::RunOutput;

pub(crate) const RECORDS: TableDefinition<(u64, u64), &[u8]> =
    TableDefinition::new("journal_records");
const HEADS: TableDefinition<u64, &[u8]> = TableDefinition::new("journal_heads");
/// One replicated JSON `SealRecord` per sealed stream.
pub(crate) const SEALS: TableDefinition<u64, &[u8]> = TableDefinition::new("journal_seals");

/// Version byte at the start of every stored record.
const FORMAT: u8 = 1;
const HASH_LEN: usize = 32;
// Stored record layout: version byte, previous hash, own hash, JSON body.
// Stored head layout: last sequence number, last hash, ended flag, checksum.

type Hash = [u8; HASH_LEN];

/// How an ended stream is split over `members`, and who has stored their fragment so far. The
/// full copy of the stream goes away once every member has confirmed.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq)]
pub struct SealRecord {
    /// Node ids; a member's position is its fragment index.
    pub members: Vec<u64>,
    pub data: usize,
    pub parity: usize,
    /// Length of the stream bytes the fragments rebuild.
    pub len: usize,
    /// BLAKE3 checksum of each fragment, by index.
    pub checksums: Vec<[u8; 32]>,
    pub confirmed: Vec<u64>,
    /// A re-encoding being confirmed while this seal stays authoritative; it replaces this seal
    /// when its last member confirms.
    #[serde(default)]
    pub pending: Option<Box<SealRecord>>,
}

/// One entry of a stream.
///
/// `sampler` and `rng_state` are opaque to the journal because their contents
/// depend on the inference engine. They are not floats on purpose: a value must
/// come back bit-exact to continue generation from the same state.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Record {
    /// Always the first record of a stream, and only the first.
    InferenceStart {
        engine: String,
        model_hash: String,
        tokenizer_hash: String,
        sampler: String,
        rng_state: Vec<u8>,
        prompt_tokens: Vec<u32>,
    },
    /// A batch of generated token IDs and the generator state after the batch.
    Tokens {
        tokens: Vec<u32>,
        rng_state: Vec<u8>,
    },
    /// The stream is finished. Nothing can be appended after this record.
    InferenceEnd { reason: String },
    /// The goal was cancelled. Nothing can be appended after this record.
    Cancelled,
    /// First record of a script stream: the script's name and its pinned source.
    ScriptStart { name: String, source: String },
    /// The result of one op the script ran, which replay returns instead of
    /// running the op again.
    OpResult {
        op: String,
        args: Vec<String>,
        result: Result<String, OpError>,
    },
    /// The script is finished. Nothing can be appended after this record.
    ScriptEnd {
        outcome: Result<String, ScriptFailure>,
    },
    /// First record of a coding-loop stream: the task and everything that pins its replay.
    CodeStart {
        task: String,
        spec: String,
        max_iterations: u32,
        budget: u64,
        seed: u64,
        engine: String,
        model_hash: String,
        checker_hash: String,
    },
    /// A model call begins: the exact prompt for this iteration's attempt.
    ReplyStart {
        iteration: u32,
        attempt: u32,
        prompt: String,
        prompt_tokens: Vec<u32>,
    },
    /// The model call is finished (`eos` or `budget`); its tokens are the `Tokens` records before.
    ReplyEnd { reason: String },
    /// What the type checker found in the reply's files, and the JavaScript it emitted.
    Check {
        diagnostics: Vec<Diagnostic>,
        js: Option<String>,
    },
    /// What the sandbox saw when it ran the emitted JavaScript.
    Run(RunOutput),
    /// The commit intent of a passing coding goal: the repository, intended commit and its files.
    CommitIntent {
        repository: String,
        commit: String,
        files: Vec<(String, String)>,
    },
    /// The repository action succeeded; this commit id is now served.
    CommitResult { repository: String, commit: String },
    /// The coding loop is finished. Nothing can be appended after this record.
    CodeEnd { outcome: String },
}

impl Record {
    fn starts_stream(&self) -> bool {
        matches!(
            self,
            Record::InferenceStart { .. } | Record::ScriptStart { .. } | Record::CodeStart { .. }
        )
    }

    pub fn ends_stream(&self) -> bool {
        matches!(
            self,
            Record::InferenceEnd { .. }
                | Record::ScriptEnd { .. }
                | Record::CodeEnd { .. }
                | Record::Cancelled
        )
    }
}

/// An op error as logged, so replay can throw the same error class again.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq)]
pub struct OpError {
    pub class: String,
    pub message: String,
}

/// Why a script ended without a result.
#[derive(Serialize, Deserialize, Debug, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ScriptFailure {
    JsError,
    JsTimeout,
    JsHeapLimit,
    ReplayDiverged,
}

impl ScriptFailure {
    pub fn code(self) -> &'static str {
        match self {
            Self::JsError => "js_error",
            Self::JsTimeout => "js_timeout",
            Self::JsHeapLimit => "js_heap_limit",
            Self::ReplayDiverged => "replay_diverged",
        }
    }
}

/// A model's thinking state as rebuilt from a verified stream.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ThinkingState {
    pub engine: String,
    pub model_hash: String,
    pub tokenizer_hash: String,
    pub sampler: String,
    pub prompt_tokens: Vec<u32>,
    /// Every committed generated token, in order.
    pub tokens: Vec<u32>,
    /// The generator state after the last committed token.
    pub rng_state: Vec<u8>,
    /// The sequence number the next `append` must use.
    pub next_seq: u64,
    /// The end reason, when the stream has finished.
    pub ended: Option<String>,
}

/// Errors returned by journal operations.
#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum JournalError {
    #[error("storage failure: {0}")]
    Storage(String),
    /// The cluster could not take the command now; the caller may retry it.
    #[error("unavailable: {0}")]
    Unavailable(String),
    /// A sealed stream could not be rebuilt: too few valid fragments could be reached in time.
    #[error("stream {stream}: fragments unavailable: {reason}")]
    FragmentsUnavailable { stream: u64, reason: String },
    /// The caller's view of the stream is stale, or it skipped ahead.
    #[error("stream {stream}: expected to write seq {expected}, but the next seq is {actual}")]
    SeqConflict {
        stream: u64,
        expected: u64,
        actual: u64,
    },
    /// The caller's lease was taken over by a later claim.
    #[error("task {task}: fence {held} is stale, the current token is {current}")]
    Fenced { task: u64, held: u64, current: u64 },
    #[error("stream {stream} has ended")]
    Ended { stream: u64 },
    /// The record is not allowed at this position of the stream.
    #[error("stream {stream}: invalid record at seq {seq}: {reason}")]
    InvalidRecord {
        stream: u64,
        seq: u64,
        reason: &'static str,
    },
    /// Stored data failed verification. Nothing from this stream can be trusted
    /// past `seq` until it is repaired from another copy.
    #[error("stream {stream}: corrupt at seq {seq}: {reason}")]
    Corrupt {
        stream: u64,
        seq: u64,
        reason: String,
    },
}

pub(crate) fn storage<E: Into<redb::Error>>(e: E) -> JournalError {
    JournalError::Storage(e.into().to_string())
}

/// Every row of `def` as of `txn`, mapped by `row`; a table never written is empty.
pub(crate) fn dump_table<K: redb::Key + 'static, V: redb::Value + 'static, R>(
    txn: &redb::ReadTransaction,
    def: TableDefinition<K, V>,
    row: impl for<'a> Fn(K::SelfType<'a>, V::SelfType<'a>) -> R,
) -> Result<Vec<R>, JournalError> {
    let table = match txn.open_table(def) {
        Ok(table) => table,
        Err(redb::TableError::TableDoesNotExist(_)) => return Ok(vec![]),
        Err(e) => return Err(storage(e)),
    };
    let mut rows = vec![];
    for entry in table.iter().map_err(storage)? {
        let (key, value) = entry.map_err(storage)?;
        rows.push(row(key.value(), value.value()));
    }
    Ok(rows)
}

/// A copy of the records, heads and seals tables, raw bytes as stored.
#[derive(Serialize, Deserialize, Default)]
pub(crate) struct Image {
    records: Vec<((u64, u64), Vec<u8>)>,
    heads: Vec<(u64, Vec<u8>)>,
    seals: Vec<(u64, Vec<u8>)>,
}

impl Image {
    /// Everything the journal tables hold as of `txn`.
    pub(crate) fn dump_in(txn: &redb::ReadTransaction) -> Result<Self, JournalError> {
        Ok(Self {
            records: dump_table(txn, RECORDS, |k, v| (k, v.to_vec()))?,
            heads: dump_table(txn, HEADS, |k, v| (k, v.to_vec()))?,
            seals: dump_table(txn, SEALS, |k, v| (k, v.to_vec()))?,
        })
    }

    /// Make the journal tables in `txn` hold exactly this image.
    pub(crate) fn replace_in(&self, txn: &redb::WriteTransaction) -> Result<(), JournalError> {
        txn.delete_table(RECORDS).map_err(storage)?;
        txn.delete_table(HEADS).map_err(storage)?;
        txn.delete_table(SEALS).map_err(storage)?;
        let mut records = txn.open_table(RECORDS).map_err(storage)?;
        for (key, raw) in &self.records {
            records.insert(*key, raw.as_slice()).map_err(storage)?;
        }
        let mut heads = txn.open_table(HEADS).map_err(storage)?;
        for (key, raw) in &self.heads {
            heads.insert(*key, raw.as_slice()).map_err(storage)?;
        }
        let mut seals = txn.open_table(SEALS).map_err(storage)?;
        for (key, raw) in &self.seals {
            seals.insert(*key, raw.as_slice()).map_err(storage)?;
        }
        Ok(())
    }
}

/// Shared handle to the journal tables of one database.
#[derive(Clone)]
pub struct Journal {
    db: Arc<Database>,
}

impl Journal {
    /// Use `db` for the journal, creating its tables when they do not exist.
    pub fn new(db: Arc<Database>) -> Result<Self, JournalError> {
        let txn = db.begin_write().map_err(storage)?;
        txn.open_table(RECORDS).map_err(storage)?;
        txn.open_table(HEADS).map_err(storage)?;
        txn.open_table(SEALS).map_err(storage)?;
        txn.commit().map_err(storage)?;
        Ok(Self { db })
    }

    /// Append `record` as sequence number `expected_seq` and flush it to disk.
    ///
    /// A returned error means the record was not committed, except for a failure
    /// reported by the commit itself, whose outcome only a later `restore` can
    /// tell. On any error, call `restore` before writing to the stream again.
    pub fn append(
        &self,
        stream: u64,
        expected_seq: u64,
        record: &Record,
    ) -> Result<(), JournalError> {
        let txn = self.db.begin_write().map_err(storage)?;
        self.append_in(&txn, stream, expected_seq, record)?;
        txn.commit().map_err(storage)
    }

    /// Append `record` inside the caller's transaction, so it commits or rolls
    /// back together with the caller's other writes. Nothing is committed here.
    /// Later calls on the same transaction see the records written by earlier ones.
    pub fn append_in(
        &self,
        txn: &redb::WriteTransaction,
        stream: u64,
        expected_seq: u64,
        record: &Record,
    ) -> Result<(), JournalError> {
        {
            let mut heads = txn.open_table(HEADS).map_err(storage)?;
            let head = match heads.get(stream).map_err(storage)? {
                Some(raw) => Some(Head::decode(stream, raw.value())?),
                None => None,
            };
            let next_seq = head.as_ref().map_or(0, |h| h.seq + 1);
            if expected_seq != next_seq {
                return Err(JournalError::SeqConflict {
                    stream,
                    expected: expected_seq,
                    actual: next_seq,
                });
            }
            if head.as_ref().is_some_and(|h| h.ended) {
                return Err(JournalError::Ended { stream });
            }
            if record.starts_stream() != (next_seq == 0) {
                return Err(JournalError::InvalidRecord {
                    stream,
                    seq: next_seq,
                    reason: "a stream has one start record, as its first record",
                });
            }
            let body = serde_json::to_vec(record)
                .map_err(|e| JournalError::Storage(format!("cannot encode record: {e}")))?;
            let prev = head.map_or([0; HASH_LEN], |h| h.hash);
            let hash = record_hash(stream, next_seq, &prev, &body);

            let stored = [&[FORMAT], &prev[..], &hash[..], &body[..]].concat();
            let mut records = txn.open_table(RECORDS).map_err(storage)?;
            records
                .insert((stream, next_seq), stored.as_slice())
                .map_err(storage)?;
            let new_head = Head {
                seq: next_seq,
                hash,
                ended: record.ends_stream(),
            };
            heads
                .insert(stream, new_head.encode(stream).as_slice())
                .map_err(storage)?;
        }
        Ok(())
    }

    /// Verify a whole stream and return its records, or an empty list when the
    /// stream does not exist.
    pub fn read(&self, stream: u64) -> Result<Vec<Record>, JournalError> {
        let txn = self.db.begin_read().map_err(storage)?;
        let head = head_in(&txn, stream)?;
        verify_rows(stream, head.as_ref(), &rows_in(&txn, stream)?)
    }

    /// Verify `rows`, as returned by `rows_in`, against the head of `stream`, like `read`.
    pub fn read_rows(&self, stream: u64, rows: &[u8]) -> Result<Vec<Record>, JournalError> {
        let txn = self.db.begin_read().map_err(storage)?;
        verify_rows(stream, head_in(&txn, stream)?.as_ref(), rows)
    }

    /// A read transaction, for reading `rows_in` and `seal_in` of one stream consistently.
    pub fn begin_read(&self) -> Result<redb::ReadTransaction, JournalError> {
        self.db.begin_read().map_err(storage)
    }

    /// The seal of `stream`, or `None` when it is not sealed.
    pub fn seal(&self, stream: u64) -> Result<Option<SealRecord>, JournalError> {
        seal_in(&self.begin_read()?, stream)
    }

    /// Remove the stored records of `stream` in `txn`; its head stays.
    pub fn drop_records_in(
        &self,
        txn: &redb::WriteTransaction,
        stream: u64,
    ) -> Result<(), JournalError> {
        let mut records = txn.open_table(RECORDS).map_err(storage)?;
        records
            .retain_in((stream, 0)..=(stream, u64::MAX), |_, _| false)
            .map_err(storage)?;
        Ok(())
    }

    /// Whether `stream` has ended, judged from its head, or `None` when it has no readable head.
    pub fn ended_in(
        &self,
        txn: &redb::WriteTransaction,
        stream: u64,
    ) -> Result<Option<bool>, JournalError> {
        let heads = txn.open_table(HEADS).map_err(storage)?;
        let head = heads.get(stream).map_err(storage)?;
        Ok(head
            .and_then(|raw| Head::parse(stream, raw.value()))
            .map(|h| h.ended))
    }

    /// The seal of `stream` as seen by the write transaction `txn`.
    pub fn seal_for_write(
        &self,
        txn: &redb::WriteTransaction,
        stream: u64,
    ) -> Result<Option<SealRecord>, JournalError> {
        let seals = txn.open_table(SEALS).map_err(storage)?;
        let raw = seals.get(stream).map_err(storage)?;
        raw.map(|raw| decode_seal(stream, raw.value())).transpose()
    }

    /// Store `seal` for `stream` in `txn`.
    pub fn put_seal_in(
        &self,
        txn: &redb::WriteTransaction,
        stream: u64,
        seal: &SealRecord,
    ) -> Result<(), JournalError> {
        let raw = serde_json::to_vec(seal)
            .map_err(|e| JournalError::Storage(format!("cannot encode seal: {e}")))?;
        let mut seals = txn.open_table(SEALS).map_err(storage)?;
        seals.insert(stream, raw.as_slice()).map_err(storage)?;
        Ok(())
    }

    /// Every seal with its stream id, in order.
    pub fn seals(&self) -> Result<Vec<(u64, SealRecord)>, JournalError> {
        let txn = self.begin_read()?;
        let seals = txn.open_table(SEALS).map_err(storage)?;
        let mut out = vec![];
        for entry in seals.iter().map_err(storage)? {
            let (key, raw) = entry.map_err(storage)?;
            out.push((key.value(), decode_seal(key.value(), raw.value())?));
        }
        Ok(out)
    }

    /// The seals fully confirmed over members other than `voters` that are not re-encoding to
    /// `voters` yet: the ones the leader should reseal.
    pub fn reseal_candidates(
        &self,
        voters: &[u64],
    ) -> Result<Vec<(u64, SealRecord)>, JournalError> {
        let confirmed = |s: &SealRecord| s.members.iter().all(|m| s.confirmed.contains(m));
        Ok(self
            .seals()?
            .into_iter()
            .filter(|(_, s)| s.members != voters && confirmed(s))
            .filter(|(_, s)| s.pending.as_ref().is_none_or(|p| p.members != voters))
            .collect())
    }

    /// The ids of every ended stream without a seal, in order.
    pub fn ended_unsealed(&self) -> Result<Vec<u64>, JournalError> {
        let txn = self.db.begin_read().map_err(storage)?;
        let heads = txn.open_table(HEADS).map_err(storage)?;
        let seals = txn.open_table(SEALS).map_err(storage)?;
        let mut out = vec![];
        for entry in heads.iter().map_err(storage)? {
            let (key, raw) = entry.map_err(storage)?;
            let id = key.value();
            if Head::parse(id, raw.value()).is_some_and(|h| h.ended)
                && seals.get(id).map_err(storage)?.is_none()
            {
                out.push(id);
            }
        }
        Ok(out)
    }

    /// Whether `stream` exists and has not ended, judged from its head alone. An
    /// undecodable head is not live.
    pub fn live(&self, stream: u64) -> Result<bool, JournalError> {
        let txn = self.db.begin_read().map_err(storage)?;
        let heads = txn.open_table(HEADS).map_err(storage)?;
        let head = heads.get(stream).map_err(storage)?;
        Ok(head.is_some_and(|raw| Head::parse(stream, raw.value()).is_some_and(|h| !h.ended)))
    }

    /// Whether `stream` has a head, ended or not.
    pub fn exists(&self, stream: u64) -> Result<bool, JournalError> {
        let txn = self.db.begin_read().map_err(storage)?;
        let heads = txn.open_table(HEADS).map_err(storage)?;
        Ok(heads.get(stream).map_err(storage)?.is_some())
    }

    /// The ids of every live stream, in order.
    pub fn live_streams(&self) -> Result<Vec<u64>, JournalError> {
        let txn = self.db.begin_read().map_err(storage)?;
        let heads = txn.open_table(HEADS).map_err(storage)?;
        let mut out = vec![];
        for entry in heads.iter().map_err(storage)? {
            let (key, raw) = entry.map_err(storage)?;
            if Head::parse(key.value(), raw.value()).is_some_and(|h| !h.ended) {
                out.push(key.value());
            }
        }
        Ok(out)
    }

    /// Verify a whole stream and rebuild its thinking state, or `None` when the
    /// stream does not exist.
    pub fn restore(&self, stream: u64) -> Result<Option<ThinkingState>, JournalError> {
        Self::rebuild(stream, self.read(stream)?)
    }

    /// Rebuild the thinking state from the verified `records` of `stream`.
    pub fn rebuild(
        stream: u64,
        records: Vec<Record>,
    ) -> Result<Option<ThinkingState>, JournalError> {
        let mut state = None;
        let mut next_seq = 0;
        for record in records {
            state = Some(apply(stream, next_seq, state, record)?);
            next_seq += 1;
        }
        Ok(state.map(|state| ThinkingState { next_seq, ..state }))
    }
}

/// The stored records of `stream` as one byte string: each record, in order, behind its
/// length as four little-endian bytes.
pub fn rows_in(txn: &redb::ReadTransaction, stream: u64) -> Result<Vec<u8>, JournalError> {
    let records = txn.open_table(RECORDS).map_err(storage)?;
    let mut out = Vec::new();
    for entry in records
        .range((stream, 0)..=(stream, u64::MAX))
        .map_err(storage)?
    {
        let (_, value) = entry.map_err(storage)?;
        let row = value.value();
        let len = u32::try_from(row.len())
            .map_err(|_| JournalError::Storage("record too large".into()))?;
        out.extend_from_slice(&len.to_le_bytes());
        out.extend_from_slice(row);
    }
    Ok(out)
}

/// The seal of `stream` as seen by `txn`.
pub fn seal_in(
    txn: &redb::ReadTransaction,
    stream: u64,
) -> Result<Option<SealRecord>, JournalError> {
    let seals = txn.open_table(SEALS).map_err(storage)?;
    let raw = seals.get(stream).map_err(storage)?;
    raw.map(|raw| decode_seal(stream, raw.value())).transpose()
}

fn decode_seal(stream: u64, raw: &[u8]) -> Result<SealRecord, JournalError> {
    serde_json::from_slice(raw).map_err(|e| corrupt(stream, 0, format!("cannot decode seal: {e}")))
}

fn head_in(txn: &redb::ReadTransaction, stream: u64) -> Result<Option<Head>, JournalError> {
    let heads = txn.open_table(HEADS).map_err(storage)?;
    let raw = heads.get(stream).map_err(storage)?;
    raw.map(|raw| Head::decode(stream, raw.value())).transpose()
}

/// Decode and verify the `rows` of `stream` against its `head`.
fn verify_rows(
    stream: u64,
    head: Option<&Head>,
    mut rows: &[u8],
) -> Result<Vec<Record>, JournalError> {
    let mut out = Vec::new();
    let mut prev = [0; HASH_LEN];
    while !rows.is_empty() {
        let seq = out.len() as u64;
        let short = || corrupt(stream, seq, "record is too short");
        let (len, rest) = rows.split_first_chunk::<4>().ok_or_else(short)?;
        let (row, rest) = rest
            .split_at_checked(u32::from_le_bytes(*len) as usize)
            .ok_or_else(short)?;
        let (hash, record) = decode_record(stream, seq, &prev, row)?;
        out.push(record);
        prev = hash;
        rows = rest;
    }
    check_head(stream, head, out.len() as u64, &prev)?;
    Ok(out)
}

/// Require the stored head to describe exactly the records that were read.
fn check_head(
    stream: u64,
    head: Option<&Head>,
    next_seq: u64,
    last_hash: &Hash,
) -> Result<(), JournalError> {
    let Some(head) = head else {
        return match next_seq {
            0 => Ok(()),
            _ => Err(corrupt(stream, 0, "records exist without a stream head")),
        };
    };
    if head.seq + 1 != next_seq {
        let reason = format!("head is at seq {} but records end before it", head.seq);
        return Err(corrupt(stream, next_seq, reason));
    }
    if head.hash != *last_hash {
        return Err(corrupt(
            stream,
            head.seq,
            "last record does not match the head",
        ));
    }
    Ok(())
}

struct Head {
    seq: u64,
    hash: Hash,
    ended: bool,
}

impl Head {
    fn encode(&self, stream: u64) -> Vec<u8> {
        let ended = [u8::from(self.ended)];
        let checksum = record_hash(stream, self.seq, &self.hash, &ended);
        [&self.seq.to_le_bytes()[..], &self.hash, &ended, &checksum].concat()
    }

    fn decode(stream: u64, raw: &[u8]) -> Result<Self, JournalError> {
        Self::parse(stream, raw).ok_or_else(|| corrupt(stream, 0, "stream head is corrupt"))
    }

    fn parse(stream: u64, raw: &[u8]) -> Option<Self> {
        let (seq, rest) = raw.split_first_chunk::<8>()?;
        let (hash, rest) = rest.split_first_chunk::<HASH_LEN>()?;
        let (ended, checksum) = rest.split_first()?;
        let seq = u64::from_le_bytes(*seq);
        (checksum == record_hash(stream, seq, hash, &[*ended])).then_some(Self {
            seq,
            hash: *hash,
            ended: *ended == 1,
        })
    }
}

fn corrupt(stream: u64, seq: u64, reason: impl Into<String>) -> JournalError {
    JournalError::Corrupt {
        stream,
        seq,
        reason: reason.into(),
    }
}

fn record_hash(stream: u64, seq: u64, prev: &Hash, body: &[u8]) -> Hash {
    let mut hasher = blake3::Hasher::new();
    hasher.update(&[FORMAT]);
    hasher.update(&stream.to_le_bytes());
    hasher.update(&seq.to_le_bytes());
    hasher.update(prev);
    hasher.update(body);
    *hasher.finalize().as_bytes()
}

/// Verify one stored record against its position and return its hash and record.
fn decode_record(
    stream: u64,
    seq: u64,
    expected_prev: &Hash,
    raw: &[u8],
) -> Result<(Hash, Record), JournalError> {
    let short = || corrupt(stream, seq, "record is too short");
    let (format, rest) = raw.split_first().ok_or_else(short)?;
    let (prev, rest) = rest.split_at_checked(HASH_LEN).ok_or_else(short)?;
    let (hash, body) = rest.split_at_checked(HASH_LEN).ok_or_else(short)?;
    if *format != FORMAT {
        return Err(corrupt(stream, seq, format!("unknown format {format}")));
    }
    if prev != expected_prev {
        return Err(corrupt(
            stream,
            seq,
            "previous hash does not match the chain",
        ));
    }
    let computed = record_hash(stream, seq, expected_prev, body);
    if hash != computed {
        return Err(corrupt(stream, seq, "checksum mismatch"));
    }
    let record = serde_json::from_slice(body)
        .map_err(|e| corrupt(stream, seq, format!("cannot decode record: {e}")))?;
    Ok((computed, record))
}

/// Fold one verified record into the state rebuilt so far.
fn apply(
    stream: u64,
    seq: u64,
    state: Option<ThinkingState>,
    record: Record,
) -> Result<ThinkingState, JournalError> {
    match (state, record) {
        (
            None,
            Record::InferenceStart {
                engine,
                model_hash,
                tokenizer_hash,
                sampler,
                rng_state,
                prompt_tokens,
            },
        ) => Ok(ThinkingState {
            engine,
            model_hash,
            tokenizer_hash,
            sampler,
            prompt_tokens,
            tokens: Vec::new(),
            rng_state,
            next_seq: 0,
            ended: None,
        }),
        (Some(mut state), Record::Tokens { tokens, rng_state }) => {
            state.tokens.extend(tokens);
            state.rng_state = rng_state;
            Ok(state)
        }
        (Some(mut state), Record::InferenceEnd { reason }) => {
            state.ended = Some(reason);
            Ok(state)
        }
        (Some(mut state), Record::Cancelled) => {
            state.ended = Some("cancelled".into());
            Ok(state)
        }
        _ => Err(corrupt(stream, seq, "record is not valid at this position")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::storage::{TempDir, open};
    use crate::store::Store;
    use std::io::{BufRead, BufReader, Write};
    use std::process::{Command, Stdio};

    /// Set only in the child process of the crash test.
    const CRASH_DB_ENV: &str = "RS3_CRASH_TEST_DB";

    fn start() -> Record {
        Record::InferenceStart {
            engine: "fake".into(),
            model_hash: "model".into(),
            tokenizer_hash: "tokenizer".into(),
            sampler: r#"{"seed":42,"temperature":"0.7"}"#.into(),
            rng_state: vec![1],
            prompt_tokens: vec![10, 11, 12],
        }
    }

    fn tokens(tokens: &[u32], rng: u8) -> Record {
        Record::Tokens {
            tokens: tokens.to_vec(),
            rng_state: vec![rng],
        }
    }

    fn journal() -> (TempDir, Arc<Database>, Journal) {
        let dir = TempDir::new();
        let db = open(&dir.path().join("db")).unwrap();
        let journal = Journal::new(db.clone()).unwrap();
        (dir, db, journal)
    }

    /// A three-record stream 7: start, tokens, tokens.
    fn three_records(journal: &Journal) {
        journal.append(7, 0, &start()).unwrap();
        journal.append(7, 1, &tokens(&[1, 2], 2)).unwrap();
        journal.append(7, 2, &tokens(&[3], 3)).unwrap();
    }

    /// Change stored bytes directly, behind the journal's back.
    fn edit_record(db: &Database, seq: u64, edit: impl FnOnce(&mut Vec<u8>)) {
        let txn = db.begin_write().unwrap();
        {
            let mut records = txn.open_table(RECORDS).unwrap();
            let mut raw = records.get((7, seq)).unwrap().unwrap().value().to_vec();
            edit(&mut raw);
            records.insert((7, seq), raw.as_slice()).unwrap();
        }
        txn.commit().unwrap();
    }

    fn delete_record(db: &Database, seq: u64) {
        let txn = db.begin_write().unwrap();
        txn.open_table(RECORDS).unwrap().remove((7, seq)).unwrap();
        txn.commit().unwrap();
    }

    fn corrupt_seq(result: Result<Option<ThinkingState>, JournalError>) -> u64 {
        match result {
            Err(JournalError::Corrupt { seq, .. }) => seq,
            other => panic!("expected corruption, got {other:?}"),
        }
    }

    #[test]
    fn records_appended_in_one_transaction_commit_together() {
        let (_dir, db, journal) = journal();
        let txn = db.begin_write().unwrap();
        journal.append_in(&txn, 7, 0, &start()).unwrap();
        journal.append_in(&txn, 7, 1, &tokens(&[1], 1)).unwrap();
        txn.commit().unwrap();
        let state = journal.restore(7).unwrap().unwrap();
        assert_eq!(state.tokens, [1]);
        assert_eq!(state.next_seq, 2);
    }

    #[test]
    fn dropped_transaction_leaves_the_stream_unchanged() {
        let (_dir, db, journal) = journal();
        journal.append(7, 0, &start()).unwrap();
        let txn = db.begin_write().unwrap();
        journal.append_in(&txn, 7, 1, &tokens(&[1], 1)).unwrap();
        drop(txn);
        assert_eq!(journal.restore(7).unwrap().unwrap().next_seq, 1);
        journal.append(7, 1, &tokens(&[2], 2)).unwrap();
        assert_eq!(journal.restore(7).unwrap().unwrap().tokens, [2]);
    }

    #[test]
    fn second_append_in_a_transaction_sees_the_first() {
        let (_dir, db, journal) = journal();
        let txn = db.begin_write().unwrap();
        journal.append_in(&txn, 7, 0, &start()).unwrap();
        assert_eq!(
            journal.append_in(&txn, 7, 0, &start()),
            Err(JournalError::SeqConflict {
                stream: 7,
                expected: 0,
                actual: 1
            })
        );
    }

    #[test]
    fn live_streams_are_those_started_and_not_ended() {
        let (_dir, _db, journal) = journal();
        journal.append(1, 0, &start()).unwrap();
        journal.append(2, 0, &start()).unwrap();
        journal.append(2, 1, &Record::Cancelled).unwrap();
        journal.append(3, 0, &start()).unwrap();
        assert_eq!(journal.live_streams().unwrap(), vec![1, 3]);
        assert!(journal.live(1).unwrap());
        assert!(!journal.live(2).unwrap());
        assert!(!journal.live(9).unwrap());
    }

    #[test]
    fn missing_stream_restores_to_none() {
        let (_dir, _db, journal) = journal();
        assert_eq!(journal.restore(7), Ok(None));
    }

    #[test]
    fn restore_rebuilds_the_thinking_state() {
        let (_dir, _db, journal) = journal();
        three_records(&journal);
        let state = journal.restore(7).unwrap().unwrap();
        assert_eq!(state.engine, "fake");
        assert_eq!(state.model_hash, "model");
        assert_eq!(state.tokenizer_hash, "tokenizer");
        assert_eq!(state.sampler, r#"{"seed":42,"temperature":"0.7"}"#);
        assert_eq!(state.prompt_tokens, [10, 11, 12]);
        assert_eq!(state.tokens, [1, 2, 3]);
        assert_eq!(state.rng_state, [3]);
        assert_eq!(state.next_seq, 3);
        assert_eq!(state.ended, None);
    }

    #[test]
    fn stream_survives_reopening_the_database() {
        let dir = TempDir::new();
        let path = dir.path().join("db");
        {
            let journal = Journal::new(open(&path).unwrap()).unwrap();
            three_records(&journal);
        }
        let journal = Journal::new(open(&path).unwrap()).unwrap();
        let state = journal.restore(7).unwrap().unwrap();
        assert_eq!(state.tokens, [1, 2, 3]);
        journal.append(7, state.next_seq, &tokens(&[4], 4)).unwrap();
        assert_eq!(journal.restore(7).unwrap().unwrap().tokens, [1, 2, 3, 4]);
    }

    #[test]
    fn streams_are_independent() {
        let (_dir, _db, journal) = journal();
        three_records(&journal);
        journal.append(8, 0, &start()).unwrap();
        journal.append(8, 1, &tokens(&[99], 9)).unwrap();
        assert_eq!(journal.restore(7).unwrap().unwrap().tokens, [1, 2, 3]);
        assert_eq!(journal.restore(8).unwrap().unwrap().tokens, [99]);
    }

    #[test]
    fn stale_writer_is_refused_and_changes_nothing() {
        let (_dir, _db, journal) = journal();
        three_records(&journal);
        let conflict = |expected| JournalError::SeqConflict {
            stream: 7,
            expected,
            actual: 3,
        };
        assert_eq!(journal.append(7, 2, &tokens(&[9], 9)), Err(conflict(2)));
        assert_eq!(journal.append(7, 4, &tokens(&[9], 9)), Err(conflict(4)));
        assert_eq!(journal.restore(7).unwrap().unwrap().tokens, [1, 2, 3]);
    }

    #[test]
    fn stream_must_begin_with_exactly_one_start() {
        let (_dir, _db, journal) = journal();
        let bad = |seq| {
            Err(JournalError::InvalidRecord {
                stream: 7,
                seq,
                reason: "a stream has one start record, as its first record",
            })
        };
        assert_eq!(journal.append(7, 0, &tokens(&[1], 1)), bad(0));
        assert_eq!(journal.restore(7), Ok(None));
        journal.append(7, 0, &start()).unwrap();
        assert_eq!(journal.append(7, 1, &start()), bad(1));
    }

    fn script_start() -> Record {
        Record::ScriptStart {
            name: "job".into(),
            source: "export default () => 1".into(),
        }
    }

    fn op_ok(op: &str, result: &str) -> Record {
        Record::OpResult {
            op: op.into(),
            args: vec!["k".into()],
            result: Ok(result.into()),
        }
    }

    fn script_stream(journal: &Journal) -> Vec<Record> {
        let records = vec![
            script_start(),
            op_ok("get", "v"),
            Record::OpResult {
                op: "put".into(),
                args: vec!["k".into(), "v".into()],
                result: Err(OpError {
                    class: "storage".into(),
                    message: "boom".into(),
                }),
            },
        ];
        for (seq, record) in records.iter().enumerate() {
            journal.append(9, seq as u64, record).unwrap();
        }
        records
    }

    #[test]
    fn script_stream_round_trips_through_read_and_reopening() {
        let dir = TempDir::new();
        let path = dir.path().join("db");
        let db = open(&path).unwrap();
        let journal = Journal::new(db.clone()).unwrap();
        let mut expected = script_stream(&journal);
        let end = Record::ScriptEnd {
            outcome: Err(ScriptFailure::JsTimeout),
        };
        journal.append(9, 3, &end).unwrap();
        expected.push(end);
        assert_eq!(journal.read(9).unwrap(), expected);
        drop((journal, db));
        let journal = Journal::new(open(&path).unwrap()).unwrap();
        assert_eq!(journal.read(9).unwrap(), expected);
    }

    #[test]
    fn code_stream_round_trips_and_nothing_follows_its_end() {
        let (_dir, _db, journal) = journal();
        let records = vec![
            Record::CodeStart {
                task: "t".into(),
                spec: "s".into(),
                max_iterations: 3,
                budget: 100,
                seed: 7,
                engine: "replay".into(),
                model_hash: "m".into(),
                checker_hash: "c".into(),
            },
            Record::ReplyStart {
                iteration: 1,
                attempt: 0,
                prompt: "p".into(),
                prompt_tokens: vec![1, 2],
            },
            tokens(&[104, 105], 1),
            Record::ReplyEnd {
                reason: "eos".into(),
            },
            Record::Check {
                diagnostics: vec![Diagnostic {
                    file: "a.ts".into(),
                    line: 1,
                    column: 2,
                    code: 2322,
                    message: "bad".into(),
                }],
                js: Some("x".into()),
            },
            Record::Run(RunOutput {
                status: "passed".into(),
                tests: vec![],
                logs: vec!["l".into()],
                error: None,
            }),
            Record::CodeEnd {
                outcome: "success".into(),
            },
        ];
        for (seq, record) in records.iter().enumerate() {
            journal.append(4, seq as u64, record).unwrap();
        }
        assert_eq!(journal.read(4).unwrap(), records);
        assert!(journal.append(4, 7, &tokens(&[1], 2)).is_err());
    }

    #[test]
    fn reading_a_missing_stream_is_empty() {
        let (_dir, _db, journal) = journal();
        assert_eq!(journal.read(5), Ok(vec![]));
    }

    #[test]
    fn flipped_byte_in_an_op_record_is_corrupt_at_that_seq() {
        let (_dir, db, journal) = journal();
        script_stream(&journal);
        let txn = db.begin_write().unwrap();
        {
            let mut records = txn.open_table(RECORDS).unwrap();
            let mut raw = records.get((9, 1)).unwrap().unwrap().value().to_vec();
            let at = raw.windows(1).rposition(|w| w == b"v").unwrap();
            raw[at] = b'w';
            records.insert((9, 1), raw.as_slice()).unwrap();
        }
        txn.commit().unwrap();
        assert!(matches!(
            journal.read(9),
            Err(JournalError::Corrupt { seq: 1, .. })
        ));
    }

    #[test]
    fn script_end_refuses_more_records() {
        let (_dir, _db, journal) = journal();
        script_stream(&journal);
        let end = Record::ScriptEnd {
            outcome: Ok("done".into()),
        };
        journal.append(9, 3, &end).unwrap();
        assert_eq!(
            journal.append(9, 4, &op_ok("get", "x")),
            Err(JournalError::Ended { stream: 9 })
        );
    }

    #[test]
    fn script_stream_must_begin_with_exactly_one_script_start() {
        let (_dir, _db, journal) = journal();
        let bad = |seq| {
            Err(JournalError::InvalidRecord {
                stream: 9,
                seq,
                reason: "a stream has one start record, as its first record",
            })
        };
        assert_eq!(journal.append(9, 0, &op_ok("get", "v")), bad(0));
        journal.append(9, 0, &script_start()).unwrap();
        assert_eq!(journal.append(9, 1, &script_start()), bad(1));
    }

    #[test]
    fn restoring_a_script_stream_reports_corruption() {
        let (_dir, _db, journal) = journal();
        script_stream(&journal);
        assert_eq!(corrupt_seq(journal.restore(9)), 0);
    }

    #[test]
    fn script_failures_have_stable_codes() {
        assert_eq!(ScriptFailure::JsError.code(), "js_error");
        assert_eq!(ScriptFailure::JsTimeout.code(), "js_timeout");
        assert_eq!(ScriptFailure::JsHeapLimit.code(), "js_heap_limit");
        assert_eq!(ScriptFailure::ReplayDiverged.code(), "replay_diverged");
    }

    #[test]
    fn ended_stream_refuses_more_records() {
        let (_dir, _db, journal) = journal();
        three_records(&journal);
        let end = Record::InferenceEnd {
            reason: "stop".into(),
        };
        journal.append(7, 3, &end).unwrap();
        assert_eq!(
            journal.append(7, 4, &tokens(&[9], 9)),
            Err(JournalError::Ended { stream: 7 })
        );
        let state = journal.restore(7).unwrap().unwrap();
        assert_eq!(state.ended.as_deref(), Some("stop"));
        assert_eq!(state.next_seq, 4);
    }

    #[test]
    fn cancelled_stream_refuses_more_records_and_restores_its_tokens() {
        let (_dir, _db, journal) = journal();
        three_records(&journal);
        let before = journal.restore(7).unwrap().unwrap();
        journal.append(7, 3, &Record::Cancelled).unwrap();
        assert_eq!(
            journal.append(7, 4, &tokens(&[9], 9)),
            Err(JournalError::Ended { stream: 7 })
        );
        let state = journal.restore(7).unwrap().unwrap();
        assert_eq!(state.ended.as_deref(), Some("cancelled"));
        assert_eq!(state.tokens, before.tokens);
    }

    #[test]
    fn altered_token_is_detected_even_when_the_record_still_parses() {
        let (_dir, db, journal) = journal();
        three_records(&journal);
        edit_record(&db, 1, |raw| {
            let at = raw.windows(5).position(|w| w == b"[1,2]").unwrap();
            raw[at + 3] = b'9';
        });
        assert_eq!(corrupt_seq(journal.restore(7)), 1);
    }

    #[test]
    fn flipped_stored_hash_is_detected() {
        let (_dir, db, journal) = journal();
        three_records(&journal);
        edit_record(&db, 2, |raw| raw[1 + HASH_LEN] ^= 1);
        assert_eq!(corrupt_seq(journal.restore(7)), 2);
    }

    #[test]
    fn flipped_previous_hash_is_detected() {
        let (_dir, db, journal) = journal();
        three_records(&journal);
        edit_record(&db, 2, |raw| raw[1] ^= 1);
        assert_eq!(corrupt_seq(journal.restore(7)), 2);
    }

    #[test]
    fn unknown_format_is_detected() {
        let (_dir, db, journal) = journal();
        three_records(&journal);
        edit_record(&db, 0, |raw| raw[0] = FORMAT + 1);
        assert_eq!(corrupt_seq(journal.restore(7)), 0);
    }

    #[test]
    fn truncated_records_are_detected_at_any_length() {
        let (_dir, db, journal) = journal();
        three_records(&journal);
        for len in [64, 33, 32, 1, 0] {
            edit_record(&db, 1, |raw| raw.truncate(len));
            assert_eq!(corrupt_seq(journal.restore(7)), 1, "length {len}");
        }
    }

    #[test]
    fn missing_middle_record_is_detected() {
        let (_dir, db, journal) = journal();
        three_records(&journal);
        delete_record(&db, 1);
        assert_eq!(corrupt_seq(journal.restore(7)), 1);
    }

    #[test]
    fn missing_last_record_is_detected() {
        let (_dir, db, journal) = journal();
        three_records(&journal);
        delete_record(&db, 2);
        assert_eq!(corrupt_seq(journal.restore(7)), 2);
    }

    #[test]
    fn any_corrupted_head_byte_stops_reads_and_writes() {
        let (_dir, db, journal) = journal();
        three_records(&journal);
        journal
            .append(
                7,
                3,
                &Record::InferenceEnd {
                    reason: "stop".into(),
                },
            )
            .unwrap();
        let edit_head = |edit: &dyn Fn(&mut Vec<u8>)| {
            let txn = db.begin_write().unwrap();
            {
                let mut heads = txn.open_table(HEADS).unwrap();
                let mut raw = heads.get(7).unwrap().unwrap().value().to_vec();
                edit(&mut raw);
                heads.insert(7, raw.as_slice()).unwrap();
            }
            txn.commit().unwrap();
        };
        let len = db
            .begin_read()
            .unwrap()
            .open_table(HEADS)
            .unwrap()
            .get(7)
            .unwrap()
            .unwrap()
            .value()
            .len();
        for at in 0..len {
            edit_head(&|raw| raw[at] ^= 1);
            let read = journal.restore(7);
            assert!(
                matches!(read, Err(JournalError::Corrupt { .. })),
                "byte {at}: {read:?}"
            );
            let write = journal.append(7, 4, &tokens(&[9], 9));
            assert!(
                matches!(write, Err(JournalError::Corrupt { .. })),
                "byte {at}: {write:?}"
            );
            edit_head(&|raw| raw[at] ^= 1);
        }
    }

    #[test]
    fn missing_head_is_detected() {
        let (_dir, db, journal) = journal();
        three_records(&journal);
        let txn = db.begin_write().unwrap();
        txn.open_table(HEADS).unwrap().remove(7).unwrap();
        txn.commit().unwrap();
        assert_eq!(corrupt_seq(journal.restore(7)), 0);
    }

    /// The writer the crash test kills. It does nothing in a normal test run.
    ///
    /// It continues the stream from what is on disk, and reports each token and
    /// store write only after they are committed.
    #[test]
    fn crash_test_writer() {
        let Ok(path) = std::env::var(CRASH_DB_ENV) else {
            return;
        };
        let db = open(path.as_ref()).unwrap();
        let journal = Journal::new(db.clone()).unwrap();
        let store = Store::durable(db).unwrap();
        let state = match journal.restore(1).unwrap() {
            Some(state) => state,
            None => {
                journal.append(1, 0, &start()).unwrap();
                journal.restore(1).unwrap().unwrap()
            }
        };
        let mut seq = state.next_seq;
        let mut token = u32::try_from(state.tokens.len()).unwrap();
        let mut out = std::io::stdout();
        loop {
            journal.append(1, seq, &tokens(&[token], 0)).unwrap();
            store
                .insert_all([("last".to_owned(), token.to_string())])
                .unwrap();
            writeln!(out, "ACK {token}").unwrap();
            out.flush().unwrap();
            seq += 1;
            token += 1;
        }
    }

    /// `kill -9` a writer three times, and require that every acknowledged token
    /// and store write survives and that the next run continues without a gap.
    ///
    /// This covers a process crash only. The operating system still flushes its
    /// page cache afterwards, so power loss needs the VM tests.
    #[test]
    fn acknowledged_work_survives_kill_9_and_continues() {
        let dir = TempDir::new();
        let path = dir.path().join("db");
        let mut acked_total = None;
        for _ in 0..3 {
            let mut child = Command::new(std::env::current_exe().unwrap())
                .args([
                    "--exact",
                    "journal::tests::crash_test_writer",
                    "--nocapture",
                    "--test-threads=1",
                ])
                .env(CRASH_DB_ENV, &path)
                .stdout(Stdio::piped())
                .stderr(Stdio::null())
                .spawn()
                .unwrap();
            let mut lines = BufReader::new(child.stdout.take().unwrap()).lines();
            let mut seen = 0;
            let mut acked = acked_total;
            while seen < 25 {
                let line = lines.next().expect("writer stopped early").unwrap();
                // libtest may print its own text on the same line first.
                if let Some((_, n)) = line.split_once("ACK ") {
                    acked = Some(n.trim().parse::<u32>().unwrap());
                    seen += 1;
                }
            }
            child.kill().unwrap();
            for line in lines {
                if let Some((_, n)) = line.unwrap().split_once("ACK ") {
                    // A partial last line is an ack the test cannot read in full.
                    if let Ok(n) = n.trim().parse::<u32>() {
                        acked = Some(n);
                    }
                }
            }
            child.wait().unwrap();
            let acked = acked.unwrap();
            acked_total = Some(acked);

            let db = open(&path).unwrap();
            let state = Journal::new(db.clone())
                .unwrap()
                .restore(1)
                .unwrap()
                .unwrap();
            let expected: Vec<u32> = (0..u32::try_from(state.tokens.len()).unwrap()).collect();
            assert_eq!(state.tokens, expected, "tokens have a gap or a duplicate");
            let durable_tokens = u32::try_from(state.tokens.len()).unwrap();
            assert!(
                durable_tokens > acked,
                "acknowledged token {acked} was lost; {durable_tokens} survived"
            );
            let last: u32 = Store::durable(db)
                .unwrap()
                .get("last")
                .unwrap()
                .parse()
                .unwrap();
            assert!(
                last >= acked,
                "acknowledged store write {acked} was lost; found {last}"
            );
        }
    }
}
