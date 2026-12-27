//! Folders the admin chose to leave alone, beside the rules of the config. Kept in the index
//! and in a small file beside it, as the Protect marks are.

use crate::beside;
use crate::config::Config;
use crate::db;
use crate::findings::View;
use crate::marks;
use crate::scan::groups::{self, Scope, Touched};
use crate::shield::folder_word;
use anyhow::{Result, bail};
use rusqlite::{Connection, OptionalExtension, Transaction, TransactionBehavior, params};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

/// `pathHex` counts; `path` is for a person to read.
#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Saved {
    key: String,
    path: String,
    path_hex: String,
    label: String,
    set_by: String,
    set: i64,
}

const NOTE: &str = "Folders TidyDrive leaves alone, chosen in the app.";

/// Takes back what is only in the file. True when there was something.
pub fn start(tx: &Connection, config: &Config) -> Result<bool> {
    let have: i64 = tx.query_row("SELECT count(*) FROM leave_marks", [], |r| r.get(0))?;
    let path = config.leave_path();
    let read = beside::read_list::<Saved>(&path).and_then(|list| {
        if list
            .iter()
            .any(|s| hex::decode(&s.path_hex).is_err() || check_label(&s.label).is_err())
        {
            bail!("it holds a folder or a label that cannot be read");
        }
        Ok(list)
    });
    let mut back = 0;
    for s in beside::take(&path, read, have > 0)? {
        back += tx.execute(
            "INSERT INTO leave_marks(mark_key,path,label,set_by,created) VALUES(?1,?2,?3,?4,?5) ON CONFLICT DO NOTHING",
            params![s.key, hex::decode(&s.path_hex)?, s.label, s.set_by, s.set],
        )?;
    }
    save(tx, config)?;
    Ok(back > 0)
}

/// Writes the leave-alone file again from the index, after paths changed.
pub fn save_leave(tx: &Connection, config: &Config) -> Result<()> {
    save(tx, config)
}

fn save(tx: &Connection, config: &Config) -> Result<()> {
    let list: Vec<Saved> = tx
        .prepare("SELECT mark_key,path,label,set_by,created FROM leave_marks ORDER BY id")?
        .query_map([], |r| {
            let path: Vec<u8> = r.get(1)?;
            Ok(Saved {
                key: r.get(0)?,
                path: db::lossy(&path),
                path_hex: hex::encode(&path),
                label: r.get(2)?,
                set_by: r.get(3)?,
                set: r.get(4)?,
            })
        })?
        .collect::<Result<_, _>>()?;
    beside::write_list(&config.leave_path(), NOTE, list)
}

/// The same limits as for the rules of the config.
pub fn check_label(label: &str) -> Result<()> {
    if label.trim().is_empty() || label.chars().count() > 40 || label.chars().any(char::is_control)
    {
        bail!("a label needs 1 to 40 letters");
    }
    Ok(())
}

fn change(
    conn: &Connection,
    config: &Config,
    root_id: i64,
    path: &[u8],
    more: bool,
    work: impl FnOnce(&Connection) -> Result<bool>,
) -> Result<Option<marks::Settled>> {
    let tx = Transaction::new_unchecked(conn, TransactionBehavior::Immediate)?;
    let current = groups::is_settled(&tx, &config.root)?;
    if !work(&tx)? {
        return Ok(None);
    }
    if more {
        marks::raise_version(&tx)?;
    }
    let touched = Touched {
        trees: vec![path.to_vec()],
        hashes: Vec::new(),
    };
    let scope = if current {
        Scope::Touched(touched)
    } else {
        Scope::All
    };
    let settled = groups::settle_if_ready(&tx, &config.root, root_id, scope)?;
    save(&tx, config)?;
    tx.commit()?;
    Ok(Some(settled))
}

/// Leaves a folder alone. None when it already is, with any label.
pub fn add(
    conn: &Connection,
    config: &Config,
    root_id: i64,
    path: &[u8],
    label: &str,
    set_by: &str,
) -> Result<Option<marks::Settled>> {
    check_label(label)?;
    change(conn, config, root_id, path, true, |tx| {
        Ok(tx.execute(
            "INSERT INTO leave_marks(mark_key,path,label,set_by,created) VALUES(?1,?2,?3,?4,?5) ON CONFLICT DO NOTHING",
            params![marks::new_key(), path, label.trim(), set_by, db::now()],
        )? > 0)
    })
}

pub fn remove(
    conn: &Connection,
    config: &Config,
    root_id: i64,
    id: i64,
) -> Result<Option<marks::Settled>> {
    let path: Option<Vec<u8>> = conn
        .query_row("SELECT path FROM leave_marks WHERE id=?1", [id], |r| {
            r.get(0)
        })
        .optional()?;
    let Some(path) = path else { return Ok(None) };
    change(conn, config, root_id, &path, false, |tx| {
        Ok(tx.execute("DELETE FROM leave_marks WHERE id=?1", [id])? > 0)
    })
}

/// To a reader who is not the owner a hidden folder is in none of it.
pub fn list(view: &View, config: &Config) -> Result<Value> {
    let conn = view.conn;
    view.load_hidden()?;
    let rows: Vec<(i64, Vec<u8>, String, String, i64)> = conn
        .prepare(
            "SELECT id,path,label,set_by,created FROM leave_marks ORDER BY created DESC,id DESC",
        )?
        .query_map([], |r| {
            Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?))
        })?
        .collect::<Result<_, _>>()?;
    let mut out = Vec::new();
    for (id, path, label, set_by, created) in rows {
        if view.hides(&path) {
            continue;
        }
        let there = marks::there(view, &path)?;
        out.push(json!({
            "id": id, "path": folder_word(&path), "label": label, "setBy": set_by, "created": created,
            "there": there.0, "files": there.1, "bytes": there.2,
        }));
    }
    let rules: Vec<Value> = config
        .root
        .leave_rules()
        .into_iter()
        .filter(|r| !r.path.as_ref().is_some_and(|p| view.hides(p.as_bytes())))
        .map(|r| json!({"name": r.name, "path": r.path, "label": r.label}))
        .collect();
    Ok(json!({"rows": out, "rules": rules}))
}
