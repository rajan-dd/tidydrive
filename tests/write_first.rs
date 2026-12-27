//! Every transaction that writes takes the write lock first (`db::begin_write`). One that begins
//! deferred, reads, and writes after another connection wrote is refused at once with "database
//! is locked" (SQLITE_BUSY_SNAPSHOT): the 30 seconds of busy waiting never begin.

mod common;
#[path = "common/safe.rs"]
mod safe_kit;

use common::*;
use rusqlite::hooks::{AuthAction, AuthContext, Authorization};
use safe_kit::*;
use std::path::{Path, PathBuf};

/// The end of a copy whose History line cannot be written reads the lines owed and adds one.
/// Between the two another connection writes, or tries to.
#[test]
fn the_end_of_a_copy_stands_when_another_connection_writes_in_between() {
    // SAFETY: before any other thread of this test, and the other test here reads files only.
    unsafe { std::env::set_var("TIDYDRIVE_FAILSTEP", "copy_end_line:1") };
    let place = Place::new();
    place.put("Photos/a.jpg", &noise(1, 1000));
    let config = place.config(&safety_extra(""));
    let mut conn = place.scan(&config);
    let (engine, _) = engine(&config);
    // A share copy that was running when the program stopped: it ends at the start.
    conn.execute(
        "INSERT INTO drive_copies(scan,drive,part,label,path,who,who_key,state,target,created,started,files,bytes)
         VALUES(0,'share:1','','Cam','','Sam','owner','running',?1,1,1,1,1)",
        [&b"Drives/Cam/2026-01-01"[..]],
    )
    .unwrap();
    let id = conn.last_insert_rowid();
    // SQLite asks here as it prepares the write of the owed line: after the read, before the write.
    let other = tidydrive::db::open(&config.db_path()).unwrap();
    other.busy_timeout(std::time::Duration::ZERO).unwrap();
    let met = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let meet = met.clone();
    conn.authorizer(Some(move |c: AuthContext<'_>| {
        if matches!(
            c.action,
            AuthAction::Insert {
                table_name: "settings"
            }
        ) {
            meet.store(true, std::sync::atomic::Ordering::SeqCst);
            // With the write lock taken first it cannot, and that is right.
            other.execute("UPDATE runs SET message='beside'", []).ok();
        }
        Authorization::Allow
    }))
    .unwrap();
    let ended = tidydrive::drive_copy::ended_at_start(&conn, &engine);
    assert!(met.load(std::sync::atomic::Ordering::SeqCst));
    ended.expect("the copy's end is written");
    let (state, owed): (String, String) = conn
        .query_row(
            "SELECT state,(SELECT value FROM settings WHERE key='history_owed')
               FROM drive_copies WHERE id=?1",
            [id],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .unwrap();
    assert_eq!(state, "stopped");
    assert!(owed.contains("Copy to Archive stopped"), "{owed}");
}

/// The transactions that begin without the write lock: (file, function, why that is right).
const DEFERRED: [(&str, &str, &str); 8] = [
    ("rollup.rs", "count_from", "it only reads"),
    ("safe/mirror.rs", "in_bin_ids", "it only reads"),
    ("safe/mirror.rs", "in_bin_kept", "it only reads"),
    ("web_folders.rs", "rows", "it only reads"),
    ("web_folders.rs", "counterpart", "it only reads"),
    ("web_linked.rs", "linked_folders", "it only reads"),
    (
        "scan/pass.rs",
        "work_out",
        "its connection can only read the index",
    ),
    (
        "scan/part.rs",
        "now",
        "a savepoint inside the transaction of the edit",
    ),
];

fn sources(dir: &Path, out: &mut Vec<PathBuf>) {
    for e in std::fs::read_dir(dir).unwrap() {
        let path = e.unwrap().path();
        if path.is_dir() {
            sources(&path, out);
        } else if path.extension().is_some_and(|e| e == "rs") {
            out.push(path);
        }
    }
}

