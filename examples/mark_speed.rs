//! Times Protect marks on a made-up index with 25,000 file findings. Nothing on disk is scanned:
//! the rows are written straight into a new index in the folder named on the command line.

use rusqlite::{Connection, params};
use std::time::Instant;
use tidydrive::config::Config;
use tidydrive::findings::View;
use tidydrive::keeper::Label;
use tidydrive::marks::{self, NewMark};
use tidydrive::scan::groups;
use tidydrive::shield::MarkKind;
use tidydrive::{db, homes, scan};

const ALBUMS: usize = 1000;
const FILES: usize = 25;
const PLACES: [&str; 4] = ["Photos", "Backup 2019", "Laptop/Desktop", "Disk copy"];

struct Maker<'c> {
    conn: &'c Connection,
    root: i64,
    next_dir: i64,
    next_file: i64,
}

impl Maker<'_> {
    fn dir(&mut self, parent: i64, depth: i64, name: &str, print: Option<[u8; 32]>) -> i64 {
        self.next_dir += 1;
        self.conn
            .prepare_cached(
                "INSERT INTO dirs(id,root_id,parent_id,depth,name,mtime_ns,generation,walked,listed_whole,fingerprint,total_size,file_count)
                 VALUES(?1,?2,?3,?4,?5,?6,1,1,1,?7,?8,?9)",
            )
            .unwrap()
            .execute(params![
                self.next_dir, self.root, parent, depth, name.as_bytes(),
                self.next_dir * 10_000_000_000, print.map(|p| p.to_vec()),
                FILES as i64 * 3_000_000, FILES as i64
            ])
            .unwrap();
        self.next_dir
    }
    fn file(&mut self, dir: i64, name: &str, size: i64, hash: Option<[u8; 32]>) -> i64 {
        self.next_file += 1;
        self.conn
            .prepare_cached(
                "INSERT INTO files(id,dir_id,name,ext,size,mtime_ns,ctime_ns,dev,ino,nlink,full_hash,generation,status)
                 VALUES(?1,?2,?3,'jpg',?4,?5,0,1,?1,1,?6,1,'ok')",
            )
            .unwrap()
            .execute(params![
                self.next_file, dir, name.as_bytes(), size,
                self.next_file * 10_000_000_000, hash.map(|h| h.to_vec())
            ])
            .unwrap();
        self.next_file
    }
}

fn group(conn: &Connection, kind: &str, key: &[u8; 32], size: i64, items: &[i64]) {
    conn.prepare_cached(
        "INSERT INTO groups(kind,key_hash,members,unit_size,file_count,reclaimable) VALUES(?1,?2,?3,?4,1,0)",
    )
    .unwrap()
    .execute(params![kind, key.to_vec(), items.len() as i64, size])
    .unwrap();
    let id = conn.last_insert_rowid();
    for item in items {
        conn.prepare_cached("INSERT INTO group_members(group_id,item_id) VALUES(?1,?2)")
            .unwrap()
            .execute([id, *item])
            .unwrap();
    }
}

