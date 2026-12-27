//! Make Main folder and Remove Main folder (planning, handover 12 section Y and its
//! correction): one path behind every route (/api/main/set, /api/homes/set, the new entry on
//! Folders, which uses /api/main/set), the same checks, the same History line, the same Undo.
//! Nested Main folders are refused in plain words naming the other one; the top, TidyDrive's own
//! folders and drives are refused; who may decide is today's rule (the owner anywhere, family in
//! their own folders, never below a hidden prefix, viewers never); a clean-up Plan made before a
//! label change is refused at its run. Made-up names only (file 13).

mod common;
#[path = "common/server.rs"]
mod running;
#[path = "common/safe.rs"]
mod safe_kit;

use common::*;
use running::*;
use safe_kit::*;
use serde_json::{Value, json};

const HIDDEN: &str = "hidden_prefixes=['Kids/Asha/Private', 'Owner/Private']";

fn place() -> Place {
    let place = Place::new();
    place.put("Photos/a.png", &noise(1, 2000));
    place.put("Photos/Trip/b.png", &noise(2, 2000));
    place.put("Backup/a.png", &noise(1, 2000));
    place.put("Backup/Trip/b.png", &noise(2, 2000));
    place.put("Partly/a.png", &noise(1, 2000));
    place.put("Partly/only.txt", &noise(3, 500));
    place.put("Work/w.txt", &noise(4, 500));
    place.put("Kids/Asha/One/x.txt", &noise(5, 500));
    place.put("Kids/Asha/Two/y.txt", &noise(6, 500));
    place.put("Kids/Asha/Private/Deep/p.txt", &noise(7, 500));
    place.put("Owner/Private/Deep/o.txt", &noise(8, 500));
    place
}

struct Run {
    server: Server,
    config: tidydrive::config::Config,
    owner: String,
    /// Dropped last: the server goes first, then the made-up files.
    _place: Place,
}

fn start() -> Run {
    let place = place();
    let (server, config) = serve_root(&place, HIDDEN, &safety_extra(""), &[]);
    let owner = server.login();
    server.scan(&owner);
    Run {
        server,
        config,
        owner,
        _place: place,
    }
}

impl Run {
    fn conn(&self) -> rusqlite::Connection {
        tidydrive::db::open(&self.config.db_path()).unwrap()
    }
    fn dir(&self, path: &str) -> i64 {
        let conn = self.conn();
        let root = tidydrive::scan::root_id(&conn, &self.config).unwrap();
        tidydrive::db::dir_at(&conn, root, path.as_bytes())
            .unwrap()
            .unwrap_or_else(|| panic!("{path} is not in the index"))
    }
    fn main_set(&self, cookie: &str, path: &str, main: bool) -> Reply {
        self.server.post(
            "/api/main/set",
            cookie,
            &json!({"dir": self.dir(path), "main": main}).to_string(),
        )
    }
    fn homes_set(&self, cookie: &str, path: &str, label: &str) -> Reply {
        self.server.post(
            "/api/homes/set",
            cookie,
            &json!({"dir": self.dir(path), "label": label}).to_string(),
        )
    }
    fn labels(&self) -> Vec<(String, String)> {
        self.conn()
            .prepare("SELECT path,label FROM folder_labels ORDER BY path")
            .unwrap()
            .query_map([], |r| {
                Ok((
                    String::from_utf8_lossy(&r.get::<_, Vec<u8>>(0)?).into_owned(),
                    r.get(1)?,
                ))
            })
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap()
    }
    fn label_lines(&self) -> Vec<(String, Value)> {
        self.conn()
            .prepare("SELECT text,detail FROM history WHERE kind='label' ORDER BY seq")
            .unwrap()
            .query_map([], |r| {
                Ok((
                    r.get(0)?,
                    serde_json::from_str(&r.get::<_, String>(1)?).unwrap(),
                ))
            })
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap()
    }
}

