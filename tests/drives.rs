//! USB drives: the helper's list comes through with what TidyDrive knows; a drive is scanned
//! against the Archive by content; Copy to Archive copies only what the Archive lacks, checks
//! each copy and never changes the drive; only the owner may allow changes; a viewer sees the
//! list and nothing more.

mod common;
#[path = "common/drives.rs"]
mod drive_kit;
#[path = "common/server.rs"]
mod running;

use common::*;
use drive_kit::*;
use running::*;
use serde_json::{Value, json};
use tidydrive::config::Config;

fn cookie_of(reply: &Reply) -> String {
    reply
        .header("set-cookie")
        .unwrap()
        .split(';')
        .next()
        .unwrap()
        .to_string()
}

/// The server, told to take the test drive's plain folder as a mount of its own (a test build
/// refuses a drive folder on the same disk as the place for drives otherwise).
fn serve_drive(place: &Place, drive: &std::path::Path, extra: &str) -> (Server, Config) {
    serve_env(
        place,
        "data",
        "",
        extra,
        &[("TIDYDRIVE_FAKE_MOUNT", drive.display().to_string())],
    )
}

/// Adds a person and logs them in with a password they chose.
fn person(server: &Server, owner: &str, name: &str, role: &str, folders: &[&str]) -> String {
    let added = server.post(
        "/api/people/save",
        owner,
        &json!({"name": name, "role": role, "folders": folders,
            "everything": role == "viewer" && folders.is_empty()})
        .to_string(),
    );
    assert_eq!(added.code, 200, "{}", String::from_utf8_lossy(&added.body));
    let id = added.json()["id"].as_i64().unwrap();
    let link = server
        .post("/api/people/invite", owner, &json!({"id": id}).to_string())
        .json();
    let token = link["link"]
        .as_str()
        .unwrap()
        .split("invite=")
        .nth(1)
        .unwrap()
        .to_string();
    let used = server.post(
        "/api/invite/use",
        "",
        &json!({"token": token, "password": format!("{name}'s long password")}).to_string(),
    );
    assert_eq!(used.code, 200);
    cookie_of(&used)
}

