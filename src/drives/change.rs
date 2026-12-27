//! Changes on a drive (group 4, T8): the one lock per drive, the drive's identity before every
//! change, the write probe once per mount, and the drive's own Safe Bin found by its handle.
//!
//! The rule of the lock (brief 18 g, route plan "The lock rule"): a helper call is made first
//! with no lock held; then the lock of the drive is taken (at most `LOCK_WAIT`), the drive's
//! top is opened again and must be the drive the helper named (same device, a mount of its
//! own, the probe of this mount passed), the change is made, and the lock is let go. Eject,
//! Read-only and Allow changes take the same lock, so a small write and an eject never cross.

use super::*;
use crate::places::FsKind;
use rustix::fs::{AtFlags, StatxFlags};
use rustix::io::Errno;
use std::collections::HashSet;
use std::sync::{Condvar, Mutex};
use std::time::Instant;

/// How long a change, Eject, Read-only or Allow changes waits for a drive's lock.
pub const LOCK_WAIT: Duration = Duration::from_secs(5);
/// How old the helper's answer may be before an instant change (brief 18 b).
pub const FRESH: Duration = Duration::from_secs(1);
/// How old it may be for one file of a job.
pub const FRESH_JOB: Duration = Duration::from_secs(2);
/// How long a helper call made for a change may take; past it the drive counts as away.
pub const HELPER_WAIT: Duration = Duration::from_secs(10);
/// How many bytes each probe name holds.
const PROBE_BYTES: usize = 4096;
/// The name of the note in a drive's Safe Bin (03 section 5, brief 18 r).
pub const README: &[u8] = b"READ ME.txt";
/// What the note says.
pub const README_TEXT: &str = "TidyDrive keeps deleted files of this drive here so they can be put back. Empty it from TidyDrive, not by hand.\r\n";

pub const NO_NUMBER: &str =
    "This drive has no number of its own, so TidyDrive only reads it. Nothing was changed.";
pub const UNSAFE: &str = "This drive's format cannot be changed safely. You can still copy from it. Nothing was changed.";
pub const FORMAT_READ_ONLY: &str = "This drive's format can only be read.";
pub const ALLOW_FIRST: &str = "Allow changes on this drive first (More > Drives and shares).";
pub const LOCK_BUSY: &str =
    "This drive is busy with a change. Try again in a moment. Nothing was changed.";
pub const CLOSING: &str = "This drive is being ejected or made read-only. Nothing was changed.";
pub const GONE: &str = "The drive is gone. Nothing was changed.";
pub const OTHER_DRIVE: &str = "This is not the drive the Plan was made for. Nothing was changed.";
pub const BIN_ODD: &str = "The drive's Safe Bin folder is not a plain folder on the drive, so TidyDrive changes nothing on this drive. Nothing was changed.";

// ---------------------------------------------------------------------------------------------
// The lock of each drive, by its key (in memory; brief 18 g).

#[derive(Default)]
struct Held {
    /// Keys whose lock is held now.
    held: HashSet<String>,
    /// Keys being ejected or made read-only: no new change starts.
    closing: HashSet<String>,
    /// Keys on which a Put back, Delete now or Empty runs in a request (count of them).
    bin_busy: HashMap<String, u32>,
    /// A probe that passed while the lock is held now, by key, with the mount it passed on:
    /// where the kernel gives no mount id, it counts only until the lock is let go.
    hold_probe: HashMap<String, Mount>,
    /// The helper's word on the part, asked before the lock was taken and checked again under
    /// it (`open_checked`), for the changes made while the lock is held (`held_top`).
    hold_part: HashMap<String, PartNow>,
}

thread_local! {
    /// How many drive locks this thread holds now: a helper call is never made while one is
    /// held (brief 18 g; code review round 1 MUST 1). A test build says so in its log.
    static HOLDS: std::cell::Cell<u32> = const { std::cell::Cell::new(0) };
}

/// Whether this thread holds a drive's lock now.
pub fn held_here() -> bool {
    HOLDS.with(|h| h.get() > 0)
}

static HELD: Mutex<Option<Held>> = Mutex::new(None);
static FREED: Condvar = Condvar::new();

fn with_held<T>(f: impl FnOnce(&mut Held) -> T) -> T {
    let mut g = HELD.lock().unwrap_or_else(|e| e.into_inner());
    f(g.get_or_insert_with(Held::default))
}

/// The lock of one drive, held until dropped.
pub struct DriveLock {
    key: String,
}

impl Drop for DriveLock {
    fn drop(&mut self) {
        with_held(|h| {
            h.held.remove(&self.key);
            h.hold_probe.remove(&self.key);
            h.hold_part.remove(&self.key);
        });
        HOLDS.with(|h| h.set(h.get().saturating_sub(1)));
        FREED.notify_all();
    }
}

impl DriveLock {
    pub fn key(&self) -> &str {
        &self.key
    }
}