fn words(r: &Reply) -> String {
    serde_json::from_slice::<Value>(&r.body)
        .ok()
        .and_then(|v| v["error"].as_str().map(String::from))
        .unwrap_or_else(|| String::from_utf8_lossy(&r.body).into_owned())
}

#[test]
fn both_routes_end_in_one_path_with_the_same_history_line_and_undo() {
    let run = start();
    let a = run.main_set(&run.owner, "Photos", true);
    assert_eq!(a.code, 200, "{}", words(&a));
    let b = run.homes_set(&run.owner, "Work", "home");
    assert_eq!(b.code, 200, "{}", words(&b));
    let lines = run.label_lines();
    let texts: Vec<&str> = lines.iter().map(|l| l.0.as_str()).collect();
    assert_eq!(
        texts,
        [
            "Sam made Photos a Main folder. Nothing moved.",
            "Sam made Work a Main folder. Nothing moved."
        ]
    );
    assert_eq!(lines[1].1["label"], "home");
    // Who set it is written the same way on both routes.
    let set_by: Vec<String> = run
        .conn()
        .prepare("SELECT set_by FROM folder_labels ORDER BY path")
        .unwrap()
        .query_map([], |r| r.get(0))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap();
    assert_eq!(set_by, ["Sam", "Sam"]);
    // The one Undo takes back a label set on either route.
    let undo = run.server.post(
        "/api/main/set",
        &run.owner,
        &json!({"dir": run.dir("Work"), "main": false, "back_to": "none"}).to_string(),
    );
    assert_eq!(undo.code, 200, "{}", words(&undo));
    assert_eq!(run.labels(), [("Photos".into(), "home".into())]);
}

#[test]
fn a_folder_inside_a_main_folder_is_refused_on_every_route() {
    let run = start();
    assert_eq!(run.main_set(&run.owner, "Photos", true).code, 200);
    let preview = run.server.post(
        "/api/main/preview",
        &run.owner,
        &json!({"dir": run.dir("Photos/Trip"), "main": true}).to_string(),
    );
    for r in [
        preview,
        run.main_set(&run.owner, "Photos/Trip", true),
        run.homes_set(&run.owner, "Photos/Trip", "home"),
    ] {
        assert_eq!(r.code, 409, "{}", words(&r));
        assert_eq!(
            words(&r),
            "Trip is inside the Main folder Photos. Remove that one first, or pick it instead."
        );
    }
    assert_eq!(run.labels(), [("Photos".into(), "home".into())]);
}

#[test]
fn a_folder_that_holds_a_main_folder_is_refused_on_every_route() {
    let run = start();
    assert_eq!(run.main_set(&run.owner, "Photos/Trip", true).code, 200);
    for r in [
        run.main_set(&run.owner, "Photos", true),
        run.homes_set(&run.owner, "Photos", "home"),
    ] {
        assert_eq!(r.code, 409, "{}", words(&r));
        assert_eq!(
            words(&r),
            "Photos holds the Main folder Photos > Trip. Remove that one first, or pick it instead."
        );
    }
    assert_eq!(run.labels(), [("Photos/Trip".into(), "home".into())]);
}