#[test]
fn a_drive_is_scanned_and_only_what_the_archive_lacks_is_copied_in() {
    let place = Place::new();
    place.put("Photos/2019/beach.jpg", &noise(1, 4000));
    place.put("Docs/tax.pdf", &noise(2, 3000));
    let drives = place.dir.path().join("drives");
    let drive = drives.join("Old Drive (7E57D71E)");
    put_on(&drive, "Pictures/beach copy.jpg", &noise(1, 4000)); // in the Archive already
    put_on(&drive, "Pictures/new.jpg", &noise(3, 5000)); // new
    put_on(&drive, "Pictures/new again.jpg", &noise(3, 5000)); // new, the same content
    put_on(&drive, "Papers/not tax.pdf", &noise(4, 3000)); // same size as tax.pdf, other content
    put_on(
        &drive,
        "Papers/deep/er/note, \"quoted\".txt",
        &noise(5, 700),
    ); // new, odd name
    put_on(&drive, "empty.txt", b"");
    put_on(
        &drive,
        "System Volume Information/IndexerVolumeGuid",
        &noise(6, 76),
    );
    let socket = place.dir.path().join("drives.sock");
    let helper = fake_helper(&socket, &drive);
    let (server, _config) = serve_drive(
        &place,
        &drive,
        &format!(
            "[safety]\nsnapshots='off'\nowner_name='Sam'\n[drives]\nsocket='{}'\nroot='{}'\n",
            socket.display(),
            drives.display()
        ),
    );
    let owner = server.login();
    server.scan(&owner);
    let before = files_below(&drive);

    // The list: the helper's, with the key, no scan yet, nothing busy.
    let list = server.get("/api/drives", &owner).json();
    assert_eq!(list["drives"].as_array().unwrap().len(), 1, "{list}");
    let part = part_of(&list);
    assert_eq!(part["key"], "7e57d71e7e57d71e_fde44e5888ba");
    assert_eq!(part["scan"], Value::Null);
    assert_eq!(list["drives"][0]["busy"], json!([]));
    let key = json!({"part": "7e57d71e7e57d71e_fde44e5888ba"}).to_string();

    // Looking inside needs a scan (or a finished copy) first.
    let early = server.get(
        "/api/drives/inside?part=7e57d71e7e57d71e_fde44e5888ba",
        &owner,
    );
    assert_eq!(early.code, 409);

    // Scan: matched by content, never by name or size alone.
    assert_eq!(server.post("/api/drives/scan", &owner, &key).code, 200);
    let scan = wait_scan(&server, &owner);
    assert_eq!(scan["state"], "done", "{scan}");
    assert_eq!(scan["files"], 6, "{scan}"); // System Volume Information is left out
    assert_eq!(scan["haveFiles"], 1, "{scan}");
    assert_eq!(scan["newFiles"], 4, "{scan}");
    assert_eq!(scan["newBytes"], 5000 + 5000 + 3000 + 700);
    assert_eq!(scan["emptyFiles"], 1);

    // Looking inside: folders with counts, files with where the Archive has them.
    let top = server
        .get(
            "/api/drives/inside?part=7e57d71e7e57d71e_fde44e5888ba",
            &owner,
        )
        .json();
    let names: Vec<&str> = top["folders"]
        .as_array()
        .unwrap()
        .iter()
        .map(|f| f["name"].as_str().unwrap())
        .collect();
    assert_eq!(names, ["Papers", "Pictures"]);
    let pics = server
        .get(
            "/api/drives/inside?part=7e57d71e7e57d71e_fde44e5888ba&folder=Pictures",
            &owner,
        )
        .json();
    let beach = pics["files"]
        .as_array()
        .unwrap()
        .iter()
        .find(|f| f["name"] == "beach copy.jpg")
        .unwrap();
    assert_eq!(beach["state"], "have");
    assert_eq!(beach["archive"], "Photos/2019/beach.jpg");

    // The Plan, then the copy.
    let plan = server.post("/api/drives/plan", &owner, &left_out(&key));
    assert_eq!(plan.code, 200, "{}", String::from_utf8_lossy(&plan.body));
    let plan = plan.json();
    assert_eq!(plan["files"], 4);
    assert_eq!(plan["have"], 1);
    let target = plan["target"].as_str().unwrap().to_string();
    assert!(target.starts_with("Drives/Old Drive/20"), "{target}");
    assert_eq!(plan["problem"], Value::Null);
    let id = plan["id"].as_i64().unwrap();
    assert_eq!(
        server
            .post("/api/drives/copy", &owner, &json!({"id": id}).to_string())
            .code,
        200
    );
    let job = wait_copy(&server, &owner, id);
    assert_eq!(job["state"], "done", "{job}");
    // new.jpg holds what new again.jpg holds: copied once, the second is skipped.
    assert_eq!(job["copied"], 3, "{job}");
    assert_eq!(job["skipped"], 2, "{job}");
    assert_eq!(job["files"], 6, "{job}");
    assert_eq!(job["doneFiles"], 6, "{job}");
    // Used once only.
    assert_eq!(
        server
            .post("/api/drives/copy", &owner, &json!({"id": id}).to_string())
            .code,
        409
    );

    // In the Archive, with the drive's layout, the same bytes and times; lists beside them.
    let into = place.root().join(&target);
    // Of two same files, the first by name is kept.
    assert_eq!(
        std::fs::read(into.join("Pictures/new again.jpg")).unwrap(),
        noise(3, 5000)
    );
    assert!(!into.join("Pictures/new.jpg").exists());
    assert_eq!(
        std::fs::read(into.join("Papers/not tax.pdf")).unwrap(),
        noise(4, 3000)
    );
    assert_eq!(
        std::fs::read(into.join("Papers/deep/er/note, \"quoted\".txt")).unwrap(),
        noise(5, 700)
    );
    assert!(!into.join("Pictures/beach copy.jpg").exists());
    assert!(!into.join("System Volume Information").exists());
    let drive_time = std::fs::metadata(drive.join("Pictures/new again.jpg"))
        .unwrap()
        .modified()
        .unwrap();
    let copy_time = std::fs::metadata(into.join("Pictures/new again.jpg"))
        .unwrap()
        .modified()
        .unwrap();
    assert_eq!(drive_time, copy_time);
    let copied = std::fs::read_to_string(into.join("copied.csv")).unwrap();
    assert!(copied.contains("Pictures/new again.jpg,5000,"), "{copied}");
    assert!(
        copied.contains("\"Papers/deep/er/note, \"\"quoted\"\".txt\""),
        "{copied}"
    );
    let skipped = std::fs::read_to_string(into.join("skipped.csv")).unwrap();
    assert!(
        skipped.contains("Pictures/beach copy.jpg,4000,"),
        "{skipped}"
    );
    assert!(skipped.contains("Photos/2019/beach.jpg"), "{skipped}");
    assert!(
        skipped.contains(&format!(
            "Pictures/new.jpg,5000,{}",
            blake3::hash(&noise(3, 5000)).to_hex()
        )),
        "{skipped}"
    );
    assert!(
        skipped.contains(&format!("{target}/Pictures/new again.jpg")),
        "{skipped}"
    );
    assert!(!into.join("not-copied.csv").exists());
    // No part-files are left behind.
    assert!(
        files_below(&into)
            .iter()
            .all(|(p, _)| !p.to_string_lossy().contains(".tidydrive-part-"))
    );
    // The drive's figures follow: nothing is new now.
    let after = part_of(&server.get("/api/drives", &owner).json())["scan"].clone();
    assert_eq!(after["newFiles"], 0, "{after}");
    assert_eq!(after["haveFiles"], 5, "{after}");
    // The drive is just as it was.
    assert_eq!(files_below(&drive), before);
    let history = server.get("/api/history", &owner).json().to_string();
    assert!(
        history.contains("Copy to Archive began: Old Drive"),
        "{history}"
    );
    assert!(history.contains("Copied 3 files"), "{history}");

    // The Archive's index learns the copies: a new scan of the drive finds nothing new.
    server.wait_for(&owner, "/api/progress", |p| p["state"] == "done");
    assert_eq!(server.post("/api/drives/scan", &owner, &key).code, 200);
    let again = wait_scan(&server, &owner);
    assert_eq!(again["newFiles"], 0, "{again}");
    assert_eq!(again["haveFiles"], 5, "{again}");
    let nothing = server
        .post("/api/drives/plan", &owner, &left_out(&key))
        .json();
    assert_eq!(nothing["files"], 0);
    assert!(
        nothing["problem"]
            .as_str()
            .unwrap()
            .contains("Nothing to copy")
    );

    // Allow changes and Read-only: the owner's only; the helper is asked with the part's id.
    let viewer = person(&server, &owner, "Neha", "viewer", &[]);
    let family = person(&server, &owner, "Asha", "family", &["Photos"]);
    assert_eq!(
        server.post("/api/drives/allow-changes", &family, &key).code,
        403
    );
    assert_eq!(
        server.post("/api/drives/allow-changes", &viewer, &key).code,
        403
    );
    assert_eq!(
        server.post("/api/drives/allow-changes", &owner, &key).code,
        200
    );
    assert_eq!(
        part_of(&server.get("/api/drives", &owner).json())["state"],
        "mounted-rw"
    );
    assert_eq!(server.post("/api/drives/read-only", &owner, &key).code, 200);
    {
        let asked = helper.asked.lock().unwrap();
        assert!(asked.contains(&json!({"op": "allow_changes", "part": "sdb1"})));
        assert!(asked.contains(&json!({"op": "read_only", "part": "sdb1"})));
    }

    // A viewer sees the list and nothing else; family may scan.
    assert_eq!(server.get("/api/drives", &viewer).code, 200);
    assert_eq!(
        server
            .get(
                "/api/drives/inside?part=7e57d71e7e57d71e_fde44e5888ba",
                &viewer
            )
            .code,
        403
    );
    assert_eq!(server.post("/api/drives/scan", &viewer, &key).code, 403);
    assert_eq!(
        server
            .post("/api/drives/eject", &viewer, "{\"disk\":\"usb-Seagate_1\"}")
            .code,
        403
    );
    assert_eq!(server.post("/api/drives/scan", &family, &key).code, 200);
    wait_scan(&server, &owner);

    // Eject: through the helper, in the History.
    let out = server.post("/api/drives/eject", &family, "{\"disk\":\"usb-Seagate_1\"}");
    assert_eq!(out.code, 200, "{}", String::from_utf8_lossy(&out.body));
    assert!(
        out.json()["text"]
            .as_str()
            .unwrap()
            .contains("safe to unplug")
    );
    assert!(
        helper
            .asked
            .lock()
            .unwrap()
            .contains(&json!({"op": "eject", "disk": "usb-Seagate_1"}))
    );
    assert!(
        server
            .get("/api/history", &owner)
            .json()
            .to_string()
            .contains("Old Drive was ejected")
    );
}

