//! The Undo of a new folder or file whose Safe Bin run moves nothing: the line it undoes stays
//! one that can be undone (a 3a bug: the run wrote `of` all the same, and History said it was
//! undone already). Made-up names only (file 13).

mod common;
#[path = "common/safe.rs"]
mod fix;
#[path = "common/server.rs"]
mod server;

use common::*;
use fix::*;
use serde_json::json;
use server::hex_of;
use tidydrive::places::Ctx;
use tidydrive::safe::history;
use tidydrive::safe::ops::plan::{Ran, Request};
use tidydrive::web_safe::{Access, Caller};

#[test]
fn an_undo_that_moved_nothing_leaves_its_line_to_be_undone() {
    let place = Place::new();
    place.put("Photos/a.jpg", &noise(1, 300));
    let config = place.config(&safety_extra(""));
    let conn = place.scan(&config);
    let root_id = tidydrive::scan::root_id(&conn, &config).unwrap();
    let (engine, _) = engine(&config);
    let seen = tidydrive::access::seen(&conn, Caller(0), Access::Owner)
        .ok()
        .unwrap();
    let cx = Ctx {
        conn: &conn,
        config: &config,
        root_id,
        seen: &seen,
    };
    let req: Request = serde_json::from_value(json!({
        "action": "new_folder",
        "to": {"place": "archive", "rel": hex_of(b"Photos")},
        "name": hex_of(b"Day 1"),
    }))
    .unwrap();
    let (id, plan) = engine.plan_files(&conn, &cx, &req).unwrap();
    let Ran::Done { seq, .. } = engine
        .run_files(&conn, &cx, id, &plan.button, None)
        .unwrap()
    else {
        panic!("a new folder is instant");
    };
    let seq = seq.unwrap();
    // The Safe Bin says something is at that path already: the run leaves the folder where it
    // is ("it is in the Safe Bin already") and moves nothing.
    conn.execute(
        "INSERT INTO bin_items(batch,n,kind,path,size,mtime_ns,ino,hash,files,bytes,grp,only_copy,retention_days,state)
         VALUES('x',0,'folder',?1,0,0,1,'',0,0,0,1,-1,'in_bin')",
        [b"Photos/Day 1".to_vec()],
    )
    .unwrap();
    let e = engine
        .undo_action(&conn, &tidydrive::safe::Who::Owner, seq)
        .unwrap_err();
    assert!(e.to_string().contains("stays where it is"), "{e:#}");
    // Panel 3b, design 1: its History line does not say it was undone.
    let text: String = conn
        .query_row(
            "SELECT text FROM history WHERE kind='moved' ORDER BY seq DESC LIMIT 1",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert!(!text.contains("undid making"), "{text}");
    assert!(text.contains("stayed where"), "{text}");
    assert!(place.root().join("Photos/Day 1").is_dir());
    // Not undone: History still offers Undo of the line, and Undo works once the Safe Bin
    // record is gone.
    let line = history::one(&conn, seq).unwrap().unwrap();
    let done = tidydrive::safe::ops::undo::undone_map(&conn).unwrap();
    assert!(
        !matches!(done.get(&seq), Some(None)),
        "the line is said to be undone though nothing moved"
    );
    let st = engine.undo_state(&conn, &tidydrive::safe::Who::Owner, &line, &done);
    assert!(!st.why.contains("undone already"), "{} {}", st.can, st.why);
    conn.execute("DELETE FROM bin_items WHERE batch='x'", [])
        .unwrap();
    engine
        .undo_action(&conn, &tidydrive::safe::Who::Owner, seq)
        .unwrap();
    assert!(!place.root().join("Photos/Day 1").exists());
}
