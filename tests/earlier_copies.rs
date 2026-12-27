//! Earlier copies of a drive (backlog 19 items 3 and 4): every finished copy is listed, not only
//! the newest, also with the drive unplugged; and a copy's folder is found again after a rename or
//! a move, by TidyDrive itself or by the owner's word with the folder's own proof.

mod common;
#[path = "common/drives.rs"]
mod drive_kit;
#[path = "common/safe.rs"]
mod fix;
#[path = "common/server.rs"]
mod running;

use common::*;
use drive_kit::*;
use fix::safety_extra;
use running::*;
use serde_json::{Value, json};
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};

const KEY: &str = "7e57d71e_fde44e5888ba";
const LIST: &str = "/api/drives/copy/earlier";

struct Bench {
    place: Place,
    server: Server,
    config: tidydrive::config::Config,
    owner: String,
    helper: FakeDrives,
    drive: PathBuf,
}

fn text(r: &Reply) -> String {
    String::from_utf8_lossy(&r.body).into_owned()
}

fn ino(p: &Path) -> u64 {
    std::fs::symlink_metadata(p).unwrap().ino()
}

/// The Archive has Photos/a.jpg and an old pair; the drive has a.jpg and a new file.
fn bench() -> Bench {
    bench_with(&[])
}

fn bench_with(more: &[(&str, String)]) -> Bench {
    let place = Place::new();
    place.put("Photos/a.jpg", &noise(1, 4000));
    place.put("Old/0.jpg", &noise(2, 4000));
    place.put("Trips/Trip 2019/x.jpg", &noise(9, 4100));
    place.put("Kids/Asha/Album/y.jpg", &noise(8, 4200));
    place.put("Kids/Asha/Album/a.jpg", &noise(1, 4000));
    let drives = place.dir.path().join("drives");
    let drive = drives.join("Test Drive (7E57D71E)");
    put_on(&drive, "DCIM/a.jpg", &noise(1, 4000));
    put_on(&drive, "DCIM/new.jpg", &noise(3, 5000));
    let socket = place.dir.path().join("drives.sock");
    let helper = fake_drives(&socket, vec![test_part(&drive, "mounted-ro", "ext4")]);
    let mut env = vec![("TIDYDRIVE_FAKE_MOUNT", drive.display().to_string())];
    env.extend(more.iter().cloned());
    let (server, config) = serve_root(
        &place,
        "hidden_prefixes=['Owner/Private']\n",
        &format!(
            "{}[drives]\nsocket='{}'\nroot='{}'\n",
            safety_extra(""),
            socket.display(),
            drives.display()
        ),
        &env,
    );
    let owner = server.login();
    server.scan(&owner);
    Bench {
        place,
        server,
        config,
        owner,
        helper,
        drive,
    }
}

impl Bench {
    fn index(&self) -> rusqlite::Connection {
        tidydrive::db::open(&self.config.db_path()).unwrap()
    }
    fn at(&self, rel: &str) -> PathBuf {
        self.place.root().join(rel)
    }
    fn dir(&self, path: &str) -> i64 {
        let conn = self.index();
        let root: i64 = conn
            .query_row("SELECT id FROM roots", [], |r| r.get(0))
            .unwrap();
        tidydrive::db::dir_at(&conn, root, path.as_bytes())
            .unwrap()
            .unwrap_or_else(|| panic!("{path} is not in the index"))
    }
    fn settled(&self) {
        self.server
            .wait_for(&self.owner, "/api/progress", |p| p["state"] == "done");
    }
    /// A copy with the files the Archive has left out: its id and its folder.
    fn copy(&self, cookie: &str, extra: Value) -> (i64, String) {
        let mut ask = json!({"part": KEY, "names": false});
        for (k, v) in extra.as_object().unwrap() {
            ask[k] = v.clone();
        }
        let plan = self
            .server
            .post("/api/drives/plan", cookie, &ask.to_string());
        assert_eq!(plan.code, 200, "{}", text(&plan));
        let id = plan.json()["id"].as_i64().unwrap();
        let go = self
            .server
            .post("/api/drives/copy", cookie, &json!({"id": id}).to_string());
        assert_eq!(go.code, 200, "{}", text(&go));
        let job = wait_copy(&self.server, cookie, id);
        assert_eq!(job["state"], "done", "{job}");
        self.settled();
        (id, job["target"].as_str().unwrap().to_string())
    }
    fn list(&self, cookie: &str) -> Vec<Value> {
        let r = self.server.get(LIST, cookie);
        assert_eq!(r.code, 200, "{}", text(&r));
        r.json()["copies"].as_array().unwrap().clone()
    }
    fn one(&self, cookie: &str, id: i64) -> Value {
        self.list(cookie)
            .into_iter()
            .find(|c| c["id"] == id)
            .unwrap_or_else(|| panic!("copy {id} is not listed"))
    }
    fn ask_names(&self, cookie: &str, id: i64) -> Reply {
        self.server
            .post(&format!("/api/drives/copy/{id}/names"), cookie, "{}")
    }
    /// The job of second names, to its end.
    fn names(&self, cookie: &str, id: i64) -> Value {
        let r = self.ask_names(cookie, id);
        assert_eq!(r.code, 200, "{}", text(&r));
        let done = wait_copy(&self.server, cookie, r.json()["id"].as_i64().unwrap());
        self.settled();
        done
    }
}