/// Takes the lock of the drive `key`, waiting at most `wait`. Refused in words when it stays
/// held, or when the drive is being ejected or made read-only (`for_change`).
pub fn lock(key: &str, wait: Duration, for_change: bool) -> Result<DriveLock> {
    let until = Instant::now() + wait;
    let mut g = HELD.lock().unwrap_or_else(|e| e.into_inner());
    loop {
        let h = g.get_or_insert_with(Held::default);
        if for_change && h.closing.contains(key) {
            return refuse(CLOSING);
        }
        if !h.held.contains(key) {
            h.held.insert(key.to_string());
            drop(g);
            HOLDS.with(|h| h.set(h.get() + 1));
            crate::safe::failpoint::slow("drive_locked");
            return Ok(DriveLock {
                key: key.to_string(),
            });
        }
        let now = Instant::now();
        if now >= until {
            return refuse(LOCK_BUSY);
        }
        g = FREED
            .wait_timeout(g, until - now)
            .unwrap_or_else(|e| e.into_inner())
            .0;
    }
}

/// Marks a drive as being ejected or made read-only (no new change starts) until dropped.
pub struct Closing {
    key: String,
}

impl Drop for Closing {
    fn drop(&mut self) {
        with_held(|h| h.closing.remove(&self.key));
        FREED.notify_all();
    }
}

/// Under the drive's lock: from now on no change starts on it, until the mark is dropped.
pub fn closing(lock: &DriveLock) -> Closing {
    with_held(|h| h.closing.insert(lock.key.clone()));
    Closing {
        key: lock.key.clone(),
    }
}

/// A Put back, Delete now or Empty that runs in a request on a drive's Safe Bin: Eject and
/// Read-only refuse while one runs (route plan, MUST h table).
pub struct BinBusy {
    key: String,
}

impl Drop for BinBusy {
    fn drop(&mut self) {
        with_held(|h| {
            if let Some(n) = h.bin_busy.get_mut(&self.key) {
                *n -= 1;
                if *n == 0 {
                    h.bin_busy.remove(&self.key);
                }
            }
        });
    }
}

pub fn bin_busy(key: &str) -> BinBusy {
    with_held(|h| *h.bin_busy.entry(key.to_string()).or_insert(0) += 1);
    BinBusy {
        key: key.to_string(),
    }
}

/// Whether a Put back, Delete now or Empty runs on this drive's Safe Bin now.
pub fn bin_is_busy(key: &str) -> bool {
    with_held(|h| h.bin_busy.contains_key(key))
}

// ---------------------------------------------------------------------------------------------
// The helper's word on one part, for a change (brief 18 b).

/// The helper's raw list, kept for a short while for the changes (no connection needed).
static ANSWER: Mutex<Option<(Instant, Value)>> = Mutex::new(None);

/// The helper's list at most `age` old, asked with a time limit of `HELPER_WAIT`. Never called
/// with a drive's lock held.
fn helper_list(config: &Config, age: Duration) -> Result<Value> {
    if let Some((at, v)) = ANSWER.lock().unwrap_or_else(|e| e.into_inner()).as_ref()
        && at.elapsed() <= age
    {
        return Ok(v.clone());
    }
    let mut answer = call(&config.drives.socket, &json!({"op": "list"}), HELPER_WAIT).map_err(|e| {
        if e.is::<Away>() {
            anyhow::Error::new(Refusal::new(
                "The drive helper is not running on the server, so drives cannot be changed. Nothing was changed.",
            ))
        } else {
            anyhow::Error::new(Refusal::new(GONE))
        }
    })?;
    super::mark::put_marks(&mut answer);
    *ANSWER.lock().unwrap_or_else(|e| e.into_inner()) = Some((Instant::now(), answer.clone()));
    Ok(answer)
}

/// The name each drive was last listed with in this run of the program, for the words of a
/// job whose drive is away now (code review round 1 MUST 3).
static NAMES: Mutex<Option<HashMap<String, String>>> = Mutex::new(None);

pub(crate) fn remember_name(key: &str, name: &str) {
    if name.is_empty() {
        return;
    }
    NAMES
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get_or_insert_with(HashMap::new)
        .insert(key.to_string(), name.to_string());
}

/// The name a drive was last listed with in this run of the program, never asking the helper.
pub fn name_known(key: &str) -> Option<String> {
    NAMES
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .as_ref()?
        .get(key)
        .cloned()
}

/// After Allow changes, Read-only or Eject: the next change asks the helper again.
pub fn forget_answer() {
    *ANSWER.lock().unwrap_or_else(|e| e.into_inner()) = None;
}

/// What the helper says of one part now, checked for a change: it has a number of its own (a
/// UUID), it is mounted for changes, and its format may be changed.
#[derive(Debug, Clone)]
pub struct PartNow {
    pub key: String,
    pub name: String,
    pub fs_kind: FsKind,
    pub fstype: String,
    pub path: String,
    pub label: String,
    /// The helper's own id of it ("sdb/sdb1"), and its mark (`mark.rs`) as last listed.
    pub id: String,
    pub mark: Value,
    /// Minutes east of UTC the helper opened it with (FAT and exFAT); 0 for none.
    pub time_offset_min: i64,
}

impl PartNow {
    /// How a time written down before compares with one read on this drive now.
    pub fn times(&self) -> super::bin::Times {
        super::bin::Times {
            fs: self.fs_kind,
            offset_min: self.time_offset_min,
        }
    }
}

/// The formats a drive may be changed on. A Mac format never (brief 18: "Mac formats stay
/// read-only for ever"); ext4 only where the helper offers it, which the host's helper never
/// does (planning BT.1: tests only, with the fake helper).
fn changeable(fstype: &str) -> bool {
    matches!(
        fstype.to_ascii_lowercase().as_str(),
        "vfat" | "fat" | "fat16" | "fat32" | "msdos" | "exfat" | "ntfs" | "ntfs3" | "ext4"
    )
}