#[test]
fn the_top_tidydrives_own_folders_and_drives_are_refused() {
    let run = start();
    let top = run.dir("");
    // The pages name the top folder 0.
    for route in ["/api/main/set", "/api/homes/set"] {
        let r = run.server.post(
            route,
            &run.owner,
            &json!({"dir": 0, "main": true, "label": "home"}).to_string(),
        );
        assert_eq!(r.code, 400, "{route}: {}", words(&r));
        assert_eq!(words(&r), "Choose a folder inside the top folder.");
    }
    // The Safe Bin is never in the index; were a row of it there, it is still refused.
    {
        let conn = run.conn();
        let generation: i64 = conn
            .query_row("SELECT max(generation) FROM dirs", [], |r| r.get(0))
            .unwrap();
        let root = tidydrive::scan::root_id(&conn, &run.config).unwrap();
        conn.execute(
            "INSERT INTO dirs(root_id,parent_id,depth,name,generation) VALUES(?1,?2,1,?3,?4)",
            rusqlite::params![root, top, b".tidydrive-safebin".to_vec(), generation],
        )
        .unwrap();
    }
    for route in ["/api/main/set", "/api/homes/set"] {
        let r = run.server.post(
            route,
            &run.owner,
            &json!({"dir": run.dir(".tidydrive-safebin"), "main": true, "label": "home"})
                .to_string(),
        );
        // Refused: the Folders tree never shows it (404), and the label check names it.
        assert!(
            r.code == 400 || r.code == 404,
            "{route}: {} {}",
            r.code,
            words(&r)
        );
        assert!(
            r.code == 404
                || words(&r) == "That is TidyDrive's own folder. It cannot be a Main folder.",
            "{}",
            words(&r)
        );
    }
    // A drive cannot even be named: the routes take Archive folders only.
    for route in ["/api/main/set", "/api/homes/set", "/api/main/preview"] {
        let r = run.server.post(
            route,
            &run.owner,
            r#"{"dir": "drive:7e57d71e", "main": true, "label": "home"}"#,
        );
        assert!((400..500).contains(&r.code), "{route}: {}", r.code);
    }
    assert!(run.labels().is_empty(), "{:?}", run.labels());
}

#[test]
fn who_may_set_a_main_folder_on_every_route() {
    let run = start();
    let family = run
        .server
        .person(&run.owner, "Asha", "family", &["Kids/Asha"]);
    let viewer_all = run.server.person(&run.owner, "Tara", "viewer", &[]);
    let viewer_some = run.server.person(&run.owner, "Neha", "viewer", &["Kids"]);
    // Family, inside their own folders: allowed on both routes.
    let r = run.main_set(&family, "Kids/Asha/One", true);
    assert_eq!(r.code, 200, "{}", words(&r));
    let r = run.homes_set(&family, "Kids/Asha/Two", "home");
    assert_eq!(r.code, 200, "{}", words(&r));
    // Outside them, and below a hidden prefix: refused, nothing written.
    for path in ["Work", "Kids/Asha/Private/Deep"] {
        let r = run.main_set(&family, path, true);
        assert!(
            r.code == 403 || r.code == 404,
            "{path}: {} {}",
            r.code,
            words(&r)
        );
        let r = run.homes_set(&family, path, "home");
        assert!(
            r.code == 403 || r.code == 404,
            "{path}: {} {}",
            r.code,
            words(&r)
        );
    }
    // Viewers of both kinds: refused on both routes.
    for viewer in [&viewer_all, &viewer_some] {
        assert_eq!(run.main_set(viewer, "Kids/Asha/One", false).code, 403);
        assert_eq!(run.homes_set(viewer, "Work", "home").code, 403);
    }
    // The owner, below a hidden prefix: allowed.
    let r = run.main_set(&run.owner, "Owner/Private/Deep", true);
    assert_eq!(r.code, 200, "{}", words(&r));
    assert_eq!(
        run.labels(),
        [
            ("Kids/Asha/One".into(), "home".into()),
            ("Kids/Asha/Two".into(), "home".into()),
            ("Owner/Private/Deep".into(), "home".into()),
        ]
    );
}