fn make(conn: &Connection, root: i64) {
    conn.execute_batch("BEGIN").unwrap();
    conn.execute(
        "INSERT INTO runs(id,root_id,generation,started,finished,phase,state) VALUES(1,?1,1,1,2,'done','done')",
        [root],
    )
    .unwrap();
    let mut m = Maker {
        conn,
        root,
        next_dir: 0,
        next_file: 0,
    };
    let top = m.dir(0, 0, "", None);
    let mut places = Vec::new();
    for place in PLACES {
        let (mut at, mut depth) = (top, 0);
        for part in place.split('/') {
            depth += 1;
            at = m.dir(at, depth, part, None);
        }
        places.push((at, depth));
    }
    let key = |n: usize, f: usize| *blake3::hash(format!("{n} {f}").as_bytes()).as_bytes();
    for n in 0..ALBUMS {
        // Two in five albums are the same in every place; the others have a file of their own.
        let whole = n % 5 < 2;
        let print = whole.then(|| key(n, 9999));
        let mut dirs = Vec::new();
        let mut items: Vec<Vec<i64>> = vec![Vec::new(); FILES];
        for (p, (place, depth)) in places.iter().enumerate() {
            if (n + p) % 4 == 3 {
                continue;
            }
            let dir = m.dir(*place, depth + 1, &format!("Album {n}"), print);
            dirs.push(dir);
            for (f, list) in items.iter_mut().enumerate() {
                let sub = m.next_file + 1;
                list.push(m.file(
                    dir,
                    &format!("IMG_{f:04}.jpg"),
                    3_000_000 + f as i64,
                    Some(key(n, f)),
                ));
                if !whole && f % 5 == 0 {
                    m.file(dir, &format!("own {sub}.bin"), 1_000_000_000 + sub, None);
                }
            }
            if n % 50 == 0 && !whole {
                let svn = m.dir(dir, depth + 2, ".svn", None);
                m.file(svn, "wc.db", 2_000_000_000 + dir, None);
            }
        }
        for (f, list) in items.iter().enumerate() {
            group(conn, "file", &key(n, f), 3_000_000 + f as i64, list);
        }
        if whole {
            group(
                conn,
                "folder",
                &key(n, 9999),
                FILES as i64 * 3_000_000,
                &dirs,
            );
        }
    }
    // Files that are nowhere else.
    let alone = m.dir(top, 1, "Own", None);
    for d in 0..800 {
        let dir = m.dir(alone, 2, &format!("Job {d}"), None);
        for f in 0..100 {
            m.file(
                dir,
                &format!("part {f}.dwg"),
                3_000_000_000 + (d * 100 + f) as i64,
                None,
            );
        }
    }
    conn.execute_batch("COMMIT;").unwrap();
}