/// The part with this key as the helper lists it now (at most `age` old), ready for a change.
/// Never called with a drive's lock held: under a lock, `part_kept` reads the answer kept.
pub fn part_now(config: &Config, key: &str, age: Duration) -> Result<PartNow> {
    let answer = helper_list(config, age)?;
    part_in(config, &answer, key)
}

/// Whether the helper answers at all: when it does not, nobody can say which drive is here.
pub fn answers(config: &Config) -> Result<()> {
    helper_list(config, FRESH).map(|_| ())
}

/// The part with this key in the helper's answer kept now, of any age, without asking the
/// helper; None when no answer is kept (Allow changes, Read-only or Eject forgot it). For the
/// checks made under a drive's lock, after the helper was asked with no lock held.
fn part_kept(config: &Config, key: &str) -> Option<Result<PartNow>> {
    let kept = ANSWER
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .as_ref()
        .map(|(_, v)| v.clone())?;
    Some(part_in(config, &kept, key))
}

fn part_in(config: &Config, answer: &Value, key: &str) -> Result<PartNow> {
    let part = super::ident::the_part(answer, key)?
        .ok_or_else(|| anyhow::Error::new(Refusal::new(GONE)))?
        .1
        .clone();
    remember_name(key, &shown_name(&part));
    if part["uuid"].as_str().unwrap_or("").trim().is_empty() {
        return refuse(NO_NUMBER);
    }
    let fstype = part["fstype"].as_str().unwrap_or("").to_string();
    let state = part["state"].as_str().unwrap_or("");
    if state != "mounted-rw" {
        if state == "mounted-ro" {
            return refuse(
                if part["can_allow_changes"] == Value::Bool(false) || !changeable(&fstype) {
                    FORMAT_READ_ONLY
                } else {
                    ALLOW_FIRST
                },
            );
        }
        return refuse(GONE);
    }
    if !changeable(&fstype) {
        return refuse(FORMAT_READ_ONLY);
    }
    let path = part["path"].as_str().unwrap_or("").to_string();
    let name = mount_name(config, &path)?;
    Ok(PartNow {
        key: key.to_string(),
        name,
        fs_kind: FsKind::of_fstype(&fstype),
        fstype,
        path,
        label: shown_name(&part),
        // None, null or a number no zone has: no offset.
        time_offset_min: part["time_offset_min"]
            .as_i64()
            .filter(|m| m.abs() <= 24 * 60)
            .unwrap_or(0),
        id: part["id"].as_str().unwrap_or("").to_string(),
        mark: part["mark"].clone(),
    })
}

// ---------------------------------------------------------------------------------------------
// The mount, and the probe of it (brief 18 a).

/// One mount of a drive: the device of its top, and the kernel's id of the mount where it
/// gives one (statx; a unique id since Linux 6.8). Without an id each change probes again.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Mount {
    pub dev: i64,
    pub id: Option<u64>,
}

/// STATX_MNT_ID_UNIQUE (Linux 6.8): a mount id never given twice while the system runs.
pub(super) const MNT_ID_UNIQUE: u32 = 0x4000;

/// The mount the open folder is on.
pub fn mount_of(top: &Folder) -> Result<Mount, Errno> {
    let st = top.stat_self()?;
    let x = rustix::fs::statx(
        top.fd(),
        c"",
        AtFlags::EMPTY_PATH,
        StatxFlags::MNT_ID | StatxFlags::from_bits_retain(MNT_ID_UNIQUE),
    );
    let id = match x {
        Ok(x) if x.stx_mask & MNT_ID_UNIQUE != 0 && !no_mount_id_asked() => Some(x.stx_mnt_id),
        // A plain mount id can be given again after an unmount; it is not used.
        _ => None,
    };
    MOUNT_PATH.store(
        if id.is_some() {
            PATH_UNIQUE
        } else {
            PATH_PER_HOLD
        },
        std::sync::atomic::Ordering::Relaxed,
    );
    Ok(Mount { dev: st.dev, id })
}

/// A test build may be told to act as on a kernel without STATX_MNT_ID_UNIQUE
/// (TIDYDRIVE_NO_MOUNT_ID=1), so the fallback (a probe per hold of the drive's lock, planning
/// BT.1 10) is tested too. Never in a release build.
#[cfg(feature = "testing")]
pub(super) fn no_mount_id_asked() -> bool {
    std::env::var("TIDYDRIVE_NO_MOUNT_ID").is_ok_and(|v| v == "1")
}

#[cfg(not(feature = "testing"))]
pub(super) fn no_mount_id_asked() -> bool {
    false
}

const PATH_UNKNOWN: u8 = 0;
const PATH_UNIQUE: u8 = 1;
const PATH_PER_HOLD: u8 = 2;
/// Which way the last look at a drive's mount went (for the read-only smoke check).
static MOUNT_PATH: std::sync::atomic::AtomicU8 = std::sync::atomic::AtomicU8::new(PATH_UNKNOWN);

