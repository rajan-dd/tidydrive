//! CARRIED item 2 of T1b (planning AE SHOULD 7): a measurement, not a check. A copy job's
//! journal is read whole by every step, list page and Undo; for the largest copy (200,000
//! files) this measures the journal's size, the time to read it, the time of a list page of
//! the Jobs view (which reads it), and the memory the process reached. Made-up names only (file
//! 13). Ignored in the gate; run by hand with `cargo test --release --test measure_journal --
//! --ignored --nocapture` (MEASURE_N lowers the count).
//!
//! Round 1 (planning AS MUST 3): a poll reads the job row only, and a list page reads the
//! journal as a stream with bounded memory; this measures both, with the peak memory each
//! step itself reached, and the whole read of before for comparison.

mod common;
#[path = "common/safe.rs"]
mod safe_kit;

use common::*;
use safe_kit::*;
use serde_json::json;
use std::io::Write;
use std::time::Instant;
use tidydrive::safe::Who;
use tidydrive::safe::ops::view::ListPage;

fn status_kb(field: &str) -> u64 {
    std::fs::read_to_string("/proc/self/status")
        .ok()
        .and_then(|s| {
            s.lines()
                .find(|l| l.starts_with(field))
                .and_then(|l| l.split_whitespace().nth(1)?.parse().ok())
        })
        .unwrap_or(0)
}

fn rss_kb() -> u64 {
    status_kb("VmRSS:")
}

fn peak_kb() -> u64 {
    std::fs::read_to_string("/proc/self/status")
        .ok()
        .and_then(|s| {
            s.lines()
                .find(|l| l.starts_with("VmHWM:"))
                .and_then(|l| l.split_whitespace().nth(1)?.parse().ok())
        })
        .unwrap_or(0)
}

#[test]
#[ignore]
fn reading_the_journal_of_a_copy_of_200000_files() {
    let n: usize = std::env::var("MEASURE_N")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(200_000);
    let place = Place::new();
    place.put("Keep/x.txt", b"x");
    let config = place.config(&safety_extra(""));
    let conn = place.scan(&config);
    let (engine, _clock) = engine(&config);
    let id: i64 = 1;
    let plan = json!({
        "by": "owner", "action": "copy", "things": [], "to": null, "instant": false,
        "needs_dialog": true, "typed": false, "button": "Copy", "lines": [], "files": n,
        "bytes": n * 1000, "counting": false, "problem": "", "left_out": [],
    });
    conn.execute(
        "INSERT INTO file_jobs(id,action,who,state,step,body,place_from,place_to,created,expires,files,bytes)
         VALUES(?1,'copy','{\"key\":\"owner\",\"name\":\"Sam\",\"id\":0,\"folders\":[]}','done','end',?2,'archive','archive',1,1,?3,?4)",
        rusqlite::params![id, plan.to_string(), n as i64, (n * 1000) as i64],
    )
    .unwrap();
    // The journal as a copy of n files writes it: the counted line, then a made line each.
    let dir = config.data_dir.join("jobs");
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join(format!("{id}.log"));
    let mut f = std::io::BufWriter::new(std::fs::File::create(&path).unwrap());
    let work: Vec<serde_json::Value> = (0..n)
        .map(|i| {
            json!({"n": i, "from": hex::encode(format!("Photos/Trip/{i:06}.jpg")),
                   "name": hex::encode(format!("{i:06}.jpg")), "size": 1000, "mtime": 1,
                   "dev": 1, "ino": i, "mode": 420})
        })
        .collect();
    writeln!(
        f,
        "{}",
        json!({"counted": {"work": work, "files": n, "bytes": n * 1000, "left": []}, "at": 1})
    )
    .unwrap();
    drop(work);
    for i in 0..n {
        writeln!(
            f,
            "{}",
            json!({"made": {"part": hex::encode(format!(".tidydrive-part-{i}")), "n": i,
                   "to": hex::encode(format!("Keep/Trip/{i:06}.jpg")), "dev": 1, "ino": i,
                   "size": 1000, "mtime": 1, "hash": "00".repeat(32)}, "at": 1})
        )
        .unwrap();
    }
    drop(f);
    let bytes = std::fs::metadata(&path).unwrap().len();
    // Planning AS MUST 3: the peak is set back before each measurement (`clear_refs` 5), so it
    // is what the step itself reached, not what building the journal here took.
    let reset_peak = || {
        let _ = std::fs::write("/proc/self/clear_refs", "5");
    };
    let base = rss_kb();
    reset_peak();
    let t = Instant::now();
    let poll = engine
        .files_job(&conn, &Who::Owner, id, None)
        .unwrap()
        .unwrap();
    let poll_time = t.elapsed();
    let poll_peak = peak_kb().saturating_sub(base);
    assert!(poll.get("lists").is_none());
    let mut pages = Vec::new();
    for offset in [0usize, n.saturating_sub(1000)] {
        let base = rss_kb();
        reset_peak();
        let t = Instant::now();
        let page = engine
            .files_job(
                &conn,
                &Who::Owner,
                id,
                Some(ListPage {
                    offset,
                    limit: 1000,
                }),
            )
            .unwrap()
            .unwrap();
        let took = t.elapsed();
        let peak = peak_kb().saturating_sub(base);
        assert_eq!(page["lists"]["total"]["copied"], n);
        assert_eq!(
            page["lists"]["copied"].as_array().unwrap().len(),
            1000.min(n)
        );
        assert_eq!(
            page["lists"]["copied"][0]["from"],
            format!("Photos > Trip > {offset:06}.jpg")
        );
        pages.push((offset, took, peak));
    }
    println!(
        "JOURNAL n={n} size={bytes} bytes poll={:.4}s poll_peak_over_rss={}KB",
        poll_time.as_secs_f64(),
        poll_peak
    );
    for (offset, took, peak) in pages {
        println!(
            "LIST_PAGE offset={offset} limit=1000 time={:.2}s peak_over_rss={}MB",
            took.as_secs_f64(),
            peak / 1024
        );
    }
    // For comparison: the journal read whole, as before round 1.
    let base = rss_kb();
    reset_peak();
    let t = Instant::now();
    let lines = engine.files_journal().lines(id);
    let read = t.elapsed();
    assert_eq!(lines.len(), n + 1);
    drop(lines);
    println!(
        "WHOLE_READ time={:.2}s peak_over_rss={}MB",
        read.as_secs_f64(),
        peak_kb().saturating_sub(base) / 1024
    );
}