/// Item 3: a second copy of a drive no longer hides the first one, and the drive need not be
/// plugged in for either.
#[test]
fn every_earlier_copy_is_listed_and_can_show_its_left_out_files() {
    let b = bench();
    let (first, at) = b.copy(&b.owner, json!({}));
    put_on(&b.drive, "DCIM/newer.jpg", &noise(4, 5100));
    let trip = b.dir("Trips/Trip 2019");
    let (second, _) = b.copy(&b.owner, json!({"into": {"dir": trip}}));
    // The Drives page alone knows the newest only.
    let page = part_of(&b.server.get("/api/drives", &b.owner).json());
    assert_eq!(page["copy"]["id"], second, "{page}");
    // Unplugged: still listed.
    *b.helper.drives.lock().unwrap() = json!([]);
    let all = b.list(&b.owner);
    assert_eq!(
        all.iter().map(|c| c["id"].clone()).collect::<Vec<_>>(),
        [json!(second), json!(first)]
    );
    let (new, old) = (&all[0], &all[1]);
    assert_eq!(
        (&new["newest"], &old["newest"]),
        (&json!(true), &json!(false))
    );
    assert_eq!(old["drive"], KEY, "{old}");
    assert_eq!(old["label"], "Test Drive", "{old}");
    assert_eq!(old["target"], at.as_str(), "{old}");
    assert!(old["finished"].is_i64(), "{old}");
    assert_eq!(old["leftOut"], 1, "{old}");
    assert_eq!(old["mayShow"], true, "{old}");
    // A picked folder's lists are kept by TidyDrive; the other's are in its own folder.
    assert_eq!(old["lists"], json!([]), "{old}");
    assert_eq!(new["lists"], json!(["copied", "skipped"]), "{new}");
    let done = b.names(&b.owner, first);
    assert_eq!(done["state"], "done", "{done}");
    assert_eq!(
        ino(&b.at(&at).join("DCIM/a.jpg")),
        ino(&b.at("Photos/a.jpg"))
    );
    let old = b.one(&b.owner, first);
    assert_eq!(
        (&old["leftOut"], &old["mayShow"], &old["job"]),
        (&json!(0), &json!(false), &Value::Null),
        "{old}"
    );
}

/// The role table of the route: the owner sees every copy and who made it; family only their
/// own; a viewer of either kind nothing.
#[test]
fn earlier_copies_by_role() {
    let b = bench();
    let asha = b.server.person(&b.owner, "Asha", "family", &["Kids/Asha"]);
    let ravi = b.server.person(&b.owner, "Ravi", "family", &["Kids/Ravi"]);
    let all = b.server.person(&b.owner, "Tara", "viewer", &[]);
    let some = b.server.person(&b.owner, "Neha", "viewer", &["Photos"]);
    let (owners, _) = b.copy(&b.owner, json!({}));
    let (hers, _) = b.copy(&asha, json!({}));
    let ids = |who: &str| -> Vec<i64> {
        b.list(who)
            .iter()
            .map(|c| c["id"].as_i64().unwrap())
            .collect()
    };
    assert_eq!(ids(&b.owner), [hers, owners]);
    assert_eq!(ids(&asha), [hers]);
    assert_eq!(b.one(&b.owner, hers)["madeBy"], "Asha");
    assert_eq!(b.one(&asha, hers)["madeBy"], Value::Null);
    assert_eq!(b.one(&asha, hers)["newest"], true);
    assert!(ids(&ravi).is_empty());
    for v in [&all, &some] {
        assert_eq!(b.server.get(LIST, v).code, 403);
    }
    // Her folder is not hers any more: its place is not named to her.
    b.index()
        .execute(
            "UPDATE people SET folders='[\"Kids/Ravi\"]' WHERE name='Asha'",
            [],
        )
        .unwrap();
    let c = b.one(&asha, hers);
    assert_eq!(c["target"], "outside your folders", "{c}");
    assert!(!c.to_string().contains("Kids"), "{c}");
}