/// Which way this program knows a mount whose probe passed, picked at run time (planning, part
/// 1 question 3): "mount id" when the kernel gives a unique mount id (a probe once per mount),
/// "each hold" when it does not (a probe per hold of the drive's lock; a job probes once at its
/// start and checks the device per file). Shown as `mountCheck` by GET /api/drives. Before any
/// drive was looked at, the data folder's own mount is asked.
pub fn mount_path(data_dir: &std::path::Path) -> &'static str {
    let mut at = MOUNT_PATH.load(std::sync::atomic::Ordering::Relaxed);
    if at == PATH_UNKNOWN
        && let Ok(dir) = Folder::open_path(data_dir)
    {
        let _ = mount_of(&dir);
        at = MOUNT_PATH.load(std::sync::atomic::Ordering::Relaxed);
    }
    match at {
        PATH_UNIQUE => "mount id",
        PATH_PER_HOLD => "each hold",
        _ => "unknown",
    }
}

/// What the probe found for one mount.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Probe {
    Passed,
    Failed,
}

/// The probes of this run of the program, by drive key and mount.
static PROBES: Mutex<Option<HashMap<(String, Mount), Probe>>> = Mutex::new(None);

fn probe_known(key: &str, mount: Mount) -> Option<Probe> {
    if with_held(|h| h.hold_probe.get(key) == Some(&mount)) {
        return Some(Probe::Passed);
    }
    let found = PROBES
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .as_ref()?
        .get(&(key.to_string(), mount))
        .copied();
    match mount.id {
        Some(_) => found,
        // Without a unique mount id a passed probe holds for one hold of the lock only, but a
        // failed one holds for the drive on this device until Allow changes, Read-only, Eject
        // or a job finding the drive away forgets it: no later change runs on a passing probe
        // alone (code review round 2 SHOULD R2-1, a MUST of round 2).
        None => found.filter(|p| *p == Probe::Failed),
    }
}

fn probe_note(key: &str, mount: Mount, p: Probe) {
    PROBES
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get_or_insert_with(HashMap::new)
        .insert((key.to_string(), mount), p);
    // The Drives page says what was found at its next look.
    forget_list();
}

/// Allow changes, Read-only and Eject forget what was found for the drive (and a job that
/// finds its drive away).
pub fn forget_probe(key: &str) {
    if let Some(m) = PROBES.lock().unwrap_or_else(|e| e.into_inner()).as_mut() {
        m.retain(|(k, _), _| k != key);
    }
    if let Some(m) = SWEPT.lock().unwrap_or_else(|e| e.into_inner()).as_mut() {
        m.retain(|(k, _)| k != key);
    }
}

/// Where the kernel gives no unique mount id: the drives (by key and device) whose part-files
/// were swept and cut Safe Bin runs settled since they were last forgotten.
static SWEPT: Mutex<Option<HashSet<(String, i64)>>> = Mutex::new(None);

/// True the first time a drive's mount on this device is held since it was last forgotten.
fn first_hold_of(key: &str, dev: i64) -> bool {
    SWEPT
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get_or_insert_with(HashSet::new)
        .insert((key.to_string(), dev))
}

/// What the page shows of a drive's probe: "ok", "unsafe" or "unchecked".
pub fn probe_word(key: &str) -> &'static str {
    let m = PROBES.lock().unwrap_or_else(|e| e.into_inner());
    let found: Vec<Probe> = m
        .as_ref()
        .map(|m| {
            m.iter()
                .filter(|((k, _), _)| k == key)
                .map(|(_, p)| *p)
                .collect()
        })
        .unwrap_or_default();
    if found.contains(&Probe::Failed) {
        "unsafe"
    } else if found.contains(&Probe::Passed) {
        "ok"
    } else {
        "unchecked"
    }
}

/// The note of probe names made, in TidyDrive's data folder, so a probe cut by a stop is
/// cleaned up by the next probe of the same drive (never by any other).
fn probe_journal(config: &Config) -> std::path::PathBuf {
    config.data_dir.join("drive-probes.jsonl")
}

fn probe_names() -> (Vec<u8>, Vec<u8>) {
    let mut raw = [0u8; 6];
    rand::fill(&mut raw);
    let tag = hex::encode(raw);
    let base = format!("{}probe-{tag}", String::from_utf8_lossy(PART));
    (
        format!("{base}-a").into_bytes(),
        format!("{base}-b").into_bytes(),
    )
}

/// Takes away probe names of this drive that a stopped probe left in its bin: only names in the
/// note for this key, only plain files no bigger than a probe's bytes.
fn sweep_probes(config: &Config, key: &str, bin: &Folder) {
    let path = probe_journal(config);
    let Ok(text) = std::fs::read_to_string(&path) else {
        return;
    };
    let mut keep = String::new();
    for line in text.lines() {
        let Ok(v) = serde_json::from_str::<Value>(line) else {
            continue;
        };
        if v["key"].as_str() != Some(key) {
            keep.push_str(line);
            keep.push('\n');
            continue;
        }
        for n in v["names"].as_array().into_iter().flatten() {
            let Some(name) = n.as_str().and_then(|h| hex::decode(h).ok()) else {
                continue;
            };
            if !name.starts_with(PART) {
                continue;
            }
            if let Ok(Some(st)) = bin.stat_maybe(&name)
                && st.kind == Kind::File
                && st.size <= PROBE_BYTES as i64
            {
                let _ = disk::remove_own_part(bin, &name, st.dev, st.ino);
            }
        }
    }
    let _ = std::fs::write(&path, keep);
}

