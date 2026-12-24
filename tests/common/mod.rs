//! The planted tree, and an independent check that reads everything itself.
#![allow(dead_code, clippy::type_complexity)]

use rusqlite::Connection;
use rustix::fd::{AsFd, OwnedFd};
use rustix::fs::{AtFlags, CWD, Dir, FileType, Mode, OFlags};
use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsStr;
use std::io::Read;
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use tidydrive::config::Config;
use tidydrive::db::{self, Paths};
use tidydrive::gate::Gate;
use tidydrive::scan;

pub struct Place {
    pub dir: tempfile::TempDir,
}

impl Default for Place {
    fn default() -> Self {
        Self::new()
    }
}

impl Place {
    pub fn new() -> Place {
        let place = Place {
            dir: tempfile::tempdir().unwrap(),
        };
        std::fs::create_dir(place.root()).unwrap();
        place
    }
    pub fn root(&self) -> PathBuf {
        self.dir.path().join("root")
    }
    pub fn put(&self, path: &str, content: &[u8]) {
        self.put_raw(path.as_bytes(), content);
    }
    pub fn put_raw(&self, path: &[u8], content: &[u8]) {
        let path = self.root().join(OsStr::from_bytes(path));
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, content).unwrap();
        // Minutes apart, in the order they were put: so near together, times would say nothing.
        static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let minute = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let when =
            std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_500_000_000 + minute * 60);
        let file = std::fs::File::options().write(true).open(&path).unwrap();
        file.set_modified(when).unwrap();
        // The folders above too, as far as the tree goes.
        let root = self.root();
        let mut at = path.parent();
        while let Some(dir) = at.filter(|d| d.starts_with(&root)) {
            std::fs::File::open(dir)
                .unwrap()
                .set_modified(when)
                .unwrap();
            at = dir.parent();
        }
    }
    pub fn link(&self, from: &str, to: &str) {
        let to = self.root().join(to);
        std::fs::create_dir_all(to.parent().unwrap()).unwrap();
        std::fs::hard_link(self.root().join(from), to).unwrap();
    }
    pub fn config_text(&self, extra: &str) -> String {
        format!(
            "data_dir='{}'\n[root]\nname='Archive'\npath='{}'\nrequire_read_only=false\n\
             [rates]\noffice_mb_per_s=1000000\nother_mb_per_s=1000000\nstats_per_s=10000000\n\
             [pause]\nstart='04:00'\nend='04:00'\n[scan]\nfresh_minutes=0\n{extra}",
            self.dir.path().join("data").display(),
            self.root().display()
        )
    }
    pub fn config(&self, extra: &str) -> Config {
        let config: Config = toml::from_str(&self.config_text(extra)).unwrap();
        config.prepare_data_dir().unwrap();
        db::create(&config.db_path()).unwrap();
        config
    }
    pub fn gate(&self, config: &Config) -> Gate {
        Gate::new(config.schedule().unwrap())
    }
    /// A whole scan, from the start.
    pub fn scan(&self, config: &Config) -> Connection {
        self.scan_with(config, &self.gate(config))
    }
    pub fn scan_with(&self, config: &Config, gate: &Gate) -> Connection {
        let mut conn = db::open(&config.db_path()).unwrap();
        let root = scan::root_id(&conn, config).unwrap();
        let hidden = db::hidden_now(&conn, &config.root.hidden_prefixes).unwrap();
        scan::groups::refresh_hidden(&mut conn, root, &hidden).unwrap();
        let run = scan::begin(&conn, config).unwrap();
        scan::run(conn, config, gate, run).unwrap();
        db::open(&config.db_path()).unwrap()
    }
}

/// Bytes that look random but are the same every time.
pub fn noise(seed: u64, len: usize) -> Vec<u8> {
    let mut out = vec![0u8; len];
    blake3::Hasher::new()
        .update(&seed.to_le_bytes())
        .finalize_xof()
        .fill(&mut out);
    out
}

