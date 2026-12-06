//! For the rehearsal: reads every manifest in a Safe Bin and checks, for each item removed for
//! good, that its kept copy is still there with the same content (BLAKE3). Prints one line for
//! each that is not, and a total.
//!
//!   cargo run --release --example audit -- ROOT

use std::path::Path;
use tidydrive::safe::manifest::{Batch, State};

fn blake3_of(path: &Path) -> Option<String> {
    if path.is_dir() {
        // A folder: compare with the engine's own digest.
        let parent = tidydrive::safe::disk::Folder::open_path(path.parent()?).ok()?;
        use std::os::unix::ffi::OsStrExt;
        let name = path.file_name()?.as_bytes();
        let st = parent.stat(name).ok()?;
        let look = tidydrive::safe::verify::Look {
            now: 0,
            not_recent: false,
            not_in_use: false,
            shield: None,
            dev: None,
        };
        return tidydrive::safe::verify::content(&parent, name, &st, &look)
            .ok()
            .map(|c| hex::encode(c.hash));
    }
    let data = std::fs::read(path).ok()?;
    Some(blake3::hash(&data).to_hex().to_string())
}

fn main() {
    use std::os::unix::ffi::OsStrExt;
    let root = std::path::PathBuf::from(std::env::args().nth(1).expect("ROOT"));
    let bin = root.join(".tidydrive-safebin");
    let (mut purged, mut ok, mut bad) = (0, 0, 0);
    for b in std::fs::read_dir(&bin).into_iter().flatten() {
        let b = b.unwrap().path();
        let Ok(text) = std::fs::read(b.join("manifest.jsonl")) else {
            continue;
        };
        let Some(batch) = Batch::read(&text) else {
            continue;
        };
        for s in batch.items.values() {
            if s.state != State::Purged {
                continue;
            }
            purged += 1;
            let Some(keeper) = s.item.keeper_bytes() else {
                println!(
                    "ONLY COPY removed: {}",
                    String::from_utf8_lossy(&s.item.path_bytes())
                );
                bad += 1;
                continue;
            };
            let kp = root.join(std::ffi::OsStr::from_bytes(&keeper));
            match blake3_of(&kp) {
                Some(h) if h == s.item.hash => ok += 1,
                Some(_) => {
                    println!(
                        "KEPT COPY DIFFERS: {} (kept: {})",
                        String::from_utf8_lossy(&s.item.path_bytes()),
                        kp.display()
                    );
                    bad += 1;
                }
                None => {
                    println!(
                        "KEPT COPY GONE: {} (kept: {})",
                        String::from_utf8_lossy(&s.item.path_bytes()),
                        kp.display()
                    );
                    bad += 1;
                }
            }
        }
    }
    println!("removed for good: {purged}; kept copy still there and the same: {ok}; not: {bad}");
    std::process::exit(if bad == 0 { 0 } else { 1 });
}