fn note_probe_names(config: &Config, key: &str, names: &[&[u8]]) -> std::io::Result<()> {
    use std::io::Write as _;
    let mut f = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(probe_journal(config))?;
    let line = json!({"key": key, "names": names.iter().map(hex::encode).collect::<Vec<_>>()});
    writeln!(f, "{line}")?;
    f.sync_all()
}

fn write_all_at(fd: &OwnedFd, bytes: &[u8]) -> Result<(), Errno> {
    let mut at = 0usize;
    while at < bytes.len() {
        match rustix::io::pwrite(fd, &bytes[at..], at as u64) {
            Ok(0) => return Err(Errno::IO),
            Ok(n) => at += n,
            Err(Errno::INTR) => continue,
            Err(e) => return Err(e),
        }
    }
    Ok(())
}

fn read_all(fd: &OwnedFd, len: usize) -> Result<Vec<u8>, Errno> {
    let mut buf = vec![0u8; len + 1];
    let mut got = 0usize;
    loop {
        match rustix::io::pread(fd, &mut buf[got..], got as u64) {
            Ok(0) => break,
            Ok(n) => got += n,
            Err(Errno::INTR) => continue,
            Err(e) => return Err(e),
        }
        if got == buf.len() {
            break;
        }
    }
    buf.truncate(got);
    Ok(buf)
}

fn create_new(dir: &Folder, name: &[u8]) -> Result<OwnedFd, Errno> {
    disk::create_new_rw(dir, name)
}

/// The write probe (brief 18 a), in the drive's Safe Bin: distinct bytes written and read back,
/// a second create at the same name refused with EXIST, a no-replace rename of one probe name
/// onto the other refused with EXIST, the first content unchanged, and the probe names taken
/// away. It never touches a name it did not make. Gives how long it took.
fn probe(config: &Config, key: &str, bin: &Folder) -> Result<Probe> {
    sweep_probes(config, key, bin);
    let (a, b) = probe_names();
    note_probe_names(config, key, &[&a, &b])
        .map_err(|e| anyhow!("cannot write the note of the drive probe: {e}"))?;
    let mut made: Vec<(Vec<u8>, Stat)> = Vec::new();
    let out = (|| -> Result<bool, Errno> {
        let bytes_a: Vec<u8> = (0..PROBE_BYTES).map(|i| (i * 7 + 13) as u8).collect();
        let bytes_b: Vec<u8> = (0..PROBE_BYTES).map(|i| (i * 11 + 101) as u8).collect();
        let fa = create_new(bin, &a)?;
        made.push((a.clone(), disk::stat_fd(&fa)?));
        write_all_at(&fa, &bytes_a)?;
        rustix::fs::fsync(&fa)?;
        if read_all(&fa, PROBE_BYTES)? != bytes_a {
            return Ok(false);
        }
        drop(fa);
        // A second create at the same name must be refused.
        match create_new(bin, &a) {
            // A test build can play a format that lets a second create through.
            Err(Errno::EXIST) if crate::safe::failpoint::fails("drive_probe_exist") => {
                return Ok(false);
            }
            Err(Errno::EXIST) => {}
            Ok(_) => return Ok(false),
            Err(e) => return Err(e),
        }
        let fb = create_new(bin, &b)?;
        made.push((b.clone(), disk::stat_fd(&fb)?));
        write_all_at(&fb, &bytes_b)?;
        rustix::fs::fsync(&fb)?;
        drop(fb);
        // A rename that may not replace must be refused onto a name that is there.
        match disk::rename_new(bin, &b, bin, &a, "drive_probe_rename") {
            Err(Errno::EXIST) => {}
            Ok(()) => return Ok(false),
            Err(e) => return Err(e),
        }
        let fa = bin.open_file(&a)?;
        Ok(read_all(&fa, PROBE_BYTES)? == bytes_a)
    })();
    // Only the names it made, and only while they are the files it made.
    let mut all_gone = true;
    for (name, st) in &made {
        match disk::remove_own_part(bin, name, st.dev, st.ino) {
            Ok(true) => {}
            _ => all_gone = false,
        }
    }
    if all_gone {
        sweep_probes(config, key, bin);
    }
    bin.sync().ok();
    Ok(match out {
        Ok(true) if all_gone => Probe::Passed,
        Ok(_) => Probe::Failed,
        // EINVAL: the format cannot promise "never replace" (no RENAME_NOREPLACE).
        Err(e) => {
            tracing::warn!(drive = key, problem = %e, "the drive probe failed");
            Probe::Failed
        }
    })
}

// ---------------------------------------------------------------------------------------------
// The drive's own Safe Bin, by its handle (brief 18 c, r).

