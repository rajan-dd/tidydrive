//! The only code that reads, writes or removes `<data_dir>/immich.json` (ROUTE-PLAN-IMMICH
//! section 2): `{note, version: 1, address, archiveFolder, key}`, mode 0600 in the 0700 data
//! folder, written whole and put in place (`beside::write_json`). Not a `settings` row: a row
//! would stay in the WAL and free pages after Forget, and read-only copies of the index are read
//! in reviews. The older program never opens this file.

use super::{DEFAULT_FOLDER, Secret};
use crate::config::Config;
use anyhow::{Result, bail};
use serde::{Deserialize, Serialize};
use std::os::unix::fs::MetadataExt;
use std::path::PathBuf;

const NOTE: &str = "The Immich address, Immich's folder for the Archive and a read-only key, entered by the owner in TidyDrive. TidyDrive writes this file; do not edit it. To take the key away, delete it in Immich.";

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct File {
    note: String,
    version: u32,
    address: String,
    archive_folder: String,
    key: String,
}

/// What the owner entered. The key is empty when none is set.
#[derive(Debug, Clone)]
pub struct Settings {
    pub address: String,
    pub folder: String,
    pub key: Option<Secret>,
}

impl Default for Settings {
    fn default() -> Self {
        Settings {
            address: String::new(),
            folder: DEFAULT_FOLDER.into(),
            key: None,
        }
    }
}

pub fn path(config: &Config) -> PathBuf {
    config.data_dir.join("immich.json")
}

/// Why the file cannot be read, in words for the page.
#[derive(Debug)]
pub struct Unreadable(pub &'static str);

impl std::fmt::Display for Unreadable {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.0)
    }
}

impl std::error::Error for Unreadable {}

/// The settings, read fresh; None when Immich is not set up.
pub fn read(config: &Config) -> Result<Option<Settings>> {
    let Some(text) = crate::beside::read_text(&path(config))? else {
        return Ok(None);
    };
    // A newer program's file is said as such, before its fields are asked of.
    let version = serde_json::from_slice::<serde_json::Value>(&text)
        .ok()
        .and_then(|v| v["version"].as_u64());
    match version {
        Some(1) => {}
        Some(_) => bail!(Unreadable(super::words::NEWER)),
        None => bail!(Unreadable(super::words::UNREADABLE)),
    }
    let file: File =
        serde_json::from_slice(&text).map_err(|_| Unreadable(super::words::UNREADABLE))?;
    Ok(Some(Settings {
        address: file.address,
        folder: file.archive_folder,
        key: (!file.key.is_empty()).then(|| Secret::new(file.key)),
    }))
}

/// Replaces the file whole (0600, synced, renamed into place).
pub fn write(config: &Config, settings: &Settings) -> Result<()> {
    crate::beside::write_json(
        &path(config),
        &File {
            note: NOTE.into(),
            version: 1,
            address: settings.address.clone(),
            archive_folder: settings.folder.clone(),
            key: settings
                .key
                .as_ref()
                .map(|k| k.expose().to_string())
                .unwrap_or_default(),
        },
    )
}

/// Forget: the file goes, and a part-file left by a cut write too. True when there was one.
pub fn remove(config: &Config) -> Result<bool> {
    let file = path(config);
    let _ = std::fs::remove_file(file.with_extension("json.part"));
    let was = match std::fs::remove_file(&file) {
        Ok(()) => true,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => false,
        Err(e) => return Err(e.into()),
    };
    if let Some(folder) = file.parent() {
        std::fs::File::open(folder)?.sync_all()?;
    }
    Ok(was)
}

/// doctor's one line: None when Immich is not set up; else whether the file is private (mode at
/// most 0600, owned by the user that runs TidyDrive) and its words. No address and no character
/// of the key: doctor's output is pasted into reports.
pub fn doctor_line(config: &Config) -> Option<(bool, String)> {
    let meta = std::fs::symlink_metadata(path(config)).ok()?;
    let mode = meta.mode() & 0o7777;
    let mine = meta.uid() == rustix::process::geteuid().as_raw();
    if !meta.is_file() || mode & !0o600 != 0 || !mine {
        return Some((
            false,
            format!(
                "the Immich settings file is not private (mode {mode:04o}{}); make it 0600, owned by the user that runs TidyDrive",
                if mine { "" } else { ", another owner" }
            ),
        ));
    }
    let holds = match read(config) {
        Ok(Some(s)) if s.key.is_some() => "holds a key",
        Ok(_) => "holds no key",
        Err(_) => return Some((false, "the Immich settings file cannot be read".into())),
    };
    Some((
        true,
        format!("the Immich settings file is private (0600) and {holds}"),
    ))
}
