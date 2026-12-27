//! The service runs with ProcSubset=pid (deploy/tidydrive.service): of /proc it sees only its own
//! and other programs, nothing of /proc/sys and the like. No test runs under the unit, so the
//! source itself is asked: every path in /proc it names is below /proc/self.

use std::path::Path;

fn sources(dir: &Path, out: &mut Vec<(String, String)>) {
    for e in std::fs::read_dir(dir).unwrap() {
        let p = e.unwrap().path();
        if p.is_dir() {
            sources(&p, out);
        } else if p.extension().is_some_and(|x| x == "rs") {
            out.push((
                p.display().to_string(),
                std::fs::read_to_string(&p).unwrap(),
            ));
        }
    }
}

#[test]
fn the_program_reads_nothing_the_service_hides() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let unit = std::fs::read_to_string(root.join("deploy/tidydrive.service")).unwrap();
    assert!(unit.lines().any(|l| l == "ProcSubset=pid"));
    let mut all = Vec::new();
    sources(&root.join("src"), &mut all);
    let mut bad = Vec::new();
    for (path, text) in &all {
        for (n, line) in text.lines().enumerate() {
            let named = line.split("\"/proc/").skip(1);
            if !line.trim_start().starts_with("//")
                && named.clone().any(|r| !r.starts_with("self/"))
            {
                bad.push(format!("{path}:{}: {}", n + 1, line.trim()));
            }
        }
    }
    assert!(all.len() > 50 && bad.is_empty(), "{bad:#?}");
}