#[test]
fn a_clean_up_plan_made_before_a_main_folder_change_is_refused_at_its_run() {
    let run = start();
    assert_eq!(run.main_set(&run.owner, "Photos", true).code, 200);
    let plan = run.server.post(
        "/api/cleanup/plan",
        &run.owner,
        &json!({"ask": {"kind": "folder", "dir": run.dir("Backup")}, "days": 30}).to_string(),
    );
    assert_eq!(plan.code, 200, "{}", words(&plan));
    let plan = plan.json();
    // Photos stops being the Main folder: the copies the Plan keeps are not kept any more.
    assert_eq!(run.main_set(&run.owner, "Photos", false).code, 200);
    let ran = run.server.post(
        "/api/cleanup/run",
        &run.owner,
        &json!({"plan": plan["id"], "confirm": plan["button"], "typed": "MOVE"}).to_string(),
    );
    assert_eq!(ran.code, 409, "{}", words(&ran));
    assert_eq!(
        words(&ran),
        "The Main folders changed since this Plan was made. Make a new Plan."
    );
    let left: i64 = run
        .conn()
        .query_row("SELECT count(*) FROM bin_items", [], |r| r.get(0))
        .unwrap();
    assert_eq!(left, 0, "nothing moved");
}

#[test]
fn a_partly_folder_may_become_main_and_the_preview_counts_its_files() {
    let run = start();
    let preview = run.server.post(
        "/api/main/preview",
        &run.owner,
        &json!({"dir": run.dir("Partly"), "main": true}).to_string(),
    );
    assert_eq!(preview.code, 200, "{}", words(&preview));
    assert_eq!(preview.json()["files"], 2);
    let r = run.main_set(&run.owner, "Partly", true);
    assert_eq!(r.code, 200, "{}", words(&r));
    assert_eq!(run.labels(), [("Partly".into(), "home".into())]);
}

/// Round 6: a shared folder is one family may see, not one they decide about, on every route.
#[test]
fn family_may_not_label_a_shared_folder_on_any_route() {
    let run = start();
    let family = run
        .server
        .person(&run.owner, "Asha", "family", &["Kids/Asha"]);
    let shared = run.server.post(
        "/api/people/shared",
        &run.owner,
        r#"{"folders":["Backup"]}"#,
    );
    assert_eq!(shared.code, 200, "{}", words(&shared));
    // Family sees it in the tree, and may not make it a Main folder.
    let tree = run.server.get("/api/tree/0", &family).json();
    assert!(tree.to_string().contains("Backup"), "{tree}");
    for r in [
        run.main_set(&family, "Backup", true),
        run.homes_set(&family, "Backup", "home"),
        run.server.post(
            "/api/main/preview",
            &family,
            &json!({"dir": run.dir("Backup"), "main": true}).to_string(),
        ),
    ] {
        assert_eq!(r.code, 403, "{}", words(&r));
    }
    // Nor the Main folders list or the By folder page, which family does not open.
    assert_eq!(run.server.get("/api/homes", &family).code, 403);
    assert!(run.labels().is_empty(), "{:?}", run.labels());
}

