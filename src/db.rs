//! The SQLite index: schema, opening it, and turning row ids back into paths.

use anyhow::{Context, Result};
use rusqlite::{Connection, OptionalExtension, Transaction, TransactionBehavior, params};
use std::collections::HashMap;
use std::path::Path;
use std::time::Duration;

const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS roots(
  id INTEGER PRIMARY KEY, path TEXT NOT NULL UNIQUE, name TEXT NOT NULL,
  hidden_prefixes TEXT NOT NULL DEFAULT '[]');
CREATE TABLE IF NOT EXISTS runs(
  id INTEGER PRIMARY KEY AUTOINCREMENT, root_id INTEGER NOT NULL, generation INTEGER NOT NULL DEFAULT 0,
  started INTEGER NOT NULL, finished INTEGER, phase TEXT NOT NULL, cursor INTEGER NOT NULL DEFAULT 0,
  state TEXT NOT NULL, message TEXT, root_dev INTEGER NOT NULL DEFAULT 0,
  bytes_read INTEGER NOT NULL DEFAULT 0, bytes_total INTEGER NOT NULL DEFAULT 0,
  files_seen INTEGER NOT NULL DEFAULT 0, dirs_seen INTEGER NOT NULL DEFAULT 0);
CREATE TABLE IF NOT EXISTS dirs(
  id INTEGER PRIMARY KEY, root_id INTEGER NOT NULL, parent_id INTEGER NOT NULL, depth INTEGER NOT NULL,
  name BLOB NOT NULL, mtime_ns INTEGER NOT NULL DEFAULT 0, generation INTEGER NOT NULL,
  walked INTEGER NOT NULL DEFAULT 0, listed_whole INTEGER NOT NULL DEFAULT 0,
  fingerprint BLOB, total_size INTEGER NOT NULL DEFAULT 0, file_count INTEGER NOT NULL DEFAULT 0,
  UNIQUE(root_id, parent_id, name));
CREATE INDEX IF NOT EXISTS dirs_parent ON dirs(parent_id);
CREATE INDEX IF NOT EXISTS dirs_walk ON dirs(generation, walked, id);
CREATE INDEX IF NOT EXISTS dirs_depth ON dirs(generation, depth, id);
CREATE INDEX IF NOT EXISTS dirs_fingerprint ON dirs(fingerprint) WHERE fingerprint IS NOT NULL;
CREATE TABLE IF NOT EXISTS files(
  id INTEGER PRIMARY KEY, dir_id INTEGER NOT NULL, name BLOB NOT NULL, ext TEXT NOT NULL DEFAULT '',
  size INTEGER NOT NULL, mtime_ns INTEGER NOT NULL, ctime_ns INTEGER NOT NULL,
  dev INTEGER NOT NULL, ino INTEGER NOT NULL, nlink INTEGER NOT NULL,
  partial_hash BLOB, full_hash BLOB, hashed_at INTEGER,
  generation INTEGER NOT NULL, status TEXT NOT NULL,
  UNIQUE(dir_id, name));
CREATE INDEX IF NOT EXISTS files_size ON files(size);
CREATE INDEX IF NOT EXISTS files_hash ON files(full_hash) WHERE full_hash IS NOT NULL;
CREATE INDEX IF NOT EXISTS files_inode ON files(dev, ino);
CREATE INDEX IF NOT EXISTS files_status ON files(status);
CREATE TABLE IF NOT EXISTS queue(seq INTEGER PRIMARY KEY, file_id INTEGER NOT NULL);
CREATE TABLE IF NOT EXISTS groups(
  id INTEGER PRIMARY KEY AUTOINCREMENT, kind TEXT NOT NULL, key_hash BLOB NOT NULL,
  members INTEGER NOT NULL, unit_size INTEGER NOT NULL, file_count INTEGER NOT NULL DEFAULT 1,
  reclaimable INTEGER NOT NULL, keeper_reason TEXT NOT NULL DEFAULT '',
  nested INTEGER NOT NULL DEFAULT 0, hidden INTEGER NOT NULL DEFAULT 0, guard TEXT NOT NULL DEFAULT '',
  rule TEXT NOT NULL DEFAULT '', confidence TEXT NOT NULL DEFAULT '', waiting INTEGER NOT NULL DEFAULT 0);
CREATE INDEX IF NOT EXISTS groups_list ON groups(hidden, nested, kind, reclaimable);
CREATE TABLE IF NOT EXISTS group_members(
  group_id INTEGER NOT NULL, item_id INTEGER NOT NULL, keeper INTEGER NOT NULL DEFAULT 0,
  role TEXT NOT NULL DEFAULT 'extra', leave_label TEXT, mark_label TEXT, inside INTEGER NOT NULL DEFAULT 0,
  PRIMARY KEY(group_id, item_id)) WITHOUT ROWID;
CREATE INDEX IF NOT EXISTS members_item ON group_members(item_id);
CREATE TABLE IF NOT EXISTS skipped(
  dir_id INTEGER NOT NULL, name BLOB NOT NULL, reason TEXT NOT NULL, generation INTEGER NOT NULL,
  PRIMARY KEY(dir_id, name)) WITHOUT ROWID;
CREATE TABLE IF NOT EXISTS users(id INTEGER PRIMARY KEY CHECK(id = 1), password TEXT NOT NULL, changed INTEGER NOT NULL);
CREATE TABLE IF NOT EXISTS sessions(token_hash BLOB PRIMARY KEY, created INTEGER NOT NULL, last_seen INTEGER NOT NULL);
CREATE TABLE IF NOT EXISTS spot_checks(
  id INTEGER PRIMARY KEY, kind TEXT NOT NULL, key_hash BLOB NOT NULL, picked INTEGER NOT NULL,
  mark TEXT, marked INTEGER);
CREATE TABLE IF NOT EXISTS export_jobs(
  id INTEGER PRIMARY KEY AUTOINCREMENT, created INTEGER NOT NULL, finished INTEGER, state TEXT NOT NULL,
  done INTEGER NOT NULL DEFAULT 0, total INTEGER NOT NULL DEFAULT 0, dropped INTEGER NOT NULL DEFAULT 0,
  groups_out INTEGER NOT NULL DEFAULT 0, message TEXT, shield INTEGER NOT NULL DEFAULT 0);