#[test]
fn with_no_drive_helper_the_list_is_empty_and_says_so() {
    let place = Place::new();
    place.put("a.txt", &noise(1, 100));
    let (server, _config) = serve(
        &place,
        "data",
        "",
        &format!(
            "[safety]\nsnapshots='off'\n[drives]\nsocket='{}'\n",
            place.dir.path().join("no.sock").display()
        ),
    );
    let owner = server.login();
    let list = server.get("/api/drives", &owner).json();
    assert_eq!(list["drives"], json!([]));
    assert_eq!(list["away"], true);
    let scan = server.post("/api/drives/scan", &owner, "{\"part\":\"x\"}");
    assert_eq!(scan.code, 409);
    assert!(
        scan.json()["error"]
            .as_str()
            .unwrap()
            .contains("not running")
    );
}

#[test]
fn a_path_outside_the_place_for_drives_is_never_read() {
    let place = Place::new();
    place.put("a.txt", &noise(1, 100));
    let drives = place.dir.path().join("drives");
    std::fs::create_dir_all(&drives).unwrap();
    // The helper (or something pretending to be it) names a folder elsewhere.
    let elsewhere = place.dir.path().join("secret");
    put_on(&elsewhere, "keys.txt", &noise(9, 50));
    let socket = place.dir.path().join("drives.sock");
    let _helper = fake_helper(&socket, &elsewhere);
    let (server, _config) = serve(
        &place,
        "data",
        "",
        &format!(
            "[safety]\nsnapshots='off'\n[drives]\nsocket='{}'\nroot='{}'\n",
            socket.display(),
            drives.display()
        ),
    );
    let owner = server.login();
    let list = server.get("/api/drives", &owner).json();
    assert_eq!(part_of(&list)["path"], Value::Null, "{list}");
    let scan = server.post(
        "/api/drives/scan",
        &owner,
        "{\"part\":\"7e57d71e7e57d71e_fde44e5888ba\"}",
    );
    assert_eq!(scan.code, 409, "{}", String::from_utf8_lossy(&scan.body));
}

