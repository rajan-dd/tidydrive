//! Windows shares of other computers, as look-only places (group 4 T9, file 18 section 3).
//!
//! The helper on the host mounts each share read-only below the shares folder (`/srv/shares`,
//! one folder per share, named by its display name). Its `list` says of each share only its
//! display name, its state word and the device number of its mount (ruling BT.2.5); the
//! computer, the share name, the user and the server's words come only from `share_details`,
//! which this program asks for the owner only.
//!
//! A share is the place `share:<key>`, the key being the first 8 bytes of BLAKE3 of its display
//! name (the helper refuses two names that differ only in letter case). Nothing on a share is
//! ever changed by TidyDrive: the places' one role check refuses every change on a share for
//! every role, the owner too, whatever the helper or the mount says (MUST a). Every read on a
//! share goes one name at a time without following links (`fsread`), never onto another
//! device, and on a thread of its own within a time limit (`io`, file 12 P).

pub mod io;

use crate::config::Config;
use crate::fsread::{self, Kind, ReadError};
use crate::online;
use crate::safe::Refusal;
use anyhow::Result;
use rusqlite::Connection;
use serde_json::{Value, json};
use std::path::PathBuf;

/// A walk on a share (Copy to Archive's list, a zip) goes at most this many folders deep below
/// the share's top. Real-Samba test 9: Windows paths rarely pass 260 characters (about 30
/// levels); test 7's server-followed loop reached depth 231 without a limit.
pub const DEPTH: usize = 64;
/// A walk on a share enters at most this many folders. With depth 64 a straight loop stops at
/// about 2,000; loops that fan out grow by powers, and this ends them (ruling BT.2.10).
pub const FOLDERS: usize = 20_000;
/// A walk on a share looks at most this many names, as a zip and a copy hold at most.
pub const NAMES: usize = 200_000;
/// The tree asks at most this many folders of a share whether they hold folders (each look is
/// an open and a read over the network); later ones say "maybe".
pub const TREE_PROBES: usize = 50;

/// Said of a share that did not answer in time, or failed in the middle of a read.
pub fn stopped_words(name: &str) -> String {
    format!("{name} stopped answering. Nothing was changed there.")
}
/// A share that stopped answering, or a walk on a share at one of its caps: a job on the share
/// ends as stopped (never done, never failed), in these words (file 12 P 4 and 7).
#[derive(Debug)]
pub struct ShareStopped(pub String);
impl std::fmt::Display for ShareStopped {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}
impl std::error::Error for ShareStopped {}

/// The words of a walk on a share stopped at a cap, naming the folder and what to do (file 12 P
/// 7, ruling BT.2.10).
pub fn cap_words(at: &[u8], what: Cap) -> String {
    let at = if at.is_empty() {
        "the top".to_string()
    } else {
        crate::db::lossy(at)
    };
    let Caps {
        depth,
        folders,
        names,
    } = caps();
    match what {
        Cap::Depth => format!(
            "Stopped at {at}: too deep (more than {depth} folders down). It may be a loop on that computer. Tick a smaller folder."
        ),
        Cap::Folders => format!(
            "Stopped at {at}: more than {} folders. It may be a loop on that computer. Tick a smaller folder.",
            thousands(folders)
        ),
        Cap::Names => format!(
            "Stopped at {at}: more than {} names. Tick a smaller folder.",
            thousands(names)
        ),
    }
}

/// The caps of a walk on a share now: `DEPTH`, `FOLDERS` and `NAMES`; a test build may make them
/// small (TIDYDRIVE_SHARE_CAPS="depth,folders,names"). Never in a release build.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Caps {
    pub depth: usize,
    pub folders: usize,
    pub names: usize,
}

pub fn caps() -> Caps {
    #[cfg(feature = "testing")]
    if let Some(v) = std::env::var("TIDYDRIVE_SHARE_CAPS").ok().and_then(|v| {
        let n: Vec<usize> = v.split(',').filter_map(|x| x.trim().parse().ok()).collect();
        (n.len() == 3).then(|| Caps {
            depth: n[0],
            folders: n[1],
            names: n[2],
        })
    }) {
        return v;
    }
    Caps {
        depth: DEPTH,
        folders: FOLDERS,
        names: NAMES,
    }
}