// ---- Item 4: the folder of a copy that was renamed or moved ----

const GONE: &str = "not there any more";

fn rel(path: &str) -> Value {
    json!({"place": "archive", "rel": hex_of(path.as_bytes())})
}

impl Bench {
    /// A Plan of `/api/files` and its run, to its end.
    fn files(&self, ask: Value) {
        let plan = self
            .server
            .post("/api/files/plan", &self.owner, &ask.to_string());
        assert_eq!(plan.code, 200, "{}", text(&plan));
        let plan = plan.json();
        let ran = self.server.post(
            "/api/files/run",
            &self.owner,
            &json!({"id": plan["id"], "confirm": plan["button"]}).to_string(),
        );
        assert_eq!(ran.code, 200, "{plan} {}", text(&ran));
        self.quiet();
    }
    fn rename(&self, path: &str, name: &str) {
        self.files(
            json!({"action": "rename", "things": [rel(path)], "name": hex_of(name.as_bytes())}),
        );
    }
    fn undo_last(&self, kind: &str) {
        let seq: i64 = self
            .index()
            .query_row("SELECT max(seq) FROM history WHERE kind=?1", [kind], |r| {
                r.get(0)
            })
            .unwrap();
        let r = self.server.post(
            "/api/files/undo",
            &self.owner,
            &json!({"seq": seq}).to_string(),
        );
        assert_eq!(r.code, 200, "{}", text(&r));
        self.quiet();
    }
    /// No job of files waits or runs, and the pass over the changed folders is over.
    fn quiet(&self) {
        let end = std::time::Instant::now() + std::time::Duration::from_secs(20);
        loop {
            let busy: i64 = self
                .index()
                .query_row(
                    "SELECT count(*) FROM file_jobs WHERE state IN ('waiting','running','stopping')",
                    [],
                    |r| r.get(0),
                )
                .unwrap();
            if busy == 0 {
                break;
            }
            assert!(std::time::Instant::now() < end, "a job of files never ends");
            std::thread::sleep(std::time::Duration::from_millis(30));
        }
        self.settled();
    }
    fn here(&self, cookie: &str, id: i64, dir: i64) -> Reply {
        self.server.post(
            &format!("/api/drives/copy/{id}/here"),
            cookie,
            &json!({"dir": dir}).to_string(),
        )
    }
    /// As a copy made before its folders were written down (before 3a).
    fn before_the_record(&self, id: i64) {
        let conn = self.index();
        for t in ["drive_copy_folders", "drive_copy_made"] {
            conn.execute(&format!("DELETE FROM {t} WHERE copy=?1"), [id])
                .unwrap();
        }
    }
    /// The copy is known to be in `at`, and its left-out file can be shown there.
    fn works_at(&self, id: i64, at: &str) {
        let c = self.one(&self.owner, id);
        assert_eq!(c["target"], at, "{c}");
        assert_eq!(c["folderGone"], false, "{c}");
        let words = format!(" into {};", at.replace('/', " > "));
        assert!(c["message"].as_str().unwrap().contains(&words), "{c}");
        let done = self.names(&self.owner, id);
        assert_eq!(done["state"], "done", "{done}");
        assert_eq!(
            ino(&self.at(at).join("DCIM/a.jpg")),
            ino(&self.at("Photos/a.jpg"))
        );
    }
    fn rename_outside(&self, from: &str, to: &str) {
        std::fs::rename(self.at(from), self.at(to)).unwrap();
        self.server.scan_when_free(&self.owner);
    }
    fn refused(&self, r: &Reply, code: u16, words: &str) {
        assert_eq!(r.code, code, "{}", text(r));
        assert!(text(r).contains(words), "{}", text(r));
    }
}

