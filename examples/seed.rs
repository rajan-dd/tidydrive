//! A made-up family archive for the rehearsal: the shape of a real one (whole folders copied
//! into "Backup 2019", a changed copy in "Backup 2020", a dump of an old PC, "copy of" and
//! "(1)" files, files one byte apart, only copies), with the traps: hard links, symlinks, names
//! that are not text, a path longer than 4,096 bytes, empty files, read-only files, extended
//! attributes, several owners (when run as root), program data and version history.
//! Always the same for the same seed.
//!
//!   cargo run --release --example seed -- FOLDER SEED [MEGABYTES]

use std::ffi::OsStr;
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};

struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        // xorshift64*
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        self.0.wrapping_mul(0x2545_f491_4f6c_dd1d)
    }
    fn below(&mut self, n: u64) -> u64 {
        self.next() % n.max(1)
    }
    fn size(&mut self, avg: u64) -> u64 {
        // Mostly near the average, some much larger.
        let base = avg / 2 + self.below(avg);
        if self.below(20) == 0 { base * 4 } else { base }
    }
}

struct Seed {
    root: PathBuf,
    seed: u64,
    files: u64,
    bytes: u64,
    root_user: bool,
}

const T2015: i64 = 1_420_070_400;

impl Seed {
    fn content(&self, id: u64, len: u64) -> Vec<u8> {
        let mut out = vec![0u8; len as usize];
        blake3::Hasher::new()
            .update(&self.seed.to_le_bytes())
            .update(&id.to_le_bytes())
            .finalize_xof()
            .fill(&mut out);
        out
    }

    fn write(&mut self, rel: &str, data: &[u8], mtime: i64) -> PathBuf {
        let path = self.root.join(rel);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, data).unwrap();
        let f = std::fs::File::options().write(true).open(&path).unwrap();
        f.set_modified(std::time::UNIX_EPOCH + std::time::Duration::from_secs(mtime as u64))
            .unwrap();
        self.files += 1;
        self.bytes += data.len() as u64;
        path
    }

    fn file(&mut self, rel: &str, id: u64, len: u64, mtime: i64) -> PathBuf {
        let data = self.content(id, len);
        self.write(rel, &data, mtime)
    }

    /// Copies a whole folder, keeping times or not.
    fn copy_folder(&mut self, from: &str, to: &str, keep_times: bool, now: i64) {
        let src = self.root.join(from);
        let mut list = Vec::new();
        walk(&src, &mut list);
        for p in list {
            let rel = p.strip_prefix(&src).unwrap();
            let target = self.root.join(to).join(rel);
            std::fs::create_dir_all(target.parent().unwrap()).unwrap();
            std::fs::copy(&p, &target).unwrap();
            let when = if keep_times {
                std::fs::metadata(&p).unwrap().modified().unwrap()
            } else {
                secs(now)
            };
            std::fs::File::options()
                .write(true)
                .open(&target)
                .unwrap()
                .set_modified(when)
                .unwrap();
            self.files += 1;
            self.bytes += std::fs::metadata(&target).unwrap().len();
        }
    }

    fn copy_file(&mut self, from: &str, to: &str) {
        let target = self.root.join(to);
        std::fs::create_dir_all(target.parent().unwrap()).unwrap();
        std::fs::copy(self.root.join(from), &target).unwrap();
        let when = std::fs::metadata(self.root.join(from))
            .unwrap()
            .modified()
            .unwrap();
        std::fs::File::options()
            .write(true)
            .open(&target)
            .unwrap()
            .set_modified(when)
            .unwrap();
        self.files += 1;
        self.bytes += std::fs::metadata(&target).unwrap().len();
    }

    fn owner(&self, rel: &str, uid: u32) {
        if !self.root_user {
            return;
        }
        let mut list = vec![self.root.join(rel)];
        walk(&self.root.join(rel), &mut list);
        for p in list {
            std::os::unix::fs::lchown(&p, Some(uid), Some(uid)).unwrap();
        }
    }
}

fn secs(t: i64) -> std::time::SystemTime {
    std::time::UNIX_EPOCH + std::time::Duration::from_secs(t as u64)
}