impl Caps {
    /// The cap a folder entered at `depth` below the share's top, as the walk's `folders`th,
    /// meets: depth first.
    pub fn folder(&self, depth: usize, folders: usize) -> Option<Cap> {
        if depth > self.depth {
            Some(Cap::Depth)
        } else if folders > self.folders {
            Some(Cap::Folders)
        } else {
            None
        }
    }
}

/// Which cap of a walk on a share was met.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Cap {
    Depth,
    Folders,
    Names,
}

/// Said when too many share reads run at once.
pub const BUSY: &str = "Too many looks at shares at once. Try again in a moment.";
/// Said for any change on a share, for every role (MUST a).
pub const NO_CHANGE: &str =
    "Nothing on a Windows share can be changed in TidyDrive. Nothing was changed.";
/// Said to a viewer (ruling BT.2.2: viewers get the names only).
pub const VIEWERS: &str = "Only the owner and family can open shares. You can see their names.";
/// Said by the drive routes that have no meaning for a share.
pub const NO_SCAN: &str =
    "TidyDrive does not scan a share. Copy to Archive looks at each file as it copies.";

/// The folder the helper's share mounts are in: `/srv/shares` (no config key, ruling Q2); a
/// test build may name another (TIDYDRIVE_SHARES_ROOT). Never in a release build.
pub fn root() -> PathBuf {
    #[cfg(feature = "testing")]
    if let Ok(p) = std::env::var("TIDYDRIVE_SHARES_ROOT") {
        return PathBuf::from(p);
    }
    PathBuf::from("/srv/shares")
}

/// The place key of a share: 16 hex characters of BLAKE3 of its display name.
pub fn key_of(name: &str) -> String {
    hex::encode(&blake3::hash(name.as_bytes()).as_bytes()[..8])
}

