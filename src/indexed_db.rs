//! IndexedDB storage: per origin and database name, object stores of records
//! under spec keys, with indexes over the page's computed index keys. Records
//! hold the JSON text the page side produced for the value. Keys arrive in a
//! wire format (see [`parse_key`]) and leave as JSON (see [`key_json`]).

use std::cmp::Ordering;
use std::collections::{BTreeMap, BTreeSet};
use std::ops::{Bound, RangeBounds};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU32, Ordering as AtomicOrdering};
use std::sync::{Mutex, MutexGuard, PoisonError};

/// A spec key: numbers, dates, strings (UTF-16 code units), binary, arrays.
#[derive(Clone, Debug, PartialEq)]
pub enum Key {
    Number(f64),
    Date(f64),
    String(Vec<u16>),
    Binary(Vec<u8>),
    Array(Vec<Key>),
}

impl Key {
    fn rank(&self) -> u8 {
        match self {
            Key::Number(_) => 0,
            Key::Date(_) => 1,
            Key::String(_) => 2,
            Key::Binary(_) => 3,
            Key::Array(_) => 4,
        }
    }
}

impl Eq for Key {}

impl PartialOrd for Key {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for Key {
    fn cmp(&self, other: &Self) -> Ordering {
        match (self, other) {
            (Key::Number(a), Key::Number(b)) | (Key::Date(a), Key::Date(b)) => a.total_cmp(b),
            (Key::String(a), Key::String(b)) => a.cmp(b),
            (Key::Binary(a), Key::Binary(b)) => a.cmp(b),
            (Key::Array(a), Key::Array(b)) => a.cmp(b),
            _ => self.rank().cmp(&other.rank()),
        }
    }
}

/// A DOM-style error: the exception name and its message.
#[derive(Debug, PartialEq)]
pub struct Failure {
    pub name: &'static str,
    pub message: String,
}

fn fail(name: &'static str, message: &str) -> Failure {
    Failure { name, message: message.to_string() }
}

/// Parses the wire format the page writes: `n<number>;` and `d<ms>;` for
/// numbers and dates, `s<hex of UTF-16 units, 4 digits each>;` for strings,
/// `b<hex>;` for binary, and `a<count>;` followed by that many keys.
pub fn parse_key(wire: &str) -> Option<Key> {
    let (key, rest) = read_key(wire.as_bytes())?;
    rest.is_empty().then_some(key)
}

fn read_key(input: &[u8]) -> Option<(Key, &[u8])> {
    let (&tag, rest) = input.split_first()?;
    let end = rest.iter().position(|&b| b == b';');
    match tag {
        b'n' | b'd' => {
            let end = end?;
            let number: f64 = std::str::from_utf8(&rest[..end]).ok()?.parse().ok()?;
            if number.is_nan() {
                return None;
            }
            let number = if number == 0.0 { 0.0 } else { number };
            let key = if tag == b'n' { Key::Number(number) } else { Key::Date(number) };
            Some((key, &rest[end + 1..]))
        }
        b's' => {
            let end = end?;
            let hex = &rest[..end];
            if hex.len() % 4 != 0 {
                return None;
            }
            let units = hex
                .chunks(4)
                .map(|c| hex_digits(c).and_then(|v| u16::try_from(v).ok()))
                .collect::<Option<Vec<u16>>>()?;
            Some((Key::String(units), &rest[end + 1..]))
        }
        b'b' => {
            let end = end?;
            let bytes = hex_bytes(&rest[..end])?;
            Some((Key::Binary(bytes), &rest[end + 1..]))
        }
        b'a' => {
            let end = end?;
            let count: usize = std::str::from_utf8(&rest[..end]).ok()?.parse().ok()?;
            let mut items = Vec::new();
            let mut cursor = &rest[end + 1..];
            for _ in 0..count {
                let (key, next) = read_key(cursor)?;
                items.push(key);
                cursor = next;
            }
            Some((Key::Array(items), cursor))
        }
        _ => None,
    }
}

fn hex_digits(digits: &[u8]) -> Option<u32> {
    let text = std::str::from_utf8(digits).ok()?;
    u32::from_str_radix(text, 16).ok()
}

fn hex_bytes(digits: &[u8]) -> Option<Vec<u8>> {
    if digits.len() % 2 != 0 {
        return None;
    }
    digits.chunks(2).map(|c| hex_digits(c).and_then(|v| u8::try_from(v).ok())).collect()
}

/// The key as JSON: numbers as numbers, dates as `{"$date":ms}`, binary as
/// `{"$bin":"hex"}`, non-finite numbers as `{"$num":"Infinity"}`.
pub fn key_json(key: &Key) -> String {
    match key {
        Key::Number(n) if n.is_finite() => format!("{n}"),
        Key::Number(n) => format!("{{\"$num\":\"{}\"}}", if *n > 0.0 { "Infinity" } else { "-Infinity" }),
        Key::Date(ms) => format!("{{\"$date\":{ms}}}"),
        Key::String(units) => json_string(&String::from_utf16_lossy(units)),
        Key::Binary(bytes) => {
            let hex: String = bytes.iter().map(|b| format!("{b:02x}")).collect();
            format!("{{\"$bin\":\"{hex}\"}}")
        }
        Key::Array(items) => format!("[{}]", items.iter().map(key_json).collect::<Vec<_>>().join(",")),
    }
}

/// `text` as a JSON string literal.
pub fn json_string(text: &str) -> String {
    let mut out = String::from("\"");
    for c in text.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

/// A key range: optional lower and upper bounds, each with an "open" flag.
#[derive(Clone, Debug, Default)]
pub struct KeyRange {
    pub lower: Option<(Key, bool)>,
    pub upper: Option<(Key, bool)>,
}

impl KeyRange {
    pub fn all() -> Self {
        Self::default()
    }

    pub fn only(key: Key) -> Self {
        Self { lower: Some((key.clone(), false)), upper: Some((key, false)) }
    }

    /// Whether the range can hold any key (BTreeMap::range panics otherwise).
    fn is_empty(&self) -> bool {
        match (&self.lower, &self.upper) {
            (Some((l, lo)), Some((u, uo))) => match l.cmp(u) {
                Ordering::Greater => true,
                Ordering::Equal => *lo || *uo,
                Ordering::Less => false,
            },
            _ => false,
        }
    }

    pub fn contains(&self, key: &Key) -> bool {
        let above = self.lower.as_ref().is_none_or(|(l, open)| if *open { key > l } else { key >= l });
        let below = self.upper.as_ref().is_none_or(|(u, open)| if *open { key < u } else { key <= u });
        above && below
    }
}

impl RangeBounds<Key> for KeyRange {
    fn start_bound(&self) -> Bound<&Key> {
        match &self.lower {
            None => Bound::Unbounded,
            Some((k, true)) => Bound::Excluded(k),
            Some((k, false)) => Bound::Included(k),
        }
    }

    fn end_bound(&self) -> Bound<&Key> {
        match &self.upper {
            None => Bound::Unbounded,
            Some((k, true)) => Bound::Excluded(k),
            Some((k, false)) => Bound::Included(k),
        }
    }
}

#[derive(Clone, Debug, Default)]
struct Record {
    value: String,
    /// The index keys this record was filed under, per index name.
    index_entries: Vec<(String, Vec<Key>)>,
}

#[derive(Clone, Debug, Default)]
pub struct Index {
    pub key_path: String,
    pub unique: bool,
    pub multi_entry: bool,
    entries: BTreeMap<Key, BTreeSet<Key>>,
}

#[derive(Clone, Debug, Default)]
pub struct Store {
    pub key_path: Option<String>,
    pub auto_increment: bool,
    next_key: u64,
    records: BTreeMap<Key, Record>,
    pub indexes: BTreeMap<String, Index>,
}

#[derive(Clone, Debug, Default)]
pub struct Database {
    pub version: u64,
    pub stores: BTreeMap<String, Store>,
}

/// One row of a query: the key the row sits under (a primary key for a
/// store, an index key for an index), the primary key and the value.
#[derive(Clone, Debug, PartialEq)]
pub struct Hit {
    pub key: Key,
    pub primary: Key,
    pub value: String,
}

/// The outcome of opening a database at a version.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Opened {
    pub old_version: u64,
    pub new_version: u64,
    pub upgrade: bool,
}

/// The profile's databases. With a directory they are kept there: one file
/// per origin and database, written by [`IndexedDb::flush`].
#[derive(Default)]
pub struct IndexedDb {
    databases: Mutex<BTreeMap<(String, String), Database>>,
    dir: Option<PathBuf>,
    /// Undo logs of the transactions in progress, by journal id.
    journals: Mutex<BTreeMap<u32, Vec<Undo>>>,
    next_journal: AtomicU32,
}

/// How to take back one change: a record's previous state, or a whole
/// database's (for schema changes and versions).
enum Undo {
    Record { origin: String, name: String, store: String, key: Key, previous: Option<Record> },
    Database { origin: String, name: String, previous: Option<Database> },
    Generator { origin: String, name: String, store: String, previous: u64 },
}

fn store_mut<'a>(db: &'a mut Database, name: &str) -> Result<&'a mut Store, Failure> {
    db.stores.get_mut(name).ok_or_else(|| fail("NotFoundError", "The specified object store was not found."))
}

