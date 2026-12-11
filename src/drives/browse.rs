//! Look inside a drive: the files of its last scan, folder by folder, and where the Archive
//! has each, when the person may see that place.

use super::*;

/// Where in the Archive a person may be told a drive file's copy is: the owner anywhere, a
/// family member only inside their own and the shared folders. Elsewhere they hear only "in
/// the Archive", so a drive cannot be used to find out what private folders hold.
pub(crate) struct ArchivePaths {
    scope: crate::rollup::Scope,
    /// The hidden prefixes, for anyone but the owner (ruling I: hidden prefixes are the owner's
    /// everywhere, drives included); none for the owner.
    keys: Vec<Vec<String>>,
}

impl ArchivePaths {
    pub(crate) fn of(conn: &Connection, who: &Who) -> Result<ArchivePaths> {
        Ok(ArchivePaths {
            scope: crate::rollup::scope_of(conn, who)?,
            keys: if who.is_owner() {
                Vec::new()
            } else {
                db::hidden_keys(conn)?
            },
        })
    }

    /// No path at all, for a person who is not known any more.
    pub(crate) fn none() -> ArchivePaths {
        ArchivePaths {
            scope: crate::rollup::Scope(Some(Vec::new())),
            keys: Vec::new(),
        }
    }

    /// An empty folder name shows nothing here, unlike on the Folders screen (`Top::Nothing`):
    /// a slip must not tell where private copies are. Below a hidden prefix nothing is shown
    /// either, except to the owner.
    pub(crate) fn shows(&self, path: &[u8]) -> bool {
        self.scope.holds(path, crate::paths::Top::Nothing) && !db::under_prefix(path, &self.keys)
    }
}

/// The files of a scan, folder by folder, for looking inside a drive: what each holds, and for
/// each file whether the Archive has it, and where when the person may see that.
pub fn browse(conn: &Connection, who: &Who, key: &str, folder: &str) -> Result<Value> {
    let paths = ArchivePaths::of(conn, who)?;
    let Some(scan) = conn
        .query_row(
            "SELECT id FROM drive_scans WHERE drive=?1 AND state='done' ORDER BY id DESC LIMIT 1",
            [key],
            |r| r.get::<_, i64>(0),
        )
        .optional()?
    else {
        return refuse("Scan the drive first.");
    };
    let folder = folder.trim_matches('/');
    let prefix: Vec<u8> = if folder.is_empty() {
        Vec::new()
    } else {
        [folder.as_bytes(), b"/"].concat()
    };
    let mut folders: HashMap<Vec<u8>, (i64, i64, i64)> = HashMap::new();
    let mut files = Vec::new();
    let mut stmt = conn.prepare(
        "SELECT rel,size,state,archive FROM drive_files WHERE scan=?1 AND substr(rel,1,?2)=?3",
    )?;
    let mut rows = stmt.query(params![scan, prefix.len() as i64, prefix])?;
    while let Some(r) = rows.next()? {
        let rel: Vec<u8> = r.get(0)?;
        let size: i64 = r.get(1)?;
        let mut state: String = r.get(2)?;
        if state == "copied" {
            // Copied in by Copy to Archive: the Archive has it now.
            state = "have".into();
        } else if state == "reserved" {
            // Left out by Copy to Archive for its name: the Archive does not have it.
            state = "new".into();
        }
        let rest = &rel[prefix.len()..];
        match rest.iter().position(|b| *b == b'/') {
            Some(p) => {
                let e = folders.entry(rest[..p].to_vec()).or_default();
                e.0 += 1;
                e.1 += size;
                if state == "new" {
                    e.2 += 1;
                }
            }
            None => {
                let archive: Option<Vec<u8>> = r.get(3)?;
                files.push(json!({
                    "name": lossy(rest), "size": size, "state": state,
                    "archive": archive.filter(|a| paths.shows(a)).map(|a| lossy(&a)),
                }));
            }
        }
    }
    let mut out_folders: Vec<Value> = folders
        .into_iter()
        .map(|(name, (files, bytes, new))| {
            json!({"name": lossy(&name), "files": files, "bytes": bytes, "new": new})
        })
        .collect();
    out_folders.sort_by(|a, b| {
        a["name"]
            .as_str()
            .unwrap_or("")
            .to_lowercase()
            .cmp(&b["name"].as_str().unwrap_or("").to_lowercase())
    });
    files.sort_by(|a, b| {
        a["name"]
            .as_str()
            .unwrap_or("")
            .to_lowercase()
            .cmp(&b["name"].as_str().unwrap_or("").to_lowercase())
    });
    Ok(json!({"folder": folder, "folders": out_folders, "files": files}))
}