/// TidyDrive's own Rename and Move, of the copy's folder and of one above it, one at a time, many
/// at once, and their Undo: the copy's place follows every time, with and without a record.
#[test]
fn a_copy_s_place_follows_tidydrive_s_own_renames_and_moves() {
    for recorded in [true, false] {
        let b = bench();
        let (id, at) = b.copy(&b.owner, json!({}));
        if !recorded {
            b.before_the_record(id);
        }
        let day = at.rsplit('/').next().unwrap().to_string();
        let is = |want: &str| {
            let c = b.one(&b.owner, id);
            assert_eq!(
                (&c["target"], &c["folderGone"]),
                (&json!(want), &json!(false)),
                "{c}"
            );
        };
        // The folder itself; Undo; a folder above it.
        b.rename(&at, "Phone copy");
        is("Drives/Test Drive/Phone copy");
        b.undo_last("renamed_to");
        is(&at);
        b.rename("Drives/Test Drive", "Cam");
        is(&format!("Drives/Cam/{day}"));
        // Moved, and moved back.
        b.files(json!({"action": "move", "things": [rel(&format!("Drives/Cam/{day}"))], "to": rel("Trips")}));
        is(&format!("Trips/{day}"));
        b.undo_last("moved_to");
        is(&format!("Drives/Cam/{day}"));
        // Many at once.
        b.files(
            json!({"action": "rename_many", "things": [rel("Drives"), rel("Old")],
            "names": [hex_of(b"Spare"), hex_of(b"Keep")]}),
        );
        is(&format!("Spare/Cam/{day}"));
        b.works_at(id, &format!("Spare/Cam/{day}"));
    }
}

/// Killed with the rename done on the disk and the index not told yet: the next start tells it,
/// and the copy's place with it.
#[test]
fn a_cut_in_a_rename_leaves_the_copy_s_place_right_after_the_next_start() {
    let mut b = bench_with(&[("TIDYDRIVE_FAILPOINT", "files_did:1".into())]);
    let (id, at) = b.copy(&b.owner, json!({}));
    let plan = b
        .server
        .post(
            "/api/files/plan",
            &b.owner,
            &json!({"action": "rename", "things": [rel("Drives/Test Drive")], "name": hex_of(b"Cam")}).to_string(),
        )
        .json();
    // The program is killed in the middle, so no answer comes.
    let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        b.server.post(
            "/api/files/run",
            &b.owner,
            &json!({"id": plan["id"], "confirm": plan["button"]}).to_string(),
        )
    }));
    let _ = b.server.child.wait();
    let now = at.replace("Test Drive", "Cam");
    assert!(
        b.at(&now).is_dir() && !b.at(&at).exists(),
        "the disk was changed"
    );
    let kept = |b: &Bench| -> Vec<u8> {
        b.index()
            .query_row("SELECT target FROM drive_copies WHERE id=?1", [id], |r| {
                r.get(0)
            })
            .unwrap()
    };
    assert_eq!(kept(&b), at.as_bytes(), "the index was not told yet");
    let port = b.server.port;
    b.server = launch(
        &b.place.dir.path().join("data.toml"),
        port,
        &[("TIDYDRIVE_FAKE_MOUNT", b.drive.display().to_string())],
    );
    let end = std::time::Instant::now() + std::time::Duration::from_secs(20);
    while std::net::TcpStream::connect(("127.0.0.1", port)).is_err() {
        assert!(std::time::Instant::now() < end, "the server did not start");
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    b.owner = b.server.login();
    b.quiet();
    assert_eq!(kept(&b), now.as_bytes());
    b.works_at(id, &now);
}

/// A new folder below a picked one, itself renamed: found under its new name, never "gone".
#[test]
fn a_new_folder_below_a_picked_one_is_found_after_a_rename() {
    for recorded in [true, false] {
        let b = bench();
        let (id, at) = b.copy(
            &b.owner,
            json!({"into": {"dir": b.dir("Trips"), "new": [hex_of(b"Phone")]}}),
        );
        assert_eq!(at, "Trips/Phone");
        if !recorded {
            b.before_the_record(id);
        }
        b.rename("Trips/Phone", "Old phone");
        b.rename("Trips", "Other");
        b.works_at(id, "Other/Old phone");
    }
}