CREATE TABLE IF NOT EXISTS protect_marks(
  id INTEGER PRIMARY KEY AUTOINCREMENT, mark_key TEXT NOT NULL UNIQUE, kind TEXT NOT NULL,
  path BLOB NOT NULL, hash BLOB, size INTEGER, mtime_ns INTEGER, files_then INTEGER NOT NULL DEFAULT 0,
  generation INTEGER NOT NULL DEFAULT 0, set_by TEXT NOT NULL, created INTEGER NOT NULL);
CREATE TABLE IF NOT EXISTS leave_marks(
  id INTEGER PRIMARY KEY AUTOINCREMENT, mark_key TEXT NOT NULL UNIQUE, path BLOB NOT NULL UNIQUE,
  label TEXT NOT NULL, set_by TEXT NOT NULL, created INTEGER NOT NULL);
CREATE TABLE IF NOT EXISTS folder_labels(
  id INTEGER PRIMARY KEY AUTOINCREMENT, path BLOB NOT NULL UNIQUE, label TEXT NOT NULL,
  set_by TEXT NOT NULL, created INTEGER NOT NULL);
CREATE TABLE IF NOT EXISTS label_proposals(
  path BLOB PRIMARY KEY, label TEXT NOT NULL, why TEXT NOT NULL, files INTEGER NOT NULL,
  bytes INTEGER NOT NULL, twin BLOB) WITHOUT ROWID;
CREATE TABLE IF NOT EXISTS trust_tests(
  id INTEGER PRIMARY KEY AUTOINCREMENT, rule TEXT NOT NULL, confidence TEXT NOT NULL, inputs TEXT NOT NULL,
  state TEXT NOT NULL, started INTEGER NOT NULL, finished INTEGER, seed INTEGER NOT NULL);
CREATE TABLE IF NOT EXISTS trust_picks(
  test_id INTEGER NOT NULL, place INTEGER NOT NULL, kind TEXT NOT NULL, key_hash BLOB NOT NULL,
  keep BLOB NOT NULL, picked BLOB, ok INTEGER, at INTEGER, PRIMARY KEY(test_id, place)) WITHOUT ROWID;
CREATE TABLE IF NOT EXISTS plan_dirs(dir_id INTEGER PRIMARY KEY, state INTEGER NOT NULL);
CREATE TABLE IF NOT EXISTS held_names(dir_id INTEGER PRIMARY KEY, label TEXT NOT NULL);
CREATE INDEX IF NOT EXISTS groups_key ON groups(key_hash);
CREATE INDEX IF NOT EXISTS files_linked ON files(dir_id) WHERE nlink>1;
CREATE INDEX IF NOT EXISTS groups_folders ON groups(nested) WHERE kind='folder';
CREATE TABLE IF NOT EXISTS settings(key TEXT PRIMARY KEY, value TEXT NOT NULL);
CREATE TABLE IF NOT EXISTS bin_batches(
  id TEXT PRIMARY KEY, created INTEGER NOT NULL, by_who TEXT NOT NULL, plan TEXT NOT NULL);
CREATE TABLE IF NOT EXISTS bin_items(
  batch TEXT NOT NULL, n INTEGER NOT NULL, kind TEXT NOT NULL, path BLOB NOT NULL, size INTEGER NOT NULL,
  mtime_ns INTEGER NOT NULL, ino INTEGER NOT NULL, hash TEXT NOT NULL, files INTEGER NOT NULL,
  bytes INTEGER NOT NULL, grp INTEGER NOT NULL, keeper BLOB, only_copy INTEGER NOT NULL, dev INTEGER,
  retention_days INTEGER NOT NULL, state TEXT NOT NULL, moved_at INTEGER, purge_after INTEGER,
  announced_at INTEGER, put_back_at INTEGER, put_back_to BLOB, purged_at INTEGER, held TEXT,
  changed_in_bin INTEGER NOT NULL DEFAULT 0, not_moved_why TEXT, by_who TEXT NOT NULL DEFAULT '',
  PRIMARY KEY(batch, n)) WITHOUT ROWID;
CREATE INDEX IF NOT EXISTS bin_items_state ON bin_items(state, purge_after);
CREATE TABLE IF NOT EXISTS cleanup_plans(
  id TEXT PRIMARY KEY, by_who TEXT NOT NULL, created INTEGER NOT NULL, expires INTEGER NOT NULL,
  state TEXT NOT NULL, body TEXT NOT NULL);
CREATE TABLE IF NOT EXISTS restore_points(
  name TEXT PRIMARY KEY, day TEXT NOT NULL, taken INTEGER NOT NULL, kept INTEGER NOT NULL DEFAULT 0,
  removed INTEGER);
CREATE TABLE IF NOT EXISTS history(
  seq INTEGER PRIMARY KEY, at INTEGER NOT NULL, who TEXT NOT NULL, kind TEXT NOT NULL, batch TEXT NOT NULL,
  text TEXT NOT NULL, detail TEXT NOT NULL, prev TEXT NOT NULL, hash TEXT NOT NULL);
CREATE TABLE IF NOT EXISTS people(
  id INTEGER PRIMARY KEY AUTOINCREMENT, name TEXT NOT NULL UNIQUE, password TEXT NOT NULL,
  folders TEXT NOT NULL, created INTEGER NOT NULL);
CREATE TABLE IF NOT EXISTS people_notes(
  id INTEGER PRIMARY KEY, person INTEGER NOT NULL, path TEXT NOT NULL, other TEXT NOT NULL,
  files INTEGER NOT NULL, bytes INTEGER NOT NULL, created INTEGER NOT NULL, state TEXT NOT NULL);
CREATE TABLE IF NOT EXISTS copy_jobs(
  id INTEGER PRIMARY KEY AUTOINCREMENT, kind TEXT NOT NULL, who TEXT NOT NULL, state TEXT NOT NULL,
  step TEXT NOT NULL DEFAULT '', plan TEXT NOT NULL, created INTEGER NOT NULL, expires INTEGER NOT NULL,
  started INTEGER, finished INTEGER, done_files INTEGER NOT NULL DEFAULT 0,
  done_bytes INTEGER NOT NULL DEFAULT 0, cloned_bytes INTEGER NOT NULL DEFAULT 0,
  message TEXT NOT NULL DEFAULT '', result TEXT NOT NULL DEFAULT '{}');
";

