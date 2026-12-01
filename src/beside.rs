//! Small JSON files beside the index, for what the owner decided. They outlive the index: a
//! new one takes everything back from them.

use crate::db;
use anyhow::{Context, Result, bail};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use std::fs::File;
use std::io::{ErrorKind, Write};
use std::os::unix::fs::OpenOptionsExt;
use std::path::Path;

#[derive(Serialize, Deserialize)]
struct List<T> {
    note: String,
    version: u32,
    items: Vec<T>,
}

/// Writes the file whole and then puts it in place, so a power cut leaves the old or the new
/// one. Called before the commit: should the commit fail, the next write sets it right.
pub fn write_json(path: &Path, value: &impl Serialize) -> Result<()> {
    let mut text = serde_json::to_vec_pretty(value)?;
    text.push(b'\n');
    let write = || -> std::io::Result<()> {
        let part = path.with_extension("json.part");
        let mut file = File::options()
            .write(true)
            .create(true)
            .truncate(true)
            .mode(0o600)
            .open(&part)?;
        file.write_all(&text)?;
        file.sync_all()?;
        std::fs::rename(&part, path)?;
        File::open(path.parent().unwrap_or(path))?.sync_all()
    };
    write().with_context(|| format!("cannot write the {} file", what(path)))
}

/// The text of the file, or None when there is none yet.
pub fn read_text(path: &Path) -> Result<Option<Vec<u8>>> {
    match std::fs::read(path) {
        Ok(text) => Ok(Some(text)),
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e.into()),
    }
}

fn what(path: &Path) -> String {
    path.file_stem()
        .map(|s| s.to_string_lossy().replace('-', " "))
        .unwrap_or_default()
}

/// What to do about the file at a start. When it cannot be read and the index knows nothing
/// either, going on would look as if nothing had been decided, so the start is refused.
/// When the index knows, the bad file is kept aside and written again from the index.
pub fn take<T>(path: &Path, read: Result<Vec<T>>, index_has_some: bool) -> Result<Vec<T>> {
    match read {
        Ok(list) => Ok(list),
        Err(e) if !index_has_some => Err(e.context(format!(
            "the {} file cannot be read; put a good copy back, or move it away to start without it",
            what(path)
        ))),
        Err(e) => {
            let stem = path.file_stem().unwrap_or_default().to_string_lossy();
            let aside = path.with_file_name(format!("{stem}.unreadable-{}.json", db::now()));
            std::fs::rename(path, &aside)
                .with_context(|| format!("cannot move the unreadable {} file aside", what(path)))?;
            tracing::error!(problem = %e, file = what(path), "the file could not be read; moved aside and written again from the index");
            Ok(Vec::new())
        }
    }
}

pub fn read_list<T: DeserializeOwned>(path: &Path) -> Result<Vec<T>> {
    let Some(text) = read_text(path)? else {
        return Ok(Vec::new());
    };
    let list: List<T> = serde_json::from_slice(&text)?;
    if list.version != 1 {
        bail!("it was written by a newer TidyDrive");
    }
    Ok(list.items)
}

pub fn write_list<T: Serialize>(path: &Path, note: &str, items: Vec<T>) -> Result<()> {
    write_json(
        path,
        &List {
            note: format!("{note} TidyDrive writes this file; do not edit it."),
            version: 1,
            items,
        },
    )
}