/// Whether a text is a share key as `key_of` makes them.
pub fn key_ok(key: &str) -> bool {
    key.len() == 16
        && key
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

/// One share as the helper lists it.
#[derive(Debug, Clone)]
pub struct Share {
    pub key: String,
    pub name: String,
    /// The helper's state word: connected, not-reachable, wrong-password, too-old, refused, ...
    pub state: String,
    /// The device number of its mount ("major:minor"), when it is mounted.
    pub dev: Option<String>,
}

impl Share {
    /// The device number of its mount as `stat` gives it.
    pub fn dev_number(&self) -> Option<i64> {
        let (maj, min) = self.dev.as_deref()?.split_once(':')?;
        let (maj, min) = (maj.parse::<u32>().ok()?, min.parse::<u32>().ok()?);
        Some(rustix::fs::makedev(maj, min) as i64)
    }

    /// The state as a person reads it, and its plain words (MUST j): never the server's text,
    /// its address or the user name.
    pub fn shown_state(&self) -> (&'static str, &'static str) {
        if io::stopped(&self.key) {
            return ("stopped", "Stopped answering");
        }
        match self.state.as_str() {
            "connected" if self.dev.is_some() => ("connected", "Connected"),
            "not-reachable" => ("not-reachable", "Not reachable"),
            "wrong-password" | "no-such-share" | "no-password" => {
                ("wrong-password", "Wrong name or password")
            }
            "too-old" => ("too-old", "Old kind of sharing"),
            // Mount error 95 from a computer not seen offering only SMB 1 or 2 (ruling CA.2).
            "refused" => ("refused", "Refused the connection"),
            "connecting" => ("connecting", "Connecting"),
            "disconnecting" | "removing" => ("busy", "Closing"),
            "disconnected" => ("disconnected", "Disconnected"),
            _ => ("not-connected", "Not connected"),
        }
    }

    /// Whether the person may open it now: connected, and not stopped answering.
    pub fn open(&self) -> bool {
        self.shown_state().0 == "connected"
    }
}

/// The shares in a helper `list` answer; None when the helper says nothing of shares (no share
/// support on the host yet).
pub fn listed(list: &Value) -> Option<Vec<Share>> {
    let shares = list.get("shares")?.as_array()?;
    Some(
        shares
            .iter()
            .filter_map(|s| {
                let name = s["name"].as_str()?.to_string();
                if name.is_empty() || name.contains('/') || name == "." || name == ".." {
                    return None;
                }
                Some(Share {
                    key: key_of(&name),
                    name,
                    state: s["state"].as_str().unwrap_or("").to_string(),
                    dev: s["dev"].as_str().map(str::to_string),
                })
            })
            .collect(),
    )
}

/// The shares of the helper's list, cleaned for every person: key, display name, state word,
/// plain words and device. An older helper's computer, share name, user and message are
/// dropped here, whoever asks (MUST j).
pub fn clean_list(list: &mut Value) {
    let Some(o) = list.as_object_mut() else {
        return;
    };
    let Some(shares) = o.get("shares").map(|v| listed(&json!({"shares": v}))) else {
        o.insert("sharesReady".into(), json!(false));
        return;
    };
    let shares: Vec<Value> = shares
        .unwrap_or_default()
        .iter()
        .map(|s| {
            let (state, words) = s.shown_state();
            json!({"key": s.key, "id": format!("share:{}", s.key), "name": s.name,
                   "state": state, "words": words, "dev": s.dev})
        })
        .collect();
    o.insert("shares".into(), json!(shares));
    o.insert("sharesReady".into(), json!(true));
    o.insert("sharesStuck".into(), json!(io::stuck()));
}

/// For the owner's page only: each share's computer, share name, user and the helper's own
/// words, from the helper's owner-only ask (ruling BT.2.5), by key. Never the password. None
/// when the helper does not answer it.
pub fn details(config: &Config) -> Option<std::collections::HashMap<String, Value>> {
    let answer = crate::drives::call(
        &config.drives.socket,
        &json!({"op": "share_details"}),
        std::time::Duration::from_secs(10),
    )
    .ok()?;
    if answer["ok"] != Value::Bool(true) {
        return None;
    }
    Some(
        answer["shares"]
            .as_array()?
            .iter()
            .filter_map(|s| {
                let name = s["name"].as_str()?;
                Some((
                    key_of(name),
                    json!({"host": s["host"], "share": s["share"], "user": s["user"],
                           "message": s["message"], "free": s["free"], "used": s["used"]}),
                ))
            })
            .collect(),
    )
}

/// The share with this key in the helper's list now (at most a second old). A share that a
/// fresh mount shows again (another device number than when it stopped answering) is connected
/// again: new work may start on it.
pub fn find(conn: &Connection, config: &Config, key: &str) -> Result<Share> {
    let list = crate::drives::fresh_list_to_look(conn, config)?;
    if list["away"] == Value::Bool(true) {
        return Err(Refusal::new(
            "The drive helper is not running on the server. Nothing was changed.",
        )
        .into());
    }
    let Some(shares) = listed(&list) else {
        return Err(Refusal::new(
            "Windows shares are not set up on the server yet. Nothing was changed.",
        )
        .into());
    };
    let Some(share) = shares.into_iter().find(|s| s.key == key) else {
        return Err(Refusal::new("That share is not there any more. Nothing was changed.").into());
    };
    if let (Some(then), Some(now)) = (io::stopped_dev(key), share.dev_number())
        && share.state == "connected"
        && then != now
    {
        io::connected_again(key);
    }
    Ok(share)
}

/// A read on a share that did not work, in words (`read_refusal` of the places for a share):
/// a time-out, a broken connection or any other error of the device says the share stopped
/// answering; nothing else of the server is said.
pub fn read_refusal(name: &str, e: ReadError) -> anyhow::Error {
    match e {
        ReadError::Denied => Refusal::new("TidyDrive may not read this.").into(),
        ReadError::Moved => Refusal::new(crate::places::NOT_HERE).into(),
        ReadError::Busy => Refusal::new(BUSY).into(),
        ReadError::Stopped => anyhow::Error::new(e),
        ReadError::Other(c) if online::share_words_of(c).is_some() => {
            Refusal::new(online::share_words_of(c).unwrap_or_default().1).into()
        }
        ReadError::Stuck | ReadError::Other(_) => Refusal::new(stopped_words(name)).into(),
    }
}

/// THE opening of a share's top, for the places, zips and Copy to Archive alike, after the
/// checks of a drive's top (`drives::open_top`): one plain name below the shares folder, opened
/// without following a link; it must be a mount of its own (not on the shares folder's device,
/// not on the Archive's), and on the very device the helper says the share's mount has (MUST i:
/// a share's folder swapped under the program is refused). Every read from the folder it gives
/// goes through the share's time limits.
pub fn open_top(config: &Config, share: &Share) -> Result<fsread::Folder> {
    if !share.open() {
        return Err(Refusal::new(not_open_words(share)).into());
    }
    let Some(dev) = share.dev_number() else {
        return Err(Refusal::new(format!(
            "{} is not connected. Nothing was changed.",
            share.name
        ))
        .into());
    };
    let gone = || {
        anyhow::Error::new(Refusal::new(format!(
            "{} is not open. Nothing was changed.",
            share.name
        )))
    };
    let root = root();
    let guard = io::Guard::new(&share.key, &share.name, dev, config.drives.socket.clone());
    let shares_top = fsread::Folder::open_path(&root).map_err(|_| gone())?;
    let root_dev = shares_top.facts().map_err(|_| gone())?.dev;
    // From here on every read goes through the guard: the mount point's own facts come from
    // the share.
    let shares_top = shares_top.bound(guard);
    let name = share.name.as_bytes();
    let facts = shares_top
        .stat(name)
        .map_err(|e| read_refusal(&share.name, e))?;
    match facts.kind {
        Kind::Symlink => return Err(Refusal::new(crate::drives::MOUNT_LINK).into()),
        Kind::Folder => {}
        _ => return Err(gone()),
    }
    let top = shares_top
        .open_folder(name)
        .map_err(|e| read_refusal(&share.name, e))?;
    let seen = top.facts().map_err(|e| read_refusal(&share.name, e))?;
    let fake = crate::drives::fake_mount(&root.join(&share.name).to_string_lossy());
    if !fake && seen.dev == root_dev {
        return Err(Refusal::new(format!(
            "{} is not open: nothing is mounted at its folder.",
            share.name
        ))
        .into());
    }
    let archive = fsread::Folder::open_path(&config.root.path)
        .and_then(|f| f.facts())
        .map(|f| f.dev)
        .ok();
    if !fake && archive == Some(seen.dev) {
        return Err(Refusal::new(crate::drives::ON_ARCHIVE_DISK).into());
    }
    if seen.dev != dev || facts.dev != dev {
        return Err(Refusal::new(format!(
            "{} was swapped for something else on the server, so TidyDrive does not open it.",
            share.name
        ))
        .into());
    }
    // The kernel's own options of the mount, checked before anything on it is read: no
    // deferred close (closetimeo=0) and no Unix links (nounix), as the helper checks them
    // before it mounts (planning's ruling on the CIFS lockup, 20 Dec).
    if let Some(info) = mountinfo(fake)
        && let Some(dev_said) = share.dev.as_deref()
        && !mount_settings_ok(&info, &root.join(&share.name), dev_said)
    {
        return Err(Refusal::new(unsafe_mount_words(&share.name)).into());
    }
    Ok(top)
}

/// Said when a share's mount lacks the settings TidyDrive reads a share with.
pub fn unsafe_mount_words(name: &str) -> String {
    format!(
        "{name} is not open: it was connected without the settings TidyDrive needs to read it safely. Nothing was changed."
    )
}

/// The mount table of the program, to check a share's mount by: /proc/self/mountinfo; None for
/// a stand-in folder in a test build, unless the test gives a table of its own
/// (TIDYDRIVE_SHARE_MOUNTINFO, a file). Never a test table in a release build.
fn mountinfo(fake: bool) -> Option<String> {
    #[cfg(feature = "testing")]
    if let Ok(p) = std::env::var("TIDYDRIVE_SHARE_MOUNTINFO") {
        return Some(std::fs::read_to_string(p).unwrap_or_default());
    }
    if fake {
        return None;
    }
    // A table that cannot be read is no table: the check below then finds no mount and refuses.
    Some(std::fs::read_to_string("/proc/self/mountinfo").unwrap_or_default())
}

/// Whether the mount at `at` on the device `dev` ("major:minor", as the helper says it) is a
/// CIFS mount whose kernel options hold closetimeo=0 and nounix, and no other closetimeo. The
/// last mount at a folder is the one seen there.
pub fn mount_settings_ok(mountinfo: &str, at: &std::path::Path, dev: &str) -> bool {
    use std::os::unix::ffi::OsStrExt;
    let at = at.as_os_str().as_bytes();
    let mut found = None;
    for line in mountinfo.lines() {
        let Some((left, right)) = line.split_once(" - ") else {
            continue;
        };
        let l: Vec<&str> = left.split(' ').collect();
        if l.len() < 6 || l[2] != dev || unescape(l[4]) != at {
            continue;
        }
        let r: Vec<&str> = right.split(' ').collect();
        found = Some((
            r.first().copied().unwrap_or(""),
            r.get(2).copied().unwrap_or(""),
        ));
    }
    let Some((kind, opts)) = found else {
        return false;
    };
    let opts: Vec<&str> = opts.split(',').collect();
    matches!(kind, "cifs" | "smb3")
        && opts.contains(&"nounix")
        && opts
            .iter()
            .filter(|o| o.starts_with("closetimeo"))
            .eq(["closetimeo=0"].iter())
}

/// A path of the mount table as it is on disk: "\040" and the like are octal bytes.
fn unescape(s: &str) -> Vec<u8> {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'\\'
            && i + 3 < b.len()
            && b[i + 1..i + 4].iter().all(|c| (b'0'..=b'7').contains(c))
        {
            let v = u32::from(b[i + 1] - b'0') * 64
                + u32::from(b[i + 2] - b'0') * 8
                + u32::from(b[i + 3] - b'0');
            out.push((v & 0xff) as u8);
            i += 4;
        } else {
            out.push(b[i]);
            i += 1;
        }
    }
    out
}