/// A count of every change to the rows of `dirs` and `files`, kept by SQLite itself, so that
/// whatever is worked out from those rows and kept (`mirror::in_bin_ids`) is known to be out of
/// date after any insert, update or delete, by this program or any other connection. It is read
/// in the same transaction as the rows, so an old read snapshot sees the count that goes with
/// its own rows. `made` is a random stamp of this index file, set at its first change. The
/// statements run at every start, so an index made by an earlier version gets them too.
///
/// `changed_rows` says what the findings do not know yet: every folder with a row directly in it
/// that is another one now, and (`moved`) the folders that got another name or place, with all
/// below them. SQLite writes it in the very step that changes the row, whoever does it, also an
/// older program; so an edit can never be on the disk without the note that findings are owed.
/// `changed_keys` keeps the fingerprints a file or a folder had before: the other copies of that
/// content are looked at again even when the row is in no finding any more.
/// A new file that is still `added` is the same to the findings as one that is `ok`.
///
/// `groups_off` holds the findings that lost a copy in a change too large to be written at once
/// (ruling CY 3): from that one short write until their own block no page shows them, and their
/// files have the status `off` in `shown_files`: what each person reads of them follows from the
/// other files in their own view (`owed::off_known`). Pages read `shown_groups` and
/// `shown_files`; what works out the findings reads the tables. An older program knows nothing of it;
/// what it leaves off is worked out at the next start (`owed::at_start`).
const COUNTED: &str = "
CREATE TABLE IF NOT EXISTS index_changes(
  id INTEGER PRIMARY KEY CHECK(id = 1), n INTEGER NOT NULL, made BLOB NOT NULL);
CREATE TABLE IF NOT EXISTS index_missed(
  id INTEGER PRIMARY KEY AUTOINCREMENT, at INTEGER NOT NULL, run INTEGER NOT NULL, what TEXT NOT NULL,
  path BLOB NOT NULL, why TEXT NOT NULL);
CREATE TABLE IF NOT EXISTS proved(
  dev INTEGER NOT NULL, ino INTEGER NOT NULL, size INTEGER NOT NULL, mtime_ns INTEGER NOT NULL,
  ctime_ns INTEGER NOT NULL, hash BLOB NOT NULL, at INTEGER NOT NULL, PRIMARY KEY(dev, ino)) WITHOUT ROWID;
CREATE TABLE IF NOT EXISTS changed_dirs(
  seq INTEGER PRIMARY KEY AUTOINCREMENT, run INTEGER NOT NULL, dir INTEGER, path BLOB NOT NULL,
  deep INTEGER NOT NULL, at INTEGER NOT NULL, not_before INTEGER NOT NULL DEFAULT 0);
CREATE TABLE IF NOT EXISTS whole_owed(
  why TEXT PRIMARY KEY, soon INTEGER NOT NULL, run INTEGER NOT NULL, at INTEGER NOT NULL);
CREATE TABLE IF NOT EXISTS hidden_left(
  id INTEGER PRIMARY KEY AUTOINCREMENT, run INTEGER NOT NULL, place TEXT NOT NULL);
CREATE TABLE IF NOT EXISTS changed_rows(dir INTEGER PRIMARY KEY, moved INTEGER NOT NULL DEFAULT 0);
CREATE TABLE IF NOT EXISTS changed_keys(key BLOB PRIMARY KEY) WITHOUT ROWID;
CREATE TABLE IF NOT EXISTS mark_seq(
  id INTEGER PRIMARY KEY CHECK(id = 1), n INTEGER NOT NULL, whole INTEGER NOT NULL, quiet INTEGER NOT NULL);
INSERT OR IGNORE INTO mark_seq(id,n,whole,quiet) VALUES(1,1,1,0);
CREATE TABLE IF NOT EXISTS mark_log(dir INTEGER PRIMARY KEY, at INTEGER NOT NULL);
CREATE TABLE IF NOT EXISTS groups_off(id INTEGER PRIMARY KEY);
CREATE VIEW IF NOT EXISTS shown_groups AS SELECT * FROM groups WHERE id NOT IN (SELECT id FROM groups_off);
CREATE VIEW IF NOT EXISTS shown_files AS SELECT id,dir_id,name,ext,size,mtime_ns,ctime_ns,dev,ino,nlink,
  partial_hash,full_hash,hashed_at,generation,
  CASE WHEN status='ok' AND EXISTS(SELECT 1 FROM groups_off) AND EXISTS(SELECT 1 FROM group_members m
      CROSS JOIN groups_off o ON o.id=m.group_id CROSS JOIN groups g ON g.id=o.id
      WHERE m.item_id=files.id AND g.kind='file') THEN 'off' ELSE status END AS status FROM files;
CREATE TRIGGER IF NOT EXISTS members_in AFTER INSERT ON group_members
  WHEN (SELECT quiet FROM mark_seq)=0 BEGIN
  UPDATE mark_seq SET n=n+1;
  INSERT INTO mark_log(dir,at) SELECT f.dir_id,(SELECT n FROM mark_seq) FROM groups g CROSS JOIN files f
    WHERE g.id=new.group_id AND g.kind='file' AND f.id=new.item_id
    ON CONFLICT(dir) DO UPDATE SET at=excluded.at; END;
CREATE TRIGGER IF NOT EXISTS members_out AFTER DELETE ON group_members
  WHEN (SELECT quiet FROM mark_seq)=0 BEGIN
  UPDATE mark_seq SET n=n+1;
  INSERT INTO mark_log(dir,at) SELECT f.dir_id,(SELECT n FROM mark_seq) FROM groups g CROSS JOIN files f
    WHERE g.id=old.group_id AND g.kind='file' AND f.id IN (old.item_id,
      (SELECT item_id FROM group_members WHERE group_id=old.group_id LIMIT 1))
    ON CONFLICT(dir) DO UPDATE SET at=excluded.at; END;
CREATE TRIGGER IF NOT EXISTS files_known AFTER UPDATE OF status ON files
  WHEN old.status<>new.status AND 'added' IN (old.status,new.status) BEGIN
  UPDATE mark_seq SET n=n+1;
  INSERT INTO mark_log(dir,at) VALUES(new.dir_id,(SELECT n FROM mark_seq))
    ON CONFLICT(dir) DO UPDATE SET at=excluded.at; END;
CREATE TRIGGER IF NOT EXISTS names_out AFTER DELETE ON files WHEN old.nlink>1 BEGIN
  UPDATE mark_seq SET n=n+1;
  INSERT INTO mark_log(dir,at) SELECT f.dir_id,(SELECT n FROM mark_seq) FROM files f
    WHERE f.dev=old.dev AND f.ino=old.ino ON CONFLICT(dir) DO UPDATE SET at=excluded.at; END;
