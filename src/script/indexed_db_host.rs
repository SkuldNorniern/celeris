//! The host side of IndexedDB: one `__celeris_idb(op, origin, database, ...)`
//! binding that runs the store operation and answers with JSON. A success is
//! `{"ok": <result>}`; a failure is `{"error": <name>, "message": <text>}`.
//! Keys come in as the wire format of [`crate::indexed_db::parse_key`];
//! values come in and go out as JSON text.

use crate::indexed_db::{Failure, Hit, IndexedDb, Key, KeyRange, json_string, key_json, parse_key};
use liora::runtime::Value;

/// Runs the operation in `args` against `db`, returning its JSON answer.
pub(super) fn call(db: &IndexedDb, args: &[Value]) -> String {
    match dispatch(db, args) {
        Ok(result) => format!("{{\"ok\":{result}}}"),
        Err(failure) => format!("{{\"error\":{},\"message\":{}}}", json_string(failure.name), json_string(&failure.message)),
    }
}

fn type_error(message: &str) -> Failure {
    Failure { name: "TypeError", message: message.to_string() }
}

fn text(args: &[Value], index: usize) -> Option<String> {
    match args.get(index) {
        Some(Value::String(text)) => Some(text.clone().to_string()),
        _ => None,
    }
}

fn required(args: &[Value], index: usize) -> Result<String, Failure> {
    text(args, index).ok_or_else(|| type_error("IndexedDB operation is missing an argument"))
}

fn number(args: &[Value], index: usize) -> Option<f64> {
    match args.get(index) {
        Some(Value::Int(n)) => Some(f64::from(*n)),
        Some(Value::Number(n)) => Some(*n),
        _ => None,
    }
}

/// The journal id argument (0 for none).
fn journal_arg(args: &[Value], index: usize) -> u32 {
    number(args, index).unwrap_or(0.0).max(0.0) as u32
}

fn flag(args: &[Value], index: usize) -> bool {
    matches!(args.get(index), Some(Value::Bool(true)))
}

/// A key argument: `null` (absent) or a wire-format key.
fn key_arg(args: &[Value], index: usize) -> Result<Option<Key>, Failure> {
    match text(args, index) {
        None => Ok(None),
        Some(wire) => parse_key(&wire).map(Some).ok_or_else(|| Failure { name: "DataError", message: "The parameter is not a valid key.".to_string() }),
    }
}

/// A range from a lower key, its open flag, an upper key and its open flag,
/// at `index`..`index + 3`.
fn range_arg(args: &[Value], index: usize) -> Result<KeyRange, Failure> {
    Ok(KeyRange {
        lower: key_arg(args, index)?.map(|key| (key, flag(args, index + 1))),
        upper: key_arg(args, index + 2)?.map(|key| (key, flag(args, index + 3))),
    })
}

fn hit_json(hit: &Hit) -> String {
    format!("{{\"k\":{},\"p\":{},\"v\":{}}}", key_json(&hit.key), key_json(&hit.primary), hit.value)
}

/// An index-entry list from `[[name, [keys...]], ...]`.
fn entries_of(key: Option<Key>) -> Vec<(String, Vec<Key>)> {
    let Some(Key::Array(items)) = key else { return Vec::new() };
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

/// Back-fill rows from `[[primary, [keys...]], ...]`.
fn backfill_of(key: Option<Key>) -> Vec<(Key, Vec<Key>)> {
    let Some(Key::Array(items)) = key else { return Vec::new() };
    items
        .into_iter()
        .filter_map(|item| match item {
            Key::Array(pair) => match pair.as_slice() {
                [primary, Key::Array(keys)] => Some((primary.clone(), keys.clone())),
                _ => None,
            },
            _ => None,
        })
        .collect()
}

fn wire_array(args: &[Value], index: usize) -> Option<Key> {
    text(args, index).and_then(|wire| parse_key(&wire))
}

fn dispatch(db: &IndexedDb, args: &[Value]) -> Result<String, Failure> {
    let op = required(args, 0)?;
    let origin = required(args, 1)?;
    let name = required(args, 2)?;
    let store = || required(args, 3);
    Ok(match op.as_str() {
        "open" => {
            let opened = db.open(&origin, &name, number(args, 3).map(|n| n as u64))?;
            format!(
                "{{\"old\":{},\"new\":{},\"upgrade\":{}}}",
                opened.old_version, opened.new_version, opened.upgrade
            )
        }
        "setVersion" => {
            db.set_version(&origin, &name, number(args, 3).unwrap_or(0.0) as u64, journal_arg(args, 4))?;
            "null".to_string()
        }
        "delete" => {
            db.delete_database(&origin, &name)?;
            "null".to_string()
        }
        "begin" => db.begin().to_string(),
        "commit" => {
            db.commit(journal_arg(args, 3));
            "null".to_string()
        }
        "rollback" => {
            db.rollback(journal_arg(args, 3));
            "null".to_string()
        }
        "flush" => {
            db.flush(&origin, &name)?;
            "null".to_string()
        }
        "describe" => db.describe(&origin, &name).unwrap_or_else(|| "null".to_string()),
        "createStore" => {
            db.create_store(&origin, &name, &store()?, text(args, 4), flag(args, 5), journal_arg(args, 6))?;
            "null".to_string()
        }
        "deleteStore" => {
            db.delete_store(&origin, &name, &store()?, journal_arg(args, 4))?;
            "null".to_string()
        }
        "createIndex" => {
            let key_path = required(args, 5)?;
            let backfill = backfill_of(wire_array(args, 8));
            db.create_index(&origin, &name, &store()?, &required(args, 4)?, &key_path, flag(args, 6), flag(args, 7), backfill, journal_arg(args, 9))?;
            "null".to_string()
        }
        "deleteIndex" => {
            db.delete_index(&origin, &name, &store()?, &required(args, 4)?, journal_arg(args, 5))?;
            "null".to_string()
        }
        "nextKey" => key_json(&db.next_generated_key(&origin, &name, &store()?, journal_arg(args, 4))?),
        "put" => {
            let key = key_arg(args, 4)?;
            let entries = entries_of(wire_array(args, 6));
            let stored = db.put(&origin, &name, &store()?, key, required(args, 5)?, entries, flag(args, 7), journal_arg(args, 8))?;
            key_json(&stored)
        }
        "get" => {
            let key = key_arg(args, 4)?.ok_or_else(|| type_error("get needs a key"))?;
            match db.get(&origin, &name, &store()?, &key)? {
                Some(value) => format!("{{\"found\":true,\"value\":{value}}}"),
                None => "{\"found\":false}".to_string(),
            }
        }
        "query" => {
            let index = text(args, 4);
            let range = range_arg(args, 5)?;
            let reverse = flag(args, 9);
            let after = match key_arg(args, 10)? {
                Some(key) => Some((key, key_arg(args, 11)?)),
                None => None,
            };
            let limit = number(args, 12).unwrap_or(0.0).max(0.0) as usize;
            let hits = db.query(&origin, &name, &store()?, index.as_deref(), &range, reverse, after, limit)?;
            format!("[{}]", hits.iter().map(hit_json).collect::<Vec<_>>().join(","))
        }
        "remove" => db.remove_range(&origin, &name, &store()?, &range_arg(args, 4)?, journal_arg(args, 8))?.to_string(),
        "clear" => {
            db.clear(&origin, &name, &store()?, journal_arg(args, 4))?;
            "null".to_string()
        }
        _ => return Err(type_error("unknown IndexedDB operation")),
    })
}