pub fn with_byte_flipped(content: &[u8], at: usize) -> Vec<u8> {
    let mut out = content.to_vec();
    out[at] ^= 1;
    out
}

/// The path of the planted ~5,000-byte file: 20 folders of 250 bytes.
pub fn deep_names() -> Vec<String> {
    (0..20)
        .map(|i| format!("{i:02}{}", "d".repeat(248)))
        .collect()
}

pub fn put_deep(place: &Place, content: &[u8]) {
    let mut fd = rustix::fs::openat(CWD, place.root(), OFlags::DIRECTORY, Mode::empty()).unwrap();
    for name in deep_names() {
        rustix::fs::mkdirat(&fd, &name, Mode::from(0o755)).unwrap();
        fd = rustix::fs::openat(&fd, &name, OFlags::DIRECTORY, Mode::empty()).unwrap();
    }
    let file = rustix::fs::openat(
        &fd,
        "deep.bin",
        OFlags::WRONLY | OFlags::CREATE,
        Mode::from(0o644),
    )
    .unwrap();
    rustix::io::write(&file, content).unwrap();
}

pub fn plant(place: &Place) {
    let big = noise(1, 1_500_000);
    let huge = noise(2, 65 * 1024 * 1024);
    let small = noise(3, 40_000);
    // Exact copies.
    place.put("Photos/a.jpg", &big);
    place.put("Photos/sub/b.jpg", &small);
    place.put("Photos/empty.txt", b"");
    place.put("Backup 2019/Photos/a.jpg", &big);
    place.put("Backup 2019/Photos/sub/b.jpg", &small);
    place.put("Backup 2019/Photos/empty.txt", b"");
    place.put("loose/copy of a.jpg", &big);
    // One byte different: in the middle (the part a partial hash does not see), at the end,
    // and at the start.
    place.put("near/middle.jpg", &with_byte_flipped(&big, 400_000));
    place.put("near/end.jpg", &with_byte_flipped(&big, big.len() - 1));
    place.put("near/start.jpg", &with_byte_flipped(&big, 0));
    place.put("near/small-mid.jpg", &with_byte_flipped(&small, 20_000));
    place.put("huge/one.bin", &huge);
    place.put("huge/two.bin", &huge);
    place.put(
        "huge/quarter.bin",
        &with_byte_flipped(&huge, huge.len() / 4),
    );
    place.put("huge/mid.bin", &with_byte_flipped(&huge, huge.len() / 2));
    // Hard links only: one physical file, so not a finding.
    place.put("links/only.bin", &noise(4, 300_000));
    place.link("links/only.bin", "links/again.bin");
    // Hard links plus a real copy: a finding that frees one file.
    place.put("links/x.bin", &noise(5, 300_000));
    place.link("links/x.bin", "links/x-link.bin");
    place.put("links/x-copy.bin", &noise(5, 300_000));
    // Symlinks, a pipe and empty files.
    std::os::unix::fs::symlink("Photos/a.jpg", place.root().join("sym")).unwrap();
    std::os::unix::fs::symlink(place.root(), place.root().join("loose/loop")).unwrap();
    rustix::fs::mknodat(
        CWD,
        place.root().join("pipe"),
        FileType::Fifo,
        Mode::from(0o644),
        0,
    )
    .unwrap();
    place.put("e1.txt", b"");
    place.put("e2.txt", b"");
    // Names that are not valid text, names differing only by case.
    place.put_raw(b"odd/\xff\xfe.bin", &noise(6, 5000));
    place.put_raw(b"odd/ok.bin", &noise(6, 5000));
    place.put("case/File.txt", &noise(7, 3000));
    place.put("case/file.TXT", &noise(7, 3000));
    // A subset folder and a folder with one file renamed: not equal folders.
    place.put("Subset/a.jpg", &big);
    place.put("Renamed/z.jpg", &big);
    place.put("Renamed/sub/b.jpg", &small);
    place.put("Renamed/empty.txt", b"");
    // Equal, but with a symlink inside, so no folder finding.
    place.put("withlink1/f.bin", &noise(8, 9000));
    place.put("withlink2/f.bin", &noise(8, 9000));
    for d in ["withlink1", "withlink2"] {
        std::os::unix::fs::symlink("f.bin", place.root().join(d).join("s")).unwrap();
    }
    // Only empty files: ignored.
    place.put("void1/x", b"");
    place.put("void2/x", b"");
    // Never entered.
    place.put(".zfs/snapshot/a.jpg", &big);
    place.put("loose/.tidydrive-safebin/a.jpg", &big);
    // Hidden.
    place.put("Private-configs/vpn.conf", &noise(9, 7000));
    place.put("loose/vpn-copy.conf", &noise(9, 7000));
    let deep = noise(10, 12_000);
    put_deep(place, &deep);
    place.put("shallow.bin", &deep);
}

