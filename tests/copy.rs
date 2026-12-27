//! Copying what is not in a Main folder yet into one, and merging two folders: only new files
//! are made, each checked by content; the one folder that goes, goes through the Safe Bin; a
//! merge can be undone, name first.

mod common;
#[path = "common/server.rs"]
mod running;

use common::*;
use running::*;
use serde_json::{Value, json};
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::time::{Duration, Instant};

fn child<'v>(tree: &'v Value, name: &str) -> &'v Value {
    tree["children"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["name"] == name)
        .unwrap_or_else(|| panic!("no {name} in {tree}"))
}

fn id_of(server: &Server, cookie: &str, path: &str) -> i64 {
    let mut tree = server.get("/api/tree/0", cookie).json();
    let mut id = 0;
    for name in path.split('/') {
        id = child(&tree, name)["id"].as_i64().unwrap();
        tree = server.get(&format!("/api/tree/{id}"), cookie).json();
    }
    id
}

fn wait_job(server: &Server, cookie: &str, id: i64) -> Value {
    for _ in 0..600 {
        let j = server.get(&format!("/api/copy/jobs/{id}"), cookie).json();
        if matches!(j["state"].as_str(), Some("done" | "failed")) {
            return j;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    panic!("the copy did not end");
}

/// Waits, at most 30 s, until the pass over the changed folders is done and no scan runs. A
/// whole scan that is owed for the night is not waited for (ruling CO e).
fn settled(config: &tidydrive::config::Config) {
    let end = Instant::now() + Duration::from_secs(30);
    loop {
        let conn = tidydrive::db::open(&config.db_path()).unwrap();
        if !tidydrive::scan::owed::pass_due(&conn).unwrap()
            && tidydrive::scan::unfinished(&conn).unwrap().is_none()
        {
            return;
        }
        assert!(Instant::now() < end, "the pass did not end in 30 s");
        std::thread::sleep(Duration::from_millis(50));
    }
}

fn history(server: &Server, cookie: &str) -> String {
    server.get("/api/history", cookie).json().to_string()
}

#[test]
fn files_not_in_a_main_folder_are_copied_in_and_the_folder_becomes_a_whole_copy() {
    let place = Place::new();
    for i in 0..3u64 {
        place.put(&format!("Main/Docs/{i}.pdf"), &noise(10 + i, 3000));
        place.put(&format!("Old PC/Docs/{i}.pdf"), &noise(10 + i, 3000));
    }
    place.put("Old PC/Letters/to bank.txt", &noise(20, 2500));
    place.put("Old PC/Letters/deep/er/note.txt", &noise(21, 1800));
    place.put("Old PC/.hidden-settings", &noise(22, 900));
    // The same content twice inside: one copy is enough.
    place.put("Old PC/Twice/a.bin", &noise(23, 1200));
    place.put("Old PC/Twice/b.bin", &noise(23, 1200));
    place.put("Old PC/empty.txt", b"");
    std::fs::set_permissions(
        place.root().join("Old PC/Letters/to bank.txt"),
        std::fs::Permissions::from_mode(0o640),
    )
    .unwrap();
    let (server, config) = serve(
        &place,
        "data",
        "",
        "[safety]\nsnapshots='off'\nowner_name='Sam'\n",
    );
    let owner = server.login();
    server.scan(&owner);
    let main = id_of(&server, &owner, "Main");
    let old = id_of(&server, &owner, "Old PC");
    assert_eq!(
        server
            .post(
                "/api/main/set",
                &owner,
                &json!({"dir": main, "main": true}).to_string()
            )
            .code,
        200
    );

    // Not into a folder that is not a Main folder, and not into itself.
    let r = server.post(
        "/api/copy/plan",
        &owner,
        &json!({"kind": "gather", "dir": main, "other": old}).to_string(),
    );
    assert_eq!(r.code, 409, "{}", String::from_utf8_lossy(&r.body));

    let plan = server.post(
        "/api/copy/plan",
        &owner,
        &json!({"kind": "gather", "dir": old, "other": main}).to_string(),
    );
    assert_eq!(plan.code, 200, "{}", String::from_utf8_lossy(&plan.body));
    let plan = plan.json();
    assert_eq!(plan["files"], 4, "{plan}");
    assert_eq!(plan["already"], 4, "three in Main, one twin");
    assert_eq!(plan["empty"], 1);
    assert_eq!(plan["hidden"], 1);
    assert_eq!(plan["dest"], "Main/From Old PC");
    assert_eq!(plan["button"], "Copy 4 files into Main");

    // Only the Plan's own button starts it; a viewer or another word does nothing.
    assert_eq!(
        server
            .post(
                "/api/copy/run",
                &owner,
                &json!({"id": plan["id"], "confirm": "Go"}).to_string()
            )
            .code,
        409
    );
    let run = server.post(
        "/api/copy/run",
        &owner,
        &json!({"id": plan["id"], "confirm": plan["button"]}).to_string(),
    );
    assert_eq!(run.code, 200, "{}", String::from_utf8_lossy(&run.body));
    let job = wait_job(&server, &owner, plan["id"].as_i64().unwrap());
    assert_eq!(job["state"], "done", "{job}");
    assert_eq!(job["doneFiles"], 4);
    // A second press of the same Plan does nothing.
    assert_eq!(
        server
            .post(
                "/api/copy/run",
                &owner,
                &json!({"id": plan["id"], "confirm": plan["button"]}).to_string()
            )
            .code,
        409
    );

    // The copies, with their layout, content, dates and permissions; the originals untouched.
    let root = place.root();
    for (from, to) in [
        (
            "Old PC/Letters/to bank.txt",
            "Main/From Old PC/Letters/to bank.txt",
        ),
        (
            "Old PC/Letters/deep/er/note.txt",
            "Main/From Old PC/Letters/deep/er/note.txt",
        ),
        (
            "Old PC/.hidden-settings",
            "Main/From Old PC/.hidden-settings",
        ),
    ] {
        let (a, b) = (root.join(from), root.join(to));
        assert_eq!(
            std::fs::read(&a).unwrap(),
            std::fs::read(&b).unwrap(),
            "{to}"
        );
        let (ma, mb) = (a.metadata().unwrap(), b.metadata().unwrap());
        assert_eq!(ma.mtime(), mb.mtime());
        assert_eq!(ma.mtime_nsec(), mb.mtime_nsec());
        assert_eq!(ma.mode() & 0o7777, mb.mode() & 0o7777);
    }
    let twins = ["a.bin", "b.bin"]
        .iter()
        .filter(|n| root.join(format!("Main/From Old PC/Twice/{n}")).exists())
        .count();
    assert_eq!(twins, 1);
    assert!(!root.join("Main/From Old PC/empty.txt").exists());
    assert!(
        !root.join("Main/From Old PC/Docs").exists(),
        "files in Main already are not copied"
    );
    assert!(root.join("Old PC/Letters/to bank.txt").exists());

    // The scan after it saw the copies: Old PC is a whole copy now, and goes in one step.
    // Read once the settling scan the job asked for is over (as copy_job_web does): a count
    // first made while a whole scan walks reads every file that scan has reached as not
    // checked yet ("unchecked"); that was this test's rare failure (T8 part 5).
    settled(&config);
    let top = server.get("/api/tree/0", &owner).json();
    assert_eq!(child(&top, "Old PC")["roll"]["mark"], "whole", "{top}");
    let bin = server.post(
        "/api/cleanup/plan",
        &owner,
        &json!({"ask": {"kind": "folder", "dir": id_of(&server, &owner, "Old PC")}, "days": 30})
            .to_string(),
    );
    assert_eq!(bin.code, 200, "{}", String::from_utf8_lossy(&bin.body));
    assert!(
        history(&server, &owner)
            .contains("Sam copied 4 files from Old PC into Main › From Old PC.")
    );
}

#[test]
fn two_folders_merge_into_one_with_a_new_name_and_the_merge_can_be_undone() {
    let place = Place::new();
    // The big one has most; the small one a few of its own, one clash and the same files elsewhere.
    for i in 0..6u64 {
        place.put(
            &format!("Phones/Mira 2021/DCIM/{i}.jpg"),
            &noise(30 + i, 4000),
        );
    }
    for i in 0..3u64 {
        place.put(
            &format!("Phones/Mira 2023/Camera/{i}.jpg"),
            &noise(30 + i, 4000),
        );
    }
    place.put("Phones/Mira 2023/Camera/new.jpg", &noise(40, 3500));
    place.put("Phones/Mira 2023/WhatsApp/voice.opus", &noise(41, 2200));
    place.put("Phones/Mira 2023/.nomedia", &noise(42, 100));
    place.put("Phones/Mira 2021/notes.txt", &noise(43, 1000));
    place.put("Phones/Mira 2023/notes.txt", &noise(44, 1100));
    place.put("Phones/Mira 2023/empty.txt", b"");
    let (server, _config) = serve(
        &place,
        "data",
        "",
        "[safety]\nsnapshots='off'\nowner_name='Sam'\n",
    );
    let owner = server.login();
    server.scan(&owner);
    let big = id_of(&server, &owner, "Phones/Mira 2021");
    let small = id_of(&server, &owner, "Phones/Mira 2023");

    // Nested folders cannot be merged.
    let phones = id_of(&server, &owner, "Phones");
    assert_eq!(
        server
            .post(
                "/api/copy/plan",
                &owner,
                &json!({"kind": "merge", "dir": phones, "other": small}).to_string()
            )
            .code,
        409
    );

    let plan = server.post(
        "/api/copy/plan",
        &owner,
        &json!({"kind": "merge", "dir": big, "other": small, "name": "Mira 2021-2023", "days": 30})
            .to_string(),
    );
    assert_eq!(plan.code, 200, "{}", String::from_utf8_lossy(&plan.body));
    let plan = plan.json();
    assert_eq!(
        plan["files"], 4,
        "new.jpg, voice.opus, .nomedia, notes.txt: {plan}"
    );
    assert_eq!(plan["already"], 3);
    assert_eq!(plan["renamed"].as_array().unwrap().len(), 1);
    assert!(
        plan["names"]
            .as_array()
            .unwrap()
            .contains(&json!("Mira 2021-2023"))
    );
    assert_eq!(plan["typed"], true);
    // The page shows the server's own reason (stage 1, item 6).
    assert_eq!(plan["typedWhy"], "It is one of your first three moves.");
    assert_eq!(plan["button"], "Merge Mira 2023 into Mira 2021-2023");
    assert_eq!(plan["sourceFiles"], 8);
    assert_eq!(plan["targetFiles"], 7);
    assert!(plan["lines"].to_string().contains("none missing"), "{plan}");

    // Without MOVE typed, nothing starts.
    assert_eq!(
        server
            .post(
                "/api/copy/run",
                &owner,
                &json!({"id": plan["id"], "confirm": plan["button"]}).to_string()
            )
            .code,
        409
    );
    let run = server.post(
        "/api/copy/run",
        &owner,
        &json!({"id": plan["id"], "confirm": plan["button"], "typed": "MOVE"}).to_string(),
    );
    assert_eq!(run.code, 200, "{}", String::from_utf8_lossy(&run.body));
    let job = wait_job(&server, &owner, plan["id"].as_i64().unwrap());
    assert_eq!(job["state"], "done", "{job}");
    assert_eq!(job["renamed"], "Phones/Mira 2021-2023");
    let batch = job["batch"].as_str().unwrap().to_string();

    let root = place.root();
    let merged = root.join("Phones/Mira 2021-2023");
    assert!(!root.join("Phones/Mira 2021").exists());
    assert!(
        !root.join("Phones/Mira 2023").exists(),
        "empty folders left behind are gone"
    );
    for i in 0..6 {
        assert_eq!(
            std::fs::read(merged.join(format!("DCIM/{i}.jpg"))).unwrap(),
            noise(30 + i, 4000)
        );
    }
    assert_eq!(
        std::fs::read(merged.join("Camera/new.jpg")).unwrap(),
        noise(40, 3500)
    );
    assert_eq!(
        std::fs::read(merged.join("WhatsApp/voice.opus")).unwrap(),
        noise(41, 2200)
    );
    assert_eq!(
        std::fs::read(merged.join(".nomedia")).unwrap(),
        noise(42, 100)
    );
    assert_eq!(
        std::fs::read(merged.join("notes.txt")).unwrap(),
        noise(43, 1000),
        "the one that stays keeps its file"
    );
    assert_eq!(
        std::fs::read(merged.join("notes (from Mira 2023).txt")).unwrap(),
        noise(44, 1100),
        "both kept"
    );
    assert!(merged.join("empty.txt").exists());
    assert!(
        !merged.join("Camera/0.jpg").exists(),
        "files in both are not copied again"
    );
    let h = history(&server, &owner);
    assert!(
        h.contains("Sam merged Phones › Mira 2023 into Phones › Mira 2021-2023"),
        "{h}"
    );
    assert!(h.contains("None missing."), "{h}");
    // The kept copies of the folder that went are under the new name: none counts as lost.
    let line = server.get("/api/safety-line", &owner).json();
    assert_eq!(line["keepers_missing"], 0, "{line}");

    // History offers Undo merge while the merge is not undone.
    let merged_open = |server: &Server| {
        server.get("/api/history", &owner).json()["lines"]
            .as_array()
            .unwrap()
            .iter()
            .find(|l| l["kind"] == "merged")
            .unwrap()["open"]
            .clone()
    };
    assert_eq!(merged_open(&server), true);

    // A Put back of that batch would pour into the renamed folder: Undo merge does it in order.
    let back = server.post(
        "/api/safebin/put-back",
        &owner,
        &json!({"batch": batch}).to_string(),
    );
    assert_eq!(back.code, 409, "{}", String::from_utf8_lossy(&back.body));
    let undo = server.post(
        "/api/copy/undo",
        &owner,
        &json!({"id": plan["id"]}).to_string(),
    );
    assert_eq!(undo.code, 200, "{}", String::from_utf8_lossy(&undo.body));
    assert!(root.join("Phones/Mira 2021/DCIM/0.jpg").exists());
    assert!(!root.join("Phones/Mira 2021-2023").exists());
    for i in 0..3 {
        assert_eq!(
            std::fs::read(root.join(format!("Phones/Mira 2023/Camera/{i}.jpg"))).unwrap(),
            noise(30 + i, 4000)
        );
    }
    assert_eq!(
        std::fs::read(root.join("Phones/Mira 2023/notes.txt")).unwrap(),
        noise(44, 1100)
    );
    assert_eq!(
        server
            .post(
                "/api/copy/undo",
                &owner,
                &json!({"id": plan["id"]}).to_string()
            )
            .code,
        409,
        "once only"
    );
    assert_eq!(merged_open(&server), false, "History offers no second undo");
}

#[test]
fn a_file_changed_after_the_plan_stops_the_merge_and_nothing_goes() {
    let place = Place::new();
    place.put("A/one.txt", &noise(1, 2000));
    place.put("B/two.txt", &noise(2, 2000));
    place.put("B/three.txt", &noise(3, 2000));
    let (server, _config) = serve(
        &place,
        "data",
        "",
        "[safety]\nsnapshots='off'\nowner_name='Sam'\n",
    );
    let owner = server.login();
    server.scan(&owner);
    let a = id_of(&server, &owner, "A");
    let b = id_of(&server, &owner, "B");
    let plan = server
        .post(
            "/api/copy/plan",
            &owner,
            &json!({"kind": "merge", "dir": a, "other": b, "days": 30}).to_string(),
        )
        .json();
    // Someone works on a file in between.
    std::thread::sleep(Duration::from_millis(20));
    place.put("B/three.txt", &noise(4, 2100));
    let run = server.post(
        "/api/copy/run",
        &owner,
        &json!({"id": plan["id"], "confirm": plan["button"], "typed": "MOVE"}).to_string(),
    );
    assert_eq!(run.code, 200);
    let job = wait_job(&server, &owner, plan["id"].as_i64().unwrap());
    assert_eq!(job["state"], "failed", "{job}");
    assert!(
        job["message"]
            .as_str()
            .unwrap()
            .contains("changed after the Plan was made"),
        "{job}"
    );
    assert!(
        job["message"]
            .as_str()
            .unwrap()
            .contains("Nothing was removed")
    );
    assert!(place.root().join("B/two.txt").exists());
    assert_eq!(
        std::fs::read(place.root().join("B/three.txt")).unwrap(),
        noise(4, 2100)
    );
    assert!(job["batch"].is_null());
}

#[test]
fn protected_folders_are_not_merged_and_family_stays_in_their_folders() {
    let place = Place::new();
    place.put("Kids/Asha/a.txt", &noise(1, 2000));
    place.put("Kids/Asha old/b.txt", &noise(2, 2000));
    place.put("Work/c.txt", &noise(3, 2000));
    let (server, config) = serve(
        &place,
        "data",
        "",
        "[safety]\nsnapshots='off'\nowner_name='Sam'\n",
    );
    {
        let conn = tidydrive::db::open(&config.db_path()).unwrap();
        tidydrive::auth::set_person(
            &conn,
            "Asha",
            tidydrive::auth::Role::Family,
            // Kids itself: the two folders merged are below the top of her own folders. A
            // merge never sends the top of a person's own folders to the Safe Bin (planning AZ,
            // tests/copy_seen.rs).
            &["Kids".into()],
            Some("asha's password!"),
        )
        .unwrap();
    }
    let owner = server.login();
    server.scan(&owner);
    let asha = server.post(
        "/api/login",
        "",
        &json!({"name": "Asha", "password": "asha's password!"}).to_string(),
    );
    let asha = asha
        .header("set-cookie")
        .unwrap()
        .split(';')
        .next()
        .unwrap()
        .to_string();
    let a = id_of(&server, &owner, "Kids/Asha");
    let old = id_of(&server, &owner, "Kids/Asha old");
    let work = id_of(&server, &owner, "Work");
    let r = server.post(
        "/api/copy/plan",
        &asha,
        &json!({"kind": "merge", "dir": a, "other": work, "days": 30}).to_string(),
    );
    // A folder outside what she is shown gets the one answer of a folder not in the list
    // (planning BC, hotfix security NIT 2), as a hidden or missing one does.
    assert_eq!(r.code, 404, "{}", String::from_utf8_lossy(&r.body));
    let r = server.post(
        "/api/copy/plan",
        &asha,
        &json!({"kind": "merge", "dir": a, "other": old, "days": 30}).to_string(),
    );
    assert_eq!(r.code, 200, "{}", String::from_utf8_lossy(&r.body));

    // Protect the old folder: no merge that would send it to the Safe Bin.
    let p = server.post(
        "/api/protect",
        &owner,
        &json!({"kind": "tree", "path": "Kids/Asha old"}).to_string(),
    );
    assert_eq!(p.code, 200, "{}", String::from_utf8_lossy(&p.body));
    let r = server.post(
        "/api/copy/plan",
        &owner,
        &json!({"kind": "merge", "dir": a, "other": old, "days": 30}).to_string(),
    );
    assert_eq!(r.code, 409, "{}", String::from_utf8_lossy(&r.body));
    assert!(r.json()["error"].as_str().unwrap().contains("protected"));
    // The other way round it may stay, as the folder that stays.
    let r = server.post(
        "/api/copy/plan",
        &owner,
        &json!({"kind": "merge", "dir": old, "other": a, "days": 30}).to_string(),
    );
    assert_eq!(
        r.code,
        409,
        "a protected folder is not merged either way: {}",
        String::from_utf8_lossy(&r.body)
    );
}

fn up(server: &Server) {
    let end = std::time::Instant::now() + Duration::from_secs(20);
    while std::net::TcpStream::connect(("127.0.0.1", server.port)).is_err() {
        assert!(
            std::time::Instant::now() < end,
            "{}",
            std::fs::read_to_string(&server.log).unwrap()
        );
        std::thread::sleep(Duration::from_millis(50));
    }
}

#[test]
fn a_merge_cut_off_half_way_goes_on_at_the_next_start_and_ends_whole() {
    for point in ["copy_new_file:3", "copy_half_made:3"] {
        cut_off_at(point);
    }
}

fn cut_off_at(point: &str) {
    let place = Place::new();
    place.put("Keep/x.txt", &noise(1, 1000));
    for i in 0..6u64 {
        place.put(
            &format!("Other/f{i}.bin"),
            &noise(100 + i, 2000 + i as usize),
        );
    }
    let port = free_port();
    let (path, _config) = config_file(
        &place,
        "data",
        port,
        "",
        "[safety]\nsnapshots='off'\nowner_name='Sam'\n",
    );
    // The program stops dead (as kill -9) when it is about to make the third copy.
    let mut server = launch(&path, port, &[("TIDYDRIVE_FAILPOINT", point.into())]);
    up(&server);
    let owner = server.login();
    server.scan(&owner);
    let keep = id_of(&server, &owner, "Keep");
    let other = id_of(&server, &owner, "Other");
    let plan = server
        .post(
            "/api/copy/plan",
            &owner,
            &json!({"kind": "merge", "dir": keep, "other": other, "name": "Both", "days": 30})
                .to_string(),
        )
        .json();
    let run = server.post(
        "/api/copy/run",
        &owner,
        &json!({"id": plan["id"], "confirm": plan["button"], "typed": "MOVE"}).to_string(),
    );
    assert_eq!(run.code, 200, "{}", String::from_utf8_lossy(&run.body));
    let end = std::time::Instant::now() + Duration::from_secs(20);
    while server.child.try_wait().unwrap().is_none() {
        assert!(
            std::time::Instant::now() < end,
            "the failpoint was not reached"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
    // Two copies made, the originals all there, nothing in the Safe Bin.
    for i in 0..6u64 {
        assert!(place.root().join(format!("Other/f{i}.bin")).exists());
    }
    drop(server);

    let server = launch(&path, port, &[]);
    up(&server);
    let owner = server.login();
    let job = wait_job(&server, &owner, plan["id"].as_i64().unwrap());
    assert_eq!(job["state"], "done", "{job}");
    let both = place.root().join("Both");
    for i in 0..6u64 {
        assert_eq!(
            std::fs::read(both.join(format!("f{i}.bin"))).unwrap(),
            noise(100 + i, 2000 + i as usize)
        );
    }
    assert!(!place.root().join("Other").exists());
    assert!(!place.root().join("Keep").exists());
}

#[test]
fn a_file_changed_today_stays_behind_and_the_merge_says_so() {
    let place = Place::new();
    for i in 0..3 {
        place.put(&format!("Old/{i}.jpg"), &noise(60 + i, 3000));
        place.put(&format!("New/{i}.jpg"), &noise(60 + i, 3000));
    }
    place.put("Old/extra.jpg", &noise(70, 2500));
    place.put("New/more.jpg", &noise(71, 2600));
    // Changed just now: the Safe Bin never takes a file this new.
    let fresh = place.root().join("Old/0.jpg");
    std::fs::File::options()
        .write(true)
        .open(&fresh)
        .unwrap()
        .set_modified(std::time::SystemTime::now())
        .unwrap();
    let (server, _config) = serve(
        &place,
        "data",
        "",
        "[safety]\nsnapshots='off'\nowner_name='Sam'\n",
    );
    let owner = server.login();
    server.scan(&owner);
    let keep = id_of(&server, &owner, "New");
    let other = id_of(&server, &owner, "Old");
    let plan = server
        .post(
            "/api/copy/plan",
            &owner,
            &json!({"kind": "merge", "dir": keep, "other": other}).to_string(),
        )
        .json();
    assert_eq!(plan["fresh"], 1, "{plan}");
    assert_eq!(plan["files"], 1, "extra.jpg: {plan}");
    let run = server.post(
        "/api/copy/run",
        &owner,
        &json!({"id": plan["id"], "confirm": plan["button"], "typed": "MOVE"}).to_string(),
    );
    assert_eq!(run.code, 200, "{}", String::from_utf8_lossy(&run.body));
    let job = wait_job(&server, &owner, plan["id"].as_i64().unwrap());
    assert_eq!(job["state"], "done", "{job}");
    let text = job["message"].as_str().unwrap();
    assert!(
        text.contains("3 files of Old went to the Safe Bin"),
        "{text}"
    );
    assert!(text.contains("1 thing stayed in Old"), "{text}");
    assert!(text.contains("changed in the last 24 hours"), "{text}");
    let root = place.root();
    assert!(
        root.join("Old/0.jpg").exists(),
        "the new file stays where it is"
    );
    assert_eq!(
        std::fs::read(root.join("New/extra.jpg")).unwrap(),
        noise(70, 2500)
    );
    assert!(!root.join("Old/extra.jpg").exists());
}

/// A merge of Other into Keep (new name "Both") that the program stopped dead at `point`, with
/// the program down. `relaunch` starts it again without the failpoint.
struct StoppedMerge {
    place: Place,
    path: std::path::PathBuf,
    port: u16,
    job: i64,
}

impl StoppedMerge {
    fn relaunch(&self) -> (Server, String) {
        let server = launch(&self.path, self.port, &[]);
        up(&server);
        let owner = server.login();
        (server, owner)
    }
}

fn merge_stopped_at(point: &str, keep_is_main: bool) -> StoppedMerge {
    let place = Place::new();
    place.put("Keep/x.txt", &noise(1, 1000));
    for i in 0..6u64 {
        place.put(
            &format!("Other/f{i}.bin"),
            &noise(100 + i, 2000 + i as usize),
        );
    }
    let port = free_port();
    let (path, _config) = config_file(
        &place,
        "data",
        port,
        "",
        "[safety]\nsnapshots='off'\nowner_name='Sam'\n",
    );
    let mut server = launch(&path, port, &[("TIDYDRIVE_FAILPOINT", point.into())]);
    up(&server);
    let owner = server.login();
    server.scan(&owner);
    let keep = id_of(&server, &owner, "Keep");
    let other = id_of(&server, &owner, "Other");
    if keep_is_main {
        let r = server.post(
            "/api/main/set",
            &owner,
            &json!({"dir": keep, "main": true}).to_string(),
        );
        assert_eq!(r.code, 200, "{}", String::from_utf8_lossy(&r.body));
    }
    let plan = server
        .post(
            "/api/copy/plan",
            &owner,
            &json!({"kind": "merge", "dir": keep, "other": other, "name": "Both", "days": 30})
                .to_string(),
        )
        .json();
    let run = server.post(
        "/api/copy/run",
        &owner,
        &json!({"id": plan["id"], "confirm": plan["button"], "typed": "MOVE"}).to_string(),
    );
    assert_eq!(run.code, 200, "{}", String::from_utf8_lossy(&run.body));
    let end = std::time::Instant::now() + Duration::from_secs(30);
    while server.child.try_wait().unwrap().is_none() {
        assert!(
            std::time::Instant::now() < end,
            "the failpoint {point} was not reached"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
    drop(server);
    StoppedMerge {
        place,
        path,
        port,
        job: plan["id"].as_i64().unwrap(),
    }
}

/// Every name below `dir` that starts like a part-file.
fn part_files(dir: &std::path::Path) -> Vec<String> {
    let mut out = Vec::new();
    for e in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let name = e.file_name().to_string_lossy().into_owned();
        if name.starts_with(".tidydrive-part-") {
            out.push(name);
        }
        if e.file_type().unwrap().is_dir() {
            out.extend(part_files(&e.path()));
        }
    }
    out
}

#[test]
fn a_file_saved_at_the_copy_name_while_the_merge_was_stopped_is_never_removed() {
    // Stopped before the third copy was begun; then someone saves a file under its name.
    let stopped = merge_stopped_at("copy_new_file:3", false);
    let root = stopped.place.root();
    assert!(!root.join("Keep/f2.bin").exists());
    stopped
        .place
        .put("Keep/f2.bin", b"Asha's own notes - only copy");
    let (server, owner) = stopped.relaunch();
    let job = wait_job(&server, &owner, stopped.job);
    assert_eq!(job["state"], "failed", "{job}");
    assert!(
        job["message"]
            .as_str()
            .unwrap()
            .contains("appeared while copying"),
        "{job}"
    );
    assert_eq!(
        std::fs::read(root.join("Keep/f2.bin")).unwrap(),
        b"Asha's own notes - only copy",
        "the person's file stays as it was"
    );
    assert!(part_files(&root).is_empty(), "{:?}", part_files(&root));
    for i in 0..6u64 {
        assert!(root.join(format!("Other/f{i}.bin")).exists());
    }
}

#[test]
fn a_part_file_is_taken_away_after_a_stop_only_when_the_journal_names_it() {
    // Stopped half way into the third copy: its part-file is written down, so it goes.
    let stopped = merge_stopped_at("copy_half_made:3", false);
    let root = stopped.place.root();
    assert_eq!(
        part_files(&root).len(),
        1,
        "the half-made copy is a part-file"
    );
    assert!(
        !root.join("Keep/f2.bin").exists(),
        "never at the final name"
    );
    let (server, owner) = stopped.relaunch();
    let job = wait_job(&server, &owner, stopped.job);
    assert_eq!(job["state"], "done", "{job}");
    assert!(part_files(&root).is_empty(), "{:?}", part_files(&root));
    for i in 0..6u64 {
        assert_eq!(
            std::fs::read(root.join(format!("Both/f{i}.bin"))).unwrap(),
            noise(100 + i, 2000 + i as usize)
        );
    }
    drop(server);

    // Stopped after the part-file was made but before the journal had it: nothing proves it is
    // ours, so it stays (empty and hidden), and the copy is made under another part name.
    let stopped = merge_stopped_at("copy_part_made:3", false);
    let root = stopped.place.root();
    let left = part_files(&root);
    assert_eq!(left.len(), 1, "{left:?}");
    let (server, owner) = stopped.relaunch();
    let job = wait_job(&server, &owner, stopped.job);
    assert_eq!(job["state"], "done", "{job}");
    assert_eq!(
        part_files(&root),
        left,
        "a part-file not in the journal stays"
    );
    assert_eq!(
        std::fs::read(root.join("Both/f2.bin")).unwrap(),
        noise(102, 2002)
    );
}

#[test]
fn put_back_of_a_merge_batch_works_once_the_old_name_is_taken_again() {
    let place = Place::new();
    place.put("Keep/x.txt", &noise(1, 1000));
    for i in 0..3u64 {
        place.put(&format!("Other/f{i}.bin"), &noise(100 + i, 2000));
    }
    let (server, _config) = serve(
        &place,
        "data",
        "",
        "[safety]\nsnapshots='off'\nowner_name='Sam'\n",
    );
    let owner = server.login();
    server.scan(&owner);
    let keep = id_of(&server, &owner, "Keep");
    let other = id_of(&server, &owner, "Other");
    let plan = server
        .post(
            "/api/copy/plan",
            &owner,
            &json!({"kind": "merge", "dir": keep, "other": other, "name": "Both", "days": 30})
                .to_string(),
        )
        .json();
    let run = server.post(
        "/api/copy/run",
        &owner,
        &json!({"id": plan["id"], "confirm": plan["button"], "typed": "MOVE"}).to_string(),
    );
    assert_eq!(run.code, 200, "{}", String::from_utf8_lossy(&run.body));
    let job = wait_job(&server, &owner, plan["id"].as_i64().unwrap());
    assert_eq!(job["state"], "done", "{job}");
    let batch = job["batch"].as_str().unwrap().to_string();
    let root = place.root();

    // A phone sync makes "Keep" again: Undo merge cannot rename back, and says what can.
    std::fs::create_dir(root.join("Keep")).unwrap();
    let undo = server.post(
        "/api/copy/undo",
        &owner,
        &json!({"id": plan["id"]}).to_string(),
    );
    assert_eq!(undo.code, 409, "{}", String::from_utf8_lossy(&undo.body));
    assert!(
        undo.json()["error"]
            .as_str()
            .unwrap()
            .contains("Put back in the Safe Bin brings Other back"),
        "{}",
        String::from_utf8_lossy(&undo.body)
    );
    // So Put back is not held any more: Other comes back where it was, Both stays as it is.
    let back = server.post(
        "/api/safebin/put-back",
        &owner,
        &json!({"batch": batch}).to_string(),
    );
    assert_eq!(back.code, 200, "{}", String::from_utf8_lossy(&back.body));
    for i in 0..3u64 {
        assert_eq!(
            std::fs::read(root.join(format!("Other/f{i}.bin"))).unwrap(),
            noise(100 + i, 2000)
        );
        assert!(root.join(format!("Both/f{i}.bin")).exists());
    }
}

#[test]
fn a_merge_stopped_while_its_folder_goes_to_the_safe_bin_keeps_its_batch_and_can_be_undone() {
    // Stopped after every file of Other is in the Safe Bin, before the merge wrote its batch.
    let stopped = merge_stopped_at("db_commit:1", false);
    let root = stopped.place.root();
    assert!(!root.join("Other/f0.bin").exists(), "moved before the stop");
    let (server, owner) = stopped.relaunch();
    let job = wait_job(&server, &owner, stopped.job);
    assert_eq!(job["state"], "done", "{job}");
    assert!(job["batch"].is_string(), "the merge knows its batch: {job}");
    assert!(
        job["message"]
            .as_str()
            .unwrap()
            .contains("then 6 files of Other went to the Safe Bin"),
        "{job}"
    );
    let undo = server.post(
        "/api/copy/undo",
        &owner,
        &json!({"id": stopped.job}).to_string(),
    );
    assert_eq!(undo.code, 200, "{}", String::from_utf8_lossy(&undo.body));
    assert!(root.join("Keep/x.txt").exists());
    for i in 0..6u64 {
        assert_eq!(
            std::fs::read(root.join(format!("Other/f{i}.bin"))).unwrap(),
            noise(100 + i, 2000 + i as usize)
        );
    }
}

#[test]
fn a_merge_stopped_just_after_its_rename_finishes_what_follows_and_can_be_undone() {
    // Stopped just before the rename; the rename itself is then made by hand, as if the stop
    // had come a moment later, right after it.
    let stopped = merge_stopped_at("merge_rename:1", true);
    let root = stopped.place.root();
    std::fs::rename(root.join("Keep"), root.join("Both")).unwrap();
    let (server, owner) = stopped.relaunch();
    let job = wait_job(&server, &owner, stopped.job);
    assert_eq!(job["state"], "done", "{job}");
    assert_eq!(job["renamed"], "Both", "{job}");
    // The Main folder label went with the folder.
    let mains = server.get("/api/copy/mains", &owner).json();
    let paths: Vec<&str> = mains
        .as_array()
        .unwrap()
        .iter()
        .map(|m| m["path"].as_str().unwrap())
        .collect();
    assert_eq!(paths, ["Both"], "{mains}");
    // Undo merge can rename back and put back.
    let undo = server.post(
        "/api/copy/undo",
        &owner,
        &json!({"id": stopped.job}).to_string(),
    );
    assert_eq!(undo.code, 200, "{}", String::from_utf8_lossy(&undo.body));
    assert!(root.join("Keep/x.txt").exists());
    assert!(!root.join("Both").exists());
    for i in 0..6u64 {
        assert!(root.join(format!("Other/f{i}.bin")).exists());
    }
}

/// The device number of the Archive can be another one after the restart (MERGE-3, a crash
/// between two steps): the rename that was made is known by the folder's inode.
#[test]
fn a_merge_stopped_just_after_its_rename_finishes_when_the_device_number_changed() {
    let stopped = merge_stopped_at("merge_rename_done:1", false);
    let conn =
        rusqlite::Connection::open(stopped.place.dir.path().join("data/tidydrive.db")).unwrap();
    let n = conn
        .execute(
            "UPDATE copy_jobs SET result=json_set(result,'$.renaming.dev',1)
              WHERE json_extract(result,'$.renaming.ino') IS NOT NULL",
            [],
        )
        .unwrap();
    assert_eq!(n, 1);
    let (server, owner) = stopped.relaunch();
    let job = wait_job(&server, &owner, stopped.job);
    assert_eq!(job["renamed"], "Both", "{job}");
}

#[test]
fn a_main_folder_gone_since_the_plan_stops_the_copy_and_is_not_made_again() {
    let place = Place::new();
    place.put("Main/a.txt", &noise(1, 1000));
    place.put("Old PC/b.txt", &noise(2, 1500));
    let (server, _config) = serve(
        &place,
        "data",
        "",
        "[safety]\nsnapshots='off'\nowner_name='Sam'\n",
    );
    let owner = server.login();
    server.scan(&owner);
    let main = id_of(&server, &owner, "Main");
    let old = id_of(&server, &owner, "Old PC");
    let set = server.post(
        "/api/main/set",
        &owner,
        &json!({"dir": main, "main": true}).to_string(),
    );
    assert_eq!(set.code, 200);
    let plan = server
        .post(
            "/api/copy/plan",
            &owner,
            &json!({"kind": "gather", "dir": old, "other": main}).to_string(),
        )
        .json();
    // Someone renames the Main folder (Samba) before the copy runs.
    let root = place.root();
    std::fs::rename(root.join("Main"), root.join("Main moved")).unwrap();
    let run = server.post(
        "/api/copy/run",
        &owner,
        &json!({"id": plan["id"], "confirm": plan["button"]}).to_string(),
    );
    assert_eq!(run.code, 200, "{}", String::from_utf8_lossy(&run.body));
    let job = wait_job(&server, &owner, plan["id"].as_i64().unwrap());
    assert_eq!(job["state"], "failed", "{job}");
    assert!(
        job["message"]
            .as_str()
            .unwrap()
            .contains("Main is not there any more"),
        "{job}"
    );
    assert!(!root.join("Main").exists(), "no empty Main made again");
    assert!(!root.join("Main moved/From Old PC").exists());
}

/// Hunt-ui 9: two copies inside the folder that goes are not "in both". The Merge plan says so
/// in its own words, and agrees with the Two panels line that the folders share nothing.
#[test]
fn a_merge_plan_does_not_call_twins_in_the_folder_that_goes_in_both() {
    let place = Place::new();
    for i in 0..3u64 {
        place.put(&format!("Drills/d5/keep/{i}.bin"), &noise(70 + i, 3000));
        place.put(&format!("Drills/d5/extra/{i}.bin"), &noise(70 + i, 3000));
        place.put(&format!("Drills/d6/keep/{i}.bin"), &noise(80 + i, 3000));
        place.put(&format!("Drills/d6/extra/{i}.bin"), &noise(80 + i, 3000));
    }
    place.put("Drills/d6/both.bin", &noise(90, 3000));
    place.put("Drills/d5/both.bin", &noise(90, 3000));
    let (server, _config) = serve(
        &place,
        "data",
        "",
        "[safety]\nsnapshots='off'\nowner_name='Sam'\n",
    );
    let owner = server.login();
    server.scan(&owner);
    let (d5, d6) = (
        id_of(&server, &owner, "Drills/d5"),
        id_of(&server, &owner, "Drills/d6"),
    );
    let compared = server
        .get(&format!("/api/compare/{d5}/{d6}"), &owner)
        .json();
    assert_eq!(compared["shared"], 1, "{compared}");
    let plan = server
        .post(
            "/api/copy/plan",
            &owner,
            &json!({"kind": "merge", "dir": d6, "other": d5}).to_string(),
        )
        .json();
    assert_eq!(plan["already"], 4, "{plan}");
    assert_eq!(plan["twins"], 3, "{plan}");
    let lines = plan["lines"].to_string();
    assert!(lines.contains("1 file is in both already"), "{lines}");
    assert!(
        lines.contains("3 files have the same content as another file in d5"),
        "{lines}"
    );
}

/// Panel finding (stage 0): a new folder made at the old name while the program was down must
/// not turn a made rename into "skipped"; the Main folder label must follow the merged folder.
#[test]
fn a_merge_rename_made_before_a_stop_counts_even_when_the_old_name_is_taken_again() {
    let stopped = merge_stopped_at("merge_rename:1", true);
    let root = stopped.place.root();
    std::fs::rename(root.join("Keep"), root.join("Both")).unwrap();
    std::fs::create_dir(root.join("Keep")).unwrap();
    let (server, owner) = stopped.relaunch();
    let job = wait_job(&server, &owner, stopped.job);
    assert_eq!(job["state"], "done", "{job}");
    assert_eq!(job["renamed"], "Both", "{job}");
    let mains = server.get("/api/copy/mains", &owner).json();
    let paths: Vec<&str> = mains
        .as_array()
        .unwrap()
        .iter()
        .map(|m| m["path"].as_str().unwrap())
        .collect();
    assert_eq!(
        paths,
        ["Both"],
        "the label went with the merged folder: {mains}"
    );
    assert!(root.join("Both/x.txt").exists());
}

/// Panel finding (stage 0, ruling M2): after a stop, the part-file named in the journal is
/// taken away only while it is still the very file the job made. A file someone put at that
/// name since (another inode) stays.
#[test]
fn a_file_put_at_a_journaled_part_name_during_a_stop_is_never_removed() {
    let stopped = merge_stopped_at("copy_half_made:3", false);
    let root = stopped.place.root();
    fn find(dir: &std::path::Path) -> Option<std::path::PathBuf> {
        for e in std::fs::read_dir(dir).ok()?.flatten() {
            if e.file_name()
                .to_string_lossy()
                .starts_with(".tidydrive-part-")
            {
                return Some(e.path());
            }
            if e.file_type().ok()?.is_dir()
                && let Some(p) = find(&e.path())
            {
                return Some(p);
            }
        }
        None
    }
    let part = find(&root).expect("the half-made copy is a part-file");
    // Written under another name while the part-file still exists, so it has another inode
    // (a file made after a delete may get the freed inode back), then put at the part name.
    let other = part.with_file_name("someone else's file");
    std::fs::write(&other, b"someone else's file").unwrap();
    std::fs::rename(&other, &part).unwrap();
    let (server, owner) = stopped.relaunch();
    let job = wait_job(&server, &owner, stopped.job);
    assert_eq!(job["state"], "done", "{job}");
    // The merge renamed Keep to Both, so the file is found under the new name.
    let rel = part
        .strip_prefix(root.join("Keep"))
        .expect("the part-file was in Keep");
    assert_eq!(
        std::fs::read(root.join("Both").join(rel)).unwrap(),
        b"someone else's file",
        "a different file at the part name stays"
    );
    assert_eq!(
        std::fs::read(root.join("Both/f2.bin")).unwrap(),
        noise(102, 2002)
    );
}

/// Every name below `dir`, as paths below it ("Empty", "Sub/Deeper").
fn names_below(dir: &std::path::Path) -> Vec<String> {
    fn walk(dir: &std::path::Path, top: &std::path::Path, out: &mut Vec<String>) {
        for e in std::fs::read_dir(dir).into_iter().flatten().flatten() {
            out.push(
                e.path()
                    .strip_prefix(top)
                    .unwrap()
                    .to_string_lossy()
                    .into_owned(),
            );
            if e.file_type().unwrap().is_dir() {
                walk(&e.path(), top, out);
            }
        }
    }
    let mut out = Vec::new();
    walk(dir, dir, &mut out);
    out.sort();
    out
}

/// Ruling for Stage 1: what a merge leaves of the other folder that holds nothing (empty
/// folders, and empty files with an empty twin in the folder that stays) goes into the merge's
/// own Safe Bin batch, never removed outside it; Undo merge brings it back.
#[test]
fn empty_folders_and_empty_files_left_by_a_merge_go_to_its_safe_bin_batch_and_come_back() {
    let place = Place::new();
    place.put("Keep/a.jpg", &noise(1, 3000));
    place.put("Keep/blank.txt", b"");
    place.put("Other/a.jpg", &noise(1, 3000));
    place.put("Other/b.jpg", &noise(2, 3000));
    place.put("Other/blank.txt", b"");
    place.put("Other/Sub/c.jpg", &noise(3, 2000));
    let root = place.root();
    std::fs::create_dir_all(root.join("Other/Empty")).unwrap();
    std::fs::create_dir_all(root.join("Other/Sub/Deeper")).unwrap();
    let (server, _config) = serve(
        &place,
        "data",
        "",
        "[safety]\nsnapshots='off'\nowner_name='Sam'\n",
    );
    let owner = server.login();
    server.scan(&owner);
    let keep = id_of(&server, &owner, "Keep");
    let other = id_of(&server, &owner, "Other");
    let plan = server
        .post(
            "/api/copy/plan",
            &owner,
            &json!({"kind": "merge", "dir": keep, "other": other, "name": "Both", "days": 30})
                .to_string(),
        )
        .json();
    let run = server.post(
        "/api/copy/run",
        &owner,
        &json!({"id": plan["id"], "confirm": plan["button"], "typed": "MOVE"}).to_string(),
    );
    assert_eq!(run.code, 200, "{}", String::from_utf8_lossy(&run.body));
    let job = wait_job(&server, &owner, plan["id"].as_i64().unwrap());
    assert_eq!(job["state"], "done", "{job}");
    assert!(!root.join("Other").exists(), "nothing of Other is left");
    let batch = job["batch"].as_str().unwrap().to_string();
    let in_bin = names_below(&root.join(".tidydrive-safebin").join(&batch).join("items"));
    for want in ["Empty", "Sub/Deeper", "blank.txt"] {
        assert!(
            in_bin.iter().any(|n| n.ends_with(want)),
            "{want} is in the merge's batch: {in_bin:?}"
        );
    }
    let line = server.get("/api/safety-line", &owner).json();
    assert_eq!(line["keepers_missing"], 0, "{line}");

    let undo = server.post(
        "/api/copy/undo",
        &owner,
        &json!({"id": plan["id"]}).to_string(),
    );
    assert_eq!(undo.code, 200, "{}", String::from_utf8_lossy(&undo.body));
    assert!(root.join("Other/Empty").is_dir());
    assert!(root.join("Other/Sub/Deeper").is_dir());
    assert_eq!(std::fs::read(root.join("Other/blank.txt")).unwrap(), b"");
    assert_eq!(
        std::fs::read(root.join("Other/b.jpg")).unwrap(),
        noise(2, 3000)
    );
    assert_eq!(
        std::fs::read(root.join("Other/Sub/c.jpg")).unwrap(),
        noise(3, 2000)
    );
    assert!(
        !root.join("Other (restored)").exists(),
        "Other comes back as one folder: {:?}",
        names_below(&root)
    );
    assert_eq!(std::fs::read(root.join("Keep/blank.txt")).unwrap(), b"");
    // The Plan said so.
    assert!(
        plan["lines"]
            .to_string()
            .contains("Empty folders and empty files left in Other go to the Safe Bin too"),
        "{plan}"
    );
}

/// The same when something stays in the other folder: the empty things go one by one, and
/// what holds something stays where it is.
#[test]
fn empty_things_beside_a_file_that_stays_go_to_the_safe_bin_one_by_one_and_come_back() {
    let place = Place::new();
    place.put("New/x.jpg", &noise(5, 3000));
    place.put("New/blank.txt", b"");
    place.put("Old/x.jpg", &noise(5, 3000));
    place.put("Old/blank.txt", b"");
    place.put("Old/fresh.jpg", &noise(6, 3000));
    place.put("Old/Fresh/y.jpg", &noise(7, 3000));
    let root = place.root();
    std::fs::create_dir_all(root.join("Old/Empty/Inner")).unwrap();
    // Changed just now: the Safe Bin never takes files this new, so these two stay.
    for f in ["Old/fresh.jpg", "Old/Fresh/y.jpg"] {
        std::fs::File::options()
            .write(true)
            .open(root.join(f))
            .unwrap()
            .set_modified(std::time::SystemTime::now())
            .unwrap();
    }
    let (server, _config) = serve(
        &place,
        "data",
        "",
        "[safety]\nsnapshots='off'\nowner_name='Sam'\n",
    );
    let owner = server.login();
    server.scan(&owner);
    let keep = id_of(&server, &owner, "New");
    let other = id_of(&server, &owner, "Old");
    let plan = server
        .post(
            "/api/copy/plan",
            &owner,
            &json!({"kind": "merge", "dir": keep, "other": other}).to_string(),
        )
        .json();
    let run = server.post(
        "/api/copy/run",
        &owner,
        &json!({"id": plan["id"], "confirm": plan["button"], "typed": "MOVE"}).to_string(),
    );
    assert_eq!(run.code, 200, "{}", String::from_utf8_lossy(&run.body));
    let job = wait_job(&server, &owner, plan["id"].as_i64().unwrap());
    assert_eq!(job["state"], "done", "{job}");
    assert_eq!(
        names_below(&root.join("Old")),
        ["Fresh", "Fresh/y.jpg", "fresh.jpg"],
        "only what holds something stays"
    );
    let batch = job["batch"].as_str().unwrap().to_string();
    let in_bin = names_below(&root.join(".tidydrive-safebin").join(&batch).join("items"));
    assert!(
        in_bin.iter().any(|n| n.ends_with("/Inner")),
        "the empty folder went whole: {in_bin:?}"
    );

    let undo = server.post(
        "/api/copy/undo",
        &owner,
        &json!({"id": plan["id"]}).to_string(),
    );
    assert_eq!(undo.code, 200, "{}", String::from_utf8_lossy(&undo.body));
    assert!(root.join("Old/Empty/Inner").is_dir());
    assert_eq!(std::fs::read(root.join("Old/blank.txt")).unwrap(), b"");
    assert_eq!(
        std::fs::read(root.join("Old/x.jpg")).unwrap(),
        noise(5, 3000)
    );
}

/// A stop while the empty things a merge left go to the Safe Bin: the next start finishes it,
/// and Undo merge still brings everything back.
#[test]
fn a_merge_stopped_while_its_empty_folders_go_to_the_safe_bin_finishes_and_can_be_undone() {
    // Six files go first (six renames into the Safe Bin), then the empty folder.
    for point in ["journal_write:7", "after_rename:7", "manifest:7"] {
        let place = Place::new();
        place.put("Keep/x.txt", &noise(1, 1000));
        for i in 0..6u64 {
            place.put(&format!("Other/f{i}.bin"), &noise(100 + i, 2000));
        }
        let root = place.root();
        std::fs::create_dir_all(root.join("Other/Empty")).unwrap();
        let port = free_port();
        let (path, _config) = config_file(
            &place,
            "data",
            port,
            "",
            "[safety]\nsnapshots='off'\nowner_name='Sam'\n",
        );
        let mut server = launch(&path, port, &[("TIDYDRIVE_FAILPOINT", point.into())]);
        up(&server);
        let owner = server.login();
        server.scan(&owner);
        let keep = id_of(&server, &owner, "Keep");
        let other = id_of(&server, &owner, "Other");
        let plan = server
            .post(
                "/api/copy/plan",
                &owner,
                &json!({"kind": "merge", "dir": keep, "other": other, "days": 30}).to_string(),
            )
            .json();
        let run = server.post(
            "/api/copy/run",
            &owner,
            &json!({"id": plan["id"], "confirm": plan["button"], "typed": "MOVE"}).to_string(),
        );
        assert_eq!(run.code, 200, "{}", String::from_utf8_lossy(&run.body));
        let end = std::time::Instant::now() + Duration::from_secs(30);
        while server.child.try_wait().unwrap().is_none() {
            assert!(
                std::time::Instant::now() < end,
                "the failpoint {point} was not reached"
            );
            std::thread::sleep(Duration::from_millis(20));
        }
        drop(server);

        let server = launch(&path, port, &[]);
        up(&server);
        let owner = server.login();
        let job = wait_job(&server, &owner, plan["id"].as_i64().unwrap());
        assert_eq!(job["state"], "done", "{point}: {job}");
        assert!(!root.join("Other").exists(), "{point}");
        let undo = server.post(
            "/api/copy/undo",
            &owner,
            &json!({"id": plan["id"]}).to_string(),
        );
        assert_eq!(
            undo.code,
            200,
            "{point}: {}",
            String::from_utf8_lossy(&undo.body)
        );
        assert!(root.join("Other/Empty").is_dir(), "{point}");
        for i in 0..6u64 {
            assert_eq!(
                std::fs::read(root.join(format!("Other/f{i}.bin"))).unwrap(),
                noise(100 + i, 2000),
                "{point}"
            );
        }
        assert!(
            !root.join("Other (restored)").exists(),
            "{point}: {:?}",
            names_below(&root)
        );
    }
}

/// Stage 0 NIT: a Copy or Merge that a program from before part-files was making when it
/// stopped leaves a half-made file at the copy's own name (its journal ends with "making").
/// The new program never removes it, and says what it may be instead of "appeared".
#[test]
fn a_half_made_copy_of_an_older_program_is_named_and_never_removed() {
    let stopped = merge_stopped_at("copy_new_file:3", false);
    let root = stopped.place.root();
    // As the older program left it: the journal's last line, and a cut copy at the name.
    let journal = root
        .parent()
        .unwrap()
        .join("data/copies")
        .join(format!("{}.log", stopped.job));
    let mut text = std::fs::read_to_string(&journal).unwrap();
    assert!(text.lines().last().unwrap().contains("copying"), "{text}");
    text.push_str("{\"making\":2}\n");
    std::fs::write(&journal, text).unwrap();
    let half = &noise(102, 2002)[..700];
    stopped.place.put("Keep/f2.bin", half);
    let (server, owner) = stopped.relaunch();
    let job = wait_job(&server, &owner, stopped.job);
    assert_eq!(job["state"], "failed", "{job}");
    let message = job["message"].as_str().unwrap();
    assert!(
        message.contains("Keep/f2.bin may be a half-made copy from before the update"),
        "{message}"
    );
    assert!(message.contains("Nothing was removed"), "{message}");
    assert_eq!(std::fs::read(root.join("Keep/f2.bin")).unwrap(), half);
    for i in 0..6u64 {
        assert!(root.join(format!("Other/f{i}.bin")).exists());
    }
}

/// The scan inside a merge lists its two folders only, and no whole scan follows when the merge
/// is over: a pass puts right what the merge changed (backlog 18). What another program made
/// elsewhere waits for the next whole scan.
#[test]
fn a_merge_scans_its_two_folders_only_and_no_whole_scan_follows() {
    let place = Place::new();
    for i in 0..4u64 {
        place.put(&format!("Phones/Old/{i}.jpg"), &noise(60 + i, 4000));
    }
    place.put("Phones/New/0.jpg", &noise(60, 4000));
    place.put("Phones/New/own.jpg", &noise(70, 4000));
    place.put("Elsewhere/doc.txt", &noise(71, 3000));
    let (server, config) = serve(
        &place,
        "data",
        "",
        "[safety]\nsnapshots='off'\nowner_name='Sam'\n",
    );
    let owner = server.login();
    server.scan(&owner);
    // Made after the scan, outside both folders: only a whole scan can find it.
    place.put("Elsewhere/late.txt", &noise(72, 3000));
    let keep = id_of(&server, &owner, "Phones/Old");
    let other = id_of(&server, &owner, "Phones/New");
    let plan = server
        .post(
            "/api/copy/plan",
            &owner,
            &json!({"kind": "merge", "dir": keep, "other": other, "days": 30}).to_string(),
        )
        .json();
    let run = server.post(
        "/api/copy/run",
        &owner,
        &json!({"id": plan["id"], "confirm": plan["button"], "typed": "MOVE"}).to_string(),
    );
    assert_eq!(run.code, 200, "{}", String::from_utf8_lossy(&run.body));
    let job = wait_job(&server, &owner, plan["id"].as_i64().unwrap());
    assert_eq!(job["state"], "done", "{job}");
    assert!(place.root().join("Phones/Old/own.jpg").exists());
    assert!(!place.root().join("Phones/New").exists());

    let conn = tidydrive::db::open(&config.db_path()).unwrap();
    settled(&config);
    let runs: Vec<(Option<String>, String)> = conn
        .prepare("SELECT scope,state FROM runs ORDER BY id")
        .unwrap()
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap();
    let want =
        serde_json::to_string(&[hex::encode("Phones/New"), hex::encode("Phones/Old")]).unwrap();
    assert_eq!(
        runs,
        [(None, "done".to_string()), (Some(want), "done".to_string())]
    );
    assert!(!tidydrive::safe::reindex::scan_wanted(&conn).unwrap());
    let count = |name: &str| -> i64 {
        conn.query_row(
            "SELECT count(*) FROM files WHERE name=CAST(?1 AS BLOB) AND status='ok'",
            [name],
            |r| r.get(0),
        )
        .unwrap()
    };
    assert_eq!((count("own.jpg"), count("late.txt")), (1, 0));
    server.scan(&owner);
    assert_eq!((count("own.jpg"), count("late.txt")), (1, 1));
}

/// Every place that reads the record of scans, where a scan of some folders must not count as
/// a whole scan: the time of the last scan on Overview, in a folder's proof and in an export;
/// and where it must be told apart: Advanced, and the scan's progress. A scan that is going
/// on counts as a scan going on, and Undo merge then asks for a whole scan of its own.
#[test]
fn a_scan_of_some_folders_is_never_taken_for_a_whole_scan_by_the_pages_or_the_lists() {
    let place = Place::new();
    for i in 0..4u64 {
        place.put(&format!("Phones/Old/{i}.jpg"), &noise(80 + i, 4000));
    }
    place.put("Phones/New/0.jpg", &noise(80, 4000));
    place.put("Phones/New/own.jpg", &noise(90, 4000));
    place.put("Elsewhere/a.txt", &noise(91, 3000));
    place.put("Elsewhere too/a.txt", &noise(91, 3000));
    let (server, config) = serve(
        &place,
        "data",
        "",
        "[safety]\nsnapshots='off'\nowner_name='Sam'\n",
    );
    let owner = server.login();
    server.scan(&owner);
    let keep = id_of(&server, &owner, "Phones/Old");
    let other = id_of(&server, &owner, "Phones/New");
    let plan = server
        .post(
            "/api/copy/plan",
            &owner,
            &json!({"kind": "merge", "dir": keep, "other": other, "days": 30}).to_string(),
        )
        .json();
    let run = server.post(
        "/api/copy/run",
        &owner,
        &json!({"id": plan["id"], "confirm": plan["button"], "typed": "MOVE"}).to_string(),
    );
    assert_eq!(run.code, 200, "{}", String::from_utf8_lossy(&run.body));
    let merge = plan["id"].as_i64().unwrap();
    assert_eq!(wait_job(&server, &owner, merge)["state"], "done");
    // A whole scan after the merge.
    settled(&config);
    server.scan(&owner);
    server.wait_for(&owner, "/api/advanced/runs", |j| {
        j.as_array().is_some_and(|a| a.len() == 3) && j[0]["state"] == "done"
    });
    let runs = server.get("/api/advanced/runs", &owner).json();
    assert_eq!(
        (&runs[0]["some"], &runs[1]["some"], &runs[2]["some"]),
        (&json!(false), &json!(true), &json!(false)),
        "{runs}"
    );

    let export = |server: &Server| -> String {
        assert_eq!(server.post("/api/exports/new", &owner, "{}").code, 200);
        let jobs = server.wait_for(&owner, "/api/exports", |j| {
            j[0]["state"] == "done" || j[0]["state"] == "failed"
        });
        assert_eq!(jobs[0]["state"], "done", "{jobs}");
        let id = jobs[0]["id"].as_i64().unwrap();
        server
            .get(&format!("/api/exports/{id}/json"), &owner)
            .json()["scanFinished"]
            .as_str()
            .unwrap()
            .to_string()
    };
    let last = |server: &Server| server.get("/api/home", &owner).json()["lastScan"].clone();
    let proof = |server: &Server| {
        let dir = id_of(server, &owner, "Elsewhere");
        server.get(&format!("/api/tree/{dir}/proof"), &owner).json()["scanAt"].clone()
    };
    let (last_whole, proof_whole, export_whole) = (last(&server), proof(&server), export(&server));
    assert!(last_whole.is_i64() && proof_whole.is_i64());

    // A scan of two folders, finished two hours later.
    let conn = tidydrive::db::open(&config.db_path()).unwrap();
    let folders = [b"Elsewhere".to_vec(), b"Elsewhere too".to_vec()];
    let some = tidydrive::scan::begin_scoped(&conn, &config, &folders)
        .unwrap()
        .unwrap();
    tidydrive::scan::run(
        tidydrive::db::open(&config.db_path()).unwrap(),
        &config,
        &place.gate(&config),
        some,
    )
    .unwrap();
    conn.execute("UPDATE runs SET finished=finished+7200 WHERE id=?1", [some])
        .unwrap();
    assert_eq!(last(&server), last_whole, "Overview");
    assert_eq!(proof(&server), proof_whole, "a folder's proof");
    assert_eq!(export(&server), export_whole, "the lists of an export");
    assert_eq!(
        server.get("/api/advanced/runs", &owner).json()[0]["some"],
        true
    );
    let progress = server.get("/api/progress", &owner).json();
    assert_eq!(
        (&progress["state"], &progress["some"]),
        (&json!("done"), &json!(true))
    );

    // One that is going on: it is a scan going on.
    let going = tidydrive::scan::begin_scoped(&conn, &config, &folders)
        .unwrap()
        .unwrap();
    let progress = server.get("/api/progress", &owner).json();
    assert_eq!(
        (&progress["state"], &progress["some"]),
        (&json!("running"), &json!(true))
    );
    assert_eq!(server.post("/api/scan/start", &owner, "{}").code, 409);
    assert_eq!(server.post("/api/exports/new", &owner, "{}").code, 409);
    // Undo merge while it goes on: that scan lists other folders, so a whole scan is owed.
    assert!(!tidydrive::safe::reindex::scan_wanted(&conn).unwrap());
    let undo = server.post("/api/copy/undo", &owner, &json!({"id": merge}).to_string());
    assert_eq!(undo.code, 200, "{}", String::from_utf8_lossy(&undo.body));
    assert!(place.root().join("Phones/New/own.jpg").exists());
    assert!(tidydrive::safe::reindex::scan_wanted(&conn).unwrap());
    let owed = conn
        .query_row(
            "SELECT count(*) FROM whole_owed WHERE why=?1",
            [tidydrive::scan::owed::DURING_SCAN],
            |r| r.get::<_, i64>(0),
        )
        .unwrap();
    assert_eq!(owed, 1, "a whole scan, not only the pass");
    conn.execute("UPDATE runs SET state='failed' WHERE id=?1", [going])
        .unwrap();
}

/// Planning P5-2 (T8 part 6): a copy job's end is two steps, its one History line and the row
/// marked ended. The program stopped dead before the first or between the two, then started
/// again: the job ends done with exactly one History line, and Undo merge works from it.
#[test]
fn a_merge_stopped_at_its_end_has_one_history_line_after_the_restart_and_can_be_undone() {
    for point in ["copy_end_first:1", "copy_end_between:1"] {
        let stopped = merge_stopped_at(point, false);
        let root = stopped.place.root();
        let (server, owner) = stopped.relaunch();
        let job = wait_job(&server, &owner, stopped.job);
        assert_eq!(job["state"], "done", "{point}: {job}");
        let lines = server.get("/api/history", &owner).json()["lines"]
            .as_array()
            .unwrap()
            .clone();
        let merged: Vec<&Value> = lines
            .iter()
            .filter(|l| l["kind"] == "merged" && l["detail"]["job"] == stopped.job)
            .collect();
        assert_eq!(merged.len(), 1, "{point}: one History line: {lines:?}");
        assert_eq!(merged[0]["open"], true, "{point}: Undo merge is offered");
        assert_eq!(
            merged[0]["text"], job["message"],
            "{point}: the row says what the line says"
        );
        let undo = server.post(
            "/api/copy/undo",
            &owner,
            &json!({"id": stopped.job}).to_string(),
        );
        assert_eq!(
            undo.code,
            200,
            "{point}: {}",
            String::from_utf8_lossy(&undo.body)
        );
        assert!(root.join("Keep/x.txt").exists(), "{point}");
        for i in 0..6u64 {
            assert!(root.join(format!("Other/f{i}.bin")).exists(), "{point}");
        }
    }
}

/// The rename at the end of a merge goes through the same record as every other rename: when the
/// index cannot follow it, that is written down and a whole scan is owed (ruling CK, A5).
#[test]
fn a5_a_merge_rename_the_index_could_not_follow_is_written_down() {
    let place = Place::new();
    for i in 0..3u64 {
        place.put(&format!("Phones/One/{i}.jpg"), &noise(30 + i, 4000));
    }
    place.put("Phones/Two/new.jpg", &noise(40, 3500));
    let (server, config) = serve_env(
        &place,
        "data",
        "",
        "[safety]\nsnapshots='off'\nowner_name='Sam'\n",
        &[("TIDYDRIVE_FAILSTEP", "index_follow:1".into())],
    );
    let owner = server.login();
    server.scan(&owner);
    let conn = tidydrive::db::open(&config.db_path()).unwrap();
    // The record is let go after the whole scan that follows the merge: kept here to be read.
    conn.execute_batch(
        "CREATE TABLE seen_missed(what TEXT);
         CREATE TRIGGER keep_missed AFTER INSERT ON index_missed
         BEGIN INSERT INTO seen_missed VALUES(new.what); END;",
    )
    .unwrap();
    let plan = server
        .post(
            "/api/copy/plan",
            &owner,
            &json!({"kind": "merge", "dir": id_of(&server, &owner, "Phones/One"),
                "other": id_of(&server, &owner, "Phones/Two"), "name": "Both", "days": 30})
            .to_string(),
        )
        .json();
    let run = json!({"id": plan["id"], "confirm": plan["button"], "typed": "MOVE"});
    let go = server.post("/api/copy/run", &owner, &run.to_string());
    assert_eq!(go.code, 200, "{}", String::from_utf8_lossy(&go.body));
    wait_job(&server, &owner, plan["id"].as_i64().unwrap());
    assert!(place.root().join("Phones/Both/new.jpg").exists());
    let said: Vec<String> = conn
        .prepare("SELECT what FROM seen_missed")
        .unwrap()
        .query_map([], |r| r.get(0))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap();
    assert_eq!(said, ["merge_rename"]);
}

/// A merge of two folders that is done, with the scans after it: Keep (a Main folder) is Both now.
fn merge_done(root: &str) -> (Place, Server, tidydrive::config::Config, String, i64) {
    merge_done_env(root, &[])
}

fn merge_done_env(
    root: &str,
    env: &[(&'static str, String)],
) -> (Place, Server, tidydrive::config::Config, String, i64) {
    let (place, server, config, owner, id, job) = merge_ended(root, env);
    assert_eq!(job["renamed"], "Both", "{job}");
    settled(&config);
    (place, server, config, owner, id)
}

fn merge_ended(
    root: &str,
    env: &[(&'static str, String)],
) -> (Place, Server, tidydrive::config::Config, String, i64, Value) {
    let place = Place::new();
    place.put("Keep/x.txt", &noise(1, 1000));
    place.put("Keep/Secret/s.txt", &noise(2, 1500));
    for i in 0..3u64 {
        place.put(&format!("Other/f{i}.bin"), &noise(100 + i, 2000));
    }
    let (server, config) = serve_root(
        &place,
        root,
        "[safety]\nsnapshots='off'\nowner_name='Sam'\n",
        env,
    );
    let owner = server.login();
    server.scan(&owner);
    let keep = id_of(&server, &owner, "Keep");
    let set = server.post(
        "/api/main/set",
        &owner,
        &json!({"dir": keep, "main": true}).to_string(),
    );
    assert_eq!(set.code, 200);
    let plan = server
        .post(
            "/api/copy/plan",
            &owner,
            &json!({"kind": "merge", "dir": keep, "other": id_of(&server, &owner, "Other"),
                "name": "Both", "days": 30})
            .to_string(),
        )
        .json();
    let run = json!({"id": plan["id"], "confirm": plan["button"], "typed": "MOVE"});
    let go = server.post("/api/copy/run", &owner, &run.to_string());
    assert_eq!(go.code, 200, "{}", String::from_utf8_lossy(&go.body));
    let id = plan["id"].as_i64().unwrap();
    let job = wait_job(&server, &owner, id);
    (place, server, config, owner, id, job)
}

/// Undo merge while the index still has a row of the old name (a scan that began before the
/// merge's rename and listed the folder under it): the folder is renamed back on the disk
/// first, so what follows must not stop half way. The row is left to the whole scan.
#[test]
fn a5_undo_merge_goes_on_when_the_index_still_has_the_old_name() {
    let (place, server, config, owner, id) = merge_done("");
    let root = place.root();
    let conn = tidydrive::db::open(&config.db_path()).unwrap();
    conn.execute(
        "INSERT INTO dirs(root_id,parent_id,depth,name,generation)
         SELECT root_id,parent_id,depth,CAST('Keep' AS BLOB),generation FROM dirs
          WHERE name=CAST('Both' AS BLOB)",
        [],
    )
    .unwrap();
    let undo = server.post("/api/copy/undo", &owner, &json!({"id": id}).to_string());
    assert_eq!(undo.code, 200, "{}", String::from_utf8_lossy(&undo.body));
    assert!(root.join("Keep/x.txt").exists());
    assert!(!root.join("Both").exists());
    for i in 0..3u64 {
        assert!(root.join(format!("Other/f{i}.bin")).exists());
    }
    // The Main folder label went back with the folder, and the scan puts the index right.
    settled(&config);
    let mains = server.get("/api/copy/mains", &owner).json();
    assert_eq!(mains[0]["path"], "Keep", "{mains}");
    let tree = server.get("/api/tree/0", &owner).json();
    let names: Vec<&str> = tree["children"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| c["name"].as_str().unwrap())
        .collect();
    assert_eq!(names, ["Keep", "Other"], "{tree}");
}

/// The same when the index edit fails outright: the files come back all the same, the answer
/// says that the marks could not follow, and a whole scan puts the index right.
#[test]
fn a5_undo_merge_goes_on_when_the_index_edit_fails_and_says_so() {
    let (place, server, config, owner, id) = merge_done("");
    let root = place.root();
    let conn = tidydrive::db::open(&config.db_path()).unwrap();
    conn.execute_batch(
        "CREATE TRIGGER no_edit BEFORE UPDATE OF name ON dirs
         BEGIN SELECT RAISE(ABORT, 'a test made the index edit fail'); END;",
    )
    .unwrap();
    let undo = server.post("/api/copy/undo", &owner, &json!({"id": id}).to_string());
    assert_eq!(undo.code, 200, "{}", String::from_utf8_lossy(&undo.body));
    let text = undo.json()["text"].as_str().unwrap().to_string();
    assert!(
        text.contains("Check Protected, Main folders, Leave alone and People."),
        "{text}"
    );
    assert!(root.join("Keep/x.txt").exists());
    for i in 0..3u64 {
        assert!(root.join(format!("Other/f{i}.bin")).exists());
    }
    let owed: i64 = conn
        .query_row(
            "SELECT count(*) FROM whole_owed WHERE why=?1",
            [tidydrive::scan::owed::NOT_FOLLOWED],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(owed, 1, "a whole scan, not only the pass");
    settled(&config);
}

/// The same when the files cannot come back after it: the answer says both.
#[test]
fn a5_undo_merge_says_the_marks_did_not_follow_when_the_files_cannot_come_back_either() {
    let (place, server, config, owner, id) = merge_done("");
    let conn = tidydrive::db::open(&config.db_path()).unwrap();
    conn.execute_batch(
        "CREATE TRIGGER no_edit BEFORE UPDATE OF name ON dirs
         BEGIN SELECT RAISE(ABORT, 'a test made the index edit fail'); END;",
    )
    .unwrap();
    let batch: String = conn
        .query_row(
            "SELECT json_extract(result,'$.batch') FROM copy_jobs WHERE id=?1",
            [id],
            |r| r.get(0),
        )
        .unwrap();
    // The batch's folder is taken away by hand.
    let bin = place
        .root()
        .join(std::str::from_utf8(tidydrive::safe::BIN).unwrap());
    std::fs::rename(bin.join(&batch), place.dir.path().join("away")).unwrap();
    let undo = server.post("/api/copy/undo", &owner, &json!({"id": id}).to_string());
    let text = String::from_utf8_lossy(&undo.body).into_owned();
    assert_ne!(undo.code, 200, "{text}");
    assert!(
        text.contains("That batch is not in the Safe Bin."),
        "{text}"
    );
    assert!(
        text.contains("Check Protected, Main folders, Leave alone and People."),
        "{text}"
    );
}

/// When the index cannot follow the old name, its rows keep the merge's name until the whole
/// scan: a hidden folder inside stays hidden there too (security review of the safety update,
/// round 3, MUST 1).
#[test]
fn a5_undo_merge_keeps_a_hidden_folder_hidden_until_the_scan_has_ended() {
    let (place, server, config, owner, id) = merge_done("hidden_prefixes=['Keep/Secret']");
    let viewer = server.person(&owner, "Tara", "viewer", &[]);
    let sees = |path: &str| -> Vec<String> {
        let mut tree = server.get("/api/tree/0", &viewer).json();
        for name in path.split('/').filter(|n| !n.is_empty()) {
            let id = child(&tree, name)["id"].as_i64().unwrap();
            tree = server.get(&format!("/api/tree/{id}"), &viewer).json();
        }
        tree["children"]
            .as_array()
            .unwrap()
            .iter()
            .map(|c| c["name"].as_str().unwrap().to_string())
            .collect()
    };
    assert_eq!(sees("Both"), Vec::<String>::new(), "after the merge");
    // A row of the name Keep: a folder made by another computer, and taken away after the scan.
    std::fs::create_dir(place.root().join("Keep")).unwrap();
    server.scan(&owner);
    settled(&config);
    std::fs::remove_dir(place.root().join("Keep")).unwrap();
    // The scan after the Undo waits, so that the rows of before are what the pages show.
    assert_eq!(server.post("/api/pause", &owner, "{}").code, 200);
    let undo = server.post("/api/copy/undo", &owner, &json!({"id": id}).to_string());
    assert_eq!(undo.code, 200, "{}", String::from_utf8_lossy(&undo.body));
    assert_eq!(sees("Both"), Vec::<String>::new(), "before the scan");
    // After it: nothing of Secret at its own place, and nothing more is kept hidden.
    assert_eq!(server.post("/api/resume", &owner, "{}").code, 200);
    settled(&config);
    assert_eq!(sees(""), ["Keep", "Other"]);
    assert_eq!(sees("Keep"), Vec::<String>::new(), "after the pass");
    // What was kept hidden besides the settings file goes with the next whole scan.
    server.scan_when_free(&owner);
    let conn = tidydrive::db::open(&config.db_path()).unwrap();
    let list: String = conn
        .query_row("SELECT hidden_prefixes FROM roots", [], |r| r.get(0))
        .unwrap();
    assert_eq!(list, r#"["Keep/Secret"]"#);
}

/// The same for any rename or move whose row stays behind: the place a hidden folder was taken
/// to stays hidden under the row's old name as well, and it goes along when a folder above that
/// row is renamed later.
#[test]
fn a5_a_rename_the_index_could_not_follow_keeps_the_old_hidden_place() {
    let (place, server, config, owner, _) = merge_done("hidden_prefixes=['Keep/Secret']");
    std::fs::create_dir(place.root().join("Third")).unwrap();
    server.scan(&owner);
    settled(&config);
    std::fs::remove_dir(place.root().join("Third")).unwrap();
    let conn = tidydrive::db::open(&config.db_path()).unwrap();
    let hidden = || tidydrive::db::hidden_now(&conn, &config.root.hidden_prefixes).unwrap();
    assert_eq!(hidden(), ["Keep/Secret", "Both/Secret"]);
    let renamed = |from: &str, to: &str| {
        let (from, to) = (from.as_bytes(), to.as_bytes());
        tidydrive::safe::reindex::renamed(&conn, &config, from, to, None, None).unwrap()
    };
    // A row of the last scan holds the new name.
    assert!(!renamed("Both", "Third"));
    let now = hidden();
    assert!(now.contains(&"Third/Secret".to_string()), "{now:?}");
    assert!(now.contains(&"Both/Secret".to_string()), "{now:?}");
    // The row still called Both gets another name: its hidden place goes with it.
    assert!(renamed("Both", "Fourth"));
    let now = hidden();
    assert!(now.contains(&"Fourth/Secret".to_string()), "{now:?}");
}

/// Two disk errors in a row at the rename at the end of a merge: it was done, the disk did not
/// confirm it, and then does not answer where the folder is. The hidden folder inside stays
/// hidden under the name it has (security review of the no-rescan work, round 3; ruling CT).
#[test]
fn a_merge_rename_the_disk_says_nothing_of_keeps_hidden_folders_hidden() {
    let fail = "merge_rename_sync:1,look_after:1+".to_string();
    let env = [("TIDYDRIVE_FAILSTEP", fail)];
    let (place, server, config, owner, _, job) =
        merge_ended("hidden_prefixes=['Keep/Secret']", &env);
    assert!(
        place.root().join("Both/Secret/s.txt").exists(),
        "the rename was done: {job}"
    );
    settled(&config);
    let viewer = server.person(&owner, "Tara", "viewer", &[]);
    for after in ["the pass", "a whole scan"] {
        let got = server.get("/api/search?q=s.txt", &viewer);
        assert_eq!(got.code, 200);
        assert!(
            !String::from_utf8_lossy(&got.body).contains("s.txt"),
            "shown after {after}"
        );
        server.scan_when_free(&owner);
    }
    let conn = tidydrive::db::open(&config.db_path()).unwrap();
    let hidden = tidydrive::db::hidden_now(&conn, &config.root.hidden_prefixes).unwrap();
    assert!(hidden.contains(&"Both/Secret".to_string()), "{hidden:?}");
}

/// The rename at the end of a merge, or of its Undo, was done, but the disk did not confirm it
/// (a folder sync failed after it): it is said and followed as done, and a hidden folder inside
/// stays hidden under the name it has now (security review of the no-rescan work, round 2).
#[test]
fn a_merge_rename_whose_sync_failed_is_done_and_keeps_hidden_folders_hidden() {
    for step in ["merge_rename_sync", "merge_undo_rename_sync"] {
        let undo = step == "merge_undo_rename_sync";
        // `merge_done` asserts that the job says "renamed".
        let (place, server, config, owner, id) = merge_done_env(
            "hidden_prefixes=['Keep/Secret']",
            &[("TIDYDRIVE_FAILSTEP", format!("{step}:1"))],
        );
        let viewer = server.person(&owner, "Tara", "viewer", &[]);
        let now = if undo {
            let r = server.post("/api/copy/undo", &owner, &json!({"id": id}).to_string());
            assert_eq!(r.code, 200, "{}", String::from_utf8_lossy(&r.body));
            settled(&config);
            "Keep"
        } else {
            "Both"
        };
        assert!(
            place.root().join(now).join("Secret/s.txt").exists(),
            "{step}"
        );
        for after in ["the pass", "a whole scan"] {
            let got = server.get("/api/search?q=s.txt", &viewer);
            assert_eq!(got.code, 200);
            assert!(
                !String::from_utf8_lossy(&got.body).contains("s.txt"),
                "{step}: shown after {after}"
            );
            server.scan_when_free(&owner);
        }
        let conn = tidydrive::db::open(&config.db_path()).unwrap();
        let hidden = tidydrive::db::hidden_now(&conn, &config.root.hidden_prefixes).unwrap();
        assert!(
            hidden.contains(&format!("{now}/Secret")),
            "{step}: {hidden:?}"
        );
    }
}

/// Undo merge writes its line first. The program stopped dead before the merge's row said that
/// it is undone: the next start says it from the line, and it cannot be undone twice.
#[test]
fn an_undo_merge_cut_after_its_line_is_undone_after_the_restart() {
    let point = ("TIDYDRIVE_FAILPOINT", "merge_undone_between:1".to_string());
    let (place, mut server, config, owner, id) = merge_done_env("", &[point]);
    let body = json!({"id": id}).to_string();
    let host = server.host();
    let mut s = std::net::TcpStream::connect(("127.0.0.1", server.port)).unwrap();
    use std::io::Write;
    write!(
        s,
        "POST /api/copy/undo HTTP/1.1\r\nHost: {host}\r\nOrigin: http://{host}\r\nX-TidyDrive: 1\r\nCookie: {owner}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    )
    .unwrap();
    let end = std::time::Instant::now() + Duration::from_secs(30);
    while server.child.try_wait().unwrap().is_none() {
        assert!(
            std::time::Instant::now() < end,
            "the failpoint was not reached"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
    let port = server.port;
    drop(server);
    let server = launch(&place.dir.path().join("data.toml"), port, &[]);
    up(&server);
    let owner = server.login();
    let conn = tidydrive::db::open(&config.db_path()).unwrap();
    let lines: i64 = conn
        .query_row(
            "SELECT count(*) FROM history WHERE kind='merge_undone'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(lines, 1, "one line says that it was undone");
    let undone: Option<i64> = conn
        .query_row(
            "SELECT json_extract(result,'$.undone') FROM copy_jobs WHERE id=?1",
            [id],
            |r| r.get(0),
        )
        .unwrap();
    assert!(undone.is_some(), "the merge's row says it too");
    let again = server.post("/api/copy/undo", &owner, &body);
    assert_eq!(again.code, 409, "{}", String::from_utf8_lossy(&again.body));
}
