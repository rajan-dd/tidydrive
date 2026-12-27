//! P4 change list 1, item 1: the lists Hide Safe Bin folders reads for family and a viewer of
//! some folders are the Folders screen's own; the list of Two panels stays the owner's.
//! Made-up names only (file 13).

mod common;
#[path = "common/server.rs"]
mod running;
#[path = "common/safe.rs"]
mod safe_kit;

use common::*;
use running::*;
use safe_kit::*;

#[test]
fn family_and_viewers_read_the_folder_lists_and_not_the_panel_list() {
    let place = Place::new();
    place.put("Kids/Asha/a.jpg", &noise(1, 100));
    place.put("Kids/Ravi/r.jpg", &noise(4, 800));
    let (server, config) = serve_root(&place, "", &safety_extra(""), &[]);
    let owner = server.login();
    server.scan(&owner);
    let conn = tidydrive::db::open(&config.db_path()).unwrap();
    let root: i64 = conn
        .query_row("SELECT id FROM roots", [], |r| r.get(0))
        .unwrap();
    let dir = |p: &str| {
        tidydrive::db::dir_at(&conn, root, p.as_bytes())
            .unwrap()
            .unwrap()
    };
    for role in ["family", "viewer"] {
        let c = server.person(&owner, role, role, &["Kids/Asha"]);
        // Every folder from the top down to theirs: the look walks them.
        for path in ["", "Kids", "Kids/Asha"] {
            for url in [
                format!("/api/tree/{}", dir(path)),
                format!("/api/tree/{}/rows?page=0", dir(path)),
            ] {
                let r = server.get(&url, &c);
                assert_eq!(r.code, 200, "{role} {url}");
                assert!(!String::from_utf8_lossy(&r.body).contains("Ravi"), "{url}");
            }
        }
        let url = format!("/api/panel/{}?hideBin=1", dir("Kids/Asha"));
        assert_eq!(server.get(&url, &c).code, 403, "{role}");
    }
}