/// Version history and program data, with copies of them and copies inside them.
pub fn plant_traps(place: &Place) {
    for top in ["Work/site", "Backup 2020/site"] {
        place.put(&format!("{top}/index.html"), &noise(70, 120_000));
        place.put(&format!("{top}/img/logo.png"), &noise(71, 90_000));
        // Subversion keeps a second copy of every file.
        place.put(
            &format!("{top}/.svn/pristine/a0/a0.svn-base"),
            &noise(70, 120_000),
        );
        place.put(&format!("{top}/.svn/wc.db"), &noise(72, 60_000));
    }
    for top in ["Code/tool", "Code/tool - Copy"] {
        place.put(&format!("{top}/main.c"), &noise(73, 50_000));
        place.put(&format!("{top}/.git/objects/ab/cd"), &noise(74, 80_000));
        place.put(&format!("{top}/.git/HEAD"), b"ref: refs/heads/main\n");
        place.put(
            &format!("{top}/plugin/.git"),
            b"gitdir: ../.git/modules/plugin\n",
        );
    }
    place.put("Old/OTHER/.Hg/store/x.i", &noise(75, 70_000));
    place.put("Old/loose-x.i", &noise(75, 70_000));
    for top in ["Backups/AppData/Vendor", "Programs/Vendor", "Old/Vendor"] {
        place.put(&format!("{top}/engine.dll"), &noise(76, 200_000));
        place.put(&format!("{top}/data/cache.bin"), &noise(77, 110_000));
    }
    place.put("Backups/AppData/only/one.bin", &noise(78, 40_000));
    place.put("Backups/AppData/only/two.bin", &noise(78, 40_000));
    // The shortest path is the version history's, and the ordinary copy is the only one.
    place.put(".svn/top.bin", &noise(80, 33_000));
    place.put("Deep/er/top.bin", &noise(80, 33_000));
    // Names that only look like the rules.
    place.put("Near/my.svn/a.bin", &noise(79, 30_000));
    place.put("Near/.gitx/a.bin", &noise(79, 30_000));
    place.put("Backups/AppData2/a.bin", &noise(79, 30_000));
}

/// True for what the traps must never lose.
pub fn is_trap(path: &[u8]) -> bool {
    let text = String::from_utf8_lossy(path).to_lowercase();
    text.starts_with("backups/appdata/")
        || text
            .split('/')
            .any(|n| matches!(n, ".svn" | ".git" | ".hg"))
}

pub const TRAP_RULE: &str = "[[root.leave_alone]]\npath='Backups/AppData'\nlabel='program data'\n";

pub type Groups = BTreeSet<BTreeSet<Vec<u8>>>;