#[test]
fn only_the_person_who_planned_a_copy_runs_it_and_sees_it() {
    let place = Place::new();
    place.put("Kids/Asha/a.txt", &noise(1, 100));
    let drives = place.dir.path().join("drives");
    let drive = drives.join("Old Drive (7E57D71E)");
    put_on(&drive, "new.jpg", &noise(3, 5000));
    let socket = place.dir.path().join("drives.sock");
    let _helper = helper_saying(&socket, &drive, 5000);
    let (server, _config) = serve_drive(
        &place,
        &drive,
        &format!(
            "[safety]\nsnapshots='off'\nowner_name='Sam'\n[drives]\nsocket='{}'\nroot='{}'\n",
            socket.display(),
            drives.display()
        ),
    );
    let owner = server.login();
    server.scan(&owner);
    let family = person(&server, &owner, "Asha", "family", &["Kids/Asha"]);
    let key = json!({"part": "7e57d71e7e57d71e_fde44e5888ba"}).to_string();

    // The owner's Plan: family may not run it, nor see the job.
    let plan = server
        .post("/api/drives/plan", &owner, &left_out(&key))
        .json();
    let id = plan["id"].as_i64().unwrap();
    let go = server.post("/api/drives/copy", &family, &json!({"id": id}).to_string());
    let none = json!({"id": id + 1000}).to_string();
    let none = server.post("/api/drives/copy", &family, &none);
    assert_eq!((go.code, &go.body), (none.code, &none.body));
    assert_eq!(go.code, 409, "{}", String::from_utf8_lossy(&go.body));
    assert_eq!(
        server.get(&format!("/api/drives/copy/{id}"), &family).code,
        403
    );
    // Family's own Plan: the owner may not run it either; Asha may, and History names her.
    let plan = server
        .post("/api/drives/plan", &family, &left_out(&key))
        .json();
    let id = plan["id"].as_i64().unwrap();
    assert_eq!(
        server
            .post("/api/drives/copy", &owner, &json!({"id": id}).to_string())
            .code,
        409
    );
    assert_eq!(
        server
            .post("/api/drives/copy", &family, &json!({"id": id}).to_string())
            .code,
        200
    );
    let job = wait_copy(&server, &family, id);
    assert_eq!(job["state"], "done", "{job}");
    // The owner sees every job.
    assert_eq!(
        server.get(&format!("/api/drives/copy/{id}"), &owner).code,
        200
    );
    // History names who pressed it: only Asha's Plan ran.
    let history = server.get("/api/history", &owner).json();
    let began: Vec<&Value> = history["lines"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|l| {
            l["text"]
                .as_str()
                .unwrap_or("")
                .starts_with("Copy to Archive began")
        })
        .collect();
    assert_eq!(began.len(), 1, "{history}");
    assert_eq!(began[0]["who"], "Asha", "{history}");
}