/// The reasons a folder of a share is named in the list of files not copied.
pub const PASSED_DEEP: &str =
    "too deep (more than 64 folders down): it may be a loop on that computer; not copied";
pub const NOT_LOOKED_AT: &str = "not looked at: the copy met its limit before it; not copied";
pub const OTHER_DISK: &str = "another disk inside the share; not copied";
/// The same for a link (a junction or symbolic link of Windows too) or another odd thing.
pub const LINK: &str = "a link or another special thing, which is never followed; not copied";
/// A folder or a name of a share that could not be read (safety round 2, MUST 3).
pub const UNREAD: &str = "could not be read; not copied";

/// The first few of some folders, by name, and how many more: "Keep/1, Keep/2, Keep/3 and 3
/// more" (planning's ruling on round 1 question 1: the words name the first of them).
pub fn first_names(rels: &[Vec<u8>]) -> String {
    let shown: Vec<String> = rels
        .iter()
        .take(3)
        .map(|r| {
            let r = r.strip_suffix(b"/").unwrap_or(r);
            if r.is_empty() {
                "the top".to_string()
            } else {
                crate::db::lossy(r)
            }
        })
        .collect();
    let more = rels.len().saturating_sub(3);
    if more > 0 {
        format!("{} and {more} more", shown.join(", "))
    } else {
        shown.join(", ")
    }
}