impl Store {
    fn remove_record(&mut self, key: &Key) {
        let Some(record) = self.records.remove(key) else { return };
        for (name, keys) in record.index_entries {
            let Some(index) = self.indexes.get_mut(&name) else { continue };
            for index_key in keys {
                if let Some(primaries) = index.entries.get_mut(&index_key) {
                    primaries.remove(key);
                    if primaries.is_empty() {
                        index.entries.remove(&index_key);
                    }
                }
            }
        }
    }

    fn file_under(&mut self, key: &Key, entries: &[(String, Vec<Key>)]) {
        for (name, keys) in entries {
            let Some(index) = self.indexes.get_mut(name) else { continue };
            for index_key in keys {
                index.entries.entry(index_key.clone()).or_default().insert(key.clone());
            }
        }
    }

    /// The rows of `range` in iteration order (ascending), optionally through
    /// an index.
    fn rows(&self, index: Option<&str>, range: &KeyRange) -> Result<Vec<Hit>, Failure> {
        if range.is_empty() {
            return Ok(Vec::new());
        }
        let mut hits = Vec::new();
        match index {
            None => {
                for (key, record) in self.records.range(range.clone()) {
                    hits.push(Hit { key: key.clone(), primary: key.clone(), value: record.value.clone() });
                }
            }
            Some(name) => {
                let index = self.indexes.get(name).ok_or_else(|| fail("NotFoundError", "The specified index was not found."))?;
                for (index_key, primaries) in index.entries.range(range.clone()) {
                    for primary in primaries {
                        let value = self.records.get(primary).map(|r| r.value.clone()).unwrap_or_default();
                        hits.push(Hit { key: index_key.clone(), primary: primary.clone(), value });
                    }
                }
            }
        }
        Ok(hits)
    }
}

impl IndexedDb {
    fn lock(&self) -> MutexGuard<'_, BTreeMap<(String, String), Database>> {
        self.databases.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn with_db<R>(&self, origin: &str, name: &str, work: impl FnOnce(&mut Database) -> Result<R, Failure>) -> Result<R, Failure> {
        let mut databases = self.lock();
        let db = databases.get_mut(&(origin.to_string(), name.to_string())).ok_or_else(|| fail("NotFoundError", "The database does not exist."))?;
        work(db)
    }

