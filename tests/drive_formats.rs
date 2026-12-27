//! The drive formats update, the app's side: every format of the host's helper is listed with
//! its name, opens, lists, previews, scans, copies to the Archive byte for byte, and refuses
//! changes in words unless the helper offers them. Volumes inside a partition, sets over several
//! drives, discs, and file systems without a number (or an odd one) keep their own records. The
//! names are read from the helper itself, so a new one cannot be forgotten. The drives are plain
//! folders the test build calls mounts of their own. Made-up names only (file 13).

mod common;
#[path = "common/drives.rs"]
mod drive_kit;
#[path = "common/server.rs"]
mod running;
#[path = "common/safe.rs"]
mod safe_kit;

use common::*;
use drive_kit::*;
use running::*;
use safe_kit::*;
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::time::Duration;
use tidydrive::drives::part_key;

/// The tables of the real helper, asked of the helper file itself.
fn helper_tables() -> Value {
    let file = concat!(env!("CARGO_MANIFEST_DIR"), "/helper/tidydrive-drives.py");
    let ask = "import importlib.util, json, sys\n\
        spec = importlib.util.spec_from_file_location('tdd', sys.argv[1])\n\
        m = importlib.util.module_from_spec(spec); spec.loader.exec_module(m)\n\
        print(json.dumps({'formats': {k: v['name'] for k, v in m.FORMATS.items()},\n\
            'containers': {k: v['name'] for k, v in m.CONTAINERS.items()},\n\
            'changes': sorted(m.RW_TYPES), 'states': list(m.STATES)}))";
    let out = std::process::Command::new("python3")
        .args(["-I", "-B", "-c", ask, file])
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    serde_json::from_slice(&out.stdout).unwrap()
}

fn names_of(tables: &Value, which: &str) -> Vec<(String, String)> {
    let all: Vec<(String, String)> = tables[which]
        .as_object()
        .unwrap()
        .iter()
        .map(|(k, v)| (k.clone(), v.as_str().unwrap().to_string()))
        .collect();
    assert!(all.len() >= 5, "{which}: {all:?}");
    all
}

/// One part as the helper of this version lists it.
fn part(
    id: &str,
    uuid: &str,
    fstype: &str,
    format: &str,
    state: &str,
    path: Option<&Path>,
) -> Value {
    json!({
        "id": id, "uuid": uuid, "label": "", "fstype": fstype, "size": 64_000_000_000i64,
        "free": 60_000_000_000i64, "used": 4_000_000_000i64, "state": state, "message": "",
        "path": path.map(|p| p.display().to_string()), "incomplete": false,
        "can_allow_changes": false, "format": format, "inside": null, "unlock": [], "partuuid": "",
    })
}

fn with(mut p: Value, more: &[(&str, Value)]) -> Value {
    for (k, v) in more {
        p[*k] = v.clone();
    }
    p
}

fn drive(id: &str, parts: Vec<Value>) -> Value {
    json!({"id": id, "model": "Test Model", "vendor": "Test", "size": 64_000_000_000i64,
           "health": {"state": "good", "text": "Healthy"}, "can_eject": true, "parts": parts})
}

struct Bench {
    place: Place,
    drives: Vec<PathBuf>,
    helper: FakeDrives,
    server: Server,
    owner: String,
}

/// The program with the drives' folders "Cam 1", "Cam 2"..., each with files of its own.
fn bench(n: usize) -> Bench {
    let place = Place::new();
    place.put("Photos/known.jpg", &noise(1, 5000));
    let top = place.dir.path().join("drives");
    let drives: Vec<PathBuf> = (0..n).map(|i| top.join(format!("Cam {}", i + 1))).collect();
    for (i, d) in drives.iter().enumerate() {
        put_on(d, "DCIM/known.jpg", &noise(1, 5000));
        put_on(d, &format!("DCIM/only {i}.txt"), &own(i));
    }
    let socket = place.dir.path().join("drives.sock");
    let helper = fake_drives(&socket, vec![]);
    let mounts: Vec<String> = drives.iter().map(|d| d.display().to_string()).collect();
    let (server, _) = serve_env(
        &place,
        "data",
        "",
        &format!(
            "{}[drives]\nsocket='{}'\nroot='{}'\n",
            safety_extra(""),
            socket.display(),
            top.display()
        ),
        &[("TIDYDRIVE_FAKE_MOUNT", mounts.join("|"))],
    );
    let owner = server.login();
    server.scan(&owner);
    Bench {
        place,
        drives,
        helper,
        server,
        owner,
    }
}

/// What only the drive number `i` holds.
fn own(i: usize) -> Vec<u8> {
    format!("made-up words of drive {i}\n")
        .repeat(300)
        .into_bytes()
}

fn text(r: &Reply) -> String {
    String::from_utf8_lossy(&r.body).into_owned()
}