/// The share's own mount id looked at when a copy starts, as `Source::open` needs it: a look
/// that did not work is said as what it is (a share that stopped answering, or cannot be
/// reached) before anything is compared, never as "connected again" (code round 2, NIT R2-2).
/// None when the look failed while the share's top still answers.
pub fn mount_now(
    name: &str,
    top: &fsread::Folder,
    got: Result<u64, ReadError>,
) -> Result<Option<i64>> {
    match got {
        Ok(m) => Ok(Some(m as i64)),
        Err(e) => read_or_end(name, top, e).map(|()| None),
    }
}

/// Said when a share's top fails at once (not a time-out): never as if it had been connected
/// (planning, question 3).
pub fn unreachable_words(name: &str) -> String {
    format!("{name} cannot be reached. Nothing was changed there.")
}

/// Why a share cannot be opened now, in plain words, never as if it had been connected.
pub fn not_open_words(share: &Share) -> String {
    let (state, words) = share.shown_state();
    match state {
        "stopped" => stopped_words(&share.name),
        "not-reachable" => unreachable_words(&share.name),
        _ => format!(
            "{} is not open now ({}). Nothing was changed there.",
            share.name,
            words.to_lowercase()
        ),
    }
}

/// A read on a share answered `Busy` (every share read slot in use, stuck ones among them):
/// waited for and tried again, every 200 ms, at most one look's limit, before it counts
/// (panel round 1, code MUST 1). Never a reason to say a share stopped answering.
pub fn busy_retry<T>(mut f: impl FnMut() -> Result<T, ReadError>) -> Result<T, ReadError> {
    let end = std::time::Instant::now() + io::Limit::Op.time();
    loop {
        match f() {
            Err(ReadError::Busy) if std::time::Instant::now() < end => {
                std::thread::sleep(std::time::Duration::from_millis(200));
            }
            other => return other,
        }
    }
}

