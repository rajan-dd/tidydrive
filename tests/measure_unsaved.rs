//! How long it takes to write down a file whose folder could not be saved, in a big folder where
//! every save fails. Run by hand: `cargo test --features testing --test measure_unsaved -- --ignored
//! --nocapture`.

mod common;

use common::*;
use std::time::Instant;
use tidydrive::places::Place::Archive;
use tidydrive::safe::disk::Folder;
use tidydrive::safe::unsaved;

const FILES: usize = 20_000;
const FAILS: usize = 300;

#[test]
#[ignore]
fn a_file_noted_in_a_big_folder() {
    let place = Place::new();
    let big = place.root().join("Big");
    std::fs::create_dir_all(&big).unwrap();
    for n in 0..FILES {
        std::fs::write(big.join(format!("{n}.jpg")), b"x").unwrap();
    }
    let config = place.config("");
    let conn = tidydrive::db::open(&config.db_path()).unwrap();
    let dir = Folder::open_path(&big).unwrap();
    let mut took = Vec::new();
    for n in 0..FAILS {
        let name = format!("new {n}.jpg");
        std::fs::write(big.join(&name), b"y").unwrap();
        let st = dir.stat(name.as_bytes()).unwrap();
        let path = format!("Big/{name}");
        let at = Instant::now();
        unsaved::note(&conn, &Archive, &dir, path.as_bytes(), &st).unwrap();
        took.push(at.elapsed().as_secs_f64() * 1000.0);
    }
    let first = took.remove(0);
    took.sort_by(f64::total_cmp);
    let mean = took.iter().sum::<f64>() / took.len() as f64;
    println!(
        "{FILES} files: the first {first:.1} ms, then {mean:.2} ms each ({:.2} ms at half, {:.2} ms at most)",
        took[took.len() / 2],
        took[took.len() - 1]
    );
}
