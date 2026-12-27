//! A Stop of a job that waits for its drive, in the instant the drive comes back (T8 code NIT 4).
//! Made-up names only (file 13).

mod common;
#[path = "common/safe.rs"]
mod fix;
#[path = "common/server.rs"]
mod server;

use common::*;
use fix::*;
use serde_json::{Value, json};
use server::*;

/// The job is about to go on: it is asked to stop like any running job.
#[test]
fn a_stop_that_meets_the_drive_coming_back_stops_the_job() {
    let place = Place::new();
    place.put("Photos/a.jpg", &noise(1, 3000));
    let env = [("TIDYDRIVE_SLOW", "stop_files_job:2000".to_string())];
    let (server, config) = serve_env(&place, "data", "", &safety_extra(""), &env);
    let owner = server.login();
    let conn = tidydrive::db::open(&config.db_path()).unwrap();
    let who = json!({"id": 0, "key": "owner", "name": "Sam", "folders": []}).to_string();
    conn.execute(
        "INSERT INTO file_jobs(id,action,who,state,step,body,result,place_from,place_to,drive_from,created,expires)
         VALUES(71,'copy',?1,'planned','copy','{}','{\"away\":{\"key\":\"7e57d71e\"}}','drive:7e57d71e','archive','7e57d71e',1,1)",
        [who],
    )
    .unwrap();
    let r = std::thread::scope(|s| {
        let stop = s.spawn(|| {
            let ask = json!({"id": 71}).to_string();
            server.post("/api/files/jobs/stop", &owner, &ask)
        });
        std::thread::sleep(std::time::Duration::from_millis(1000));
        // As `away_due` does it.
        conn.execute(
            "UPDATE file_jobs SET state='waiting', result=json_remove(result,'$.away') WHERE id=71",
            [],
        )
        .unwrap();
        stop.join().unwrap()
    });
    assert_eq!(r.code, 200, "{}", String::from_utf8_lossy(&r.body));
    let state: Value = r.json()["state"].clone();
    assert_eq!(state, "stopping");
}

/// Stop pressed twice: the second press meets a job that is asked to stop already, and is
/// answered like the first.
#[test]
fn a_second_stop_of_a_job_that_stops_already_is_no_error() {
    let place = Place::new();
    place.put("Photos/a.jpg", &noise(1, 3000));
    let env = [("TIDYDRIVE_SLOW", "stop_files_job:1500".to_string())];
    let (server, config) = serve_env(&place, "data", "", &safety_extra(""), &env);
    let owner = server.login();
    let conn = tidydrive::db::open(&config.db_path()).unwrap();
    let who = json!({"id": 0, "key": "owner", "name": "Sam", "folders": []}).to_string();
    for (id, state, result) in [
        (71, "planned", "{\"away\":{\"key\":\"7e57d71e\"}}"),
        (72, "running", "{}"),
    ] {
        conn.execute(
            "INSERT INTO file_jobs(id,action,who,state,step,body,result,place_from,place_to,drive_from,created,expires)
             VALUES(?1,'copy',?2,?3,'copy','{}',?4,'drive:7e57d71e','archive','7e57d71e',1,1)",
            rusqlite::params![id, who, state, result],
        )
        .unwrap();
        let ask = json!({"id": id}).to_string();
        let r = std::thread::scope(|s| {
            let stop = s.spawn(|| server.post("/api/files/jobs/stop", &owner, &ask));
            std::thread::sleep(std::time::Duration::from_millis(700));
            // The other press got there first.
            conn.execute("UPDATE file_jobs SET state='stopping' WHERE id=?1", [id])
                .unwrap();
            stop.join().unwrap()
        });
        let said = String::from_utf8_lossy(&r.body).into_owned();
        assert_eq!(r.code, 200, "{state}: {said}");
    }
}