    fn with_store<R>(&self, origin: &str, name: &str, store: &str, work: impl FnOnce(&mut Store) -> Result<R, Failure>) -> Result<R, Failure> {
        self.with_db(origin, name, |db| work(store_mut(db, store)?))
    }

    /// The database's current version, or `None` when it does not exist.
    pub fn version(&self, origin: &str, name: &str) -> Option<u64> {
        self.lock().get(&(origin.to_string(), name.to_string())).map(|db| db.version)
    }

    /// Opens (creating when new) a database at `requested`, or at its current
    /// version when none is requested. The caller runs the upgrade when
    /// `upgrade` is set and then calls [`IndexedDb::set_version`].
    pub fn open(&self, origin: &str, name: &str, requested: Option<u64>) -> Result<Opened, Failure> {
        let mut databases = self.lock();
        let db = databases.entry((origin.to_string(), name.to_string())).or_default();
        let old = db.version;
        match requested {
            None if old == 0 => Ok(Opened { old_version: 0, new_version: 1, upgrade: true }),
            None => Ok(Opened { old_version: old, new_version: old, upgrade: false }),
            Some(0) => Err(fail("TypeError", "The version provided must be a positive integer.")),
            Some(version) if version < old => Err(fail("VersionError", "The requested version is less than the existing version.")),
            Some(version) if version == old => Ok(Opened { old_version: old, new_version: old, upgrade: false }),
            Some(version) => Ok(Opened { old_version: old, new_version: version, upgrade: true }),
        }
    }

    /// Sets the version; the caller flushes when the transaction commits.
    pub fn set_version(&self, origin: &str, name: &str, version: u64, journal: u32) -> Result<(), Failure> {
        self.snapshot(journal, origin, name);
        self.with_db(origin, name, |db| {
            db.version = version;
            Ok(())
        })
    }

    pub fn delete_database(&self, origin: &str, name: &str) -> Result<(), Failure> {
        self.lock().remove(&(origin.to_string(), name.to_string()));
        match self.file_of(origin, name) {
            Some(path) if path.exists() => std::fs::remove_file(path).map_err(io_failure),
            _ => Ok(()),
        }
    }

    /// The database's schema as JSON, for the page's `objectStoreNames` and
    /// friends.
    pub fn describe(&self, origin: &str, name: &str) -> Option<String> {
        let databases = self.lock();
        let db = databases.get(&(origin.to_string(), name.to_string()))?;
        let stores: Vec<String> = db
            .stores
            .iter()
            .map(|(store_name, store)| {
                let indexes: Vec<String> = store
                    .indexes
                    .iter()
                    .map(|(index_name, index)| {
                        format!(
                            "{{\"name\":{},\"keyPath\":{},\"unique\":{},\"multiEntry\":{}}}",
                            json_string(index_name),
                            json_string(&index.key_path),
                            index.unique,
                            index.multi_entry
                        )
                    })
                    .collect();
                format!(
                    "{{\"name\":{},\"keyPath\":{},\"autoIncrement\":{},\"indexes\":[{}]}}",
                    json_string(store_name),
                    store.key_path.as_deref().map_or("null".to_string(), json_string),
                    store.auto_increment,
                    indexes.join(",")
                )
            })
            .collect();
        Some(format!("{{\"version\":{},\"stores\":[{}]}}", db.version, stores.join(",")))
    }

    pub fn create_store(&self, origin: &str, name: &str, store: &str, key_path: Option<String>, auto_increment: bool, journal: u32) -> Result<(), Failure> {
        self.snapshot(journal, origin, name);
        self.with_db(origin, name, |db| {
            if db.stores.contains_key(store) {
                return Err(fail("ConstraintError", "An object store with this name already exists."));
            }
            db.stores.insert(store.to_string(), Store { key_path, auto_increment, next_key: 1, ..Store::default() });
            Ok(())
        })
    }

    pub fn delete_store(&self, origin: &str, name: &str, store: &str, journal: u32) -> Result<(), Failure> {
        self.snapshot(journal, origin, name);
        self.with_db(origin, name, |db| db.stores.remove(store).map(drop).ok_or_else(|| fail("NotFoundError", "The specified object store was not found.")))
    }

    /// Creates an index and files `backfill` (primary key and that index's keys
    /// for each existing record) under it, checking uniqueness.
    pub fn create_index(
        &self,
        origin: &str,
        name: &str,
        store: &str,
        index: &str,
        key_path: &str,
        unique: bool,
        multi_entry: bool,
        backfill: Vec<(Key, Vec<Key>)>,
        journal: u32,
    ) -> Result<(), Failure> {
        self.snapshot(journal, origin, name);
        self.with_store(origin, name, store, |s| {
            if s.indexes.contains_key(index) {
                return Err(fail("ConstraintError", "An index with this name already exists."));
            }
            let mut built = Index { key_path: key_path.to_string(), unique, multi_entry, entries: BTreeMap::new() };
            for (primary, keys) in backfill {
                for key in keys {
                    let primaries = built.entries.entry(key.clone()).or_default();
                    if unique && primaries.iter().any(|p| *p != primary) {
                        return Err(fail("ConstraintError", "Unique index constraint violated while building the index."));
                    }
                    primaries.insert(primary.clone());
                }
            }
            s.indexes.insert(index.to_string(), built);
            Ok(())
        })
    }

    pub fn delete_index(&self, origin: &str, name: &str, store: &str, index: &str, journal: u32) -> Result<(), Failure> {
        self.snapshot(journal, origin, name);
        self.with_store(origin, name, store, |s| s.indexes.remove(index).map(drop).ok_or_else(|| fail("NotFoundError", "The specified index was not found.")))
    }

