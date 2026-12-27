//! What "count only what the reader may see" costs: a measurement, not a check. A made-up
//! Archive of 160,000 files in 20,000 folders; each person's Folders and Two panels answers,
//! first after a change of the index (one count of the tree) and then again and again.
//!
//! Ignored in the gate; run by hand with `cargo test --release --features testing --test
//! measure_seen -- --ignored --nocapture`. Made-up names only (file 13).

mod common;
#[path = "common/server.rs"]
mod server;

use common::*;
use serde_json::json;
use server::*;
use std::time::Instant;

/// 20,000 folders of 8 files: 5,000 in each of four top folders, 1,250 of them side by side in
/// one folder. Every content is there twice.
fn made_up(place: &Place) {
    let root = place.root();
    std::thread::scope(|s| {
        for (t, top) in ["Kids/Asha", "Kids/Ravi", "Shared", "Owner/Private"]
            .iter()
            .enumerate()
        {
            let root = &root;
            s.spawn(move || {
                for d in 0..5_000usize {
                    let dir = root.join(format!("{top}/{}/{d:05}", d / 1_250));
                    std::fs::create_dir_all(&dir).unwrap();
                    for i in 0..8 {
                        let k = (t / 2) * 40_000 + d * 8 + i;
                        std::fs::write(dir.join(format!("{i}.jpg")), noise(k as u64, 200)).unwrap();
                    }
                }
            });
        }
    });
}

fn ms(server: &Server, cookie: &str, path: &str) -> (f64, usize) {
    let start = Instant::now();
    let r = server.get(path, cookie);
    let took = start.elapsed().as_secs_f64() * 1000.0;
    assert_eq!(r.code, 200, "{path}: {}", String::from_utf8_lossy(&r.body));
    (took, r.body.len())
}

#[test]
#[ignore = "a measurement, run by hand"]
fn the_answers_of_a_large_archive_stay_fast() {
    let place = Place::new();
    made_up(&place);
    let (server, config) = serve_root(&place, "hidden_prefixes=['Owner/Private']", "", &[]);
    let owner = server.login();
    let start = Instant::now();
    assert_eq!(server.post("/api/scan/start", &owner, "{}").code, 200);
    while server.get("/api/progress", &owner).json()["state"] != "done" {
        assert!(start.elapsed().as_secs() < 400, "the scan never ended");
        std::thread::sleep(std::time::Duration::from_millis(500));
    }
    println!("scan: {:.0} s", start.elapsed().as_secs_f64());
    let r = server.post(
        "/api/people/shared",
        &owner,
        &json!({"folders": ["Shared"]}).to_string(),
    );
    assert_eq!(r.code, 200);
    let people = [
        (
            "family",
            server.person(&owner, "Asha", "family", &["Kids/Asha"]),
        ),
        ("viewer", server.person(&owner, "Neha", "viewer", &[])),
        ("owner", server.login()),
    ];
    let conn = tidydrive::db::open(&config.db_path()).unwrap();
    let one = |sql: &str| conn.query_row(sql, [], |r| r.get::<_, i64>(0)).unwrap();
    println!(
        "{} files, {} folders",
        one("SELECT count(*) FROM files"),
        one("SELECT count(*) FROM dirs")
    );
    let root = one("SELECT id FROM roots");
    let at = |p: &str| {
        tidydrive::db::dir_at(&conn, root, p.as_bytes())
            .unwrap()
            .unwrap()
    };
    let (top, kids, wide) = (at(""), at("Kids"), at("Kids/Asha/0"));
    for binned in [0, 2_000] {
        // 2,000 single files in the Safe Bin: each is one more path to look at for a count.
        for n in 0..binned {
            conn.execute(
                "INSERT INTO bin_items(batch,n,kind,path,size,mtime_ns,ino,hash,files,bytes,grp,only_copy,
                   retention_days,state) VALUES('made-up',?1,'file',?2,1,1,1,'',1,1,1,0,30,'moved')",
                rusqlite::params![n, format!("Kids/Asha/0/{:05}/gone.jpg", n % 1_250).as_bytes()],
            )
            .unwrap();
        }
        println!("--- {binned} files in the Safe Bin");
        for (who, cookie) in &people {
            for path in [
                format!("/api/tree/{top}"),
                format!("/api/tree/{kids}"),
                format!("/api/tree/{wide}"),
                format!("/api/tree/{wide}/rows"),
                format!("/api/panel/{wide}"),
                "/api/home".to_string(),
            ] {
                // Two panels and the overview are not for family.
                if *who == "family" && !path.starts_with("/api/tree") {
                    continue;
                }
                // A change of the index: the next answer counts the tree again.
                conn.execute(
                    "INSERT INTO settings(key,value) VALUES('shield_version','1000')
                     ON CONFLICT(key) DO UPDATE SET value=value+1",
                    [],
                )
                .unwrap();
                let (first, len) = ms(&server, cookie, &path);
                let mut again: Vec<f64> = (0..15).map(|_| ms(&server, cookie, &path).0).collect();
                again.sort_by(f64::total_cmp);
                println!(
                    "{who:7} {path:22} first {first:7.1} ms, again {:6.1} ms (most {:6.1}), {len} bytes",
                    again[7], again[14]
                );
            }
        }
    }
}