/// Every finding of one kind, as sets of paths.
pub fn groups(conn: &Connection, kind: &str, only: &str) -> Groups {
    let mut out: BTreeMap<i64, BTreeSet<Vec<u8>>> = BTreeMap::new();
    let mut paths = Paths::default();
    let sql = if kind == "file" {
        format!(
            "SELECT g.id,f.dir_id,f.name FROM groups g JOIN group_members m ON m.group_id=g.id
                 JOIN files f ON f.id=m.item_id WHERE g.kind='file' AND {only}"
        )
    } else {
        format!(
            "SELECT g.id,m.item_id,NULL FROM groups g JOIN group_members m ON m.group_id=g.id
                 WHERE g.kind='folder' AND {only}"
        )
    };
    let mut stmt = conn.prepare(&sql).unwrap();
    let mut rows = stmt.query([]).unwrap();
    while let Some(r) = rows.next().unwrap() {
        let name: Option<Vec<u8>> = r.get(2).unwrap();
        let path = paths
            .bytes(conn, r.get(1).unwrap(), name.as_deref())
            .unwrap();
        out.entry(r.get(0).unwrap()).or_default().insert(path);
    }
    out.into_values().collect()
}

pub fn set(paths: &[&str]) -> BTreeSet<Vec<u8>> {
    paths.iter().map(|p| p.as_bytes().to_vec()).collect()
}

pub struct Seen {
    pub inode: u64,
    pub content: blake3::Hash,
    pub size: u64,
}

/// Reads the whole tree on its own, by handles, so that long paths work.
pub fn read_all(root: &Path) -> (BTreeMap<Vec<u8>, Seen>, String) {
    let fd = rustix::fs::openat(CWD, root, OFlags::DIRECTORY, Mode::empty()).unwrap();
    let mut files = BTreeMap::new();
    let mut facts = BTreeMap::new();
    visit(&fd, b"", &mut files, &mut facts);
    let mut whole = String::new();
    for (path, line) in facts {
        whole.push_str(&format!(
            "{} {line}\n",
            String::from_utf8_lossy(&path).escape_default()
        ));
    }
    (files, whole)
}

fn visit(
    fd: &OwnedFd,
    at: &[u8],
    files: &mut BTreeMap<Vec<u8>, Seen>,
    facts: &mut BTreeMap<Vec<u8>, String>,
) {
    for entry in Dir::read_from(fd.as_fd()).unwrap() {
        let entry = entry.unwrap();
        let name = entry.file_name();
        if matches!(name.to_bytes(), b"." | b"..") {
            continue;
        }
        let mut path = at.to_vec();
        if !path.is_empty() {
            path.push(b'/');
        }
        path.extend(name.to_bytes());
        let st = rustix::fs::statat(fd, name, AtFlags::SYMLINK_NOFOLLOW).unwrap();
        let kind = FileType::from_raw_mode(st.st_mode);
        let mut line = format!(
            "{kind:?} {} {}.{} {}.{} {} {:o} {}",
            st.st_size,
            st.st_mtime,
            st.st_mtime_nsec,
            st.st_ctime,
            st.st_ctime_nsec,
            st.st_ino,
            st.st_mode,
            st.st_nlink
        );
        match kind {
            FileType::Directory => {
                let sub = rustix::fs::openat(fd, name, OFlags::DIRECTORY, Mode::empty()).unwrap();
                visit(&sub, &path, files, facts);
            }
            FileType::RegularFile => {
                let file = rustix::fs::openat(fd, name, OFlags::RDONLY, Mode::empty()).unwrap();
                let mut content = Vec::new();
                std::fs::File::from(file).read_to_end(&mut content).unwrap();
                let content = blake3::hash(&content);
                line.push_str(&content.to_hex());
                files.insert(
                    path.clone(),
                    Seen {
                        inode: st.st_ino,
                        content,
                        size: st.st_size as u64,
                    },
                );
            }
            _ => {}
        }
        facts.insert(path, line);
    }
}