/// Opens the Safe Bin folder one name below the drive's top: never through a link, a real
/// folder, on the drive's own device. None when it is not there and `make` is off. When it is
/// made, the note `READ ME.txt` is written in it (never over one that is there).
pub fn open_bin(top: &Folder, make: bool, fs: FsKind) -> Result<Option<Folder>> {
    let top_st = top
        .stat_self()
        .map_err(|_| anyhow::Error::new(Refusal::new(GONE)))?;
    let bin = match top.open(SAFE_BIN) {
        Ok(f) => f,
        Err(Errno::NOENT) if make => {
            let mode = if fs.windows() { 0o777 } else { 0o700 };
            top.make_folder(SAFE_BIN, mode)
                .map_err(|e| anyhow!("cannot make the drive's Safe Bin: {e}"))?;
            top.sync().ok();
            let bin = top
                .open(SAFE_BIN)
                .map_err(|_| anyhow::Error::new(Refusal::new(BIN_ODD)))?;
            write_readme(&bin);
            bin
        }
        Err(Errno::NOENT) => return Ok(None),
        // A link (ELOOP), not a folder (ENOTDIR), or anything else odd.
        Err(_) => return refuse(BIN_ODD),
    };
    let st = bin
        .stat_self()
        .map_err(|_| anyhow::Error::new(Refusal::new(BIN_ODD)))?;
    if st.kind != Kind::Folder || st.dev != top_st.dev {
        return refuse(BIN_ODD);
    }
    Ok(Some(bin))
}

/// The note in a drive's Safe Bin; one that is there is never replaced.
fn write_readme(bin: &Folder) {
    let _ = disk::write_new_small(bin, README, README_TEXT.as_bytes(), 0o644);
}

// ---------------------------------------------------------------------------------------------
// A drive opened for a change.

/// A drive's top, opened for a change and checked: the part the helper names now, its top a
/// mount of its own, on the mount the probe passed on.
pub struct DriveTop {
    pub part: PartNow,
    pub top: Folder,
    pub mount: Mount,
    /// Items of its Safe Bin (batch, number) held as this opened it: what was left of a cut
    /// removal and cannot go, or changed since.
    pub just_held: Vec<(String, u32)>,
}

impl DriveTop {
    pub fn dev(&self) -> i64 {
        self.mount.dev
    }

    /// The drive's Safe Bin, made (with its note) when `make` is set.
    pub fn bin(&self, make: bool) -> Result<Option<Folder>> {
        open_bin(&self.top, make, self.part.fs_kind)
    }
}

/// Opens the drive's top for a change: the identity of brief 18 b. `asked` is the helper's
/// word on the part, asked (fresh) before the lock was taken; under the lock the helper is never
/// asked again (brief 18 g): the answer kept now is read instead (a newer one another change
/// asked for, or none after Allow changes, Read-only or Eject, when `asked` stands), and the
/// drive is checked again on disk: its top opened again, a mount of its own, writable. With
/// `want_dev`, the top must be on that device (the Plan's). The probe of this mount must have
/// passed; one not yet made is made now, which needs the drive's lock held (`lock`). Gives the
/// drive's top.
pub fn open_checked(
    config: &Config,
    key: &str,
    asked: PartNow,
    want_dev: Option<i64>,
    lock: &DriveLock,
) -> Result<DriveTop> {
    debug_assert_eq!(lock.key, key);
    let part = match part_kept(config, key) {
        Some(kept) => kept?,
        None => asked,
    };
    with_held(|h| h.hold_part.insert(key.to_string(), part.clone()));
    let top = open_drive(config, &part.path).map_err(|e| match e.downcast_ref::<Refusal>() {
        Some(_) => anyhow::Error::new(Refusal::new(GONE)),
        None => e,
    })?;
    if top.is_read_only().unwrap_or(true) {
        return refuse(ALLOW_FIRST);
    }
    let mount = mount_of(&top).map_err(|_| anyhow::Error::new(Refusal::new(GONE)))?;
    if want_dev.is_some_and(|d| d != mount.dev) {
        return refuse(OTHER_DRIVE);
    }
    let mut d = DriveTop {
        part,
        top,
        mount,
        just_held: Vec::new(),
    };
    match probe_known(key, mount) {
        Some(Probe::Passed) => {}
        Some(Probe::Failed) => return refuse(UNSAFE),
        None => {
            let started = Instant::now();
            let bin = d
                .bin(true)?
                .ok_or_else(|| anyhow::Error::new(Refusal::new(BIN_ODD)))?;
            let p = probe(config, key, &bin)?;
            tracing::info!(
                drive = key,
                ms = started.elapsed().as_millis() as u64,
                passed = p == Probe::Passed,
                "drive probe"
            );
            probe_note(key, mount, p);
            if p == Probe::Failed {
                return refuse(UNSAFE);
            }
            with_held(|h| h.hold_probe.insert(key.to_string(), mount));
            // Without a unique mount id each hold of the lock probes again, but what follows
            // runs once per mount (safety review round 1 MUST 2): by the device, until Allow
            // changes, Read-only, Eject or a job finding the drive away forgets it.
            if mount.id.is_none() && !first_hold_of(key, mount.dev) {
                return Ok(d);
            }
            // A Put back, Delete now, Empty or delete cut off on an earlier mount is finished
            // now, with the drive proven the same (BT.1 9).
            // Part-files of file jobs left on this drive go now, by the rule of BT.1 3.
            let parts = crate::safe::ops::recover::sweep_drive_parts(
                config,
                key,
                &d.top,
                mount.dev,
                d.part.fs_kind,
            );
            if parts > 0 {
                tracing::info!(
                    drive = key,
                    parts,
                    "part-files left on the drive were removed"
                );
            }
            d.just_held = settle(config, key, &d, false).held;
        }
    }
    Ok(d)
}