#[test]
fn only_the_person_who_started_a_drive_job_or_the_owner_stops_it() {
    let place = Place::new();
    place.put("a.txt", &noise(1, 100));
    let drives = place.dir.path().join("drives");
    let drive = drives.join("Old Drive (7E57D71E)");
    put_on(&drive, "new.jpg", &noise(3, 5000));
    let socket = place.dir.path().join("drives.sock");
    let _helper = helper_saying(&socket, &drive, 5000);
    let (server, config) = serve(
        &place,
        "data",
        "",
        &format!(
            "[safety]\nsnapshots='off'\nowner_name='Sam'\n[drives]\nsocket='{}'\nroot='{}'\n",
            socket.display(),
            drives.display()
        ),
    );
    let owner = server.login();
    let family = person(&server, &owner, "Asha", "family", &["Kids/Asha"]);
    // A scan and a copy of the owner's, written as running (the worker does not take them up
    // again until a restart, so they stay as they are for the test).
    let conn = tidydrive::db::open(&config.db_path()).unwrap();
    conn.execute(
        "INSERT INTO drive_scans(drive,part,label,path,who,state,created)
         VALUES('7e57d71e7e57d71e_fde44e5888ba','sdb1','Old Drive','/x','Sam','running',0)",
        [],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO drive_copies(scan,drive,part,label,path,who,state,target,created,files,bytes)
         VALUES(0,'7e57d71e7e57d71e_fde44e5888ba','sdb1','Old Drive','/x','Sam','running',x'',0,0,0)",
        [],
    )
    .unwrap();
    let state = |table: &str| -> String {
        conn.query_row(&format!("SELECT state FROM {table}"), [], |r| r.get(0))
            .unwrap()
    };
    let key = json!({"part": "7e57d71e7e57d71e_fde44e5888ba"}).to_string();
    let stop = server.post("/api/drives/stop", &family, &key);
    assert_eq!(stop.code, 403, "{}", String::from_utf8_lossy(&stop.body));
    assert_eq!(state("drive_scans"), "running");
    assert_eq!(state("drive_copies"), "running");
    assert_eq!(server.post("/api/drives/stop", &owner, &key).code, 200);
    assert_eq!(state("drive_scans"), "stopping");
    assert_eq!(state("drive_copies"), "stopping");
}