    /// The store's next generated key, advancing the generator (taken back
    /// if the transaction aborts).
    pub fn next_generated_key(&self, origin: &str, name: &str, store: &str, journal: u32) -> Result<Key, Failure> {
        self.with_store(origin, name, store, |s| {
            self.push_undo(journal, Undo::Generator { origin: origin.to_string(), name: name.to_string(), store: store.to_string(), previous: s.next_key });
            s.next_key += 1;
            Ok(Key::Number((s.next_key - 1) as f64))
        })
    }

    /// Stores `value` under `key`, filing it under `entries` (each index name
    /// with the keys the value yields for it). With `no_overwrite`, an existing
    /// key is a ConstraintError.
    pub fn put(
        &self,
        origin: &str,
        name: &str,
        store: &str,
        key: Option<Key>,
        value: String,
        entries: Vec<(String, Vec<Key>)>,
        no_overwrite: bool,
        journal: u32,
    ) -> Result<Key, Failure> {
        self.with_store(origin, name, store, |s| {
            let key = key.ok_or_else(|| fail("DataError", "Evaluating the object store's key path did not yield a value."))?;
            if no_overwrite && s.records.contains_key(&key) {
                return Err(fail("ConstraintError", "Key already exists in the object store."));
            }
            for (index_name, keys) in &entries {
                let Some(index) = s.indexes.get(index_name) else { continue };
                if !index.unique {
                    continue;
                }
                for index_key in keys {
                    if index.entries.get(index_key).is_some_and(|ps| ps.iter().any(|p| *p != key)) {
                        return Err(fail("ConstraintError", "Unique index constraint violated."));
                    }
                }
            }
            let previous = s.records.get(&key).cloned();
            self.push_undo(journal, Undo::Record { origin: origin.to_string(), name: name.to_string(), store: store.to_string(), key: key.clone(), previous });
            s.remove_record(&key);
            if let (Key::Number(n), true) = (&key, s.auto_increment) {
                if *n >= 1.0 && n.floor() + 1.0 > s.next_key as f64 {
                    self.push_undo(journal, Undo::Generator { origin: origin.to_string(), name: name.to_string(), store: store.to_string(), previous: s.next_key });
                    s.next_key = n.floor() as u64 + 1;
                }
            }
            s.file_under(&key, &entries);
            s.records.insert(key.clone(), Record { value, index_entries: entries });
            Ok(key)
        })
    }

    pub fn get(&self, origin: &str, name: &str, store: &str, key: &Key) -> Result<Option<String>, Failure> {
        self.with_store(origin, name, store, |s| Ok(s.records.get(key).map(|r| r.value.clone())))
    }

    /// The rows in range, through `index` when given, in ascending order or
    /// descending with `reverse`. `after` (key, primary) skips the rows up to
    /// and including that position, for cursors.
    #[allow(clippy::too_many_arguments)]
    pub fn query(
        &self,
        origin: &str,
        name: &str,
        store: &str,
        index: Option<&str>,
        range: &KeyRange,
        reverse: bool,
        after: Option<(Key, Option<Key>)>,
        limit: usize,
    ) -> Result<Vec<Hit>, Failure> {
        self.with_store(origin, name, store, |s| {
            let mut hits = s.rows(index, range)?;
            if reverse {
                hits.reverse();
            }
            let mut out = Vec::new();
            for hit in hits {
                if let Some((after_key, after_primary)) = &after {
                    let past = match (reverse, hit.key.cmp(after_key), after_primary) {
                        (false, Ordering::Greater, _) | (true, Ordering::Less, _) => true,
                        (_, Ordering::Equal, Some(p)) => if reverse { hit.primary < *p } else { hit.primary > *p },
                        _ => false,
                    };
                    if !past {
                        continue;
                    }
                }
                out.push(hit);
                if limit != 0 && out.len() >= limit {
                    break;
                }
            }
            Ok(out)
        })
    }

    /// Removes every record whose key is in `range`; the count removed.
    pub fn remove_range(&self, origin: &str, name: &str, store: &str, range: &KeyRange, journal: u32) -> Result<usize, Failure> {
        self.with_store(origin, name, store, |s| {
            let keys: Vec<Key> = s.records.keys().filter(|k| range.contains(k)).cloned().collect();
            for key in &keys {
                let previous = s.records.get(key).cloned();
                self.push_undo(journal, Undo::Record { origin: origin.to_string(), name: name.to_string(), store: store.to_string(), key: key.clone(), previous });
                s.remove_record(key);
            }
            Ok(keys.len())
        })
    }

    pub fn clear(&self, origin: &str, name: &str, store: &str, journal: u32) -> Result<(), Failure> {
        self.with_store(origin, name, store, |s| {
            for (key, record) in s.records.iter() {
                self.push_undo(journal, Undo::Record { origin: origin.to_string(), name: name.to_string(), store: store.to_string(), key: key.clone(), previous: Some(record.clone()) });
            }
            s.records.clear();
            for index in s.indexes.values_mut() {
                index.entries.clear();
            }
            Ok(())
        })
    }
}

impl IndexedDb {
    /// A new transaction's undo log; its id is the journal argument of its changes.
    pub fn begin(&self) -> u32 {
        let id = self.next_journal.fetch_add(1, AtomicOrdering::SeqCst) + 1;
        self.journals.lock().unwrap_or_else(PoisonError::into_inner).insert(id, Vec::new());
        id
    }

    /// The transaction completed: its changes stand and its undo log goes.
    pub fn commit(&self, journal: u32) {
        self.journals.lock().unwrap_or_else(PoisonError::into_inner).remove(&journal);
    }