/// The one History line for removals from a drive's Safe Bin that were cut off and are finished
/// now, or cannot be.
fn cut_removal_told(
    config: &Config,
    index: Option<&Connection>,
    key: &str,
    name: &str,
    s: &super::bin::Settled,
) {
    use crate::safe::{count, size_words};
    let mut text = Vec::new();
    let (removed, not_found) = (s.removed.len(), s.not_found.len());
    if removed > 0 {
        text.push(format!(
            "Removed {} ({}) for good from the Safe Bin of {name}: the removal was begun before and was cut off.",
            count(removed as i64, "item", "items"),
            size_words(s.bytes)
        ));
    }
    if not_found > 0 {
        text.push(format!(
            "{} in the Safe Bin of {name}, whose removal was begun before, {} not found on the drive; taken off the list.",
            count(not_found as i64, "item", "items"),
            if not_found == 1 { "was" } else { "were" }
        ));
    }
    if let Some(first) = s.stuck.first() {
        text.push(format!(
            "{} in the Safe Bin of {name} could not be removed. The first is {first}.",
            count(s.stuck.len() as i64, "item", "items")
        ));
    }
    if text.is_empty() {
        return;
    }
    // Each by its batch and number, so that its line is not written again (`untold`).
    let names = |of: &[(String, u32)]| -> Vec<Value> {
        (of.iter())
            .map(|(batch, n)| json!({"batch": batch, "n": n}))
            .collect()
    };
    let done = crate::safe::history::History::new(&config.data_dir).add(
        index,
        db::now(),
        "TidyDrive",
        if removed + not_found > 0 { "purged" } else { "held" },
        "",
        &text.join(" "),
        json!({"place": format!("bin:{key}"), "items": removed, "bytes": s.bytes, "stuck": s.stuck.len(), "missing": not_found,
               "gone": names(&s.removed), "off_list": names(&s.not_found)}),
    );
    if let Err(e) = done {
        tracing::error!(drive = key, problem = %format!("{e:#}"), "a removal on a drive was not written to History");
    }
}

/// Finishes what was cut off in the Safe Bin of a drive whose lock is held, or only the
/// `removals`, and says it in History.
fn settle(config: &Config, key: &str, d: &DriveTop, removals: bool) -> super::bin::Settled {
    let index = db::open(&config.db_path()).ok();
    let place = crate::places::Place::Drive(key.to_string());
    let clock_min = i64::from(config.safety.day_offset().unwrap_or(0)) / 60;
    let settled = super::bin::finish_cut(d, &place, index.as_ref(), db::now(), removals, clock_min);
    if settled.items > 0 {
        tracing::info!(
            drive = key,
            settled = settled.items,
            "items of a cut Safe Bin run were settled"
        );
    }
    cut_removal_told(config, index.as_ref(), key, &d.part.label, &settled);
    if settled.items > 0 || !removals {
        super::bin::tidy(config, index.as_ref(), d, db::now(), !removals);
    }
    settled
}

/// The removals that were cut off on this very mount, by an error of the drive: tried again at
/// the next change in its Safe Bin, its lock held. No other run is in the middle of one then.
pub fn settle_removals(config: &Config, key: &str, d: &DriveTop) -> super::bin::Settled {
    settle(config, key, d, true)
}

/// The lock of a drive and its top, checked, for one change: the helper is asked first with no
/// lock held, then the lock is taken and the drive opened again (`open_checked`).
pub fn begin(
    config: &Config,
    key: &str,
    age: Duration,
    want_dev: Option<i64>,
) -> Result<(DriveLock, DriveTop)> {
    let asked = part_now(config, key, age)?;
    let lock = lock(key, LOCK_WAIT, true)?;
    let top = open_checked(config, key, asked, want_dev, &lock)?;
    Ok((lock, top))
}

/// One batch of a drive's Safe Bin, only looked at: nothing is written and no lock is taken.
/// None when the drive is away or not open for changes, or the batch is not there.
pub fn batch_now(config: &Config, key: &str, id: &str) -> Option<super::bin::DriveBatch> {
    let part = part_now(config, key, FRESH_JOB).ok()?;
    let top = open_drive(config, &part.path).ok()?;
    let bin = open_bin(&top, false, part.fs_kind).ok()??;
    super::bin::open_batch(&bin, id.as_bytes())
}

/// A drive held by one step of a file job (planning BT.1 10): its identity and write probe are
/// checked once at the step's start (the probe made then, under the lock, when this mount has
/// none passed), and its top is kept open. Before each file: the lock again, a helper answer at
/// most `FRESH_JOB` old naming the same part mounted for changes, its top opened again on the
/// very mount of the start, and the held top still that mount. No probe per file, with or
/// without a unique mount id.
pub struct JobDrive {
    pub key: String,
    pub top: DriveTop,
}

impl JobDrive {
    /// The step's start. `want_dev`: the device the Plan was made on (None once the job has
    /// waited for the drive to come back: a stick plugged in again gets a new device number,
    /// and its UUID, the helper's word and the probe of the new mount decide).
    pub fn start(config: &Config, key: &str, want_dev: Option<i64>) -> Result<JobDrive> {
        let (_lock, top) = begin(config, key, FRESH_JOB, want_dev)?;
        Ok(JobDrive {
            key: key.to_string(),
            top,
        })
    }