/// What family sees and may not change, and what they do not see, in every form of the three
/// routes that label a folder: what is in sight is refused in the words that say who decides,
/// what is not answers as a folder that is not there, and nothing is changed.
#[test]
fn family_labels_only_in_their_own_folders_in_every_form() {
    let run = start();
    let family = run
        .server
        .person(&run.owner, "Asha", "family", &["Kids/Asha"]);
    let shared = run.server.post(
        "/api/people/shared",
        &run.owner,
        r#"{"folders":["Backup"]}"#,
    );
    assert_eq!(shared.code, 200, "{}", words(&shared));
    let decides = "Only Sam decides about this folder. You can suggest a change to them.";
    let gone = "This folder is not in the list any more.";
    let ask = |dir: i64| -> Vec<(String, Reply)> {
        let mut out = Vec::new();
        for (route, form) in [
            ("/api/main/preview", json!({"dir": dir, "main": true})),
            ("/api/main/preview", json!({"dir": dir, "main": false})),
            ("/api/main/set", json!({"dir": dir, "main": true})),
            ("/api/main/set", json!({"dir": dir, "main": false})),
            (
                "/api/main/set",
                json!({"dir": dir, "main": true, "back_to": "none"}),
            ),
            ("/api/homes/set", json!({"dir": dir, "label": "home"})),
            ("/api/homes/set", json!({"dir": dir, "label": "old"})),
            ("/api/homes/set", json!({"dir": dir, "label": "undecided"})),
            (
                "/api/homes/set",
                json!({"dir": dir, "label": "home", "preview": true}),
            ),
            (
                "/api/homes/set",
                json!({"dir": dir, "label": "home", "instead": true}),
            ),
        ] {
            out.push((
                format!("{route} {form}"),
                run.server.post(route, &family, &form.to_string()),
            ));
        }
        out
    };
    for (dir, code, text) in [
        (run.dir("Backup"), 403, decides),
        // Only on the way to theirs.
        (run.dir("Kids"), 403, decides),
        // Below a hidden prefix in their own folder, and outside all of theirs.
        (run.dir("Kids/Asha/Private/Deep"), 404, gone),
        (run.dir("Partly"), 404, gone),
        (9_999_999, 404, gone),
    ] {
        for (what, r) in ask(dir) {
            assert_eq!((r.code, words(&r).as_str()), (code, text), "{what}");
        }
    }
    assert!(run.labels().is_empty(), "{:?}", run.labels());
    // In their own folder they do decide, by the same routes.
    let own = run.homes_set(&family, "Kids/Asha/One", "home");
    assert_eq!(own.code, 200, "{}", words(&own));
}

/// Round 8 (UI review round 3, R3-2, as planning worded it): a reader who may not see the other
/// Main folder is told only what she can act on, "This folder cannot be made a Main folder. Ask
/// <the owner>.", and not why; the owner keeps the words that name it.
#[test]
fn the_nesting_words_are_true_for_each_reader() {
    let run = start();
    let family = run
        .server
        .person(&run.owner, "Asha", "family", &["Kids/Asha"]);
    // Kids is a Main folder, not one Asha may see as hers.
    assert_eq!(run.main_set(&run.owner, "Kids", true).code, 200);
    for r in [
        run.main_set(&family, "Kids/Asha/One", true),
        run.homes_set(&family, "Kids/Asha/One", "home"),
    ] {
        assert_eq!(r.code, 409, "{}", words(&r));
        assert_eq!(
            words(&r),
            "This folder cannot be made a Main folder. Ask Sam."
        );
    }
    // The owner is told which, and what to do.
    let r = run.main_set(&run.owner, "Kids/Asha/One", true);
    assert_eq!(
        words(&r),
        "One is inside the Main folder Kids. Remove that one first, or pick it instead."
    );
    assert_eq!(run.main_set(&run.owner, "Kids", false).code, 200);
    // A Main folder below a hidden prefix in her folder: she holds it without seeing it.
    assert_eq!(
        run.main_set(&run.owner, "Kids/Asha/Private/Deep", true)
            .code,
        200
    );
    let r = run.main_set(&family, "Kids/Asha", true);
    assert_eq!(r.code, 409, "{}", words(&r));
    assert_eq!(
        words(&r),
        "This folder cannot be made a Main folder. Ask Sam."
    );
}

/// The owner's name in those words is the app's own (config), never a fixed one.
#[test]
fn the_nesting_words_name_the_owner_of_this_app() {
    let place = place();
    let (server, config) = serve_root(
        &place,
        HIDDEN,
        "[safety]\nsnapshots='off'\nowner_name='Joel'\n",
        &[],
    );
    let owner = server.login();
    server.scan(&owner);
    let run = Run {
        server,
        config,
        owner,
        _place: place,
    };
    let family = run
        .server
        .person(&run.owner, "Asha", "family", &["Kids/Asha"]);
    assert_eq!(run.main_set(&run.owner, "Kids", true).code, 200);
    let r = run.main_set(&family, "Kids/Asha/One", true);
    assert_eq!(r.code, 409, "{}", words(&r));
    assert_eq!(
        words(&r),
        "This folder cannot be made a Main folder. Ask Joel."
    );
}