/// What the file findings should be, worked out from the bytes alone.
pub fn expected_files(root: &Path) -> Groups {
    let (files, _) = read_all(root);
    let mut by_content: BTreeMap<[u8; 32], (BTreeSet<Vec<u8>>, BTreeSet<u64>)> = BTreeMap::new();
    for (path, seen) in files {
        let left_out = path
            .split(|b| *b == b'/')
            .any(|n| n == b".zfs" || n == b".tidydrive-safebin");
        if seen.size == 0 || left_out {
            continue;
        }
        let entry = by_content.entry(*seen.content.as_bytes()).or_default();
        entry.0.insert(path);
        entry.1.insert(seen.inode);
    }
    by_content
        .into_values()
        .filter(|(_, inodes)| inodes.len() > 1)
        .map(|(p, _)| p)
        .collect()
}

/// Everything a scan decides, without ids or times, to compare two scans.
pub fn picture(conn: &Connection) -> String {
    let mut out = String::new();
    let mut paths = Paths::default();
    let mut lines = BTreeSet::new();
    let mut stmt = conn
        .prepare("SELECT dir_id,name,size,hex(partial_hash),hex(full_hash),status FROM files WHERE status<>'gone'")
        .unwrap();
    let mut rows = stmt.query([]).unwrap();
    while let Some(r) = rows.next().unwrap() {
        let name: Vec<u8> = r.get(1).unwrap();
        let path = paths.bytes(conn, r.get(0).unwrap(), Some(&name)).unwrap();
        lines.insert(format!(
            "{} {} {} {} {}",
            hex::encode(path),
            r.get::<_, i64>(2).unwrap(),
            r.get::<_, String>(3).unwrap(),
            r.get::<_, String>(4).unwrap(),
            r.get::<_, String>(5).unwrap()
        ));
    }
    for kind in ["file", "folder"] {
        for only in ["nested=0", "nested=1", "hidden=1", "reclaimable>0"] {
            lines.insert(format!("{kind} {only} {:?}", groups(conn, kind, only)));
        }
    }
    for sql in [
        "SELECT kind||hex(key_hash)||' '||members||' '||unit_size||' '||file_count||' '||reclaimable||keeper_reason||nested||hidden FROM groups",
        "SELECT hex(fingerprint)||' '||total_size||' '||file_count||' '||depth||' '||hex(name) FROM dirs",
        "SELECT hex(name)||reason FROM skipped",
    ] {
        let mut stmt = conn.prepare(sql).unwrap();
        for row in stmt
            .query_map([], |r| r.get::<_, Option<String>>(0))
            .unwrap()
        {
            lines.insert(row.unwrap().unwrap_or_default());
        }
    }
    for line in lines {
        out.push_str(&line);
        out.push('\n');
    }
    out
}