fn walk(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(rd) = std::fs::read_dir(dir) else {
        return;
    };
    let mut entries: Vec<_> = rd.map(|e| e.unwrap().path()).collect();
    entries.sort();
    for p in entries {
        let m = std::fs::symlink_metadata(&p).unwrap();
        if m.is_dir() {
            walk(&p, out);
        } else if m.is_file() {
            out.push(p);
        }
    }
}

/// Every folder below `dir` that a normal path can reach (the very deep one is left as it is).
fn all_dirs(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(rd) = std::fs::read_dir(dir) else {
        return;
    };
    for e in rd {
        let p = e.unwrap().path();
        if std::fs::symlink_metadata(&p).is_ok_and(|m| m.is_dir()) {
            out.push(p.clone());
            all_dirs(&p, out);
        }
    }
}

fn main() {
    let mut args = std::env::args().skip(1);
    let root = PathBuf::from(args.next().expect("FOLDER SEED [MEGABYTES]"));
    let seed: u64 = args
        .next()
        .expect("FOLDER SEED [MEGABYTES]")
        .parse()
        .unwrap();
    let mb: u64 = args.next().map(|m| m.parse().unwrap()).unwrap_or(8000);
    std::fs::create_dir_all(&root).unwrap();
    assert!(
        std::fs::read_dir(&root).unwrap().next().is_none(),
        "the folder must be empty"
    );
    let root_user = rustix::process::geteuid().is_root();
    let mut s = Seed {
        root,
        seed,
        files: 0,
        bytes: 0,
        root_user,
    };
    let mut r = Rng(seed.wrapping_mul(0x9e37_79b9_7f4a_7c15) | 1);
    let mut id: u64 = 0;
    let mut next_id = || {
        id += 1;
        id
    };
    // About 60% of the bytes are photos.
    let photo_avg = (mb * 1_000_000 * 6 / 10) / 9000;

    // ---- What a family keeps ----
    for year in 2016..=2021 {
        for event in 0..6 {
            let n = 220 + r.below(60);
            for i in 0..n {
                let len = r.size(photo_avg);
                let t = T2015 + (year - 2015) * 31_536_000 + event * 4_000_000 + i as i64 * 60;
                s.file(
                    &format!("Photos/{year}/Event {event}/IMG_{i:04}.jpg"),
                    next_id(),
                    len,
                    t,
                );
            }
        }
    }
    for topic in [
        "Taxes",
        "Letters",
        "School",
        "House",
        "Health",
        "Work",
        "Bank",
        "Insurance",
    ] {
        for sub in 0..12 {
            let n = 120 + r.below(80);
            for i in 0..n {
                let len = r.size(60_000);
                let ext = ["pdf", "docx", "xlsx", "txt"][r.below(4) as usize];
                s.file(
                    &format!("Documents/{topic}/{sub:02}/{topic} {i}.{ext}"),
                    next_id(),
                    len,
                    T2015 + r.below(200_000_000) as i64,
                );
            }
        }
    }
    for proj in ["alpha", "beta", "gamma"] {
        for m in 0..40 {
            for i in 0..60 {
                let len = r.size(8_000);
                s.file(
                    &format!("Projects/{proj}/src/mod{m}/f{i}.rs"),
                    next_id(),
                    len,
                    T2015 + r.below(200_000_000) as i64,
                );
            }
        }
        // Version history: copies inside it are left alone.
        for i in 0..200 {
            let len = r.size(6_000);
            s.file(
                &format!("Projects/{proj}/.git/objects/{:02x}/{i:038x}", i % 256),
                next_id(),
                len,
                T2015,
            );
        }
    }
    for year in 2016..=2021 {
        for i in 0..300 {
            let len = r.size(40_000);
            s.file(
                &format!("Accounts/{year}/ledger {i}.xlsx"),
                next_id(),
                len,
                T2015 + (year - 2015) * 31_536_000,
            );
        }
    }
    for kid in ["Asha", "Ravi"] {
        for i in 0..150 {
            let len = r.size(300_000);
            s.file(
                &format!("Kids/{kid}/Drawings/d{i}.png"),
                next_id(),
                len,
                T2015 + i as i64 * 86_400,
            );
        }
    }

    // ---- The copies ----
    let now = 1_640_000_000;
    s.copy_folder("Photos/2018", "Backup 2019/Photos/2018", true, now);
    s.copy_folder("Documents/Taxes", "Backup 2019/Documents/Taxes", true, now);
    s.copy_folder("Projects/alpha", "Backup 2019/Projects/alpha", false, now);
    s.copy_folder("Photos/2019", "Backup 2020/Photos/2019", true, now);
    s.write("Backup 2020/Photos/2019/added later.txt", b"only here", now);
    // A file one byte apart from its original, in the 2020 backup.
    let one = s.root.join("Backup 2020/Photos/2019/Event 1/IMG_0003.jpg");
    let mut data = std::fs::read(&one).unwrap();
    let at = data.len() / 2;
    data[at] ^= 1;
    let t = std::fs::metadata(&one).unwrap().modified().unwrap();
    std::fs::write(&one, &data).unwrap();
    std::fs::File::options()
        .write(true)
        .open(&one)
        .unwrap()
        .set_modified(t)
        .unwrap();
    s.copy_folder("Kids/Asha/Drawings", "Kids/Asha/Drawings copy", true, now);
    // The old PC: documents scattered under other names.
    let mut docs = Vec::new();
    walk(&s.root.join("Documents"), &mut docs);
    for i in 0..3000 {
        let from = docs[r.below(docs.len() as u64) as usize]
            .strip_prefix(&s.root)
            .unwrap()
            .to_string_lossy()
            .into_owned();
        let name = Path::new(&from)
            .file_name()
            .unwrap()
            .to_string_lossy()
            .into_owned();
        let to = match i % 3 {
            0 => format!("Old PC dump/Users/me/Desktop/{i}/copy of {name}"),
            1 => format!("Old PC dump/Users/me/Documents/{i}/{name}"),
            _ => format!(
                "Old PC dump/Users/me/Downloads/{i}/{}",
                name.replacen('.', " (1).", 1)
            ),
        };
        if !s.root.join(&to).exists() {
            s.copy_file(&from, &to);
        }
    }
    // Program data: copies inside it are left alone (a leave-alone rule in the config).
    for i in 0..400 {
        let len = r.size(20_000);
        let id = next_id();
        s.file(
            &format!("Backup 2019/AppData/Roaming/App/cache/{i}.bin"),
            id,
            len,
            now,
        );
        if i % 2 == 0 {
            s.file(
                &format!("Backup 2019/AppData/Roaming/App/cache-old/{i}.bin"),
                id,
                len,
                now,
            );
        }
    }

    // ---- The traps ----
    // Hard links: two names of one file, and a real copy elsewhere.
    s.file("Documents/Letters/linked.pdf", next_id(), 50_000, T2015);
    std::fs::hard_link(
        s.root.join("Documents/Letters/linked.pdf"),
        s.root.join("Documents/Letters/linked-again.pdf"),
    )
    .unwrap();
    s.copy_file("Documents/Letters/linked.pdf", "Old PC dump/linked.pdf");
    // Hard links only: one file, not a finding.
    s.file(
        "Documents/Letters/only-linked.pdf",
        next_id(),
        40_000,
        T2015,
    );
    std::fs::hard_link(
        s.root.join("Documents/Letters/only-linked.pdf"),
        s.root.join("Old PC dump/only-linked.pdf"),
    )
    .unwrap();
    // Symlinks: to a file, to a folder, and a loop.
    std::os::unix::fs::symlink("2019", s.root.join("Photos/latest")).unwrap();
    std::os::unix::fs::symlink(
        "../Taxes/00/Taxes 0.pdf",
        s.root.join("Documents/Letters/tax link.pdf"),
    )
    .unwrap();
    std::os::unix::fs::symlink("..", s.root.join("Old PC dump/loop")).unwrap();
    // Names that are not text, with a copy.
    let odd = s.content(next_id(), 9_000);
    let odd_dir = s.root.join("Documents/Odd");
    std::fs::create_dir_all(&odd_dir).unwrap();
    std::fs::write(
        odd_dir.join(OsStr::from_bytes(b"\xff\xfe report.pdf")),
        &odd,
    )
    .unwrap();
    s.write("Old PC dump/odd report.pdf", &odd, T2015);
    s.write(
        "Documents/Odd/new\nline.txt",
        b"a newline in the name",
        T2015,
    );
    s.write(
        "Documents/Odd/-starts with a dash.txt",
        b"a dash first",
        T2015,
    );
    // A path longer than 4,096 bytes, with a copy near the top.
    let deep = s.content(next_id(), 12_000);
    {
        use rustix::fs::{Mode, OFlags};
        let mut fd =
            rustix::fs::openat(rustix::fs::CWD, &s.root, OFlags::DIRECTORY, Mode::empty()).unwrap();
        for i in 0..20 {
            let name = format!("{i:02}{}", "d".repeat(248));
            rustix::fs::mkdirat(&fd, name.as_str(), Mode::from(0o755)).unwrap();
            fd = rustix::fs::openat(&fd, name.as_str(), OFlags::DIRECTORY, Mode::empty()).unwrap();
        }
        let f = rustix::fs::openat(
            &fd,
            "deep.bin",
            OFlags::WRONLY | OFlags::CREATE,
            Mode::from(0o644),
        )
        .unwrap();
        rustix::io::write(&f, &deep).unwrap();
        let t = rustix::fs::Timespec {
            tv_sec: T2015,
            tv_nsec: 0,
        };
        rustix::fs::futimens(
            &f,
            &rustix::fs::Timestamps {
                last_access: t,
                last_modification: t,
            },
        )
        .unwrap();
    }
    s.write("Old PC dump/deep copy.bin", &deep, T2015);
    // Empty files, and read-only ones.
    s.write("Documents/empty.txt", b"", T2015);
    s.write("Old PC dump/empty.txt", b"", T2015);
    for p in [
        "Backup 2019/Documents/Taxes/00",
        "Old PC dump/Users/me/Desktop/0",
    ] {
        let mut list = Vec::new();
        walk(&s.root.join(p), &mut list);
        for f in list {
            let mut perm = std::fs::metadata(&f).unwrap().permissions();
            perm.set_readonly(true);
            std::fs::set_permissions(&f, perm).unwrap();
        }
    }
    // Extended attributes.
    for p in [
        "Photos/2018/Event 0/IMG_0000.jpg",
        "Backup 2019/Photos/2018/Event 0/IMG_0000.jpg",
    ] {
        rustix::fs::setxattr(
            s.root.join(p),
            "user.tag",
            b"holiday",
            rustix::fs::XattrFlags::empty(),
        )
        .unwrap();
    }
    // Drills that change or remove files work in their own corner.
    for d in ["d5", "d6"] {
        for i in 0..6 {
            let len = 30_000 + i * 1000;
            let id = next_id();
            s.file(&format!("Drills/{d}/keep/{i}.bin"), id, len, T2015);
            s.file(&format!("Drills/{d}/extra/{i}.bin"), id, len, T2015);
        }
        s.file(&format!("Drills/{d}/only.bin"), next_id(), 20_000, T2015);
    }
    for i in 0..80 {
        let id = next_id();
        s.file(&format!("Drills/d7/keep/{i}.bin"), id, 200_000, T2015);
        s.file(&format!("Drills/d7/extra/{i}.bin"), id, 200_000, T2015);
    }
    for i in 0..100 {
        let id = next_id();
        s.file(&format!("Drills/d8/keep/{i}.bin"), id, 5_000 + i, T2015);
        s.file(&format!("Drills/d8/extra/{i}.bin"), id, 5_000 + i, T2015);
    }
    // Only copies, here and there.
    for i in 0..300 {
        let len = r.size(50_000);
        s.file(&format!("Documents/Unique/{i}.dat"), next_id(), len, T2015);
    }
    // Several owners.
    s.owner("Kids/Ravi", 1002);
    s.owner("Old PC dump/Users", 1001);
    s.owner("Accounts/2017", 65534);
    // Folders old too, as in an archive nobody has touched for a while (deepest first, since
    // a change in a folder changes its own time).
    let mut dirs = Vec::new();
    all_dirs(&s.root, &mut dirs);
    dirs.sort_by_key(|d| std::cmp::Reverse(d.components().count()));
    let t = rustix::fs::Timespec {
        tv_sec: T2015 + 86_400,
        tv_nsec: 0,
    };
    for d in dirs {
        rustix::fs::utimensat(
            rustix::fs::CWD,
            &d,
            &rustix::fs::Timestamps {
                last_access: t,
                last_modification: t,
            },
            rustix::fs::AtFlags::SYMLINK_NOFOLLOW,
        )
        .unwrap_or_else(|e| panic!("{}: {e}", d.display()));
    }
    println!(
        "seed {seed}: {} files, {:.2} GB",
        s.files,
        s.bytes as f64 / 1e9
    );
}
