//! How far the index is, written beside it in the data folder. An index that is found behind this
//! at a start was put back from an older copy (`scan::owed::at_start`).

use crate::config::Config;
use crate::db;
use anyhow::Result;
use rusqlite::Connection;

const FILE: &str = "index-seen.json";

#[derive(serde::Serialize, serde::Deserialize, Default)]
struct Seen {
    made: String,
    n: i64,
}

/// Writes down how far the index is now.
pub fn keep(conn: &Connection, config: &Config) -> Result<()> {
    let (n, made) = db::index_changes(conn)?;
    let text = serde_json::to_vec(&Seen {
        made: hex::encode(made),
        n,
    })?;
    let part = config.data_dir.join(format!("{FILE}.part"));
    std::fs::write(&part, text)?;
    std::fs::rename(&part, config.data_dir.join(FILE))?;
    Ok(())
}

/// Whether the index is another one, or behind what was written down.
pub fn behind(conn: &Connection, config: &Config) -> Result<bool> {
    let seen: Option<Seen> = std::fs::read(config.data_dir.join(FILE))
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok());
    let (n, made) = db::index_changes(conn)?;
    Ok(seen.is_some_and(|s| s.made != hex::encode(made) || s.n > n))
}