/// A rename outside TidyDrive: refused with words that say what to do; the owner shows the
/// folder, and only the very folder the copy made is taken, by its device and inode.
#[test]
fn the_owner_can_say_where_a_copy_s_folder_is_now() {
    let b = bench();
    let (id, at) = b.copy(&b.owner, json!({}));
    let dcim = b.dir(&format!("{at}/DCIM"));
    b.refused(
        &b.here(&b.owner, id, b.dir("Trips")),
        409,
        "still at its place",
    );
    b.rename_outside(&at, "Trips/Phone copy");
    // Another folder with the same files at the same places, and one of the old name.
    put(&b, "Other/DCIM/new.jpg", &noise(3, 5000));
    put(&b, &format!("{at}/x.txt"), b"another");
    b.server.scan_when_free(&b.owner);
    assert_eq!(b.one(&b.owner, id)["folderGone"], true);
    b.refused(
        &b.ask_names(&b.owner, id),
        409,
        "replaced outside TidyDrive",
    );
    for wrong in ["Other", "Trips", "Photos", at.as_str()] {
        b.refused(
            &b.here(&b.owner, id, b.dir(wrong)),
            409,
            "not the folder this copy made",
        );
    }
    assert_ne!(dcim, 0);
    b.refused(&b.here(&b.owner, id, 0), 409, "top folder");
    b.refused(&b.here(&b.owner, id, 999_999), 409, "");
    let ok = b.here(&b.owner, id, b.dir("Trips/Phone copy"));
    assert_eq!(ok.code, 200, "{}", text(&ok));
    assert_eq!(ok.json()["target"], "Trips/Phone copy");
    let said: String = b
        .index()
        .query_row(
            "SELECT text FROM history ORDER BY seq DESC LIMIT 1",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert!(said.contains("Trips/Phone copy"), "{said}");
    b.works_at(id, "Trips/Phone copy");
    // Its folders follow a later rename by TidyDrive like any other copy's.
    b.rename("Trips/Phone copy", "Phone");
    assert_eq!(b.one(&b.owner, id)["target"], "Trips/Phone");
}

fn put(b: &Bench, path: &str, bytes: &[u8]) {
    let p = b.at(path);
    std::fs::create_dir_all(p.parent().unwrap()).unwrap();
    std::fs::write(p, bytes).unwrap();
}

/// No record (an old copy, or a folder that was picked): a file the copy copied, at its place
/// in the folder shown, proves it; a name alone never does.
#[test]
fn a_folder_without_a_record_is_proved_by_a_file_of_the_copy() {
    for picked in [false, true] {
        let b = bench();
        let (id, at) = if picked {
            b.copy(&b.owner, json!({"into": {"dir": b.dir("Trips/Trip 2019")}}))
        } else {
            let made = b.copy(&b.owner, json!({}));
            b.before_the_record(made.0);
            made
        };
        b.rename_outside(&at, "Spare");
        b.refused(&b.ask_names(&b.owner, id), 409, GONE);
        // The same names, other content.
        put(&b, "Other/DCIM/new.jpg", &noise(6, 5000));
        b.server.scan_when_free(&b.owner);
        b.refused(
            &b.here(&b.owner, id, b.dir("Other")),
            409,
            "none of the files this copy copied",
        );
        let ok = b.here(&b.owner, id, b.dir("Spare"));
        assert_eq!(ok.code, 200, "picked: {picked}, {}", text(&ok));
        b.works_at(id, "Spare");
        // A picked folder is found by its id again after this.
        b.rename("Spare", "Keep");
        assert_eq!(b.one(&b.owner, id)["target"], "Keep");
    }
}

/// A later copy of the same drive holds the same files at the same places, some as second names
/// of the earlier copy's: its folder is never taken as the earlier copy's.
#[test]
fn another_copy_s_folder_is_never_taken_as_this_one_s() {
    let b = bench();
    let (id, at) = b.copy(
        &b.owner,
        json!({"into": {"dir": b.dir("Trips/Trip 2019")}, "names": true}),
    );
    let (second, other) = b.copy(&b.owner, json!({"names": true}));
    b.rename_outside(&at, "Spare");
    b.refused(
        &b.here(&b.owner, id, b.dir(&other)),
        409,
        "made by another copy",
    );
    let paths = |copy: i64| -> Vec<String> {
        b.index()
            .prepare("SELECT CAST(path AS TEXT) FROM drive_copy_links WHERE copy=?1")
            .unwrap()
            .query_map([copy], |r| r.get(0))
            .unwrap()
            .map(Result::unwrap)
            .collect()
    };
    assert!(
        paths(id).iter().all(|p| p.starts_with(&at)),
        "{:?}",
        paths(id)
    );
    // Its own folder is, and its names follow; the other copy's stay.
    let ok = b.here(&b.owner, id, b.dir("Spare"));
    assert_eq!(ok.code, 200, "{}", text(&ok));
    assert_eq!(paths(id), ["Spare/DCIM/a.jpg"]);
    assert!(paths(second).iter().all(|p| p.starts_with(&other)));
}

/// The version before this one followed a rename with its records of folders, not with the
/// copy's place: the next start puts the place right, by the record, and only by it.
#[test]
fn a_place_left_behind_by_the_older_version_is_put_right_at_a_start() {
    let mut b = bench();
    let (id, at) = b.copy(&b.owner, json!({}));
    b.rename(&at, "Phone copy");
    let old = |b: &Bench| {
        b.index()
            .execute(
                "UPDATE drive_copies SET target=?2, message=replace(message,'Phone copy',?3) WHERE id=?1",
                rusqlite::params![id, at.as_bytes(), at.rsplit('/').next().unwrap()],
            )
            .unwrap();
    };
    old(&b);
    assert_eq!(b.one(&b.owner, id)["folderGone"], true);
    let _ = b.server.child.kill();
    let _ = b.server.child.wait();
    let port = b.server.port;
    b.server = launch(
        &b.place.dir.path().join("data.toml"),
        port,
        &[("TIDYDRIVE_FAKE_MOUNT", b.drive.display().to_string())],
    );
    let end = std::time::Instant::now() + std::time::Duration::from_secs(20);
    while std::net::TcpStream::connect(("127.0.0.1", port)).is_err() {
        assert!(std::time::Instant::now() < end, "the server did not start");
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    b.owner = b.server.login();
    b.quiet();
    b.works_at(id, "Drives/Test Drive/Phone copy");
}

/// Merged into the folder beside it, which then takes its name: an Undo gives that folder its
/// own name back, and the copy, which was never in it, does not follow it there.
#[test]
fn a_copy_does_not_follow_the_folder_that_took_its_name() {
    let b = bench();
    let (id, at) = b.copy(&b.owner, json!({}));
    let (above, day) = at.rsplit_once('/').unwrap();
    let work = format!("{above}/Work");
    put(&b, &format!("{work}/DCIM/z.jpg"), &noise(7, 5200));
    let long_ago = std::time::SystemTime::now() - std::time::Duration::from_secs(9 * 86_400);
    for (p, _) in files_below(&b.at(above)) {
        let f = std::fs::File::options().write(true).open(p).unwrap();
        f.set_modified(long_ago).unwrap();
    }
    b.server.scan_when_free(&b.owner);
    let plan = b.server.post(
        "/api/copy/plan",
        &b.owner,
        &json!({"kind": "merge", "dir": b.dir(&work), "other": b.dir(&at), "days": 30, "name": day})
            .to_string(),
    );
    assert_eq!(plan.code, 200, "{}", text(&plan));
    let plan = plan.json();
    let r = b.server.post(
        "/api/copy/run",
        &b.owner,
        &json!({"id": plan["id"], "confirm": plan["button"], "typed": "MOVE"}).to_string(),
    );
    assert_eq!(r.code, 200, "{}", text(&r));
    let url = format!("/api/copy/jobs/{}", plan["id"]);
    let done = b.server.wait_for(&b.owner, &url, |j| {
        !["waiting", "running", "planned"].contains(&j["state"].as_str().unwrap_or(""))
    });
    assert_eq!(done["state"], "done", "{done}");
    b.settled();
    assert!(b.at(&at).join("DCIM/z.jpg").exists() && !b.at(&work).exists());
    let r = b.server.post(
        "/api/copy/undo",
        &b.owner,
        &json!({"id": plan["id"]}).to_string(),
    );
    assert_eq!(r.code, 200, "{}", text(&r));
    b.quiet();
    assert!(b.at(&work).join("DCIM/z.jpg").exists());
    let kept: (Vec<u8>, i64) = b
        .index()
        .query_row(
            "SELECT target,(SELECT count(*) FROM drive_copy_folders WHERE copy=c.id AND path=c.target)
               FROM drive_copies c WHERE id=?1",
            [id],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .unwrap();
    assert_eq!((String::from_utf8(kept.0).unwrap(), kept.1), (at, 1));
}

/// A folder that went to the Safe Bin, by a delete or by a merge into another, is not "moved":
/// the folder its files are in now is another one, record or not.
#[test]
fn a_binned_or_merged_folder_is_never_taken_as_the_copy_s() {
    for recorded in [true, false] {
        let b = bench();
        let (id, at) = b.copy(&b.owner, json!({}));
        if !recorded {
            b.before_the_record(id);
        }
        put(&b, "Work/DCIM/z.jpg", &noise(7, 5200));
        // A merge leaves what changed in the last 24 hours where it is.
        let long_ago = std::time::SystemTime::now() - std::time::Duration::from_secs(9 * 86_400);
        for (p, _) in files_below(&b.at(&at)) {
            let f = std::fs::File::options().write(true).open(p).unwrap();
            f.set_modified(long_ago).unwrap();
        }
        b.server.scan_when_free(&b.owner);
        let plan = b.server.post(
            "/api/copy/plan",
            &b.owner,
            &json!({"kind": "merge", "dir": b.dir("Work"), "other": b.dir(&at), "days": 30})
                .to_string(),
        );
        assert_eq!(plan.code, 200, "{}", text(&plan));
        let plan = plan.json();
        let r = b.server.post(
            "/api/copy/run",
            &b.owner,
            &json!({"id": plan["id"], "confirm": plan["button"], "typed": "MOVE"}).to_string(),
        );
        assert_eq!(r.code, 200, "{}", text(&r));
        let url = format!("/api/copy/jobs/{}", plan["id"]);
        let done = b.server.wait_for(&b.owner, &url, |j| {
            !["waiting", "running", "planned"].contains(&j["state"].as_str().unwrap_or(""))
        });
        assert_eq!(done["state"], "done", "{done}");
        b.server.scan_when_free(&b.owner);
        assert!(
            b.at("Work/DCIM/new.jpg").exists() && !b.at(&at).exists(),
            "{done} {:?}",
            files_below(&b.place.root())
                .iter()
                .map(|f| &f.0)
                .collect::<Vec<_>>()
        );
        assert_eq!(b.one(&b.owner, id)["folderGone"], true);
        let r = b.here(&b.owner, id, b.dir("Work"));
        let why = if recorded {
            "not the folder this copy made"
        } else {
            "went to the Safe Bin"
        };
        b.refused(&r, 409, why);
        assert_eq!(b.one(&b.owner, id)["target"], at.as_str());
    }
}

/// Only the owner says where a folder is, also of a family member's copy; to her the new place
/// is not named when it is not hers.
#[test]
fn here_by_role() {
    let b = bench();
    let asha = b.server.person(&b.owner, "Asha", "family", &["Kids/Asha"]);
    let all = b.server.person(&b.owner, "Tara", "viewer", &[]);
    let some = b.server.person(&b.owner, "Neha", "viewer", &["Photos"]);
    let (id, at) = b.copy(&asha, json!({}));
    b.rename_outside(&at, "Photos/Spare");
    let dir = b.dir("Photos/Spare");
    for who in [&asha, &all, &some] {
        assert_eq!(b.here(who, id, dir).code, 403);
    }
    let ok = b.here(&b.owner, id, dir);
    assert_eq!(ok.code, 200, "{}", text(&ok));
    let hers = b.one(&asha, id);
    assert_eq!(hers["target"], "outside your folders", "{hers}");
    assert!(!hers.to_string().contains("Spare"), "{hers}");
    assert_eq!(hers.get("folderGone"), None, "{hers}");
}
