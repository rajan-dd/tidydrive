//! Times a whole scan against a scan of two folders, on a made-up tree in the folder named on
//! the command line: `scoped_speed <folder> [folders] [files in each]`. The tree is 3 copies
//! of each "album" in 3 places, so nearly every file is in a finding, as in a real Archive.

use std::time::Instant;
use tidydrive::config::Config;
use tidydrive::gate::Gate;
use tidydrive::{db, scan};

fn bytes(seed: u64, len: usize) -> Vec<u8> {
    let mut out = vec![0u8; len];
    blake3::Hasher::new()
        .update(&seed.to_le_bytes())
        .finalize_xof()
        .fill(&mut out);
    out
}

fn phases(conn: &rusqlite::Connection, run: i64) -> String {
    let (files, dirs): (i64, i64) = conn
        .query_row(
            "SELECT files_seen,dirs_seen FROM runs WHERE id=?1",
            [run],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .unwrap();
    format!("{files} files, {dirs} folders in the index")
}

fn main() {
    let mut args = std::env::args().skip(1);
    let place = std::path::PathBuf::from(args.next().expect("a folder to work in"));
    let albums: u64 = args.next().and_then(|a| a.parse().ok()).unwrap_or(400);
    let each: u64 = args.next().and_then(|a| a.parse().ok()).unwrap_or(100);
    let root = place.join("root");
    let t = Instant::now();
    for album in 0..albums {
        for (p, top) in ["Photos", "Backup 2019", "Laptop/Desktop"]
            .iter()
            .enumerate()
        {
            // The third place lacks every fifth album, so some files are in two places only.
            if p == 2 && album % 5 == 0 {
                continue;
            }
            let dir = root
                .join(top)
                .join(format!("y{}", album % 20))
                .join(format!("album {album}"));
            std::fs::create_dir_all(&dir).unwrap();
            for f in 0..each {
                std::fs::write(
                    dir.join(format!("{f}.jpg")),
                    bytes(album * 100_000 + f, 600),
                )
                .unwrap();
            }
        }
    }
    println!("tree made in {:.1} s", t.elapsed().as_secs_f64());
    let text = format!(
        "data_dir='{}'\n[root]\nname='Archive'\npath='{}'\nrequire_read_only=false\n\
         [rates]\noffice_mb_per_s=1000000\nother_mb_per_s=1000000\nstats_per_s=10000000\n\
         [pause]\nstart='04:00'\nend='04:00'\n[scan]\nfresh_minutes=0\n",
        place.join("data").display(),
        root.display()
    );
    let config: Config = toml::from_str(&text).unwrap();
    config.prepare_data_dir().unwrap();
    db::create(&config.db_path()).unwrap();
    let gate = Gate::new(config.schedule().unwrap());
    let whole = |what: &str| {
        let conn = db::open(&config.db_path()).unwrap();
        let run = scan::begin(&conn, &config).unwrap();
        let t = Instant::now();
        scan::run(conn, &config, &gate, run).unwrap();
        let conn = db::open(&config.db_path()).unwrap();
        println!(
            "{what}: {:.2} s ({})",
            t.elapsed().as_secs_f64(),
            phases(&conn, run)
        );
    };
    whole("first whole scan (reads every file)");
    whole("whole scan again, nothing changed");

    // What a merge does: files of one folder copied into another.
    let from = root.join("Backup 2019/y1/album 1");
    let to = root.join("Photos/y0/album 0");
    for f in 0..each {
        std::fs::copy(
            from.join(format!("{f}.jpg")),
            to.join(format!("from-1-{f}.jpg")),
        )
        .unwrap();
    }
    let conn = db::open(&config.db_path()).unwrap();
    let folders = [
        b"Backup 2019/y1/album 1".to_vec(),
        b"Photos/y0/album 0".to_vec(),
    ];
    let run = scan::begin_scoped(&conn, &config, &folders)
        .unwrap()
        .expect("two folders");
    let t = Instant::now();
    scan::run(conn, &config, &gate, run).unwrap();
    let conn = db::open(&config.db_path()).unwrap();
    println!(
        "scan of the two folders after the copies: {:.2} s ({})",
        t.elapsed().as_secs_f64(),
        phases(&conn, run)
    );
    drop(conn);
    whole("whole scan after it");
}
