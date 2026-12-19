//! Safety review of group 2, NIT 8 (group 3 T7): an empty part-folder a copy job made and could
//! not name is taken away when the job ends (03 section 4 rule 2), by its device and inode, and
//! only while it is empty. One test in its own target: it sets TIDYDRIVE_FAILSTEP for the
//! process. Made-up names only (file 13).

mod common;
#[path = "common/safe.rs"]
mod fix;
#[path = "common/server.rs"]
mod server;

use common::*;
use fix::*;
use serde_json::{Value, json};
use server::hex_of;
use tidydrive::places::Ctx;
use tidydrive::safe::Who;
use tidydrive::safe::ops::plan::{Ran, Request};
use tidydrive::web_safe::{Access, Caller};

fn rel(path: &str) -> Value {
    json!({"place": "archive", "rel": hex_of(path.as_bytes())})
}

#[test]
fn an_empty_part_folder_that_could_not_be_named_goes_when_the_job_ends() {
    // SAFETY: the only test of this process, before any thread reads the variable.
    unsafe { std::env::set_var("TIDYDRIVE_FAILSTEP", "name_part_folder:1") };
    let place = Place::new();
    place.put("Photos/Trip 2019/a.jpg", b"aaaa");
    place.put("Photos/Trip 2019/Album/0.jpg", b"bbbbb");
    place.put("Keep/notes.txt", b"other notes");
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
    let req: Request = serde_json::from_value(
        json!({"action": "copy", "things": [rel("Photos/Trip 2019")], "to": rel("Keep")}),
    )
    .unwrap();
    let (id, plan) = engine.plan_files(&conn, &cx, &req).unwrap();
    let job = match engine
        .run_files(&conn, &cx, id, &plan.button, None)
        .unwrap()
    {
        Ran::Job(job) => job,
        Ran::Done { .. } => panic!("a copy is a job"),
    };
    let _ = engine.run_files_job(&conn, &place.gate(&config), job);
    let row = engine
        .files_job(&conn, &Who::Owner, job, None)
        .unwrap()
        .unwrap();
    assert_ne!(row["state"], "done", "the naming failed: {row}");
    let parts: Vec<String> = tree(&place)
        .into_keys()
        .map(|p| String::from_utf8_lossy(&p).into_owned())
        .filter(|p| {
            p.rsplit('/')
                .next()
                .unwrap()
                .starts_with(".tidydrive-part-")
        })
        .collect();
    assert!(parts.is_empty(), "left behind: {parts:?} ({row})");
    assert!(place.root().join("Photos/Trip 2019/a.jpg").exists());
}