/// `picture`, and every row of the index as it is now: each file and folder by its path with
/// what the walk wrote of it, what was skipped where, and what each copy of a finding is.
pub fn all(conn: &Connection) -> String {
    let done: i64 = conn
        .query_row(
            "SELECT max(generation) FROM runs WHERE state='done'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    let mut paths = tidydrive::db::Paths::default();
    let mut lines = BTreeSet::new();
    let mut stmt = conn
        .prepare("SELECT dir_id,name,size,mtime_ns,ctime_ns,ino,nlink,status,generation>=?1,hex(coalesce(full_hash,x'')) FROM files")
        .unwrap();
    let mut rows = stmt.query([done]).unwrap();
    while let Some(r) = rows.next().unwrap() {
        let name: Vec<u8> = r.get(1).unwrap();
        let path = paths.bytes(conn, r.get(0).unwrap(), Some(&name)).unwrap();
        let now: bool = r.get(8).unwrap();
        let status: String = r.get(7).unwrap();
        if !now || status == "gone" {
            lines.insert(format!("file {} not there", hex::encode(path)));
            continue;
        }
        lines.insert(format!(
            "file {} {} {} {} {} {} {status} {}",
            hex::encode(path),
            r.get::<_, i64>(2).unwrap(),
            r.get::<_, i64>(3).unwrap(),
            r.get::<_, i64>(4).unwrap(),
            r.get::<_, i64>(5).unwrap(),
            r.get::<_, i64>(6).unwrap(),
            r.get::<_, String>(9).unwrap(),
        ));
    }
    let mut stmt = conn
        .prepare("SELECT id,walked,listed_whole,generation>=?1,hex(coalesce(fingerprint,x'')),total_size,file_count FROM dirs")
        .unwrap();
    let mut rows = stmt.query([done]).unwrap();
    while let Some(r) = rows.next().unwrap() {
        let path = paths.bytes(conn, r.get(0).unwrap(), None).unwrap();
        if !r.get::<_, bool>(3).unwrap() {
            lines.insert(format!("folder {} not there", hex::encode(path)));
            continue;
        }
        lines.insert(format!(
            "folder {} {} {} {} {} {}",
            hex::encode(path),
            r.get::<_, i64>(1).unwrap(),
            r.get::<_, i64>(2).unwrap(),
            r.get::<_, String>(4).unwrap(),
            r.get::<_, i64>(5).unwrap(),
            r.get::<_, i64>(6).unwrap(),
        ));
    }
    let mut stmt = conn
        .prepare("SELECT dir_id,name,reason,generation>=?1 FROM skipped")
        .unwrap();
    let mut rows = stmt.query([done]).unwrap();
    while let Some(r) = rows.next().unwrap() {
        let name: Vec<u8> = r.get(1).unwrap();
        let path = paths.bytes(conn, r.get(0).unwrap(), Some(&name)).unwrap();
        lines.insert(format!(
            "skipped {} {} {}",
            hex::encode(path),
            r.get::<_, String>(2).unwrap(),
            r.get::<_, bool>(3).unwrap()
        ));
    }
    let mut stmt = conn
        .prepare(
            "SELECT f.dir_id,f.name,m.role,m.keeper,m.inside,g.confidence,g.rule,g.guard,hex(g.key_hash)
               FROM group_members m JOIN groups g ON g.id=m.group_id AND g.kind='file'
               JOIN files f ON f.id=m.item_id",
        )
        .unwrap();
    let mut rows = stmt.query([]).unwrap();
    while let Some(r) = rows.next().unwrap() {
        let name: Vec<u8> = r.get(1).unwrap();
        let path = paths.bytes(conn, r.get(0).unwrap(), Some(&name)).unwrap();
        lines.insert(format!(
            "copy {} {} {} {} {} {} {} {}",
            hex::encode(path),
            r.get::<_, String>(2).unwrap(),
            r.get::<_, i64>(3).unwrap(),
            r.get::<_, i64>(4).unwrap(),
            r.get::<_, String>(5).unwrap(),
            r.get::<_, String>(6).unwrap(),
            r.get::<_, String>(7).unwrap(),
            r.get::<_, String>(8).unwrap(),
        ));
    }
    let mut stmt = conn
        .prepare(
            "SELECT m.item_id,m.role,m.keeper,g.confidence,g.rule,hex(g.key_hash)
               FROM group_members m JOIN groups g ON g.id=m.group_id AND g.kind='folder'",
        )
        .unwrap();
    let mut rows = stmt.query([]).unwrap();
    while let Some(r) = rows.next().unwrap() {
        let path = paths.bytes(conn, r.get(0).unwrap(), None).unwrap();
        lines.insert(format!(
            "folder copy {} {} {} {} {} {}",
            hex::encode(path),
            r.get::<_, String>(1).unwrap(),
            r.get::<_, i64>(2).unwrap(),
            r.get::<_, String>(3).unwrap(),
            r.get::<_, String>(4).unwrap(),
            r.get::<_, String>(5).unwrap(),
        ));
    }
    let mut out = picture(conn);
    for line in lines {
        out.push_str(&line);
        out.push('\n');
    }
    out
}