    /// The transaction aborted: its changes are taken back, newest first.
    pub fn rollback(&self, journal: u32) {
        let undos = self.journals.lock().unwrap_or_else(PoisonError::into_inner).remove(&journal).unwrap_or_default();
        let mut databases = self.lock();
        for undo in undos.into_iter().rev() {
            match undo {
                Undo::Database { origin, name, previous } => match previous {
                    Some(db) => {
                        databases.insert((origin, name), db);
                    }
                    None => {
                        databases.remove(&(origin, name));
                    }
                },
                Undo::Generator { origin, name, store, previous } => {
                    if let Some(s) = databases.get_mut(&(origin, name)).and_then(|db| db.stores.get_mut(&store)) {
                        s.next_key = previous;
                    }
                }
                Undo::Record { origin, name, store, key, previous } => {
                    let Some(s) = databases.get_mut(&(origin, name)).and_then(|db| db.stores.get_mut(&store)) else { continue };
                    s.remove_record(&key);
                    if let Some(record) = previous {
                        s.file_under(&key, &record.index_entries);
                        s.records.insert(key, record);
                    }
                }
            }
        }
    }

    fn push_undo(&self, journal: u32, undo: Undo) {
        if journal == 0 {
            return;
        }
        self.journals.lock().unwrap_or_else(PoisonError::into_inner).entry(journal).or_default().push(undo);
    }

    /// Keeps the database as it is now, for a rollback of a schema change.
    fn snapshot(&self, journal: u32, origin: &str, name: &str) {
        if journal == 0 {
            return;
        }
        let previous = self.lock().get(&(origin.to_string(), name.to_string())).cloned();
        self.push_undo(journal, Undo::Database { origin: origin.to_string(), name: name.to_string(), previous });
    }

    /// Databases kept in `dir`, loaded now. Writes reach it on
    /// [`IndexedDb::flush`] and on version changes.
    pub fn in_directory(dir: PathBuf) -> Self {
        let mut databases = BTreeMap::new();
        for origin_dir in std::fs::read_dir(&dir).into_iter().flatten().flatten() {
            let Some(origin) = origin_dir.file_name().to_str().and_then(unhex) else { continue };
            for file in std::fs::read_dir(origin_dir.path()).into_iter().flatten().flatten() {
                let path = file.path();
                if path.extension().and_then(|e| e.to_str()) != Some("idb") {
                    continue;
                }
                let Some(name) = path.file_stem().and_then(|s| s.to_str()).and_then(unhex) else { continue };
                if let Some(db) = std::fs::read_to_string(&path).ok().and_then(|text| deserialize(&text)) {
                    databases.insert((origin.clone(), name), db);
                }
            }
        }
        Self { databases: Mutex::new(databases), dir: Some(dir), ..Self::default() }
    }

    fn file_of(&self, origin: &str, name: &str) -> Option<PathBuf> {
        let dir = self.dir.as_ref()?;
        Some(dir.join(hex_encode(origin.as_bytes())).join(format!("{}.idb", hex_encode(name.as_bytes()))))
    }

    /// Writes the database to its file, when the profile keeps one.
    pub fn flush(&self, origin: &str, name: &str) -> Result<(), Failure> {
        let Some(path) = self.file_of(origin, name) else { return Ok(()) };
        let text = match self.lock().get(&(origin.to_string(), name.to_string())) {
            Some(db) => serialize(db),
            None => return Ok(()),
        };
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).map_err(io_failure)?;
        }
        let temporary = path.with_extension("tmp");
        std::fs::write(&temporary, text).map_err(io_failure)?;
        std::fs::rename(&temporary, &path).map_err(io_failure)
    }
}

fn io_failure(error: std::io::Error) -> Failure {
    Failure { name: "UnknownError", message: format!("The database could not be written: {error}") }
}