impl Bench {
    fn plug(&self, drives: Vec<Value>) {
        *self.helper.drives.lock().unwrap() = Value::Array(drives);
        std::thread::sleep(Duration::from_millis(1100));
    }
    fn get(&self, path: &str) -> Reply {
        self.server.get(path, &self.owner)
    }
    fn post(&self, path: &str, body: Value) -> Reply {
        self.server.post(path, &self.owner, &body.to_string())
    }
    fn drive_of(&self, cookie: &str, id: &str) -> Value {
        let list = self.server.get("/api/drives", cookie).json();
        let all = list["drives"].as_array().unwrap();
        all.iter().find(|d| d["id"] == id).unwrap().clone()
    }
    /// The part with this id of the helper's, as the program lists it now.
    fn part(&self, id: &str) -> Value {
        let disk = id.split('/').next().unwrap();
        let d = self.drive_of(&self.owner, disk);
        let all = d["parts"].as_array().unwrap();
        all.iter().find(|p| p["id"] == id).unwrap().clone()
    }
    fn key(&self, id: &str) -> String {
        self.part(id)["key"].as_str().unwrap().to_string()
    }
    fn places(&self, cookie: &str) -> Vec<Value> {
        let all = self.server.get("/api/places", cookie).json();
        let all = all["places"].as_array().unwrap().clone();
        all.into_iter().filter(|p| p["kind"] == "drive").collect()
    }
    fn scan(&self, id: &str) -> Value {
        let r = self.post("/api/drives/scan", json!({"part": self.key(id)}));
        assert_eq!(r.code, 200, "{id}: {}", text(&r));
        for _ in 0..600 {
            let s = self.part(id)["scan"].clone();
            if matches!(s["state"].as_str(), Some("done" | "failed" | "stopped")) {
                assert_eq!(s["state"], "done", "{id}: {s}");
                return s;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        panic!("the scan of {id} did not end");
    }
    fn in_archive(&self, name: &str) -> Vec<Vec<u8>> {
        files_below(&self.place.root())
            .into_iter()
            .filter(|(p, _)| p.file_name().unwrap() == name)
            .map(|(_, b)| b)
            .collect()
    }
    /// Opens, lists, previews, scans and copies the part `id`, whose folder is drive number `i`.
    fn read_whole(&self, id: &str, i: usize) {
        let key = self.key(id);
        let place = self
            .places(&self.owner)
            .into_iter()
            .find(|p| p["id"] == format!("drive:{key}"))
            .unwrap_or_else(|| panic!("{id} is not a place"));
        assert_eq!(place["open"], true, "{id}: {place}");
        let file = format!("only {i}.txt");
        let list = self.get(&format!(
            "/api/place/list?place=drive:{key}&rel={}",
            hex_of(b"DCIM")
        ));
        assert!(text(&list).contains(&file), "{id}: {}", text(&list));
        let rel = hex_of(format!("DCIM/{file}").as_bytes());
        for more in ["", "&download=1"] {
            let v = self.get(&format!("/api/view?place=drive:{key}&rel={rel}{more}"));
            assert_eq!(v.code, 200, "{id}: {}", text(&v));
            assert_eq!(v.body, own(i), "{id}");
        }
        let s = self.scan(id);
        assert_eq!((&s["files"], &s["newFiles"]), (&json!(2), &json!(1)), "{s}");
        let r = self.post("/api/drives/plan", json!({"part": key}));
        assert_eq!(r.code, 200, "{id}: {}", text(&r));
        let copy = r.json()["id"].as_i64().unwrap();
        let r = self.post("/api/drives/copy", json!({"id": copy}));
        assert_eq!(r.code, 200, "{id}: {}", text(&r));
        let c = wait_copy(&self.server, &self.owner, copy);
        assert_eq!(
            (&c["state"], &c["copied"]),
            (&json!("done"), &json!(1)),
            "{c}"
        );
        assert_eq!(self.in_archive(&file), vec![own(i)], "{id}");
    }
    /// Every change of the pages on this part is refused, in these words.
    fn refuses_changes(&self, id: &str, words: &str) {
        let place = format!("drive:{}", self.key(id));
        let at = |rel: &str| json!({"place": place, "rel": hex_of(rel.as_bytes())});
        for ask in [
            json!({"action": "new_folder", "to": at(""), "name": hex_of(b"Trip")}),
            json!({"action": "new_file", "to": at(""), "name": hex_of(b"n.txt")}),
            json!({"action": "rename", "things": [at("DCIM/known.jpg")], "name": hex_of(b"x.jpg")}),
            json!({"action": "move", "things": [at("DCIM/known.jpg")], "to": at("")}),
            json!({"action": "copy", "things": [{"place": "archive", "rel": hex_of(b"Photos/known.jpg")}], "to": at("")}),
            json!({"action": "upload", "to": at(""), "files": [{"name": hex_of(b"u.jpg"), "size": 4}]}),
        ] {
            let r = self.post("/api/files/plan", ask.clone());
            assert_ne!(r.code, 200, "{id}: {ask}");
            assert!(text(&r).contains(words), "{id} {ask}: {}", text(&r));
        }
    }
    fn person(&self, name: &str, role: &str) -> String {
        let folders: &[&str] = if role == "family" { &["Photos"] } else { &[] };
        let added = self.post(
            "/api/people/save",
            json!({"name": name, "role": role, "folders": folders, "everything": role == "viewer"}),
        );
        assert_eq!(added.code, 200, "{}", text(&added));
        let link = self
            .post("/api/people/invite", json!({"id": added.json()["id"]}))
            .json();
        let token = link["link"]
            .as_str()
            .unwrap()
            .split("invite=")
            .nth(1)
            .unwrap()
            .to_string();
        let used = self.server.post(
            "/api/invite/use",
            "",
            &json!({"token": token, "password": format!("{name}'s long password")}).to_string(),
        );
        assert_eq!(used.code, 200, "{}", text(&used));
        let set = used.header("set-cookie").unwrap();
        set.split(';').next().unwrap().to_string()
    }
    /// A scan of the part `id` that waits, as the worker would find it.
    fn busy(&self, id: &str) -> rusqlite::Connection {
        let db = self.place.dir.path().join("data/tidydrive.db");
        let db = rusqlite::Connection::open(db).unwrap();
        db.busy_timeout(Duration::from_secs(20)).unwrap();
        db.execute(
            "INSERT INTO drive_scans(drive,part,label,path,who,who_key,state,created)
             VALUES(?1,?2,'','','Sam','','waiting',1)",
            [&self.key(id), id],
        )
        .unwrap();
        std::thread::sleep(Duration::from_millis(1100));
        db
    }
}

const FORMAT_READ_ONLY: &str = "This drive's format can only be read.";

#[test]
fn every_format_of_the_helper_opens_is_read_whole_and_is_copied_byte_for_byte() {
    let tables = helper_tables();
    let formats = names_of(&tables, "formats");
    let changes: Vec<&str> = tables["changes"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t.as_str().unwrap())
        .collect();
    let b = bench(formats.len());
    let id = |i: usize| format!("sdt{i}-SER{i}/sdt{i}1");
    b.plug(
        formats
            .iter()
            .enumerate()
            .map(|(i, (fstype, name))| {
                let uuid = format!("0be7ce11-0000-4000-8000-{i:012}");
                let p = part(
                    &id(i),
                    &uuid,
                    fstype,
                    name,
                    "mounted-ro",
                    Some(&b.drives[i]),
                );
                let can = json!(changes.contains(&fstype.as_str()));
                drive(
                    &format!("sdt{i}-SER{i}"),
                    vec![with(p, &[("can_allow_changes", can)])],
                )
            })
            .collect(),
    );
    let before: Vec<_> = b.drives.iter().map(|d| files_below(d)).collect();
    for (i, (fstype, name)) in formats.iter().enumerate() {
        let p = b.part(&id(i));
        assert_eq!(&p["format"], name, "{fstype}");
        let place = b.places(&b.owner)[i].clone();
        assert_eq!(&place["format"], name, "{fstype}: {place}");
        b.read_whole(&id(i), i);
        let allow = b.post("/api/drives/allow-changes", json!({"part": p["key"]}));
        if changes.contains(&fstype.as_str()) {
            b.refuses_changes(&id(i), "Allow changes on this drive first");
            assert_eq!(allow.code, 200, "{fstype}: {}", text(&allow));
        } else {
            b.refuses_changes(&id(i), FORMAT_READ_ONLY);
            assert_ne!(allow.code, 200, "{fstype}");
            assert!(text(&allow).contains(FORMAT_READ_ONLY), "{}", text(&allow));
            let asked = b.helper.asked.lock().unwrap().clone();
            assert!(
                !asked.contains(&json!({"op": "allow_changes", "part": id(i)})),
                "{fstype}: the helper is not even asked"
            );
        }
    }
    let after: Vec<_> = b.drives.iter().map(|d| files_below(d)).collect();
    assert!(before == after, "nothing on any drive changed");
}

#[test]
fn the_volumes_inside_every_container_are_drives_of_their_own() {
    let containers = names_of(&helper_tables(), "containers");
    let n = containers.len();
    let b = bench(2 * n);
    let disk = |c: usize| format!("sdt{c}-SER{c}");
    let outer = |c: usize| format!("{}/sdt{c}2", disk(c));
    let inner = |c: usize, v: &str| format!("{}/{v}", outer(c));
    b.plug(
        containers
            .iter()
            .enumerate()
            .map(|(c, (fstype, name))| {
                let volume = |v: &str, i: usize| {
                    // Two volumes with one number: a snapshot is just that.
                    let uuid = format!("0be7ce11-0000-4000-8000-{c:012}");
                    let p = part(
                        &inner(c, v),
                        &uuid,
                        "ext4",
                        "Linux (ext4)",
                        "mounted-ro",
                        Some(&b.drives[i]),
                    );
                    with(p, &[("inside", json!(outer(c)))])
                };
                let box_id = format!("AbCdEf-{c}");
                drive(
                    &disk(c),
                    vec![
                        part(
                            &format!("{}/sdt{c}1", disk(c)),
                            "",
                            "swap",
                            "",
                            "no-files",
                            None,
                        ),
                        part(&outer(c), &box_id, fstype, name, "volumes", None),
                        volume("home", 2 * c),
                        volume("home-before", 2 * c + 1),
                    ],
                )
            })
            .collect(),
    );
    // Only what holds files is a place to look at.
    assert_eq!(b.places(&b.owner).len(), 2 * n);
    for (c, (fstype, name)) in containers.iter().enumerate() {
        assert_eq!(&b.part(&outer(c))["format"], name, "{fstype}");
        let (one, two) = (b.part(&inner(c, "home")), b.part(&inner(c, "home-before")));
        assert_ne!(one["key"], two["key"], "{fstype}");
        assert_eq!(
            (&one["twin"], &one["sameNumber"]),
            (&json!(""), &json!(true))
        );
        // A snapshot is on the same drive: no second drive is looked for.
        assert_eq!(
            (&one["copyBeside"], &one["copyElsewhere"]),
            (&json!(true), &json!(false))
        );
        b.read_whole(&inner(c, "home"), 2 * c);
        assert!(
            b.part(&inner(c, "home-before"))["scan"].is_null(),
            "{fstype}"
        );
        b.read_whole(&inner(c, "home-before"), 2 * c + 1);
        b.refuses_changes(&inner(c, "home"), FORMAT_READ_ONLY);
    }
}

#[test]
fn a_job_on_a_volume_inside_holds_back_eject_of_every_drive_it_is_on() {
    let b = bench(1);
    let vol = with(
        part(
            "sdt-S1/sdt1/data",
            "7e57d71e",
            "ext4",
            "Linux (ext4)",
            "mounted-ro",
            Some(&b.drives[0]),
        ),
        &[("inside", json!("sdt-S1/sdt1"))],
    );
    let half = |id: &str| {
        part(
            id,
            "0be7ce11-raid",
            "linux_raid_member",
            "Linux RAID",
            "volumes",
            None,
        )
    };
    let other = part(
        "sdv-S3/sdv1",
        "0be7ce11-else",
        "linux_raid_member",
        "Linux RAID",
        "volumes",
        None,
    );
    b.plug(vec![
        drive("sdt-S1", vec![half("sdt-S1/sdt1"), vol]),
        drive("sdu-S2", vec![half("sdu-S2/sdu1")]),
        drive("sdv-S3", vec![other]),
    ]);
    // Two halves of one set are not two copies of a drive.
    assert_eq!(b.part("sdt-S1/sdt1")["sameNumber"], false);
    assert_eq!(b.part("sdt-S1/sdt1")["twin"], "");
    let db = b.busy("sdt-S1/sdt1/data");
    for disk in ["sdt-S1", "sdu-S2"] {
        assert_eq!(
            b.drive_of(&b.owner, disk)["busy"],
            json!(["a scan"]),
            "{disk}"
        );
        let r = b.post("/api/drives/eject", json!({"disk": disk}));
        assert_eq!(r.code, 409, "{disk}: {}", text(&r));
        assert!(text(&r).contains("Stop the scan"), "{}", text(&r));
    }
    assert_eq!(b.drive_of(&b.owner, "sdv-S3")["busy"], json!([]));
    let r = b.post("/api/drives/eject", json!({"disk": "sdv-S3"}));
    assert_eq!(r.code, 200, "{}", text(&r));
    db.execute("DELETE FROM drive_scans", []).unwrap();
    // A set whose drives do not share a number (LVM) is told by the helper's `set`.
    let lvm = |id: &str, uuid: &str| {
        let p = part(
            id,
            uuid,
            "LVM2_member",
            "Linux volume group (LVM)",
            "volumes",
            None,
        );
        with(p, &[("set", json!("vg-0be7ce11"))])
    };
    let vol = with(
        part(
            "sdt-S1/sdt1/data",
            "7e57d71e",
            "ext4",
            "Linux (ext4)",
            "mounted-ro",
            Some(&b.drives[0]),
        ),
        &[("inside", json!("sdt-S1/sdt1"))],
    );
    b.plug(vec![
        drive("sdt-S1", vec![lvm("sdt-S1/sdt1", "pv-1"), vol]),
        drive("sdu-S2", vec![lvm("sdu-S2/sdu1", "pv-2")]),
    ]);
    let db = b.busy("sdt-S1/sdt1/data");
    let r = b.post("/api/drives/eject", json!({"disk": "sdu-S2"}));
    assert_eq!(r.code, 409, "{}", text(&r));
    db.execute("DELETE FROM drive_scans", []).unwrap();
    // A Btrfs set, as `open_sets` of the helper lists it: the first drive itself is open, the
    // others hold no files; one number and one word for all.
    let (one, two) = btrfs_set(&b.drives[0]);
    b.plug(vec![
        drive("sdt-S1", vec![one]),
        drive("sdu-S2", vec![two]),
        drive(
            "sdv-S3",
            vec![part(
                "sdv-S3/sdv1",
                "0be7ce11-pool",
                "btrfs",
                "Linux (Btrfs)",
                "unsupported",
                None,
            )],
        ),
    ]);
    let _db = b.busy("sdt-S1/sdt1");
    for disk in ["sdt-S1", "sdu-S2"] {
        let d = b.drive_of(&b.owner, disk);
        assert_eq!(
            (&d["busy"], &d["sharesSet"]),
            (&json!(["a scan"]), &json!(true)),
            "{disk}"
        );
        let r = b.post("/api/drives/eject", json!({"disk": disk}));
        assert_eq!(r.code, 409, "{disk}: {}", text(&r));
    }
    let d = b.drive_of(&b.owner, "sdv-S3");
    assert_eq!((&d["busy"], &d["sharesSet"]), (&json!([]), &json!(false)));
    // One of the same number that is not of the set (no word) is a copy still.
    let p = b.part("sdt-S1/sdt1");
    assert_eq!(
        (&p["sameNumber"], &p["copyElsewhere"]),
        (&json!(true), &json!(true))
    );
    let (one, two) = btrfs_set(&b.drives[0]);
    b.plug(vec![drive("sdt-S1", vec![one]), drive("sdu-S2", vec![two])]);
    for id in ["sdt-S1/sdt1", "sdu-S2/sdu1"] {
        let p = b.part(id);
        assert_eq!(
            (&p["sameNumber"], &p["twin"], &p["ofSet"]),
            (&json!(false), &json!(""), &json!(true)),
            "{id}: the drives of a set are no copies of each other"
        );
    }
    // Only the drive with the files is a place.
    assert_eq!(b.places(&b.owner).len(), 1);
}

/// Two drives of a Btrfs set, in the shapes of the helper's `open_sets` and `view`.
fn btrfs_set(files: &Path) -> (Value, Value) {
    let member = |id: &str, state: &str, path: Option<&Path>, words: &str| {
        let p = part(id, "0be7ce11-pool", "btrfs", "Linux (Btrfs)", state, path);
        with(
            p,
            &[
                ("label", json!("Pool")),
                ("set", json!("btrfs-0be7ce110be7ce11")),
                ("message", json!(words)),
            ],
        )
    };
    (
        member("sdt-S1/sdt1", "mounted-ro", Some(files), ""),
        member(
            "sdu-S2/sdu1",
            "no-files",
            None,
            "One of a set of 2 drives, shown as \"Pool\".",
        ),
    )
}

/// Two drives of a pool, in the shapes of part 4's `open_set` and `view`: the volume under the
/// first one of `disks`.
fn pool(disks: [&str; 2], files: &Path, words: &str) -> Vec<Value> {
    let id = |disk: &str| format!("{disk}/{}1", disk.split('-').next().unwrap());
    let member = |disk: &str, words: &str| {
        let p = part(
            &id(disk),
            "0be7ce11-raid",
            "linux_raid_member",
            "Linux RAID",
            "volumes",
            None,
        );
        with(
            p,
            &[
                ("set", json!("0be7ce110be7ce11")),
                ("message", json!(words)),
            ],
        )
    };
    let volume = part(
        &format!("{}/photos", id(disks[0])),
        "7e57d71e",
        "ext4",
        "Linux (ext4)",
        "mounted-ro",
        Some(files),
    );
    let volume = with(volume, &[("inside", json!(id(disks[0])))]);
    vec![
        drive(disks[0], vec![member(disks[0], words), volume]),
        drive(
            disks[1],
            vec![member(
                disks[1],
                "Part of a set with Test Model. The files are shown there.",
            )],
        ),
    ]
}

#[test]
fn a_volume_of_a_set_is_known_whichever_drive_came_first_and_never_taken_for_a_copy() {
    let b = bench(1);
    b.plug(pool(["sdt-S1", "sdu-S2"], &b.drives[0], ""));
    let key = b.key("sdt-S1/sdt1/photos");
    b.scan("sdt-S1/sdt1/photos");
    // The other drive came first, under other letters.
    b.plug(pool(["sdk-S2", "sdj-S1"], &b.drives[0], ""));
    let p = b.part("sdk-S2/sdk1/photos");
    assert_eq!(p["key"], key.as_str());
    assert_eq!(p["scan"]["state"], "done", "{p}");
    // One drive of it alone: that very drive was there at the scan.
    let alone = |disk: &str| {
        let mut one = pool([disk, "sdz-S0"], &b.drives[0], "");
        one.truncate(1);
        one
    };
    b.plug(alone("sdk-S2"));
    assert_eq!(b.part("sdk-S2/sdk1/photos")["scan"]["state"], "done");
    // Copies of both drives have the set's word too, and other serials: nothing is said of them.
    b.plug(pool(["sdk-S8", "sdj-S9"], &b.drives[0], ""));
    let p = b.part("sdk-S8/sdk1/photos");
    assert!(p["scan"].is_null() && p["checkLost"].is_string(), "{p}");
}

/// A drive of the set that was plugged in at the scan, but whose files were not the ones read.
#[test]
fn a_copy_or_an_older_half_beside_the_open_drive_gets_none_of_its_checks() {
    let b = bench(1);
    let photos = |disk: &str| format!("{disk}/{}1/photos", disk.split('-').next().unwrap());
    // (state, `unused`): of the helper of today, and with its word for it.
    for (i, (state, unused)) in [
        ("error", Value::Null),
        ("error", json!("copy")),
        ("volumes", json!("older")),
        // Newer than the open one, or its notes cannot be read: an error, and no word.
        ("error", json!("")),
    ]
    .into_iter()
    .enumerate()
    {
        let (a, other) = (format!("sdt-A{i}"), format!("sdu-B{i}"));
        let mut both = pool([&a, &other], &b.drives[0], "");
        both[1]["parts"][0]["state"] = json!(state);
        if unused.is_string() {
            both[1]["parts"][0]["unused"] = unused.clone();
        }
        b.plug(both);
        b.scan(&photos(&a));
        // The first is ejected, and the other one opens alone.
        let mut one = pool([&other, "sdz-S0"], &b.drives[0], "");
        one.truncate(1);
        b.plug(one);
        let p = b.part(&photos(&other));
        assert!(
            p["scan"].is_null() && p["checkLost"].is_string(),
            "{state} {unused}: {p}"
        );
    }
    // One dock gives all its disks one serial: the disk's model and size tell.
    b.plug(pool(["sdt-DOCK", "sdu-S5"], &b.drives[0], ""));
    b.scan(&photos("sdt-DOCK"));
    let mut one = pool(["sdt-DOCK", "sdz-S0"], &b.drives[0], "");
    one.truncate(1);
    one[0]["model"] = json!("Another Model");
    b.plug(one);
    let p = b.part(&photos("sdt-DOCK"));
    assert!(p["checkLost"].is_string(), "{p}");
}

/// LVM on a RAID: the volumes are in a set in a set, listed under the drive that came first.
#[test]
fn a_volume_of_a_set_in_a_set_is_known_whichever_drive_came_first() {
    let b = bench(1);
    let nas = |first: &str, second: &str| {
        let id = |disk: &str| format!("{disk}/{}1", disk.split('-').next().unwrap());
        let raid = |disk: &str| {
            let p = part(
                &id(disk),
                "0be7ce11-raid",
                "linux_raid_member",
                "Linux RAID",
                "volumes",
                None,
            );
            with(p, &[("set", json!("raid0be7"))])
        };
        let md = format!("{}/md", id(first));
        let group = part(
            &md,
            "pv-1",
            "LVM2_member",
            "Linux volume group (LVM)",
            "volumes",
            None,
        );
        let group = with(
            group,
            &[("set", json!("vg0be7")), ("inside", json!(id(first)))],
        );
        let data = part(
            &format!("{md}/data"),
            "7e57d71e",
            "ext4",
            "Linux (ext4)",
            "mounted-ro",
            Some(&b.drives[0]),
        );
        let data = with(data, &[("inside", json!(md))]);
        vec![
            drive(first, vec![raid(first), group, data]),
            drive(second, vec![raid(second)]),
        ]
    };
    b.plug(nas("sdt-S1", "sdu-S2"));
    b.scan("sdt-S1/sdt1/md/data");
    b.plug(nas("sdt-S2", "sdu-S1"));
    let p = b.part("sdt-S2/sdt1/md/data");
    assert_eq!(p["scan"]["state"], "done", "{p}");
    b.plug(nas("sdt-S8", "sdu-S9"));
    assert!(b.part("sdt-S8/sdt1/md/data")["checkLost"].is_string());
}

/// A drive with "Home" and "Root": the check of one says nothing of the other.
#[test]
fn a_check_of_one_part_never_speaks_for_the_whole_drive() {
    let b = bench(2);
    b.place.put("Photos/only.txt", &own(0));
    b.server.scan(&b.owner);
    let p = |n: usize, label: &str| {
        let id = format!("sdt-S1/sdt{}", n + 1);
        let uuid = format!("7e57000{n}");
        let p = part(
            &id,
            &uuid,
            "ext4",
            "Linux (ext4)",
            "mounted-ro",
            Some(&b.drives[n]),
        );
        with(p, &[("label", json!(label))])
    };
    let swap = part("sdt-S1/sdt9", "", "swap", "", "no-files", None);
    b.plug(vec![drive(
        "sdt-S1",
        vec![p(0, "Home"), p(1, "Root"), swap.clone()],
    )]);
    let s = b.scan("sdt-S1/sdt1");
    assert_eq!(
        (&s["all"], &s["otherParts"], &s["of"]),
        (&json!(true), &json!(1), &json!("Home")),
        "{s}"
    );
    let plan = |id: &str| {
        let r = b.post("/api/drives/plan", json!({"part": b.key(id)}));
        assert_eq!(r.code, 200, "{}", text(&r));
        r.json()
    };
    let words = plan("sdt-S1/sdt1")["problem"].as_str().unwrap().to_string();
    assert!(
        words.contains("every file on Home was in the Archive"),
        "{words}"
    );
    assert!(
        words.contains("The other part of this drive is not in this check."),
        "{words}"
    );
    let id = plan("sdt-S1/sdt1")["id"].as_i64().unwrap();
    let r = b.post("/api/drives/copy", json!({"id": id}));
    assert_eq!(r.code, 200, "{}", text(&r));
    let c = wait_copy(&b.server, &b.owner, id);
    let said = c["message"].as_str().unwrap();
    assert!(
        said.contains("The other part of this drive is not in this copy."),
        "{said}"
    );
    // Alone but for the swap space: the whole drive.
    b.plug(vec![drive("sdt-S1", vec![p(0, "Home"), swap])]);
    assert_eq!(b.part("sdt-S1/sdt1")["scan"]["otherParts"], 0);
    let words = plan("sdt-S1/sdt1")["problem"].as_str().unwrap().to_string();
    assert!(
        words.contains("on this drive was in the Archive"),
        "{words}"
    );
}

/// A drive with a partition of its own and one half of a set whose volumes the helper lists under
/// the other drive: who wipes it on the word of the partition's check loses the set's files.
#[test]
fn a_check_beside_one_half_of_a_set_never_speaks_for_the_whole_drive() {
    let b = bench(2);
    b.place.put("Photos/only.txt", &own(1));
    b.server.scan(&b.owner);
    let own_part = |label: &str| {
        let p = part(
            "sdu-S2/sdu2",
            "7e570002",
            "exfat",
            "exFAT",
            "mounted-ro",
            Some(&b.drives[1]),
        );
        with(p, &[("label", json!(label))])
    };
    let sets: [(&str, Vec<Value>); 3] = [
        ("a pool", pool(["sdt-S1", "sdu-S2"], &b.drives[0], "")),
        ("a pool of a helper without the words", {
            let mut d = pool(["sdt-S1", "sdu-S2"], &b.drives[0], "");
            for one in &mut d {
                one["parts"][0].as_object_mut().unwrap().remove("set");
            }
            d
        }),
        ("Btrfs", {
            let (one, two) = btrfs_set(&b.drives[0]);
            vec![drive("sdt-S1", vec![one]), drive("sdu-S2", vec![two])]
        }),
    ];
    for (what, mut drives) in sets {
        drives[1]["parts"]
            .as_array_mut()
            .unwrap()
            .push(own_part("Cam"));
        b.plug(drives);
        assert_eq!(b.part("sdu-S2/sdu2")["otherParts"], 1, "{what}");
        let s = b.scan("sdu-S2/sdu2");
        assert_eq!(
            (&s["all"], &s["otherParts"]),
            (&json!(true), &json!(1)),
            "{what}: {s}"
        );
        let r = b
            .post("/api/drives/plan", json!({"part": b.key("sdu-S2/sdu2")}))
            .json();
        let words = r["problem"].as_str().unwrap();
        assert!(
            words.contains("every file on Cam was in the Archive"),
            "{what}: {words}"
        );
        assert!(
            words.contains("The other part of this drive is not in this check."),
            "{what}: {words}"
        );
        // The volume under the other drive is still the only part there with files.
        let first = &b.drive_of(&b.owner, "sdt-S1")["parts"];
        let open = first
            .as_array()
            .unwrap()
            .iter()
            .find(|p| p["state"] == "mounted-ro");
        assert_eq!(open.unwrap()["otherParts"], 0, "{what}");
    }
    // What the set does not show is on this drive too.
    let mut drives = pool(["sdt-S1", "sdu-S2"], &b.drives[0], "");
    drives[0]["parts"][0]["hides"] = json!("Not shown: music.");
    drives[1]["parts"][0]["hides"] = json!("");
    drives[1]["parts"]
        .as_array_mut()
        .unwrap()
        .push(own_part("Cam"));
    let plain = part(
        "sdv-S3/sdv1",
        "7e570003",
        "exfat",
        "exFAT",
        "no-files",
        None,
    );
    drives.push(drive("sdv-S3", vec![plain]));
    b.plug(drives);
    let p = b.part("sdu-S2/sdu2");
    assert_eq!(p["hiddenFiles"], "Not shown: music.");
    assert_eq!(p["scan"]["all"], false, "{p}");
    assert_eq!(
        b.part("sdt-S1/sdt1/photos")["hiddenFiles"],
        "Not shown: music."
    );
    assert_eq!(
        b.part("sdv-S3/sdv1")["hiddenFiles"],
        "",
        "a drive of no set"
    );
}

/// The server's own words too, and those that stay: the scan, the Plan, the copy, History.
#[test]
fn files_that_do_not_show_end_every_word_that_all_is_in_the_archive() {
    let b = bench(1);
    b.place.put("Photos/only.txt", &own(0));
    b.server.scan(&b.owner);
    let hides = |words: &str| {
        let mut d = pool(
            ["sdt-S1", "sdu-S2"],
            &b.drives[0],
            "1 of its 2 drives is here.",
        );
        d[0]["parts"][0]["hides"] = json!(words);
        d
    };
    let id = "sdt-S1/sdt1/photos";
    // News of the set is no warning.
    b.plug(hides(""));
    assert_eq!(b.part(id)["hiddenFiles"], "");
    let s = b.scan(id);
    assert_eq!(
        (&s["all"], &s["mayMiss"]),
        (&json!(true), &json!("")),
        "{s}"
    );
    // A volume is missing now: what was said before ends.
    b.plug(hides("Not shown: music."));
    let s = b.part(id)["scan"].clone();
    assert_eq!(
        (&s["nothingNew"], &s["all"]),
        (&json!(false), &json!(false))
    );
    let s = b.scan(id);
    assert!(
        s["mayMiss"].as_str().unwrap().contains("Do not wipe it"),
        "{s}"
    );
    let r = b
        .post("/api/drives/plan", json!({"part": b.key(id)}))
        .json();
    assert!(r["problem"].is_null(), "{r}");
    assert!(
        r["mayMiss"].as_str().unwrap().contains("do not show"),
        "{r}"
    );
    let copy = r["id"].as_i64().unwrap();
    let r = b.post("/api/drives/copy", json!({"id": copy}));
    assert_eq!(r.code, 200, "{}", text(&r));
    let c = wait_copy(&b.server, &b.owner, copy);
    let said = c["message"].as_str().unwrap();
    assert!(
        said.contains("Do not wipe it") && !said.contains("Nothing new came"),
        "{said}"
    );
    let history = b.get("/api/history").json().to_string();
    assert!(!history.contains("Nothing new came"), "{history}");
    // All shows again: the check of before is still of a time when it did not.
    b.plug(hides(""));
    let s = b.part(id)["scan"].clone();
    assert_eq!(s["all"], false);
    assert!(
        s["mayMiss"].as_str().unwrap().contains("Scan it again"),
        "{s}"
    );
}

#[test]
fn what_a_set_does_not_show_is_said_on_the_volumes_that_opened() {
    let b = bench(1);
    let words = "1 of its 2 drives is here. Not shown until the others are plugged in: photos.";
    b.plug(pool(["sdt-S1", "sdu-S2"], &b.drives[0], words));
    let id = "sdt-S1/sdt1/photos";
    assert_eq!(b.part(id)["hiddenFiles"], words);
    // They may be on the set's other drive: it says so too.
    assert_eq!(b.part("sdu-S2/sdu1")["hiddenFiles"], words);
    assert_eq!(b.places(&b.owner)[0]["mayMiss"], words);
    let family = b.person("Asha", "family");
    let seen = b.drive_of(&family, "sdt-S1")["parts"][1].clone();
    let said = seen["hiddenFiles"].as_str().unwrap();
    assert!(said.contains("Do not wipe it") && !said.contains("photos"));
    assert_eq!(b.places(&family)[0]["mayMiss"], said);
    let mut d = pool(["sdt-S1", "sdu-S2"], &b.drives[0], words);
    d[0]["parts"][0]["hides"] = json!("Not shown: photos.");
    b.plug(d);
    let all = b.drive_of(&family, "sdt-S1").to_string();
    assert!(!all.contains("Not shown: photos"), "{all}");
    // All is there: nothing is said.
    b.plug(pool(["sdt-S1", "sdu-S2"], &b.drives[0], ""));
    assert_eq!(b.part(id)["hiddenFiles"], "");
}

#[test]
fn a_note_of_an_open_drive_is_for_those_who_look_inside_and_closes_nothing() {
    let b = bench(1);
    let words = "The dates may be the day a file was made.";
    let p = part(
        "sdt-S/sdt1",
        "7e57d71e",
        "apfs",
        "Mac (APFS)",
        "mounted-ro",
        Some(&b.drives[0]),
    );
    b.plug(vec![drive(
        "sdt-S",
        vec![with(p, &[("message", json!(words))])],
    )]);
    for (name, role, want) in [("Asha", "family", words), ("Neha", "viewer", "")] {
        let who = b.person(name, role);
        let seen = b.drive_of(&who, "sdt-S")["parts"][0].clone();
        assert_eq!(seen["message"], want, "{role}");
    }
    assert_eq!(b.part("sdt-S/sdt1")["message"], words);
    let place = b.places(&b.owner)[0].clone();
    assert_eq!(
        (&place["open"], &place["message"]),
        (&json!(true), &json!(""))
    );
}

#[test]
fn eject_of_a_drive_with_volumes_names_the_drive_and_says_what_else_closes() {
    let b = bench(1);
    let mut drives = pool(["sdt-S1", "sdu-S2"], &b.drives[0], "");
    let boot = part("sdt-S1/sdt9", "b007", "vfat", "FAT", "unsupported", None);
    let boot = with(boot, &[("label", json!("BOOT"))]);
    drives[0]["parts"].as_array_mut().unwrap().insert(0, boot);
    b.plug(drives);
    let r = b.post("/api/drives/eject", json!({"disk": "sdt-S1"}));
    assert_eq!(r.code, 200, "{}", text(&r));
    assert_eq!(
        r.json()["text"],
        "Test Test Model was ejected. It is safe to unplug. The files of the other drives of its set closed too."
    );
}

#[test]
fn a_disc_is_known_by_itself_and_never_by_its_drive() {
    let b = bench(1);
    let disc = |drive: &str, uuid: &str| {
        let id = format!("{drive}/{}", drive.split('-').next().unwrap());
        part(
            &id,
            uuid,
            "iso9660",
            "CD or DVD",
            "mounted-ro",
            Some(&b.drives[0]),
        )
    };
    let a = disc("sr0-DRIVE1", "2019-05-04-10-11-12-00");
    assert_eq!(
        part_key(&a),
        part_key(&disc("sr1-DRIVE2", "2019-05-04-10-11-12-00"))
    );
    assert_eq!(
        part_key(&a),
        part_key(&disc("sr0", "2019-05-04-10-11-12-00"))
    );
    assert_ne!(
        part_key(&a),
        part_key(&disc("sr0-DRIVE1", "2020-05-04-10-11-12-00"))
    );
    b.plug(vec![drive("sr0-DRIVE1", vec![a])]);
    b.read_whole("sr0-DRIVE1/sr0", 0);
    // A disc has no serial: put in again, or another one like it, it is looked at again.
    b.plug(vec![drive(
        "sr1-DRIVE2",
        vec![disc("sr1-DRIVE2", "2019-05-04-10-11-12-00")],
    )]);
    let now = b.part("sr1-DRIVE2/sr1");
    assert!(now["scan"].is_null() && now["copy"].is_null(), "{now}");
    let why = now["checkLost"].as_str().unwrap();
    assert!(why.contains("disc") && !why.contains("This drive"), "{why}");
    // Taken out: an empty disc drive is no place to look at.
    let none = part("sr1-DRIVE2/sr1", "", "", "", "no-disc", None);
    b.plug(vec![drive("sr1-DRIVE2", vec![none])]);
    assert!(b.places(&b.owner).is_empty());
}

#[test]
fn a_file_system_without_a_number_or_with_an_odd_one_opens_too() {
    let b = bench(3);
    let long = "z".repeat(300);
    let odd = ["", "ab:cd ef/../g_h\u{202e}", long.as_str()];
    b.plug(
        odd.iter()
            .enumerate()
            .map(|(i, uuid)| {
                let d = format!("sdt{i}-SER{i}");
                let p = part(
                    &format!("{d}/sdt{i}1"),
                    uuid,
                    "minix",
                    "Old Linux",
                    "mounted-ro",
                    Some(&b.drives[i]),
                );
                drive(&d, vec![p])
            })
            .collect(),
    );
    for i in 0..odd.len() {
        b.read_whole(&format!("sdt{i}-SER{i}/sdt{i}1"), i);
    }
    let key = |id: &str, uuid: &str| part_key(&json!({"id": id, "uuid": uuid}));
    let mut all = std::collections::BTreeSet::new();
    let many = [
        "",
        "7E57D71E",
        "7E57-D71E",
        "2019-05-04-10-11-12-00",
        "12345678901234567890",
        "0be7ce11-0000-4000-8000-0be7ce110be7",
        "Ab3dEf-1a2b-3c4d-5e6f-7a8b-9c0d-gHiJkL",
        "a:b:c:d",
        "a:b:c:e",
        "a_b",
        "a/b",
        " ",
        "\u{fffd}\u{0}x",
        long.as_str(),
        &long[1..],
    ];
    for uuid in many {
        let k = key("sdt-S/sdt1", uuid);
        let ok = k.len() <= 64
            && k.bytes()
                .all(|c| c.is_ascii_alphanumeric() || b"-_".contains(&c));
        assert!(ok, "{uuid:?}: {k}");
        assert!(!tidydrive::drives::number_alone(&k), "{k}");
        assert_eq!(k, key("sdk-S/sdk1", uuid), "another plug-in");
        assert_ne!(k, key("sdt-S2/sdt1", uuid), "another drive");
        all.insert(k);
    }
    // " " is no number either.
    assert_eq!(all.len(), many.len() - 1, "{all:?}");
}

#[test]
fn odd_labels_are_shown_as_plain_words() {
    let b = bench(1);
    let mut p = part(
        "sdt-S/sdt1",
        "7e57d71e",
        "ext4",
        "Linux (ext4)",
        "mounted-ro",
        Some(&b.drives[0]),
    );
    p["label"] = json!(" Cam\u{202e}gpj.\n<b>x</b>\u{7} ");
    b.plug(vec![drive("sdt-S", vec![p])]);
    assert_eq!(b.part("sdt-S/sdt1")["label"], "Cam gpj. <b>x</b>");
    assert_eq!(b.places(&b.owner)[0]["name"], "Cam gpj. <b>x</b>");
    b.read_whole("sdt-S/sdt1", 0);
}

#[test]
fn family_and_viewers_hear_that_a_drive_is_locked_and_no_technical_facts() {
    let b = bench(1);
    let words = "Locked with LUKS version 2.";
    let p = with(
        part(
            "sdt-S/sdt1",
            "7e57d71e",
            "crypto_LUKS",
            "Locked Linux drive (LUKS)",
            "needs-password",
            None,
        ),
        &[
            ("message", json!(words)),
            ("unlock", json!(["password", "recovery-key"])),
            ("partuuid", json!("0be7ce11-01")),
        ],
    );
    b.plug(vec![drive("sdt-S", vec![p])]);
    let own = b.part("sdt-S/sdt1");
    assert_eq!(own["message"], words);
    assert_eq!(own["unlock"], json!(["password", "recovery-key"]));
    assert_eq!(b.places(&b.owner)[0]["message"], words);
    for (name, role) in [("Asha", "family"), ("Neha", "viewer")] {
        let who = b.person(name, role);
        let seen = b.drive_of(&who, "sdt-S")["parts"][0].clone();
        assert_eq!(seen["state"], "needs-password", "{role}: {seen}");
        assert_eq!(
            (&seen["message"], &seen["unlock"]),
            (&json!(""), &json!([])),
            "{role}: {seen}"
        );
        assert!(!seen.to_string().contains("0be7ce11-01"), "{role}: {seen}");
        assert!(!seen.to_string().contains("LUKS"), "{role}: {seen}");
        assert!(
            seen["uuid"].is_null() && seen["set"].is_null(),
            "{role}: {seen}"
        );
        for path in [
            "/api/places".to_string(),
            format!(
                "/api/place/list?place=drive:{}&rel=",
                own["key"].as_str().unwrap()
            ),
        ] {
            let said = text(&b.server.get(&path, &who));
            assert!(!said.contains("LUKS"), "{role} {path}: {said}");
        }
    }
}

/// A helper of the version before this one sends none of the new fields.
#[test]
fn a_helper_without_the_new_fields_works_as_before() {
    let b = bench(1);
    let mut p = part(
        "sdt-S/sdt1",
        "7E57D71E",
        "exfat",
        "",
        "mounted-ro",
        Some(&b.drives[0]),
    );
    for new in ["format", "inside", "unlock", "partuuid"] {
        p.as_object_mut().unwrap().remove(new);
    }
    b.plug(vec![drive("sdt-S", vec![p])]);
    b.read_whole("sdt-S/sdt1", 0);
    let r = b.post("/api/drives/eject", json!({"disk": "sdt-S"}));
    assert_eq!(r.code, 200, "{}", text(&r));
}
