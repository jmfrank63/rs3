//! Deterministic git objects for coding goals and the replicated repository store.
//!
//! A passing coding goal gets one read-only repository `goal-{id}` with one root commit on
//! `refs/heads/main`. Object ids and bytes depend only on the goal id, task, files and seed, never
//! on the clock or the node: the author and committer are fixed and the tree is sorted by name.

use std::collections::BTreeMap;

use miniz_oxide::deflate::compress_to_vec_zlib;
use redb::{Database, ReadableDatabase, ReadableTable, TableDefinition};
use serde::{Deserialize, Serialize};
use sha1::{Digest, Sha1};

use crate::journal::{JournalError, dump_table, storage};

/// Loose objects by `"{repository}/{object-id-hex}"`, holding the zlib-compressed git object.
const OBJECTS: TableDefinition<&str, &[u8]> = TableDefinition::new("git_objects");
/// The commit id each repository's `refs/heads/main` names.
const REFS: TableDefinition<&str, &str> = TableDefinition::new("git_refs");

const AUTHOR: &str = "rs3 <rs3@localhost> 0 +0000";

/// Every repository row, as a snapshot carries it.
#[derive(Serialize, Deserialize, Default, Debug, Clone, PartialEq, Eq)]
pub struct Image {
    /// `(repository/object-id, compressed bytes)`.
    pub objects: Vec<(String, Vec<u8>)>,
    /// `(repository, commit id)`.
    pub refs: Vec<(String, String)>,
}

/// The result of writing a repository action.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Written {
    /// The ref was absent or already named this commit.
    Ok,
    /// The ref names another commit; nothing was written.
    Conflict,
}

/// One deterministic repository ready to store.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Commit {
    pub repository: String,
    pub commit: String,
    /// `(object id hex, compressed loose object bytes)`, sorted by id.
    pub objects: Vec<(String, Vec<u8>)>,
}