fn hex_encode(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// The UTF-8 text behind a hex field.
fn unhex(text: &str) -> Option<String> {
    String::from_utf8(hex_bytes(text.as_bytes())?).ok()
}

/// A key in the wire format [`parse_key`] reads back.
pub fn key_wire(key: &Key) -> String {
    match key {
        Key::Number(n) => format!("n{n};"),
        Key::Date(ms) => format!("d{ms};"),
        Key::String(units) => format!("s{};", units.iter().map(|u| format!("{u:04x}")).collect::<String>()),
        Key::Binary(bytes) => format!("b{};", hex_encode(bytes)),
        Key::Array(items) => format!("a{};{}", items.len(), items.iter().map(key_wire).collect::<String>()),
    }
}

/// The index entries of a record as one key: `[[name, [keys...]], ...]`.
fn entries_key(entries: &[(String, Vec<Key>)]) -> Key {
    Key::Array(
        entries
            .iter()
            .map(|(name, keys)| Key::Array(vec![Key::String(name.encode_utf16().collect()), Key::Array(keys.clone())]))
            .collect(),
    )
}

fn entries_from(key: Key) -> Vec<(String, Vec<Key>)> {
    let Key::Array(items) = key else { return Vec::new() };
    items
        .into_iter()
        .filter_map(|item| match item {
            Key::Array(pair) => match pair.as_slice() {
                [Key::String(name), Key::Array(keys)] => Some((String::from_utf16_lossy(name), keys.clone())),
                _ => None,
            },
            _ => None,
        })
        .collect()
}

/// The database as lines: `v`, then per store an `s` line, its `i` index
/// lines and its `r` record lines. Text fields are hex; `-` marks an absent
/// key path.
fn serialize(db: &Database) -> String {
    let mut out = format!("v {}\n", db.version);
    for (name, store) in &db.stores {
        let store_hex = hex_encode(name.as_bytes());
        let key_path = store.key_path.as_deref().map_or("-".to_string(), |p| hex_encode(p.as_bytes()));
        out.push_str(&format!("s {store_hex} {key_path} {} {}\n", u8::from(store.auto_increment), store.next_key));
        for (index_name, index) in &store.indexes {
            out.push_str(&format!(
                "i {store_hex} {} {} {} {}\n",
                hex_encode(index_name.as_bytes()),
                hex_encode(index.key_path.as_bytes()),
                u8::from(index.unique),
                u8::from(index.multi_entry)
            ));
        }
        for (key, record) in &store.records {
            out.push_str(&format!(
                "r {store_hex} {} {} {}\n",
                hex_encode(key_wire(key).as_bytes()),
                hex_encode(record.value.as_bytes()),
                hex_encode(key_wire(&entries_key(&record.index_entries)).as_bytes())
            ));
        }
    }
    out
}

fn deserialize(text: &str) -> Option<Database> {
    let mut db = Database::default();
    for line in text.lines() {
        let fields: Vec<&str> = line.split(' ').collect();
        match fields.as_slice() {
            ["v", version] => db.version = version.parse().ok()?,
            ["s", name, key_path, auto, next] => {
                let store = Store {
                    key_path: if *key_path == "-" { None } else { Some(unhex(key_path)?) },
                    auto_increment: *auto == "1",
                    next_key: next.parse().ok()?,
                    ..Store::default()
                };
                db.stores.insert(unhex(name)?, store);
            }
            ["i", store, name, key_path, unique, multi] => {
                let index = Index {
                    key_path: unhex(key_path)?,
                    unique: *unique == "1",
                    multi_entry: *multi == "1",
                    entries: BTreeMap::new(),
                };
                db.stores.get_mut(&unhex(store)?)?.indexes.insert(unhex(name)?, index);
            }
            ["r", store, key, value, entries] => {
                let key = parse_key(&unhex(key)?)?;
                let entries = entries_from(parse_key(&unhex(entries)?)?);
                let store = db.stores.get_mut(&unhex(store)?)?;
                store.file_under(&key, &entries);
                store.records.insert(key, Record { value: unhex(value)?, index_entries: entries });
            }
            _ => return None,
        }
    }
    Some(db)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn n(v: f64) -> Key {
        Key::Number(v)
    }

    fn s(text: &str) -> Key {
        Key::String(text.encode_utf16().collect())
    }

    /// Wire text for a string key, as the page writes it.
    fn wire_s(text: &str) -> String {
        let mut out = String::from("s");
        for unit in text.encode_utf16() {
            out.push_str(&format!("{unit:04x}"));
        }
        out.push(';');
        out
    }

    #[test]
    fn keys_order_by_type_then_value() {
        let mut keys = vec![Key::Array(vec![n(0.0)]), Key::Binary(vec![1]), s("b"), Key::Date(5.0), s("a"), n(2.0), n(-1.0)];
        keys.sort();
        assert_eq!(keys, vec![n(-1.0), n(2.0), Key::Date(5.0), s("a"), s("b"), Key::Binary(vec![1]), Key::Array(vec![n(0.0)])]);
    }

    #[test]
    fn arrays_compare_element_wise() {
        assert!(Key::Array(vec![n(1.0), s("z")]) < Key::Array(vec![n(1.0), s("zz")]));
        assert!(Key::Array(vec![n(1.0)]) < Key::Array(vec![n(1.0), n(0.0)]));
        assert!(Key::Array(vec![n(2.0)]) > Key::Array(vec![n(1.0), n(9.0)]));
    }

    #[test]
    fn wire_format_round_trips() {
        assert_eq!(parse_key("n1.5;"), Some(n(1.5)));
        assert_eq!(parse_key("n-0;"), Some(n(0.0)));
        assert_eq!(parse_key(&format!("a2;{}b01fe;", wire_s("hi"))), Some(Key::Array(vec![s("hi"), Key::Binary(vec![1, 0xfe])])));
        assert_eq!(parse_key("d1000;"), Some(Key::Date(1000.0)));
        assert_eq!(parse_key("n1;n2;"), None);
        assert_eq!(parse_key("nan;"), None);
        assert_eq!(parse_key("x;"), None);
    }

    #[test]
    fn keys_leave_as_json() {
        assert_eq!(key_json(&n(2.0)), "2");
        assert_eq!(key_json(&s("a\"b")), "\"a\\\"b\"");
        assert_eq!(key_json(&Key::Date(7.0)), "{\"$date\":7}");
        assert_eq!(key_json(&Key::Binary(vec![0xab])), "{\"$bin\":\"ab\"}");
        assert_eq!(key_json(&Key::Array(vec![n(1.0)])), "[1]");
    }

    fn put_value(db: &IndexedDb, key: f64, value: &str) {
        db.put("o", "db", "st", Some(n(key)), value.to_string(), Vec::new(), false, 0).unwrap();
    }

    fn fixture() -> IndexedDb {
        let db = IndexedDb::default();
        db.open("o", "db", None).unwrap();
        db.create_store("o", "db", "st", Some("id".into()), false, 0).unwrap();
        db
    }

    #[test]
    fn open_reports_when_an_upgrade_is_due() {
        let db = IndexedDb::default();
        assert_eq!(db.open("o", "db", None).unwrap(), Opened { old_version: 0, new_version: 1, upgrade: true });
        db.set_version("o", "db", 1, 0).unwrap();
        assert!(!db.open("o", "db", None).unwrap().upgrade);
        assert!(db.open("o", "db", Some(2)).unwrap().upgrade);
        db.set_version("o", "db", 2, 0).unwrap();
        assert_eq!(db.open("o", "db", Some(1)).unwrap_err().name, "VersionError");
        assert_eq!(db.open("o", "db", Some(0)).unwrap_err().name, "TypeError");
    }

    #[test]
    fn put_get_and_no_overwrite() {
        let db = fixture();
        put_value(&db, 1.0, "{\"a\":1}");
        assert_eq!(db.get("o", "db", "st", &n(1.0)).unwrap().as_deref(), Some("{\"a\":1}"));
        assert_eq!(db.get("o", "db", "st", &n(2.0)).unwrap(), None);
        let clash = db.put("o", "db", "st", Some(n(1.0)), "{}".into(), Vec::new(), true, 0).unwrap_err();
        assert_eq!(clash.name, "ConstraintError");
    }

    #[test]
    fn missing_database_store_and_key_are_errors() {
        let db = fixture();
        assert_eq!(db.get("o", "nope", "st", &n(1.0)).unwrap_err().name, "NotFoundError");
        assert_eq!(db.get("o", "db", "gone", &n(1.0)).unwrap_err().name, "NotFoundError");
        assert_eq!(db.put("o", "db", "st", None, "{}".into(), Vec::new(), false, 0).unwrap_err().name, "DataError");
    }

    #[test]
    fn query_orders_and_bounds_rows() {
        let db = fixture();
        for k in [1.0, 2.0, 3.0, 4.0] {
            put_value(&db, k, &format!("{k}"));
        }
        let all = db.query("o", "db", "st", None, &KeyRange::all(), false, None, 0).unwrap();
        assert_eq!(all.iter().map(|h| h.key.clone()).collect::<Vec<_>>(), vec![n(1.0), n(2.0), n(3.0), n(4.0)]);
        let middle = KeyRange { lower: Some((n(2.0), false)), upper: Some((n(4.0), true)) };
        let rows = db.query("o", "db", "st", None, &middle, false, None, 0).unwrap();
        assert_eq!(rows.iter().map(|h| h.key.clone()).collect::<Vec<_>>(), vec![n(2.0), n(3.0)]);
        let back = db.query("o", "db", "st", None, &KeyRange::all(), true, None, 1).unwrap();
        assert_eq!(back[0].key, n(4.0));
    }

    #[test]
    fn cursor_position_skips_seen_rows() {
        let db = fixture();
        for k in [1.0, 2.0, 3.0] {
            put_value(&db, k, "v");
        }
        let after = db.query("o", "db", "st", None, &KeyRange::all(), false, Some((n(1.0), None)), 1).unwrap();
        assert_eq!(after[0].key, n(2.0));
        let before = db.query("o", "db", "st", None, &KeyRange::all(), true, Some((n(3.0), None)), 1).unwrap();
        assert_eq!(before[0].key, n(2.0));
    }

    #[test]
    fn indexes_follow_puts_and_deletes() {
        let db = fixture();
        db.create_index("o", "db", "st", "by_tag", "tag", false, true, Vec::new(), 0).unwrap();
        db.put("o", "db", "st", Some(n(1.0)), "a".into(), vec![("by_tag".into(), vec![s("x"), s("y")])], false, 0).unwrap();
        db.put("o", "db", "st", Some(n(2.0)), "b".into(), vec![("by_tag".into(), vec![s("y")])], false, 0).unwrap();
        let hits = db.query("o", "db", "st", Some("by_tag"), &KeyRange::only(s("y")), false, None, 0).unwrap();
        assert_eq!(hits.iter().map(|h| h.primary.clone()).collect::<Vec<_>>(), vec![n(1.0), n(2.0)]);
        db.put("o", "db", "st", Some(n(1.0)), "a2".into(), vec![("by_tag".into(), vec![s("x")])], false, 0).unwrap();
        let y = db.query("o", "db", "st", Some("by_tag"), &KeyRange::only(s("y")), false, None, 0).unwrap();
        assert_eq!(y.iter().map(|h| h.primary.clone()).collect::<Vec<_>>(), vec![n(2.0)]);
        assert_eq!(db.remove_range("o", "db", "st", &KeyRange::only(n(2.0)), 0).unwrap(), 1);
        assert!(db.query("o", "db", "st", Some("by_tag"), &KeyRange::all(), false, None, 0).unwrap().iter().all(|h| h.primary == n(1.0)));
    }

    #[test]
    fn unique_indexes_reject_duplicates_and_backfill() {
        let db = fixture();
        db.create_index("o", "db", "st", "by_name", "name", true, false, Vec::new(), 0).unwrap();
        db.put("o", "db", "st", Some(n(1.0)), "a".into(), vec![("by_name".into(), vec![s("ann")])], false, 0).unwrap();
        let clash = db.put("o", "db", "st", Some(n(2.0)), "b".into(), vec![("by_name".into(), vec![s("ann")])], false, 0).unwrap_err();
        assert_eq!(clash.name, "ConstraintError");
        db.put("o", "db", "st", Some(n(1.0)), "a".into(), vec![("by_name".into(), vec![s("bob")])], false, 0).unwrap();
        db.create_index("o", "db", "st", "by_age", "age", false, false, vec![(n(1.0), vec![n(30.0)]), (n(2.0), vec![n(30.0)])], 0).unwrap();
        let rows = db.query("o", "db", "st", Some("by_age"), &KeyRange::only(n(30.0)), false, None, 0).unwrap();
        assert_eq!(rows.len(), 2);
    }

    #[test]
    fn auto_increment_generates_and_follows_explicit_keys() {
        let db = IndexedDb::default();
        db.open("o", "db", None).unwrap();
        db.create_store("o", "db", "st", None, true, 0).unwrap();
        assert_eq!(db.next_generated_key("o", "db", "st", 0).unwrap(), n(1.0));
        assert_eq!(db.next_generated_key("o", "db", "st", 0).unwrap(), n(2.0));
        db.put("o", "db", "st", Some(n(10.0)), "x".into(), Vec::new(), false, 0).unwrap();
        assert_eq!(db.next_generated_key("o", "db", "st", 0).unwrap(), n(11.0));
    }

    #[test]
    fn clear_and_delete_store_and_database() {
        let db = fixture();
        put_value(&db, 1.0, "v");
        db.clear("o", "db", "st", 0).unwrap();
        assert_eq!(db.get("o", "db", "st", &n(1.0)).unwrap(), None);
        db.delete_store("o", "db", "st", 0).unwrap();
        assert_eq!(db.describe("o", "db").unwrap(), "{\"version\":0,\"stores\":[]}");
        db.delete_database("o", "db").unwrap();
        assert_eq!(db.version("o", "db"), None);
    }

    #[test]
    fn describe_lists_stores_and_indexes() {
        let db = fixture();
        db.create_index("o", "db", "st", "by_tag", "tag", false, true, Vec::new(), 0).unwrap();
        db.set_version("o", "db", 3, 0).unwrap();
        assert_eq!(
            db.describe("o", "db").unwrap(),
            "{\"version\":3,\"stores\":[{\"name\":\"st\",\"keyPath\":\"id\",\"autoIncrement\":false,\"indexes\":[{\"name\":\"by_tag\",\"keyPath\":\"tag\",\"unique\":false,\"multiEntry\":true}]}]}"
        );
    }

    #[test]
    fn origins_are_kept_apart() {
        let db = fixture();
        assert_eq!(db.version("other", "db"), None);
        assert_eq!(db.get("other", "db", "st", &n(1.0)).unwrap_err().name, "NotFoundError");
    }

    #[test]
    fn an_aborted_transaction_gives_back_its_generated_keys() {
        let db = IndexedDb::default();
        db.open("o", "db", None).unwrap();
        db.create_store("o", "db", "st", None, true, 0).unwrap();
        let journal = db.begin();
        assert_eq!(db.next_generated_key("o", "db", "st", journal).unwrap(), n(1.0));
        assert_eq!(db.next_generated_key("o", "db", "st", journal).unwrap(), n(2.0));
        db.rollback(journal);
        assert_eq!(db.next_generated_key("o", "db", "st", 0).unwrap(), n(1.0));
    }

    #[test]
    fn a_profile_directory_keeps_databases_across_instances() {
        let dir = std::env::temp_dir().join(format!("celeris-idb-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        const ORIGIN: &str = "https://a.test";
        let before = {
            let db = IndexedDb::in_directory(dir.clone());
            db.open(ORIGIN, "app", None).unwrap();
            db.create_store(ORIGIN, "app", "notes", Some("id".into()), true, 0).unwrap();
            db.create_index(ORIGIN, "app", "notes", "by_tag", "tag", false, true, Vec::new(), 0).unwrap();
            db.set_version(ORIGIN, "app", 1, 0).unwrap();
            let entries = vec![("by_tag".to_string(), vec![s("x"), s("y")])];
            db.put(ORIGIN, "app", "notes", Some(n(1.0)), "{\"text\":\"a\"}".into(), entries, false, 0).unwrap();
            db.put(ORIGIN, "app", "notes", Some(Key::Date(9.0)), "{}".into(), Vec::new(), false, 0).unwrap();
            db.flush(ORIGIN, "app").unwrap();
            db.describe(ORIGIN, "app").unwrap()
        };
        let reopened = IndexedDb::in_directory(dir.clone());
        assert_eq!(reopened.version(ORIGIN, "app"), Some(1));
        assert_eq!(reopened.describe(ORIGIN, "app").unwrap(), before);
        assert_eq!(reopened.get(ORIGIN, "app", "notes", &n(1.0)).unwrap().as_deref(), Some("{\"text\":\"a\"}"));
        let tagged = reopened.query(ORIGIN, "app", "notes", Some("by_tag"), &KeyRange::only(s("y")), false, None, 0).unwrap();
        assert_eq!(tagged.iter().map(|h| h.primary.clone()).collect::<Vec<_>>(), vec![n(1.0)]);
        assert_eq!(reopened.query(ORIGIN, "app", "notes", None, &KeyRange::all(), false, None, 0).unwrap().len(), 2);
        reopened.delete_database(ORIGIN, "app").unwrap();
        assert_eq!(IndexedDb::in_directory(dir.clone()).version(ORIGIN, "app"), None);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn memory_only_databases_do_not_touch_the_disk() {
        let db = fixture();
        db.flush("o", "db").unwrap();
        assert_eq!(db.file_of("o", "db"), None);
    }

    #[test]
    fn an_aborted_transaction_takes_back_its_writes() {
        let db = fixture();
        put_value(&db, 1.0, "a");
        let journal = db.begin();
        db.put("o", "db", "st", Some(n(1.0)), "changed".into(), Vec::new(), false, journal).unwrap();
        db.put("o", "db", "st", Some(n(2.0)), "new".into(), Vec::new(), false, journal).unwrap();
        db.remove_range("o", "db", "st", &KeyRange::only(n(1.0)), journal).unwrap();
        db.clear("o", "db", "st", journal).unwrap();
        db.rollback(journal);
        assert_eq!(db.get("o", "db", "st", &n(1.0)).unwrap().as_deref(), Some("a"));
        assert_eq!(db.get("o", "db", "st", &n(2.0)).unwrap(), None);
    }

    #[test]
    fn a_committed_transaction_keeps_its_writes() {
        let db = fixture();
        let journal = db.begin();
        db.put("o", "db", "st", Some(n(1.0)), "kept".into(), Vec::new(), false, journal).unwrap();
        db.commit(journal);
        db.rollback(journal);
        assert_eq!(db.get("o", "db", "st", &n(1.0)).unwrap().as_deref(), Some("kept"));
    }

    #[test]
    fn an_aborted_upgrade_restores_the_schema_and_version() {
        let db = IndexedDb::default();
        db.open("o", "db", None).unwrap();
        db.set_version("o", "db", 1, 0).unwrap();
        let journal = db.begin();
        db.create_store("o", "db", "extra", None, false, journal).unwrap();
        db.set_version("o", "db", 2, journal).unwrap();
        db.rollback(journal);
        assert_eq!(db.version("o", "db"), Some(1));
        assert_eq!(db.describe("o", "db").unwrap(), "{\"version\":1,\"stores\":[]}");
    }
}