    /// The drive's lock for one file, with the checks above. Held until dropped.
    pub fn file(&self, config: &Config) -> Result<DriveLock> {
        let asked = part_now(config, &self.key, FRESH_JOB)?;
        let lock = lock(&self.key, LOCK_WAIT, true)?;
        // Under the lock the helper is not asked again: the answer kept now, or the one asked.
        let part = match part_kept(config, &self.key) {
            Some(kept) => kept?,
            None => asked,
        };
        let gone = || anyhow::Error::new(Refusal::new(GONE));
        let again = open_drive(config, &part.path).map_err(|_| gone())?;
        let now = mount_of(&again).map_err(|_| gone())?;
        let held = mount_of(&self.top.top).map_err(|_| gone())?;
        if now != self.top.mount || held != self.top.mount {
            return Err(gone());
        }
        if again.is_read_only().unwrap_or(true) || self.top.top.is_read_only().unwrap_or(true) {
            return refuse(ALLOW_FIRST);
        }
        with_held(|h| h.hold_part.insert(self.key.clone(), part));
        Ok(lock)
    }
}

/// Whether the drive `key` is away now for a job (brief 18 i): the helper, asked afresh, does
/// not list it mounted for changes, or its top cannot be opened. A drive that is there and
/// writable is not away, whatever else went wrong.
pub fn away_now(config: &Config, key: &str) -> bool {
    forget_answer();
    match part_now(config, key, Duration::ZERO) {
        Ok(part) => open_drive(config, &part.path)
            .map(|top| top.is_read_only().unwrap_or(true))
            .unwrap_or(true),
        Err(_) => true,
    }
}

/// The drive's top for a change made while its lock is held (`lock`): the checks of
/// `open_checked`, with a probe that passed on this very mount. For the engine's `spot`.
pub fn held_top(config: &Config, key: &str) -> Result<DriveTop> {
    // The helper's word checked when the lock was taken (`open_checked`); never asked again
    // under the lock (brief 18 g).
    let Some(part) = with_held(|h| {
        h.held
            .contains(key)
            .then(|| h.hold_part.get(key).cloned())
            .flatten()
    }) else {
        anyhow::bail!("a drive was to be changed without its lock");
    };
    let top = open_drive(config, &part.path).map_err(|e| match e.downcast_ref::<Refusal>() {
        Some(_) => anyhow::Error::new(Refusal::new(GONE)),
        None => e,
    })?;
    if top.is_read_only().unwrap_or(true) {
        return refuse(ALLOW_FIRST);
    }
    let mount = mount_of(&top).map_err(|_| anyhow::Error::new(Refusal::new(GONE)))?;
    match probe_known(key, mount) {
        Some(Probe::Passed) => Ok(DriveTop {
            part,
            top,
            mount,
            just_held: Vec::new(),
        }),
        Some(Probe::Failed) => refuse(UNSAFE),
        None => refuse(
            "TidyDrive has not checked that this drive can be changed safely. Nothing was changed.",
        ),
    }
}

/// Whether the drive's last probe on any mount failed (for the words of a Plan).
pub fn probe_failed(key: &str) -> bool {
    probe_word(key) == "unsafe"
}

/// Whether the helper, asked afresh, still lists the part with this key as mounted (for
/// changes or read-only): a drive that gave a read or write error but was not pulled
/// (planning, T8 part 4, question B).
pub fn listed_now(config: &Config, key: &str) -> bool {
    forget_answer();
    let Ok(answer) = helper_list(config, Duration::ZERO) else {
        return false;
    };
    super::ident::the_part(&answer, key)
        .ok()
        .flatten()
        .is_some_and(|(_, p)| {
            p["state"]
                .as_str()
                .is_some_and(|s| s.starts_with("mounted"))
        })
}

/// The write probe made again, now, on the drive's mount (planning, T8 part 4, question B:
/// after a read or write error on a drive that is still listed). What it finds is kept for the
/// mount like any probe, so a failed one marks the drive unsafe until changes are allowed
/// again. True only when it passed.
pub fn probe_again(config: &Config, key: &str) -> bool {
    let run = || -> Result<Probe> {
        // The helper first, with no lock held (brief 18 g); then the lock, and the drive
        // checked again on disk.
        let asked = part_now(config, key, Duration::ZERO)?;
        let _lock = lock(key, LOCK_WAIT, true)?;
        let part = match part_kept(config, key) {
            Some(kept) => kept?,
            None => asked,
        };
        let top = open_drive(config, &part.path)?;
        if top.is_read_only().unwrap_or(true) {
            return Ok(Probe::Failed);
        }
        let mount = mount_of(&top)?;
        let d = DriveTop {
            part,
            top,
            mount,
            just_held: Vec::new(),
        };
        let Some(bin) = d.bin(true)? else {
            return Ok(Probe::Failed);
        };
        let mut p = probe(config, key, &bin)?;
        // Test builds: this probe made again after an error fails, and only this one (code
        // review round 2 SHOULD R2-1, a MUST of round 2), on either way of knowing a mount.
        if crate::safe::failpoint::fails("drive_probe_again_fail") {
            p = Probe::Failed;
        }
        probe_note(key, mount, p);
        Ok(p)
    };
    match run() {
        Ok(p) => {
            tracing::info!(
                drive = key,
                passed = p == Probe::Passed,
                "drive probed again after an error"
            );
            p == Probe::Passed
        }
        Err(e) => {
            tracing::warn!(drive = key, problem = %format!("{e:#}"), "the drive could not be probed again");
            false
        }
    }
}
