//! Planning AS MUST 3 (T1b-2 round 1): a page that polls a file job (the list of jobs, and one
//! job without its lists) reads the job's row only, never its journal, however big. Here the
//! journal is a pipe nobody writes to: reading it would wait for ever. Made-up names only
//! (file 13).

mod common;
#[path = "common/safe.rs"]
mod safe_kit;

use common::*;
use safe_kit::*;
use serde_json::json;
use std::sync::mpsc;
use std::time::Duration;
use tidydrive::safe::Who;

#[test]
fn polling_a_job_reads_its_row_and_never_its_journal() {
    let place = Place::new();
    place.put("Keep/x.txt", b"x");
    let config = place.config(&safety_extra(""));
    let conn = place.scan(&config);
    let plan = json!({
        "by": "owner", "action": "copy", "things": [], "to": null, "instant": false,
        "needs_dialog": true, "typed": false, "button": "Copy", "lines": [], "files": 3,
        "bytes": 3000, "counting": false, "problem": "", "left_out": [],
    });
    conn.execute(
        "INSERT INTO file_jobs(id,action,who,state,step,body,place_from,place_to,created,expires,files,bytes,done_files)
         VALUES(1,'copy','{\"key\":\"owner\",\"name\":\"Sam\",\"id\":0,\"folders\":[]}','running','copy',?1,'archive','archive',1,1,3,3000,2)",
        [plan.to_string()],
    )
    .unwrap();
    drop(conn);
    let dir = config.data_dir.join("jobs");
    std::fs::create_dir_all(&dir).unwrap();
    let fifo = dir.join("1.log");
    let made = std::process::Command::new("mkfifo")
        .arg(&fifo)
        .status()
        .unwrap();
    assert!(made.success());
    let (tx, rx) = mpsc::channel();
    let db = config.db_path();
    let cfg = config.clone();
    std::thread::spawn(move || {
        let conn = tidydrive::db::open(&db).unwrap();
        let (engine, _clock) = engine(&cfg);
        let one = engine.files_job(&conn, &Who::Owner, 1, None).unwrap();
        let all = engine.files_jobs(&conn, &Who::Owner, None).unwrap();
        tx.send((one, all)).unwrap();
    });
    let got = rx.recv_timeout(Duration::from_secs(10));
    if got.is_err() {
        // Let a reader that waits on the pipe go, so the test process can end.
        let _ = std::fs::OpenOptions::new().write(true).open(&fifo);
    }
    let (one, all) = got.expect("a poll read the journal: it waited on the pipe");
    let one = one.unwrap();
    assert_eq!(one["doneFiles"], 2, "{one}");
    assert!(one.get("lists").is_none(), "{one}");
    assert_eq!(all.len(), 1);
}

/// Group fix round (T1b-2): a stop after the `counted` line and before the next step makes the
/// count step run again, so a journal can hold two `counted` lines. The lists page takes the
/// LAST one, as the copy itself does (`Replay::of`).
#[test]
fn a_list_page_takes_the_last_counted_line_as_the_copy_does() {
    let place = Place::new();
    place.put("Keep/x.txt", b"x");
    let config = place.config(&safety_extra(""));
    let conn = place.scan(&config);
    let (engine, _clock) = engine(&config);
    let plan = json!({
        "by": "owner", "action": "copy", "things": [], "to": null, "instant": false,
        "needs_dialog": true, "typed": false, "button": "Copy", "lines": [], "files": 1,
        "bytes": 10, "counting": false, "problem": "", "left_out": [],
    });
    conn.execute(
        "INSERT INTO file_jobs(id,action,who,state,step,body,place_from,place_to,created,expires,files,bytes)
         VALUES(1,'copy','{\"key\":\"owner\",\"name\":\"Sam\",\"id\":0,\"folders\":[]}','done','end',?1,'archive','archive',1,1,1,10)",
        [plan.to_string()],
    )
    .unwrap();
    let work = |from: &str| {
        json!({"n": 0, "from": hex::encode(from), "name": hex::encode("a.jpg"), "size": 10,
               "mtime": 1, "dev": 1, "ino": 1, "mode": 420})
    };
    let lines = [
        json!({"counted": {"work": [work("Old/a.jpg")], "files": 1, "bytes": 10,
                            "left": [{"from": hex::encode("Old/gone.jpg"), "why": "older words"}]}, "at": 1}),
        json!({"counted": {"work": [work("Photos/a.jpg")], "files": 1, "bytes": 10, "left": []}, "at": 2}),
        json!({"made": {"part": hex::encode(".tidydrive-part-0"), "n": 0,
                         "to": hex::encode("Keep/a.jpg"), "dev": 1, "ino": 2, "size": 10, "mtime": 1,
                         "hash": "00".repeat(32)}, "at": 3}),
    ];
    let dir = config.data_dir.join("jobs");
    std::fs::create_dir_all(&dir).unwrap();
    let text: String = lines.iter().map(|l| format!("{l}\n")).collect();
    std::fs::write(dir.join("1.log"), text).unwrap();
    let page = engine
        .files_job(
            &conn,
            &Who::Owner,
            1,
            Some(tidydrive::safe::ops::view::ListPage {
                offset: 0,
                limit: 10,
            }),
        )
        .unwrap()
        .unwrap();
    let lists = &page["lists"];
    assert_eq!(lists["copied"][0]["from"], "Photos > a.jpg", "{lists}");
    assert_eq!(lists["total"]["skipped"], 0, "{lists}");
    assert_eq!(lists["skipped"], json!([]), "{lists}");
}