fn main() {
    let data = std::env::args().nth(1).expect("a folder for the index");
    let _ = std::fs::remove_dir_all(&data);
    let config: Config = toml::from_str(&format!(
        "data_dir='{data}'\n[root]\nname='Archive'\npath='/nowhere'\nrequire_read_only=false\n"
    ))
    .unwrap();
    config.prepare_data_dir().unwrap();
    let mut conn = db::create(&config.db_path()).unwrap();
    let root = scan::root_id(&conn, &config).unwrap();
    make(&conn, root);
    let count = |sql: &str| conn.query_row(sql, [], |r| r.get::<_, i64>(0)).unwrap();
    println!(
        "{} findings, {} files, {} folders",
        count("SELECT count(*) FROM groups"),
        count("SELECT count(*) FROM files"),
        count("SELECT count(*) FROM dirs")
    );
    let t = Instant::now();
    marks::start(&mut conn, &config, root).unwrap();
    println!("everything settled: {:.2} s", t.elapsed().as_secs_f64());
    let t = Instant::now();
    groups::settle_if_ready(&conn, &config.root, root, groups::Scope::All).unwrap();
    println!("nothing to do: {:.3} s", t.elapsed().as_secs_f64());
    let key = blake3::hash(b"1 7").as_bytes().to_vec();
    let marks = [
        (
            "one copy",
            MarkKind::Copy,
            "Backup 2019/Album 11/IMG_0003.jpg",
            None,
        ),
        (
            "all copies of a file",
            MarkKind::Same,
            "Photos/Album 1/IMG_0007.jpg",
            Some(key),
        ),
        (
            "files in a folder",
            MarkKind::Folder,
            "Disk copy/Album 12",
            None,
        ),
        (
            "a folder and below",
            MarkKind::Tree,
            "Backup 2019/Album 20",
            None,
        ),
        ("a whole top folder", MarkKind::Tree, "Backup 2019", None),
    ];
    let conn = db::open(&config.db_path()).unwrap();
    for (name, kind, path, hash) in marks {
        let mark = NewMark {
            kind,
            path: path.into(),
            hash,
            size: Some(1),
            mtime_ns: Some(1),
        };
        let t = Instant::now();
        marks::add(&conn, &config, root, &mark, "admin")
            .unwrap()
            .unwrap();
        let set = t.elapsed().as_secs_f64();
        let id: i64 = conn
            .query_row("SELECT max(id) FROM protect_marks", [], |r| r.get(0))
            .unwrap();
        let t = Instant::now();
        marks::remove(&conn, &config, root, id).unwrap().unwrap();
        println!(
            "{name}: set {set:.2} s, removed {:.2} s",
            t.elapsed().as_secs_f64()
        );
    }
    let wish = |preview| homes::Wish {
        label: Label::Home,
        instead: false,
        preview,
    };
    for preview in [true, false] {
        let t = Instant::now();
        homes::set(&conn, &config, root, b"Photos", wish(preview), "admin").unwrap();
        println!(
            "Home is Photos, {}: {:.2} s",
            if preview { "preview" } else { "set" },
            t.elapsed().as_secs_f64()
        );
    }
    let mark = NewMark {
        kind: MarkKind::Tree,
        path: b"Backup 2019/Album 20".to_vec(),
        hash: None,
        size: None,
        mtime_ns: None,
    };
    let t = Instant::now();
    marks::add(&conn, &config, root, &mark, "admin").unwrap();
    println!(
        "a folder and below, with a Home: set {:.2} s",
        t.elapsed().as_secs_f64()
    );
    for (name, from) in [("the Plan", "plan"), ("By folder, the top", "top")] {
        let t = Instant::now();
        let mut view = View::new(&conn, &config.root, root).unwrap();
        match from {
            "plan" => drop(view.plan(&config.root, false, 0).unwrap()),
            _ => drop(view.by_folder(0, 0).unwrap()),
        }
        println!("{name}: {:.2} s", t.elapsed().as_secs_f64());
    }
    // The Two panels page: the first rows of a folder, with the other panel's folder beside.
    let at = |path: &str| db::dir_at(&conn, root, path.as_bytes()).unwrap().unwrap();
    let mut view = View::new(&conn, &config.root, root).unwrap();
    for (name, path, vs) in [
        ("the top folder", "", "Photos"),
        ("a folder of 1,000 folders", "Photos", "Backup 2019"),
        ("an album", "Photos/Album 4", "Backup 2019/Album 4"),
        ("a folder of 100 files", "Own/Job 7", "Own/Job 8"),
    ] {
        let ask = tidydrive::panels::Ask {
            limit: 60,
            vs: Some(at(vs)),
            ..Default::default()
        };
        let t = Instant::now();
        let first = view.panel(at(path), &ask).unwrap().unwrap();
        let ms = t.elapsed().as_secs_f64() * 1000.0;
        let more = tidydrive::panels::Ask { offset: 60, ..ask };
        let t = Instant::now();
        view.panel(at(path), &more).unwrap().unwrap();
        println!(
            "first {} rows of {name}: {ms:.0} ms, the next ones {:.0} ms",
            first["rows"].as_array().unwrap().len(),
            t.elapsed().as_secs_f64() * 1000.0
        );
    }
    let t = Instant::now();
    view.compare(at("Photos"), at("Backup 2019")).unwrap();
    println!(
        "Photos compared with Backup 2019: {:.0} ms",
        t.elapsed().as_secs_f64() * 1000.0
    );
    let away = tidydrive::scan::plan::Away::new(&config.root);
    let t = Instant::now();
    let s = view
        .selection(true, None, &away, &[], &[at("Backup 2019")], &[], &[])
        .unwrap();
    println!(
        "Backup 2019 marked, {} files: {:.0} ms",
        s["files"],
        t.elapsed().as_secs_f64() * 1000.0
    );
}