/// Whether the code from here on begins a transaction, or a savepoint, that does not take the
/// write lock.
fn begins_deferred(code: &str) -> bool {
    // rusqlite's own default is deferred.
    if [
        ".unchecked_transaction(",
        ".transaction()",
        ".savepoint",
        "Behavior::Deferred",
    ]
    .iter()
    .any(|w| code.starts_with(w))
    {
        return true;
    }
    // The behaviour is named in the call.
    if ["Transaction::new", ".transaction_with_behavior("]
        .iter()
        .any(|w| code.starts_with(w))
    {
        let call = &code[..code.find(';').unwrap_or(code.len())];
        return !call.contains("Behavior::Immediate");
    }
    // SQL in a string of its own; a trigger's BEGIN stands at the end of a line of the schema.
    if code.starts_with("\"SAVEPOINT") {
        return true;
    }
    code.strip_prefix("\"BEGIN").is_some_and(|sql| {
        let sql = sql.trim_start();
        !sql.starts_with("IMMEDIATE") && !sql.starts_with("EXCLUSIVE")
    })
}

/// The transactions of a source text that begin deferred, by the function they are in.
fn deferred_in(text: &str) -> Vec<String> {
    let code: String = text
        .lines()
        .filter(|l| !l.trim_start().starts_with("//"))
        .flat_map(|l| [l, "\n"])
        .collect();
    let mut out = Vec::new();
    let mut within = String::new();
    for (at, _) in code.char_indices() {
        let here = &code[at..];
        if let Some(name) = here.strip_prefix("fn ")
            && (at == 0 || code[..at].ends_with([' ', '\n']))
        {
            within = (name.chars())
                .take_while(|c| c.is_alphanumeric() || *c == '_')
                .collect();
        } else if begins_deferred(here) {
            out.push(within.clone());
        }
    }
    out
}

#[test]
fn a_transaction_that_writes_takes_the_write_lock_first() {
    let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let mut files = Vec::new();
    sources(&src, &mut files);
    let mut found: Vec<(String, String)> = Vec::new();
    for f in &files {
        let name = f.strip_prefix(&src).unwrap().display().to_string();
        let text = std::fs::read_to_string(f).unwrap();
        found.extend(deferred_in(&text).into_iter().map(|w| (name.clone(), w)));
    }
    found.sort();
    let mut known: Vec<(String, String)> = (DEFERRED.iter())
        .map(|(f, w, _)| (f.to_string(), w.to_string()))
        .collect();
    known.sort();
    assert_eq!(
        found, known,
        "left: the transactions that begin without the write lock. One that writes must begin \
         with db::begin_write; one that only reads is named in DEFERRED, with the reason."
    );
}

/// The reader of the sources finds each way to begin one.
#[test]
fn each_way_to_begin_deferred_is_found() {
    for bad in [
        "let tx = conn.unchecked_transaction()?;",
        "let tx = conn\n    .transaction()?;",
        "let sp = conn.savepoint()?;",
        "conn.execute_batch(\"BEGIN\")?;",
        "conn.execute_batch(\"BEGIN; DELETE FROM queue; COMMIT\")?;",
        "conn.execute_batch(\"BEGIN DEFERRED\")?;",
        "Transaction::new_unchecked(\n    conn,\n    TransactionBehavior::Deferred,\n)?;",
        "conn.transaction_with_behavior(how)?;",
    ] {
        let found = deferred_in(&format!("pub fn save() {{\n    {bad}\n}}\n"));
        assert!(found.iter().any(|w| w == "save"), "{bad}");
    }
    for good in [
        "// conn.unchecked_transaction()",
        "let tx = db::begin_write(conn)?;",
        "conn.execute_batch(\"BEGIN IMMEDIATE\")?;",
        "Transaction::new_unchecked(\n    conn,\n    TransactionBehavior::Immediate,\n)?;",
    ] {
        let found = deferred_in(&format!("fn save() {{\n    {good}\n}}\n"));
        assert!(found.is_empty(), "{good}: {found:?}");
    }
}