#[test]
fn family_sees_archive_paths_of_drive_files_only_inside_their_folders() {
    let place = Place::new();
    place.put("Owner/Private/only-mine.txt", &noise(1, 5000));
    place.put("Kids/Asha/mine.txt", &noise(2, 6000));
    let drives = place.dir.path().join("drives");
    let drive = drives.join("Old Drive (7E57D71E)");
    put_on(&drive, "stuff/guess.txt", &noise(1, 5000));
    put_on(&drive, "stuff/ok.txt", &noise(2, 6000));
    put_on(&drive, "stuff/new.txt", &noise(3, 7000));
    let socket = place.dir.path().join("drives.sock");
    let _helper = helper_saying(&socket, &drive, 18_000);
    let (server, _config) = serve_drive(
        &place,
        &drive,
        &format!(
            "[safety]\nsnapshots='off'\nowner_name='Sam'\n[drives]\nsocket='{}'\nroot='{}'\n",
            socket.display(),
            drives.display()
        ),
    );
    let owner = server.login();
    server.scan(&owner);
    let family = person(&server, &owner, "Asha", "family", &["Kids/Asha"]);
    let key = json!({"part": "7e57d71e7e57d71e_fde44e5888ba"}).to_string();
    assert_eq!(server.post("/api/drives/scan", &family, &key).code, 200);
    let scan = wait_scan(&server, &family);
    assert_eq!(scan["haveFiles"], 2, "{scan}");
    let file = |cookie: &str, name: &str| -> Value {
        let inside = server
            .get(
                "/api/drives/inside?part=7e57d71e7e57d71e_fde44e5888ba&folder=stuff",
                cookie,
            )
            .json();
        inside["files"]
            .as_array()
            .unwrap()
            .iter()
            .find(|f| f["name"] == name)
            .cloned()
            .unwrap_or_else(|| panic!("{inside}"))
    };
    // Family: "in the Archive", with a path only inside their own folders.
    let guess = file(&family, "guess.txt");
    assert_eq!(guess["state"], "have", "{guess}");
    assert_eq!(guess["archive"], Value::Null, "{guess}");
    assert_eq!(file(&family, "ok.txt")["archive"], "Kids/Asha/mine.txt");
    // The owner sees every path.
    assert_eq!(
        file(&owner, "guess.txt")["archive"],
        "Owner/Private/only-mine.txt"
    );
    // skipped.csv of a family member's copy keeps the same rule.
    let plan = server
        .post("/api/drives/plan", &family, &left_out(&key))
        .json();
    let id = plan["id"].as_i64().unwrap();
    assert_eq!(
        server
            .post("/api/drives/copy", &family, &json!({"id": id}).to_string())
            .code,
        200
    );
    let job = wait_copy(&server, &family, id);
    assert_eq!(job["state"], "done", "{job}");
    let into = place.root().join(plan["target"].as_str().unwrap());
    let skipped = std::fs::read_to_string(into.join("skipped.csv")).unwrap();
    assert!(!skipped.contains("Owner"), "{skipped}");
    assert!(
        skipped.contains(&format!(
            "stuff/guess.txt,5000,{},in the Archive\n",
            blake3::hash(&noise(1, 5000)).to_hex()
        )),
        "{skipped}"
    );
    assert!(skipped.contains(",Kids/Asha/mine.txt\n"), "{skipped}");
}