/// What a read on a share that did not work means for a job (panel round 1, code MUST 1):
/// Ok when it is that one name's problem (no permission, gone, or an error while the share's
/// top still answers): listed, and the job goes on. Err with the end of the job otherwise: the
/// program stopping, the share stopped answering (a time-out), it cannot be reached (its top
/// fails too), or every share read slot stays in use.
pub fn read_or_end(name: &str, top: &fsread::Folder, e: ReadError) -> Result<()> {
    let busy =
        || -> anyhow::Error { ShareStopped(format!("{BUSY} Nothing was changed there.")).into() };
    match e {
        ReadError::Stopped => Err(crate::gate::Stopped.into()),
        ReadError::Stuck => Err(ShareStopped(stopped_words(name)).into()),
        ReadError::Busy => Err(busy()),
        ReadError::Denied | ReadError::Moved => Ok(()),
        // Refused here, not by the share (`online`).
        ReadError::Other(c) if online::share_words_of(c).is_some() => Ok(()),
        // The top is asked of the server itself, past the kernel's cache (code round 2, R2-2).
        ReadError::Other(errno) => {
            let asked = std::time::Instant::now();
            let top_now = busy_retry(|| top.facts_fresh());
            tracing::info!(
                share = %name,
                errno,
                top_ms = asked.elapsed().as_millis() as u64,
                top = ?top_now.as_ref().err(),
                "a share read failed; its top was asked"
            );
            match top_now {
                Ok(_) => Ok(()),
                Err(ReadError::Stopped) => Err(crate::gate::Stopped.into()),
                Err(ReadError::Stuck) => Err(ShareStopped(stopped_words(name)).into()),
                Err(ReadError::Busy) => Err(busy()),
                Err(_) => Err(ShareStopped(unreachable_words(name)).into()),
            }
        }
    }
}