CREATE TRIGGER IF NOT EXISTS names_other AFTER UPDATE OF dev,ino ON files
  WHEN old.nlink>1 AND (old.dev<>new.dev OR old.ino<>new.ino) BEGIN
  UPDATE mark_seq SET n=n+1;
  INSERT INTO mark_log(dir,at) SELECT f.dir_id,(SELECT n FROM mark_seq) FROM files f
    WHERE f.dev=old.dev AND f.ino=old.ino ON CONFLICT(dir) DO UPDATE SET at=excluded.at; END;
CREATE TRIGGER IF NOT EXISTS files_hash_gone AFTER UPDATE OF full_hash ON files
  WHEN old.full_hash IS NOT NULL AND old.full_hash IS NOT new.full_hash BEGIN
  INSERT INTO changed_keys(key) VALUES(old.full_hash) ON CONFLICT(key) DO NOTHING; END;
CREATE TRIGGER IF NOT EXISTS dirs_print_gone AFTER UPDATE OF fingerprint ON dirs
  WHEN old.fingerprint IS NOT NULL AND old.fingerprint IS NOT new.fingerprint BEGIN
  INSERT INTO changed_keys(key) VALUES(old.fingerprint) ON CONFLICT(key) DO NOTHING; END;
CREATE TRIGGER IF NOT EXISTS files_in AFTER INSERT ON files BEGIN
  INSERT INTO changed_rows(dir) VALUES(new.dir_id) ON CONFLICT(dir) DO NOTHING; END;
CREATE TRIGGER IF NOT EXISTS files_out AFTER DELETE ON files BEGIN
  INSERT INTO changed_rows(dir) VALUES(old.dir_id) ON CONFLICT(dir) DO NOTHING; END;
CREATE TRIGGER IF NOT EXISTS files_other AFTER UPDATE ON files
  WHEN old.full_hash IS NOT new.full_hash OR old.generation<>new.generation OR old.size<>new.size
    OR old.mtime_ns<>new.mtime_ns OR old.ino<>new.ino OR old.dev<>new.dev OR old.nlink<>new.nlink
    OR old.dir_id<>new.dir_id OR old.name<>new.name
    OR replace(old.status,'added','ok')<>replace(new.status,'added','ok') BEGIN
  INSERT INTO changed_rows(dir) VALUES(old.dir_id) ON CONFLICT(dir) DO NOTHING;
  INSERT INTO changed_rows(dir) VALUES(new.dir_id) ON CONFLICT(dir) DO NOTHING; END;
CREATE TRIGGER IF NOT EXISTS dirs_in AFTER INSERT ON dirs BEGIN
  INSERT INTO changed_rows(dir) VALUES(new.id) ON CONFLICT(dir) DO NOTHING;
  INSERT INTO changed_rows(dir) VALUES(new.parent_id) ON CONFLICT(dir) DO NOTHING; END;
CREATE TRIGGER IF NOT EXISTS dirs_out AFTER DELETE ON dirs BEGIN
  INSERT INTO changed_rows(dir) VALUES(old.id) ON CONFLICT(dir) DO NOTHING;
  INSERT INTO changed_rows(dir) VALUES(old.parent_id) ON CONFLICT(dir) DO NOTHING; END;
CREATE TRIGGER IF NOT EXISTS dirs_other AFTER UPDATE ON dirs
  WHEN old.generation<>new.generation OR old.listed_whole<>new.listed_whole OR old.mtime_ns<>new.mtime_ns BEGIN
  INSERT INTO changed_rows(dir) VALUES(new.id) ON CONFLICT(dir) DO NOTHING;
  INSERT INTO changed_rows(dir) VALUES(new.parent_id) ON CONFLICT(dir) DO NOTHING; END;
CREATE TRIGGER IF NOT EXISTS dirs_moved AFTER UPDATE ON dirs
  WHEN old.name<>new.name OR old.parent_id<>new.parent_id BEGIN
  INSERT INTO changed_rows(dir,moved) VALUES(new.id,1) ON CONFLICT(dir) DO UPDATE SET moved=1;
  INSERT INTO changed_rows(dir) VALUES(old.parent_id) ON CONFLICT(dir) DO NOTHING;
  INSERT INTO changed_rows(dir) VALUES(new.parent_id) ON CONFLICT(dir) DO NOTHING; END;
CREATE TRIGGER IF NOT EXISTS dirs_added AFTER INSERT ON dirs BEGIN
  INSERT INTO index_changes(id,n,made) VALUES(1,1,randomblob(8)) ON CONFLICT(id) DO UPDATE SET n=n+1; END;
CREATE TRIGGER IF NOT EXISTS dirs_changed AFTER UPDATE ON dirs BEGIN
  INSERT INTO index_changes(id,n,made) VALUES(1,1,randomblob(8)) ON CONFLICT(id) DO UPDATE SET n=n+1; END;
CREATE TRIGGER IF NOT EXISTS dirs_removed AFTER DELETE ON dirs BEGIN
  INSERT INTO index_changes(id,n,made) VALUES(1,1,randomblob(8)) ON CONFLICT(id) DO UPDATE SET n=n+1; END;
CREATE TRIGGER IF NOT EXISTS files_added AFTER INSERT ON files BEGIN
  INSERT INTO index_changes(id,n,made) VALUES(1,1,randomblob(8)) ON CONFLICT(id) DO UPDATE SET n=n+1; END;
CREATE TRIGGER IF NOT EXISTS files_changed AFTER UPDATE ON files BEGIN
  INSERT INTO index_changes(id,n,made) VALUES(1,1,randomblob(8)) ON CONFLICT(id) DO UPDATE SET n=n+1; END;
CREATE TRIGGER IF NOT EXISTS files_removed AFTER DELETE ON files BEGIN
  INSERT INTO index_changes(id,n,made) VALUES(1,1,randomblob(8)) ON CONFLICT(id) DO UPDATE SET n=n+1; END;
";

/// The same count for the rows of the Safe Bin (`bin_items`), in a table of its own: a scan changes
/// `dirs` and `files` all the time.
const BIN_COUNTED: &str = "
CREATE TABLE IF NOT EXISTS bin_changes(
  id INTEGER PRIMARY KEY CHECK(id = 1), n INTEGER NOT NULL, made BLOB NOT NULL);
CREATE TRIGGER IF NOT EXISTS bin_items_added AFTER INSERT ON bin_items BEGIN
  INSERT INTO bin_changes(id,n,made) VALUES(1,1,randomblob(8)) ON CONFLICT(id) DO UPDATE SET n=n+1; END;
