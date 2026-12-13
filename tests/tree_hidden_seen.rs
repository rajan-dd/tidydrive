//! A hidden folder is the owner's: a person shown only some folders (family, or a viewer of
//! some folders) never gets its name in a folder's children, nor the folder by its id (planning
//! AS MUST 2, the two web_folders.rs changes of eeb26a4, carried into the group 1 hotfix by
//! planning AZ). Made-up names only (file 13).

mod common;
#[path = "common/server.rs"]
mod running;

use common::*;
use running::*;

struct World {
    _place: Place,
    server: Server,
    ravi: String,
    neha: String,
    owner_dir: i64,
    private: i64,
    trip: i64,
}

fn world() -> World {
    let place = Place::new();
    place.put("Owner/Private/notes.txt", &noise(1, 900));
    place.put("Owner/Private/Trip 2019/0.jpg", &noise(2, 900));
    place.put("Owner/Album/x.jpg", &noise(3, 900));
    let (server, config) = serve_root(
        &place,
        "hidden_prefixes=['Owner/Private']",
        "[safety]\nsnapshots='off'\nowner_name='Sam'\n",
        &[],
    );
    let owner = server.login();
    server.scan(&owner);
    let ravi = server.person(&owner, "Ravi", "family", &["Owner"]);
    let neha = server.person(&owner, "Neha", "viewer", &["Owner"]);
    let conn = tidydrive::db::open(&config.db_path()).unwrap();
    let root = tidydrive::scan::root_id(&conn, &config).unwrap();
    let id = |p: &str| {
        tidydrive::db::dir_at(&conn, root, p.as_bytes())
            .unwrap()
            .unwrap()
    };
    let (owner_dir, private, trip) = (
        id("Owner"),
        id("Owner/Private"),
        id("Owner/Private/Trip 2019"),
    );
    drop(conn);
    World {
        _place: place,
        server,
        ravi,
        neha,
        owner_dir,
        private,
        trip,
    }
}

/// The second change: a folder's children never name a hidden folder.
#[test]
fn a_hidden_folder_is_never_listed_for_a_person_shown_some_folders() {
    let w = world();
    for (who, cookie) in [("family", &w.ravi), ("a viewer of some", &w.neha)] {
        let tree = w.server.get(&format!("/api/tree/{}", w.owner_dir), cookie);
        assert_eq!(tree.code, 200, "{who}");
        let names: Vec<String> = tree.json()["children"]
            .as_array()
            .unwrap()
            .iter()
            .map(|c| c["name"].as_str().unwrap().to_string())
            .collect();
        assert_eq!(names, vec!["Album"], "{who}: the children of Owner");
    }
}

/// The first change: a hidden folder, or one below it, is not opened by its id.
#[test]
fn a_hidden_folder_is_never_opened_by_its_id_for_a_person_shown_some_folders() {
    let w = world();
    for (who, cookie) in [("family", &w.ravi), ("a viewer of some", &w.neha)] {
        for dir in [w.private, w.trip] {
            for route in [format!("/api/tree/{dir}"), format!("/api/tree/{dir}/rows")] {
                let got = w.server.get(&route, cookie);
                assert_eq!(
                    got.code,
                    404,
                    "{who} {route}: {}",
                    String::from_utf8_lossy(&got.body)
                );
                let body = String::from_utf8_lossy(&got.body);
                assert!(
                    !body.contains("Private") && !body.contains("Trip"),
                    "{body}"
                );
            }
        }
    }
}