/// A number as people write it: "20,000".
pub fn thousands(n: usize) -> String {
    let s = n.to_string();
    let mut out = String::new();
    for (i, c) in s.chars().enumerate() {
        if i > 0 && (s.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(c);
    }
    out
}

/// The words of a Plan refused because counting what is chosen met a cap: nothing started
/// (planning, question 5; BT.2.10).
pub fn plan_cap_words(at: &[u8], what: Cap) -> String {
    let at = if at.is_empty() {
        "The top of the share".to_string()
    } else {
        crate::db::lossy(at)
    };
    let c = caps();
    let why = match what {
        Cap::Depth => format!(
            "is too deep (more than {} folders down); it may be a loop on that computer",
            c.depth
        ),
        Cap::Folders => format!("holds more than {} folders", thousands(c.folders)),
        Cap::Names => format!("holds more than {} names", thousands(c.names)),
    };
    format!("{at} {why}. Nothing was copied. Tick a smaller folder.")
}

/// The words of a Plan whose count met a whole-walk cap of a share (planning's ruling on round 1
/// question 1, option (b)): it is partial, why, how many folders were not looked at and the
/// first of them, and "Tick a smaller folder.".
pub fn plan_partial_words(at: &[u8], what: Cap, unlooked: &[Vec<u8>]) -> String {
    let at = if at.is_empty() {
        "the top".to_string()
    } else {
        crate::db::lossy(at)
    };
    let c = caps();
    let why = match what {
        Cap::Depth => format!("more than {} folders down", c.depth),
        Cap::Folders => format!(
            "more than {} folders; it may be a loop on that computer",
            thousands(c.folders)
        ),
        Cap::Names => format!("more than {} names", thousands(c.names)),
    };
    let n = unlooked.len();
    format!(
        "This Plan is partial: the count met its limit at {at} ({why}). {n} {} not looked at: {}. Only what was counted before the limit is copied; the copy stops at the same limit and names every folder it did not look at in the list of files not copied. Tick a smaller folder.",
        if n == 1 { "folder was" } else { "folders were" },
        first_names(unlooked)
    )
}

/// The words of a Plan whose count passed folders by as too deep (planning, 20 Dec 12:32,
/// ruling 2): which, why, that the copy passes them by too and names them, and "Tick a smaller
/// folder."; `first` when these are the Plan's first words.
pub fn plan_deep_words(deep: &[Vec<u8>], first: bool) -> String {
    let n = deep.len();
    let (are, they) = if n == 1 {
        ("is", "it was")
    } else {
        ("are", "they were")
    };
    format!(
        "{}{} {are} too deep (more than {} folders down; it may be a loop on that computer), so {they} passed by and {are} not copied; the copy names {} in the list of files not copied. Tick a smaller folder.",
        if first { "This Plan is partial: " } else { "" },
        first_names(deep),
        caps().depth,
        if n == 1 { "it" } else { "them" },
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Code round 1, SHOULD 4 f: a walk on a share never steps onto another device: /proc is a
    /// mount of its own below "/", as a disk mounted inside a share would be.
    #[test]
    fn open_below_refuses_another_device() {
        let top = fsread::Folder::open_path(std::path::Path::new("/")).unwrap();
        let dev = top.facts().unwrap().dev;
        let other = rustix::io::Errno::XDEV.raw_os_error();
        assert_eq!(
            top.open_below(&[b"proc".to_vec()], dev).err(),
            Some(ReadError::Other(other))
        );
        assert_eq!(
            top.open_below(&[b"etc".to_vec()], dev + 1).err(),
            Some(ReadError::Other(other))
        );
        assert!(top.open_below(&[b"etc".to_vec()], dev).is_ok());
    }

    #[test]
    fn read_or_end_lists_one_bad_name_and_never_says_busy_is_a_stop() {
        let top = fsread::Folder::open_path(std::path::Path::new("/")).unwrap();
        assert!(read_or_end("Kids", &top, ReadError::Other(16)).is_ok());
        assert!(read_or_end("Kids", &top, ReadError::Denied).is_ok());
        let busy = read_or_end("Kids", &top, ReadError::Busy)
            .unwrap_err()
            .to_string();
        assert!(
            busy.starts_with(BUSY) && !busy.contains("stopped answering"),
            "{busy}"
        );
        let stuck = read_or_end("Kids", &top, ReadError::Stuck)
            .unwrap_err()
            .to_string();
        assert_eq!(stuck, stopped_words("Kids"));
        assert!(
            read_or_end("Kids", &top, ReadError::Stopped)
                .unwrap_err()
                .is::<crate::gate::Stopped>()
        );
    }

    /// Code round 2, NIT R2-2: a look at the share's mount id that times out at the start of
    /// a copy is said as a share that stopped answering, never as "connected again".
    #[test]
    fn a_mount_id_look_that_times_out_is_a_share_that_stopped_answering() {
        let top = fsread::Folder::open_path(std::path::Path::new("/")).unwrap();
        let stuck = mount_now("Kids", &top, Err(ReadError::Stuck))
            .unwrap_err()
            .to_string();
        assert_eq!(stuck, stopped_words("Kids"));
        assert_eq!(mount_now("Kids", &top, Ok(9)).unwrap(), Some(9));
    }

    /// Planning's ruling on the CIFS lockup (20 Dec): the app reads a share only when the
    /// kernel shows its mount with closetimeo=0 and nounix, on the device the helper named.
    #[test]
    fn a_share_mount_without_closetimeo_0_is_not_read() {
        let at = std::path::Path::new("/srv/shares/Old PC dump");
        let line = |dev: &str, kind: &str, opts: &str| {
            format!(
                "36 25 {dev} / /srv/shares/Old\\040PC\\040dump ro,nosuid,nodev,noexec,relatime shared:9 - {kind} //192.0.2.10/Backup\\0402019 {opts}\n"
            )
        };
        let good = "ro,vers=3.1.1,cache=strict,nounix,sign,closetimeo=0,actimeo=1";
        let table = format!(
            "22 1 8:1 / / rw - ext4 /dev/sda1 rw\n{}",
            line("0:62", "cifs", good)
        );
        assert!(mount_settings_ok(&table, at, "0:62"));
        // Another device, another kind, and a mount over it that lacks the settings.
        assert!(!mount_settings_ok(&table, at, "0:63"));
        assert!(!mount_settings_ok(&line("0:62", "ext4", good), at, "0:62"));
        let over = format!(
            "{table}{}",
            line("0:62", "cifs", "ro,nounix,closetimeo=0,closetimeo=1")
        );
        assert!(!mount_settings_ok(&over, at, "0:62"));
        for opts in [
            "ro,vers=3.1.1,nounix,sign,actimeo=1",
            "ro,vers=3.1.1,nounix,sign,closetimeo=1",
            "ro,vers=3.1.1,sign,closetimeo=0",
            "ro,vers=3.1.1,unix,sign,closetimeo=0",
        ] {
            assert!(
                !mount_settings_ok(&line("0:62", "cifs", opts), at, "0:62"),
                "{opts}"
            );
        }
        assert!(!mount_settings_ok("", at, "0:62"));
        assert_eq!(
            unsafe_mount_words("Kids"),
            "Kids is not open: it was connected without the settings TidyDrive needs to read it safely. Nothing was changed."
        );
    }

    #[test]
    fn numbers_and_plan_words() {
        assert_eq!(thousands(20_000), "20,000");
        assert_eq!(thousands(200_000), "200,000");
        assert_eq!(thousands(64), "64");
        let w = plan_cap_words(b"Keep", Cap::Folders);
        assert_eq!(
            w,
            "Keep holds more than 20,000 folders. Nothing was copied. Tick a smaller folder."
        );
        assert!(!w.starts_with("Stopped"));
        let s = Share {
            key: key_of("Kids"),
            name: "Kids".into(),
            state: "not-reachable".into(),
            dev: None,
        };
        let words = not_open_words(&s);
        assert!(!words.contains("connected"), "{words}");
    }

    #[test]
    fn keys_are_sixteen_hex_and_one_per_name() {
        let k = key_of("Kids");
        assert!(key_ok(&k), "{k}");
        assert_ne!(k, key_of("Kids 2"));
        assert_eq!(k, key_of("Kids"));
        for bad in [
            "",
            "7e57d71e",
            "../x",
            "0123456789ABCDEF",
            "0123456789abcdeg",
        ] {
            assert!(!key_ok(bad), "{bad}");
        }
    }

    #[test]
    fn an_older_helpers_private_details_never_pass_the_list() {
        let mut list = json!({"ok": true, "drives": [], "shares": [
            {"name": "Kids", "host": "computer-name", "share": "Backup 2019", "state": "connected",
             "message": "server words", "path": "/srv/shares/Kids", "dev": "0:62", "user": "asha"},
            {"name": "../x", "state": "connected"},
        ]});
        clean_list(&mut list);
        let text = list.to_string();
        for word in [
            "computer-name",
            "Backup 2019",
            "server words",
            "asha",
            "/srv/shares",
        ] {
            assert!(!text.contains(word), "{word} in {text}");
        }
        assert_eq!(list["shares"].as_array().unwrap().len(), 1);
        assert_eq!(list["shares"][0]["name"], "Kids");
        assert_eq!(list["sharesReady"], true);
        let mut none = json!({"ok": true, "drives": []});
        clean_list(&mut none);
        assert_eq!(none["sharesReady"], false);
    }

    #[test]
    fn the_states_in_plain_words() {
        let s = |state: &str, dev: Option<&str>| Share {
            key: key_of("Kids"),
            name: "Kids".into(),
            state: state.into(),
            dev: dev.map(str::to_string),
        };
        assert_eq!(s("connected", Some("0:62")).shown_state().1, "Connected");
        assert!(s("connected", Some("0:62")).open());
        assert!(!s("connected", None).open());
        assert_eq!(
            s("not-reachable", Some("0:62")).shown_state().1,
            "Not reachable"
        );
        assert_eq!(
            s("wrong-password", None).shown_state().1,
            "Wrong name or password"
        );
        assert_eq!(s("too-old", None).shown_state().1, "Old kind of sharing");
        assert_eq!(
            s("refused", None).shown_state(),
            ("refused", "Refused the connection")
        );
        assert!(!s("refused", None).open());
        assert_eq!(
            not_open_words(&s("refused", None)),
            "Kids is not open now (refused the connection). Nothing was changed there."
        );
        assert_eq!(s("error", None).shown_state().1, "Not connected");
        assert_eq!(
            s("connected", Some("0:62")).dev_number(),
            Some(rustix::fs::makedev(0, 62) as i64)
        );
    }
}