CREATE TRIGGER IF NOT EXISTS bin_items_changed AFTER UPDATE ON bin_items BEGIN
  INSERT INTO bin_changes(id,n,made) VALUES(1,1,randomblob(8)) ON CONFLICT(id) DO UPDATE SET n=n+1; END;
CREATE TRIGGER IF NOT EXISTS bin_items_removed AFTER DELETE ON bin_items BEGIN
  INSERT INTO bin_changes(id,n,made) VALUES(1,1,randomblob(8)) ON CONFLICT(id) DO UPDATE SET n=n+1; END;
";

/// The change count of the Safe Bin's rows (`BIN_COUNTED`).
pub fn bin_changes(conn: &Connection) -> Result<(i64, Vec<u8>)> {
    changes_of(conn, "SELECT n, made FROM bin_changes WHERE id=1")
}

/// The change count of `dirs` and `files` (`COUNTED`) with the index file's stamp, as seen by
/// this connection's current read.
pub fn index_changes(conn: &Connection) -> Result<(i64, Vec<u8>)> {
    changes_of(conn, "SELECT n, made FROM index_changes WHERE id=1")
}

fn changes_of(conn: &Connection, sql: &str) -> Result<(i64, Vec<u8>)> {
    Ok(conn
        .prepare_cached(sql)?
        .query_row([], |r| Ok((r.get(0)?, r.get(1)?)))
        .optional()?
        .unwrap_or_default())
}

/// Columns that indexes made by an earlier version do not have yet.
const ADDED: [(&str, &str, &str); 56] = [
    // Drive safety update: why files of the drive may not have shown (NULL: not asked), and how
    // many files were online only.
    ("drive_scans", "incomplete", "TEXT"),
    ("drive_scans", "online", "INTEGER NOT NULL DEFAULT 0"),
    // Which drive, and which plug-in of it, the row is of (`drives/mark.rs`).
    ("drive_scans", "mark", "TEXT"),
    ("drive_copies", "mark", "TEXT"),
    ("file_jobs", "marks", "TEXT"),
    ("sessions", "who", "INTEGER NOT NULL DEFAULT 0"),
    ("groups", "rule", "TEXT NOT NULL DEFAULT ''"),
    ("groups", "confidence", "TEXT NOT NULL DEFAULT ''"),
    ("groups", "waiting", "INTEGER NOT NULL DEFAULT 0"),
    ("groups", "guard", "TEXT NOT NULL DEFAULT ''"),
    ("group_members", "leave_label", "TEXT"),
    ("group_members", "mark_label", "TEXT"),
    ("group_members", "inside", "INTEGER NOT NULL DEFAULT 0"),
    ("export_jobs", "shield", "INTEGER NOT NULL DEFAULT 0"),
    ("people", "role", "TEXT NOT NULL DEFAULT 'family'"),
    ("people", "invite", "BLOB"),
    ("drive_copies", "step", "TEXT NOT NULL DEFAULT ''"),
    ("drive_copies", "copied_bytes", "INTEGER NOT NULL DEFAULT 0"),
    ("drive_copies", "own_scan", "INTEGER"),
    ("drive_copies", "by_size", "INTEGER NOT NULL DEFAULT 0"),
    ("drive_copies", "by_quick", "INTEGER NOT NULL DEFAULT 0"),
    ("drive_copies", "by_full", "INTEGER NOT NULL DEFAULT 0"),
    ("drive_scans", "by_size", "INTEGER NOT NULL DEFAULT 0"),
    ("drive_scans", "by_quick", "INTEGER NOT NULL DEFAULT 0"),
    ("drive_scans", "by_full", "INTEGER NOT NULL DEFAULT 0"),
    ("drive_copies", "part_name", "BLOB"),
    ("drive_copies", "part_dev", "INTEGER"),
    ("drive_copies", "part_ino", "INTEGER"),
    ("drive_files", "ctime_ns", "INTEGER"),
    ("drive_files", "ino", "INTEGER"),
    ("drive_scans", "who_key", "TEXT NOT NULL DEFAULT ''"),
    ("drive_copies", "who_key", "TEXT NOT NULL DEFAULT ''"),
    ("drive_copies", "picked", "INTEGER NOT NULL DEFAULT 0"),
    ("drive_copies", "pick", "TEXT"),
    ("drive_copies", "target_dir", "INTEGER"),
    ("drive_copies", "target_new", "TEXT"),
    ("drive_copies", "part_dir", "BLOB"),
    // The time since the machine started when the part-file was made (`drive_copy::cut`).
    ("drive_copies", "part_up", "INTEGER"),
    ("drive_copies", "lists_kept", "INTEGER NOT NULL DEFAULT 0"),
    ("drive_copies", "names", "INTEGER NOT NULL DEFAULT 0"),
    ("drive_copies", "names_of", "INTEGER"),
    // A copy from a Windows share: the device number of the share's mount when the Plan was
    // made. The copy reads only while the share is still that mount (group 4 T9, MUST i).
    ("drive_copies", "source_dev", "INTEGER"),
    // And the kernel's id of that mount, which is never given to another mount (round 1).
    ("drive_copies", "source_mnt", "INTEGER"),
    // How many folders or files of a share could not be read by the copy: such a copy is not
    // whole, and its card never looks like one (planning, 20 Dec 12:32, ruling 1).
    ("drive_copies", "unread", "INTEGER NOT NULL DEFAULT 0"),
    // Files of a share with long parts of zeros, copied or in the Archive already, as JSON (how
    // many, and names of them): a copy that is cut or stopped still says them (`ended::Gaps`).
    ("drive_copies", "gaps", "TEXT"),
    // TidyDrive wrote a list of files not copied for the copy: the page offers it (UI review
    // round 3, R3-1).
    ("drive_copies", "not_copied", "INTEGER NOT NULL DEFAULT 0"),
    // The device of a Safe Bin item, from its manifest: names are counted by device and inode
    // (planning AG SHOULD 7). Written again from the manifests at every start.
    ("bin_items", "dev", "INTEGER"),
    // A scan of some folders only (scan::begin_scoped): their paths, as JSON of hex. NULL: whole.
    ("runs", "scope", "TEXT"),
    // Why a scan ran (`scan::owed`): 'whole' (the person's own), 'owed', 'nightly', 'part' (some
    // folders only). Empty: by a version without the list of changed folders.
    ("export_jobs", "rests_on", "TEXT NOT NULL DEFAULT ''"),
    ("runs", "kind", "TEXT NOT NULL DEFAULT ''"),
    // Whether every "the Archive has it" of a drive's scan rests on a read of the Archive's file
    // (`proved.rs`); 0 for a scan by an earlier version. How much of the Archive was read for it.
    ("drive_scans", "proved", "INTEGER NOT NULL DEFAULT 0"),
    ("drive_scans", "proof_bytes", "INTEGER NOT NULL DEFAULT 0"),
    ("drive_copies", "proof_bytes", "INTEGER NOT NULL DEFAULT 0"),
    // What a scan or copy of a drive did not list: how many names, and the first of them (JSON).
    // -1: a list made by an earlier version, which did not count them.
    ("drive_scans", "left_n", "INTEGER NOT NULL DEFAULT -1"),
    // A match ('have') made by reading the Archive's file; 0 for one by an earlier version.
    ("drive_files", "proved", "INTEGER NOT NULL DEFAULT 0"),
    ("drive_scans", "left_names", "TEXT NOT NULL DEFAULT '[]'"),
];