/// Whether a file name is safe to store in a git tree.
pub fn safe_file_name(name: &str) -> bool {
    !name.is_empty()
        && !name.starts_with('/')
        && !name
            .split('/')
            .any(|part| part.is_empty() || part == "." || part == ".." || part == ".git")
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn object_id(kind: &str, content: &[u8]) -> String {
    let mut hasher = Sha1::new();
    hasher.update(format!("{kind} {}\0", content.len()).as_bytes());
    hasher.update(content);
    hex(&hasher.finalize())
}

fn loose(kind: &str, content: &[u8]) -> Vec<u8> {
    let raw = [format!("{kind} {}\0", content.len()).as_bytes(), content].concat();
    compress_to_vec_zlib(&raw, 6)
}

fn object_key(repository: &str, id: &str) -> String {
    format!("{repository}/{id}")
}

enum Node {
    File(Vec<u8>),
    Dir(BTreeMap<String, Node>),
}

struct Builder {
    objects: BTreeMap<String, Vec<u8>>,
}

impl Builder {
    fn add(&mut self, kind: &str, content: &[u8]) -> String {
        let id = object_id(kind, content);
        self.objects
            .entry(id.clone())
            .or_insert_with(|| loose(kind, content));
        id
    }

    fn tree(&mut self, node: &BTreeMap<String, Node>) -> String {
        let mut entries: Vec<(Vec<u8>, &str, &str, String)> = Vec::new();
        for (name, child) in node {
            match child {
                Node::File(content) => {
                    let id = self.add("blob", content);
                    entries.push((name.as_bytes().to_vec(), "100644", name, id));
                }
                Node::Dir(tree) => {
                    let id = self.tree(tree);
                    let mut key = name.as_bytes().to_vec();
                    key.push(b'/');
                    entries.push((key, "40000", name, id));
                }
            }
        }
        entries.sort_by(|a, b| a.0.cmp(&b.0));
        let mut content = Vec::new();
        for (_, mode, name, id) in entries {
            content.extend_from_slice(mode.as_bytes());
            content.push(b' ');
            content.extend_from_slice(name.as_bytes());
            content.push(0);
            content.extend_from_slice(&decode_hex(&id));
        }
        self.add("tree", &content)
    }
}

fn decode_hex(id: &str) -> [u8; 20] {
    let mut out = [0u8; 20];
    for (i, pair) in id.as_bytes().chunks(2).take(20).enumerate() {
        let digit = |b: u8| match b {
            b'0'..=b'9' => b - b'0',
            b'a'..=b'f' => b - b'a' + 10,
            _ => 0,
        };
        if let [a, b] = pair {
            out[i] = digit(*a) << 4 | digit(*b);
        }
    }
    out
}

/// Build the deterministic repository for a passing coding goal.
pub fn build(goal_id: u64, task: &str, files: &[(String, String)]) -> Result<Commit, String> {
    let mut root = BTreeMap::new();
    for (name, content) in files {
        if !safe_file_name(name) {
            return Err(format!("unsafe file name {name:?}"));
        }
        let mut parts: Vec<&str> = name.split('/').collect();
        let file = parts.pop().unwrap_or_default();
        let mut node = &mut root;
        for part in parts {
            let entry = node
                .entry(part.to_owned())
                .or_insert_with(|| Node::Dir(BTreeMap::new()));
            node = match entry {
                Node::Dir(next) => next,
                Node::File(_) => return Err(format!("file name conflict at {part:?}")),
            };
        }
        if node.contains_key(file) {
            return Err(format!("duplicate file name {name:?}"));
        }
        node.insert(file.to_owned(), Node::File(content.as_bytes().to_vec()));
    }
    let mut builder = Builder {
        objects: BTreeMap::new(),
    };
    let tree = builder.tree(&root);
    let message = format!("coding goal {goal_id}: {task}\n");
    let commit_content = format!("tree {tree}\nauthor {AUTHOR}\ncommitter {AUTHOR}\n\n{message}");
    let commit = builder.add("commit", commit_content.as_bytes());
    Ok(Commit {
        repository: format!("goal-{goal_id}"),
        commit,
        objects: builder.objects.into_iter().collect(),
    })
}

/// Every object and ref row as of `txn`.
pub(crate) fn dump_in(txn: &redb::ReadTransaction) -> Result<Image, JournalError> {
    Ok(Image {
        objects: dump_table(txn, OBJECTS, |key, value| (key.to_owned(), value.to_vec()))?,
        refs: dump_table(txn, REFS, |key, value| (key.to_owned(), value.to_owned()))?,
    })
}

/// Make the repository tables in `txn` hold exactly `image`.
pub(crate) fn replace_in(txn: &redb::WriteTransaction, image: &Image) -> Result<(), JournalError> {
    txn.delete_table(OBJECTS).map_err(storage)?;
    txn.delete_table(REFS).map_err(storage)?;
    {
        let mut objects = txn.open_table(OBJECTS).map_err(storage)?;
        for (key, bytes) in &image.objects {
            objects
                .insert(key.as_str(), bytes.as_slice())
                .map_err(storage)?;
        }
    }
    {
        let mut refs = txn.open_table(REFS).map_err(storage)?;
        for (key, commit) in &image.refs {
            refs.insert(key.as_str(), commit.as_str())
                .map_err(storage)?;
        }
    }
    Ok(())
}

/// Write a repository's objects and set its ref idempotently. A ref that already names another
/// commit is a conflict and writes nothing.
pub(crate) fn write_in(
    txn: &redb::WriteTransaction,
    repository: &str,
    commit: &str,
    objects: &[(String, Vec<u8>)],
) -> Result<Written, JournalError> {
    {
        let refs = txn.open_table(REFS).map_err(storage)?;
        if let Some(existing) = refs.get(repository).map_err(storage)? {
            let existing = existing.value().to_owned();
            if existing != commit {
                return Ok(Written::Conflict);
            }
        }
    }
    {
        let mut table = txn.open_table(OBJECTS).map_err(storage)?;
        for (id, bytes) in objects {
            let key = object_key(repository, id);
            table
                .insert(key.as_str(), bytes.as_slice())
                .map_err(storage)?;
        }
    }
    {
        let mut refs = txn.open_table(REFS).map_err(storage)?;
        refs.insert(repository, commit).map_err(storage)?;
    }
    Ok(Written::Ok)
}

/// The object bytes for `repository` and `id`, or `None` when absent.
pub fn object(db: &Database, repository: &str, id: &str) -> Result<Option<Vec<u8>>, JournalError> {
    let txn = db.begin_read().map_err(storage)?;
    let table = match txn.open_table(OBJECTS) {
        Ok(table) => table,
        Err(redb::TableError::TableDoesNotExist(_)) => return Ok(None),
        Err(e) => return Err(storage(e)),
    };
    let key = object_key(repository, id);
    Ok(table
        .get(key.as_str())
        .map_err(storage)?
        .map(|v| v.value().to_vec()))
}

/// The commit id `repository`'s `refs/heads/main` names, or `None` when absent.
pub fn head(db: &Database, repository: &str) -> Result<Option<String>, JournalError> {
    let txn = db.begin_read().map_err(storage)?;
    let table = match txn.open_table(REFS) {
        Ok(table) => table,
        Err(redb::TableError::TableDoesNotExist(_)) => return Ok(None),
        Err(e) => return Err(storage(e)),
    };
    Ok(table
        .get(repository)
        .map_err(storage)?
        .map(|v| v.value().to_owned()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn commit_ids_are_deterministic_and_match_git() {
        let files = vec![("a.ts".to_owned(), "const x = 1;\n".to_owned())];
        let first = build(1, "write x", &files).unwrap();
        let second = build(1, "write x", &files).unwrap();
        assert_eq!(first, second);
        assert_eq!(first.commit.len(), 40);
        assert!(first.commit.chars().all(|c| c.is_ascii_hexdigit()));
        assert_eq!(first.repository, "goal-1");
        assert!(first.objects.iter().any(|(id, _)| *id == first.commit));
        assert!(
            first
                .objects
                .iter()
                .any(|(id, _)| id == "943c458c79e20eb248d0a38635d1db9fc6510857")
        );
        assert_eq!(first.objects.len(), 3);
    }

    #[test]
    fn nested_files_build_subtrees_and_unsafe_names_are_refused() {
        let nested = build(
            2,
            "nested",
            &[
                ("src/a.ts".to_owned(), "1".to_owned()),
                ("README".to_owned(), "2".to_owned()),
            ],
        )
        .unwrap();
        assert_ne!(nested.commit, build(2, "nested", &[]).unwrap().commit);
        for bad in ["", "/abs", "../x", "a/../x", ".git/x", "a/.git"] {
            assert!(
                build(3, "bad", &[(bad.to_owned(), "x".to_owned())]).is_err(),
                "{bad}"
            );
        }
    }

    #[test]
    fn write_is_idempotent_and_refuses_a_conflict() {
        let dir = crate::storage::TempDir::new();
        let db = crate::storage::open(&dir.path().join("git.db")).unwrap();
        let plan = build(1, "x", &[("a.ts".to_owned(), "1".to_owned())]).unwrap();
        let other = build(1, "y", &[("a.ts".to_owned(), "1".to_owned())]).unwrap();
        let txn = db.begin_write().unwrap();
        assert_eq!(
            write_in(&txn, &plan.repository, &plan.commit, &plan.objects).unwrap(),
            Written::Ok
        );
        txn.commit().unwrap();
        let txn = db.begin_write().unwrap();
        assert_eq!(
            write_in(&txn, &plan.repository, &plan.commit, &plan.objects).unwrap(),
            Written::Ok
        );
        assert_eq!(
            write_in(&txn, &plan.repository, &other.commit, &other.objects).unwrap(),
            Written::Conflict
        );
        txn.commit().unwrap();
        assert_eq!(
            head(&db, &plan.repository).unwrap().as_deref(),
            Some(plan.commit.as_str())
        );
        for (id, bytes) in &plan.objects {
            assert_eq!(
                object(&db, &plan.repository, id).unwrap().as_deref(),
                Some(bytes.as_slice())
            );
        }
        assert_eq!(object(&db, &plan.repository, "nope").unwrap(), None);
        assert_eq!(head(&db, "nope").unwrap(), None);
    }
}