pub fn open(path: &Path) -> Result<Connection> {
    let conn = Connection::open(path).context("cannot open the index")?;
    conn.busy_timeout(Duration::from_secs(30))?;
    conn.set_prepared_statement_cache_capacity(128);
    conn.pragma_update(None, "journal_mode", "WAL")?;
    conn.pragma_update(None, "synchronous", "NORMAL")?;
    conn.pragma_update(None, "cache_size", -32_000)?;
    // Sorting large sets goes to disk beside the index, not to memory.
    conn.pragma_update(None, "temp_store", "FILE")?;
    Ok(conn)
}

pub fn create(path: &Path) -> Result<Connection> {
    let conn = open(path)?;
    conn.execute_batch(SCHEMA)
        .context("cannot set up the index")?;
    let noted: bool = conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE name='changed_keys')
             OR NOT EXISTS(SELECT 1 FROM runs)",
        [],
        |r| r.get(0),
    )?;
    if !noted {
        // An older program made this index: what its last actions changed was not noted, so the
        // findings are worked out once from everything.
        crate::scan::owed::all_findings(&conn)?;
    }
    conn.execute_batch(COUNTED)
        .context("cannot set up the index")?;
    conn.execute_batch(BIN_COUNTED)
        .context("cannot set up the index")?;
    conn.execute_batch(crate::drives::TABLES)
        .context("cannot set up the index")?;
    conn.execute_batch(crate::safe::unsaved::TABLE)
        .context("cannot set up the index")?;
    conn.execute_batch(crate::safe::ops::TABLES)
        .context("cannot set up the index")?;
    for (table, column, kind) in ADDED {
        let there: bool = conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM pragma_table_info(?1) WHERE name=?2)",
            [table, column],
            |r| r.get(0),
        )?;
        if !there {
            conn.execute_batch(&format!("ALTER TABLE {table} ADD COLUMN {column} {kind}"))
                .context("cannot bring the index up to date")?;
        }
    }
    conn.execute_batch(crate::drive_copy::PART_UP)
        .context("cannot set up the index")?;
    crate::drives::rekey(&conn).context("cannot bring the index up to date")?;
    Ok(conn)
}

pub fn now() -> i64 {
    chrono::Local::now().timestamp()
}

/// Begins a transaction that writes. The write lock is taken first (BEGIN IMMEDIATE), so it is
/// waited for (busy_timeout) and what is read is current. A transaction that begins without it
/// (rusqlite's own way), reads, and writes after another connection wrote is refused at once
/// (SQLITE_BUSY_SNAPSHOT). Only for a connection with no transaction open. No slow work, such
/// as a read of a disk, belongs between this and the commit.
pub fn begin_write(conn: &Connection) -> rusqlite::Result<Transaction<'_>> {
    Transaction::new_unchecked(conn, TransactionBehavior::Immediate)
}

pub fn setting(conn: &Connection, key: &str) -> Result<Option<String>> {
    Ok(conn
        .prepare_cached("SELECT value FROM settings WHERE key=?1")?
        .query_row([key], |r| r.get(0))
        .optional()?)
}

pub fn set_setting(conn: &Connection, key: &str, value: &str) -> Result<()> {
    conn.prepare_cached(
        "INSERT INTO settings(key,value) VALUES(?1,?2) ON CONFLICT(key) DO UPDATE SET value=?2",
    )?
    .execute(params![key, value])?;
    Ok(())
}

/// The id of the folder at a path below the root; the root itself for an empty path.
pub fn dir_at(conn: &Connection, root_id: i64, path: &[u8]) -> Result<Option<i64>> {
    let mut at: Option<i64> = conn
        .prepare_cached("SELECT id FROM dirs WHERE root_id=?1 AND parent_id=0")?
        .query_row([root_id], |r| r.get(0))
        .optional()?;
    for name in path.split(|b| *b == b'/').filter(|n| !n.is_empty()) {
        let Some(up) = at else { return Ok(None) };
        at = conn
            .prepare_cached("SELECT id FROM dirs WHERE root_id=?1 AND parent_id=?2 AND name=?3")?
            .query_row(params![root_id, up, name], |r| r.get(0))
            .optional()?;
    }
    Ok(at)
}

/// The id of the file at a path below the root, by the same row rule as a file named by its id
/// (`places::resolve`): seen by the last finished scan, or later, and not gone. None for a
/// folder, the top, or a file the index does not know (T15, the Immich list).
pub fn file_at(conn: &Connection, root_id: i64, path: &[u8]) -> Result<Option<i64>> {
    let Some(cut) = path.iter().rposition(|b| *b == b'/') else {
        return file_in(conn, root_id, b"", path);
    };
    file_in(conn, root_id, &path[..cut], &path[cut + 1..])
}

fn file_in(conn: &Connection, root_id: i64, folder: &[u8], name: &[u8]) -> Result<Option<i64>> {
    if name.is_empty() {
        return Ok(None);
    }
    let Some(dir) = dir_at(conn, root_id, folder)? else {
        return Ok(None);
    };
    Ok(conn
        .prepare_cached(
            "SELECT f.id FROM files f WHERE f.dir_id=?1 AND f.name=?2 AND f.status<>'gone'
               AND f.generation>=(SELECT coalesce(max(generation),0) FROM runs
                                   WHERE state='done' AND root_id=?3)",
        )?
        .query_row(params![dir, name, root_id], |r| r.get(0))
        .optional()?)
}

/// The folders that directly hold the file or folder a path means. The path is in small
/// letters and capital letters do not matter, so there can be more than one.
pub fn holders_of(conn: &Connection, root_id: i64, path: &[String]) -> Result<Vec<i64>> {
    let Some((last, above)) = path.split_last() else {
        return Ok(Vec::new());
    };
    let mut level: Vec<i64> = dir_at(conn, root_id, b"")?.into_iter().collect();
    for want in above {
        let mut next = Vec::new();
        for dir in level {
            next.extend(named(
                conn,
                "SELECT id,name FROM dirs WHERE parent_id=?1",
                dir,
                want,
            )?);
        }
        level = next;
    }
    let mut out = Vec::new();
    for dir in level {
        let mut hits = named(
            conn,
            "SELECT id,name FROM dirs WHERE parent_id=?1",
            dir,
            last,
        )?;
        hits.extend(named(
            conn,
            "SELECT id,name FROM files WHERE dir_id=?1",
            dir,
            last,
        )?);
        if !hits.is_empty() {
            out.push(dir);
        }
    }
    Ok(out)
}

/// A name as the hidden-folder rule compares it: Unicode small letters, so capital letters
/// never matter, in any alphabet. The scanner and the places use this one rule.
pub fn name_key(name: &[u8]) -> String {
    String::from_utf8_lossy(name).to_lowercase()
}

/// The names of a hidden prefix ("Photos/Private"), each as `name_key` makes it.
pub fn prefix_keys(prefix: &str) -> Vec<String> {
    prefix
        .split('/')
        .filter(|p| !p.is_empty())
        .map(|p| name_key(p.as_bytes()))
        .collect()
}

/// Whether a path below the root is at or below one of these prefixes (each from `prefix_keys`).
pub fn under_prefix(path: &[u8], prefixes: &[Vec<String>]) -> bool {
    let names = path_keys(path);
    prefixes.iter().any(|want| {
        !want.is_empty() && names.len() >= want.len() && names[..want.len()] == want[..]
    })
}

/// A path's names as the hidden-prefix match compares them (`name_key` each, empty names left
/// out). The one spelling of a path for `under_prefix`, `holds_prefix` and `touches_prefix`
/// (code review of the hotfix, SHOULD 2; planning BB).
pub fn path_keys(path: &[u8]) -> Vec<String> {
    path.split(|b| *b == b'/')
        .filter(|n| !n.is_empty())
        .map(name_key)
        .collect()
}

/// Whether a prefix lies at or below this path: the folder is one, or holds one. The root
/// holds every prefix.
pub fn holds_prefix(path: &[u8], prefixes: &[Vec<String>]) -> bool {
    let names = path_keys(path);
    prefixes
        .iter()
        .any(|h| !h.is_empty() && h.len() >= names.len() && h[..names.len()] == names[..])
}

/// Whether this path is a prefix, lies below one, or holds one: `under_prefix` or
/// `holds_prefix`.
pub fn touches_prefix(path: &[u8], prefixes: &[Vec<String>]) -> bool {
    under_prefix(path, prefixes) || holds_prefix(path, prefixes)
}

/// The places each hidden folder of the settings file was taken to by an owner's rename or
/// move (the setting `hidden_follow`: entry -> places; T1b-2, planning S item 4 and AS MUST 2).
/// An older map of one place per entry is read as a list of one.
pub fn hidden_taken(conn: &Connection) -> Result<std::collections::BTreeMap<String, Vec<String>>> {
    let Some(text) = setting(conn, "hidden_follow")? else {
        return Ok(Default::default());
    };
    if let Ok(map) = serde_json::from_str::<std::collections::BTreeMap<String, Vec<String>>>(&text)
    {
        return Ok(map);
    }
    // A setting that cannot be read is an error, never "nothing taken": that would show every
    // place a hidden folder was taken to (code review of group 2, NIT 10; planning AY, MUST).
    serde_json::from_str::<std::collections::BTreeMap<String, String>>(&text)
        .map(|m| m.into_iter().map(|(k, v)| (k, vec![v])).collect())
        .map_err(|_| anyhow::anyhow!(HIDDEN_FOLLOW_UNREADABLE))
}

/// Said at start, at each scan, by doctor, and to a rename or move, while the places hidden
/// folders were taken to cannot be read.
pub const HIDDEN_FOLLOW_UNREADABLE: &str = "The list of places hidden folders were renamed or moved to cannot be read. TidyDrive keeps the hidden folders it had, and nothing can be renamed or moved until this is put right: run tidydrive doctor.";

/// The places one settings entry was taken to: the taken map's entries for it in any spelling
/// (capitals, slashes), as a hidden prefix is matched everywhere else (security review of group
/// 2, MUST 3; planning AZ).
pub fn taken_for<'a>(
    taken: &'a std::collections::BTreeMap<String, Vec<String>>,
    entry: &str,
) -> impl Iterator<Item = &'a String> {
    let keys = prefix_keys(entry);
    taken
        .iter()
        .filter(move |(k, _)| prefix_keys(k) == keys)
        .flat_map(|(_, v)| v.iter())
}

/// The hidden list for the start and for a scan: `hidden_now`; while the places taken cannot
/// be read, the list stored last (with the settings file's entries) is kept, and the words say
/// why (planning AY: the stored hidden list stays as it is).
pub fn hidden_or_kept(
    conn: &Connection,
    config: &[String],
) -> Result<(Vec<String>, Option<&'static str>)> {
    match hidden_now(conn, config) {
        Ok(list) => Ok((list, None)),
        Err(e) if e.to_string() == HIDDEN_FOLLOW_UNREADABLE => {
            let stored: Vec<String> = conn
                .prepare("SELECT hidden_prefixes FROM roots")?
                .query_map([], |r| r.get::<_, String>(0))?
                .collect::<rusqlite::Result<Vec<_>>>()?
                .iter()
                .flat_map(|l| serde_json::from_str::<Vec<String>>(l).unwrap_or_default())
                .collect();
            let mut out: Vec<String> = Vec::new();
            for h in config.iter().chain(stored.iter()) {
                if !out.iter().any(|o| prefix_keys(o) == prefix_keys(h)) {
                    out.push(h.clone());
                }
            }
            Ok((out, Some(HIDDEN_FOLLOW_UNREADABLE)))
        }
        Err(e) => Err(e),
    }
}

/// The hidden folders TidyDrive goes by, on the safe side (planning AS MUST 2): every folder of
/// the settings file as it names it, and each place an owner's rename or move took one to
/// (`hidden_taken`). A folder the settings file adds later is taken as it is; an entry taken
/// out of the settings file takes its places with it. And each place whose rows a rename or a
/// move left behind in the index (`hidden_left`), until a whole scan begun later has ended.
pub fn hidden_now(conn: &Connection, config: &[String]) -> Result<Vec<String>> {
    let taken = hidden_taken(conn)?;
    let mut out: Vec<String> = Vec::new();
    let left = hidden_left(conn)?;
    let places = config
        .iter()
        .flat_map(|entry| std::iter::once(entry).chain(taken_for(&taken, entry)))
        .chain(&left);
    for h in places {
        if !out.iter().any(|o| prefix_keys(o) == prefix_keys(h)) {
            out.push(h.clone());
        }
    }
    Ok(out)
}

/// The places hidden folders had in rows that did not follow a rename or a move: the pages
/// still show those rows under the old name, so they stay hidden there (security review of the
/// safety update, round 3, MUST 1).
pub fn hidden_left(conn: &Connection) -> Result<Vec<String>> {
    Ok(conn
        .prepare("SELECT place FROM hidden_left ORDER BY id")?
        .query_map([], |r| r.get(0))?
        .collect::<rusqlite::Result<_>>()?)
}

/// Keeps `place` hidden until a whole scan begun after now has ended.
pub fn leave_hidden(conn: &Connection, place: &str) -> Result<()> {
    conn.execute(
        "INSERT INTO hidden_left(run,place) SELECT (SELECT coalesce(max(id),0) FROM runs),?1
          WHERE NOT EXISTS(SELECT 1 FROM hidden_left
                           WHERE place=?1 AND run=(SELECT coalesce(max(id),0) FROM runs))",
        [place],
    )?;
    Ok(())
}

/// At the end of whole scan `run_id`: the rows left behind before it began are gone.
pub fn hidden_left_settled(conn: &Connection, run_id: i64) -> Result<()> {
    conn.execute("DELETE FROM hidden_left WHERE run<?1", [run_id])?;
    Ok(())
}

/// The hidden prefixes as the scanner keeps them (`roots.hidden_prefixes`, written at start and
/// at each scan), of every root the index knows: more hidden is the safe side.
pub fn hidden_keys(conn: &Connection) -> Result<Vec<Vec<String>>> {
    let mut out = Vec::new();
    let lists: Vec<String> = conn
        .prepare("SELECT hidden_prefixes FROM roots")?
        .query_map([], |r| r.get(0))?
        .collect::<rusqlite::Result<_>>()?;
    for list in lists {
        for prefix in serde_json::from_str::<Vec<String>>(&list)? {
            let keys = prefix_keys(&prefix);
            if !keys.is_empty() {
                out.push(keys);
            }
        }
    }
    Ok(out)
}

/// The rows below one folder with this name; `want` is a `name_key`.
pub fn named(conn: &Connection, sql: &str, parent: i64, want: &str) -> Result<Vec<i64>> {
    let mut stmt = conn.prepare_cached(sql)?;
    let mut rows = stmt.query([parent])?;
    let mut hits = Vec::new();
    while let Some(r) = rows.next()? {
        let name: Vec<u8> = r.get(1)?;
        if name_key(&name) == want {
            hits.push(r.get(0)?);
        }
    }
    Ok(hits)
}

/// Finds the folder names from the root down to a folder, remembering recent answers.
#[derive(Default)]
pub struct Paths {
    known: HashMap<i64, (i64, Vec<u8>)>,
}

impl Paths {
    /// Names from just under the root to the folder itself; empty for the root.
    pub fn names(&mut self, conn: &Connection, dir_id: i64) -> Result<Vec<Vec<u8>>> {
        let mut names = Vec::new();
        let mut at = dir_id;
        loop {
            if self.known.len() > 200_000 {
                self.known.clear();
            }
            let (parent, name) = match self.known.get(&at) {
                Some(hit) => hit.clone(),
                None => {
                    let row: (i64, Vec<u8>) = conn
                        .prepare_cached("SELECT parent_id, name FROM dirs WHERE id=?1")?
                        .query_row([at], |r| Ok((r.get(0)?, r.get(1)?)))?;
                    self.known.insert(at, row.clone());
                    row
                }
            };
            if parent == 0 {
                break;
            }
            names.push(name);
            at = parent;
        }
        names.reverse();
        Ok(names)
    }

    /// The folder's own id and the ids of every folder above it, root last.
    pub fn chain(&mut self, conn: &Connection, dir_id: i64) -> Result<Vec<i64>> {
        self.names(conn, dir_id)?;
        let mut ids = vec![dir_id];
        let mut at = dir_id;
        loop {
            let parent: i64 = match self.known.get(&at) {
                Some((parent, _)) => *parent,
                None => conn
                    .prepare_cached("SELECT parent_id FROM dirs WHERE id=?1")?
                    .query_row([at], |r| r.get(0))?,
            };
            if parent == 0 {
                return Ok(ids);
            }
            ids.push(parent);
            at = parent;
        }
    }

    /// The path below the root as raw bytes, with "/" between names.
    pub fn bytes(
        &mut self,
        conn: &Connection,
        dir_id: i64,
        file: Option<&[u8]>,
    ) -> Result<Vec<u8>> {
        let mut names = self.names(conn, dir_id)?;
        if let Some(file) = file {
            names.push(file.to_vec());
        }
        Ok(names.join(&b'/'))
    }
}

/// A path fit for a page: bytes that are not valid text show as a question mark sign.
pub fn lossy(path: &[u8]) -> String {
    String::from_utf8_lossy(path).into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hidden_prefixes_match_in_any_letter_case_in_any_alphabet() {
        let keys = vec![prefix_keys("Privé"), prefix_keys("/Kids/Asha/Diary/")];
        for hidden in [
            &b"Priv\xc3\xa9"[..],
            "privé/a.txt".as_bytes(),
            "PRIVÉ".as_bytes(),
            "PRIVÉ/x/y.jpg".as_bytes(),
            b"kids/ASHA/diary",
            b"Kids/Asha/Diary/2019/a.txt",
        ] {
            assert!(under_prefix(hidden, &keys), "{}", lossy(hidden));
        }
        for shown in [
            &b"Prive"[..],
            b"Private",
            b"Kids/Asha",
            b"Kids/Asha/Diary2",
            b"x/Priv\xc3\xa9",
            b"",
        ] {
            assert!(!under_prefix(shown, &keys), "{}", lossy(shown));
        }
        // The scanner's own compare is the same function.
        assert_eq!(name_key("PRIVÉ".as_bytes()), prefix_keys("Privé")[0]);
    }
}
