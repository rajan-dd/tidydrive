//! The journal of a copy job read back (`Replay`): the work list the count step wrote, and
//! what became of each thing of it (`folder`, `making`, `made`, `there`, `left`), so a job cut
//! by a restart goes on with the first thing not done, the Jobs view lists every file, and
//! Undo knows what the copy made.

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet};

/// The journal's word that the Archive has another device number since here, and that all the
/// job relies on was compared with it (`new_number`): in the lines before it, the number of what
/// was made (`made`) or is to be read (`work`) in the Archive is the new one.
pub(super) const NEW_DEV: &str = "new_dev";

/// One thing of the work list: a file to copy or a folder to make (or to go inside), in the
/// order they are done (a folder before what goes into it).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Work {
    pub n: usize,
    /// The folder item it goes into; none: the target folder of the Plan.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub up: Option<usize>,
    /// Hex of the source path below the top.
    pub from: String,
    /// Hex of the name it is to have (a file's may still be numbered when it is copied).
    pub name: String,
    #[serde(default)]
    pub folder: bool,
    /// A folder that is there already: what is in the source folder goes inside it.
    #[serde(default)]
    pub inside: bool,
    pub size: i64,
    pub mtime: i64,
    pub dev: i64,
    pub ino: i64,
    pub mode: u32,
}

/// A folder the job began to make: the name it was to get, and (since T1b-2) the part-name it
/// was made under with its device and inode, before it got that name.
#[derive(Debug, Clone)]
pub(super) struct MakingFolder {
    pub name: Vec<u8>,
    pub part: Option<Vec<u8>>,
    pub dev: Option<i64>,
    pub ino: Option<i64>,
}

/// The `counted` line: the work list, its totals, and what was left out while counting.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Counted {
    pub work: Vec<Work>,
    pub files: i64,
    pub bytes: i64,
    pub left: Vec<LeftOut>,
}

/// Something left out, with the words why.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LeftOut {
    /// Hex of the source path.
    pub from: String,
    pub why: String,
}

/// A copy that was made, as the journal's `made` line says.
#[derive(Debug, Clone)]
pub struct MadeFile {
    pub n: usize,
    pub to: Vec<u8>,
    pub dev: i64,
    pub ino: i64,
    pub size: i64,
    pub mtime: i64,
    /// Its change time when it was written down; None in a line of an earlier version.
    pub ctime: Option<i64>,
    pub hash: String,
    /// The source's device, inode, size and both times, when they were the same before and
    /// after it was read: the fingerprint is then the source's too.
    pub source: Option<[i64; 5]>,
}

impl MadeFile {
    /// Whether what is there now is the copy as it was written down, by all five facts (ruling
    /// CK, A1): only then does the fingerprint of the line hold for it.
    pub fn is_as_made(&self, now: &crate::safe::disk::Stat) -> bool {
        self.ctime
            .is_some_and(|c| now.five_facts() == (self.dev, self.ino, self.size, self.mtime, c))
    }
}

/// The change time to write down for a file just named, by a look at its name: only while that
/// is the very file that was written and read back, else another file's facts would stand
/// beside this one's fingerprint (ruling CK, A1).
pub(super) fn ctime_of_made(
    now: &crate::safe::disk::Stat,
    part: (i64, i64),
    size: i64,
    mtime: Option<i64>,
) -> Option<i64> {
    ((now.dev, now.ino) == part && now.size == size && mtime.is_none_or(|m| m == now.mtime_ns))
        .then_some(now.ctime_ns)
}

/// A folder the copy made (`made`), or went inside (not `made`).
#[derive(Debug, Clone)]
pub struct FolderDone {
    pub to: Vec<u8>,
    pub dev: i64,
    pub ino: i64,
    pub made: bool,
}

/// A part-file the journal says was being made (`making`), with the name it was to get.
#[derive(Debug, Clone)]
pub(super) struct Making {
    pub(super) part: Vec<u8>,
    pub(super) to_name: Vec<u8>,
    pub(super) dev: i64,
    pub(super) ino: i64,
}

/// The journal's line of a copy that has its name: `made`, or `unsaved` when it may not be on
/// the disk. That one is `left` too, for an older program, which would else take the file up as
/// one it was making, and let its original go.
pub(super) fn named_line(saved: bool, fields: Value) -> Value {
    if saved {
        return json!({"made": fields});
    }
    let left = json!({"n": fields["n"], "why": "its copy may not be saved on the disk"});
    json!({"unsaved": fields, "left": left})
}

/// What the journal says of a copy job so far.
#[derive(Debug, Default)]
pub struct Replay {
    pub counted: Option<Counted>,
    pub folders: HashMap<usize, FolderDone>,
    pub made: Vec<MadeFile>,
    /// Already there (same content at the name): (n, hex of where).
    pub there: Vec<(usize, Vec<u8>)>,
    /// Left out while copying: (n, words).
    pub left: Vec<(usize, String)>,
    /// Copies that have their name but may not be on the disk (`crate::safe::unsaved`): not
    /// finished, their originals stay, and Undo takes them away as it does the others.
    pub unsaved: Vec<MadeFile>,
    pub(super) making: HashMap<usize, Making>,
    pub(super) making_folder: HashMap<usize, MakingFolder>,
    pub(super) done: HashSet<usize>,
}

fn hex_field(v: &Value, k: &str) -> Option<Vec<u8>> {
    hex::decode(v.get(k)?.as_str()?).ok()
}

fn n_of(v: &Value) -> Option<usize> {
    v.get("n")?.as_u64().map(|n| n as usize)
}

impl Replay {
    pub fn of(lines: &[Value]) -> Replay {
        let mut r = Replay::default();
        for line in lines {
            if let Some(now) = line.get(NEW_DEV).and_then(|v| v["now"].as_i64()) {
                r.renumber(now, &line[NEW_DEV]);
            }
            if let Some(c) = line.get("counted") {
                r.counted = serde_json::from_value(c.clone()).ok();
            }
            if let Some(f) = line.get("folder")
                && let (Some(n), Some(to)) = (n_of(f), hex_field(f, "to"))
            {
                r.folders.insert(
                    n,
                    FolderDone {
                        to,
                        dev: f.get("dev").and_then(Value::as_i64).unwrap_or(0),
                        ino: f.get("ino").and_then(Value::as_i64).unwrap_or(0),
                        made: f.get("made").and_then(Value::as_bool).unwrap_or(false),
                    },
                );
                r.done.insert(n);
            }
            if let Some(f) = line.get("making_folder")
                && let (Some(n), Some(name)) = (n_of(f), hex_field(f, "as"))
            {
                r.making_folder.insert(
                    n,
                    MakingFolder {
                        name,
                        part: hex_field(f, "part"),
                        dev: f.get("dev").and_then(Value::as_i64),
                        ino: f.get("ino").and_then(Value::as_i64),
                    },
                );
            }
            if let Some(m) = line.get("making")
                && let (Some(n), Some(name)) = (n_of(m), hex_field(m, "as"))
            {
                r.making.insert(
                    n,
                    Making {
                        part: hex_field(m, "part").unwrap_or_default(),
                        to_name: name,
                        dev: m.get("dev").and_then(Value::as_i64).unwrap_or(0),
                        ino: m.get("ino").and_then(Value::as_i64).unwrap_or(0),
                    },
                );
            }
            if let Some(m) = line.get("renaming")
                && let (Some(n), Some(name)) = (n_of(m), hex_field(m, "as"))
                && let Some(open) = r.making.get_mut(&n)
            {
                open.to_name = name;
            }
            let saved = line.get("made");
            if let Some(m) = saved.or_else(|| line.get("unsaved"))
                && let (Some(n), Some(to)) = (n_of(m), hex_field(m, "to"))
            {
                let num = |k: &str| m.get(k).and_then(Value::as_i64).unwrap_or(0);
                let list = if saved.is_some() {
                    &mut r.made
                } else {
                    &mut r.unsaved
                };
                list.push(MadeFile {
                    n,
                    to,
                    dev: num("dev"),
                    ino: num("ino"),
                    size: num("size"),
                    mtime: num("mtime"),
                    ctime: m.get("ctime").and_then(Value::as_i64),
                    hash: m
                        .get("hash")
                        .and_then(Value::as_str)
                        .unwrap_or_default()
                        .to_string(),
                    source: m
                        .get("source")
                        .and_then(|s| serde_json::from_value(s.clone()).ok()),
                });
                r.making.remove(&n);
                r.done.insert(n);
            }
            if let Some(t) = line.get("there")
                && let Some(n) = n_of(t)
            {
                r.there.push((n, hex_field(t, "to").unwrap_or_default()));
                r.making.remove(&n);
                r.done.insert(n);
            }
            // Beside `unsaved` it is there for an older program only.
            if let Some(t) = line.get("left").filter(|_| line.get("unsaved").is_none())
                && let Some(n) = n_of(t)
            {
                let why = t.get("why").and_then(Value::as_str).unwrap_or_default();
                r.left.push((n, why.to_string()));
                r.making.remove(&n);
                r.done.insert(n);
            }
        }
        r
    }

    /// What was read so far of the Archive has the device number `now` (`NEW_DEV`). Not a file
    /// that was being made (`making`): nothing of it was compared, so it is not known as the
    /// job's own any more, and is left. A folder is known by its inode on the root's device,
    /// which is looked at where it is used.
    fn renumber(&mut self, now: i64, which: &Value) {
        if which["work"] == json!(true)
            && let Some(c) = &mut self.counted
        {
            c.work.iter_mut().for_each(|w| w.dev = now);
        }
        if which["made"] == json!(true) {
            let files = self.made.iter_mut().chain(&mut self.unsaved);
            files.for_each(|m| m.dev = now);
            self.folders.values_mut().for_each(|f| f.dev = now);
            for m in self.making_folder.values_mut() {
                m.dev = m.dev.map(|_| now);
            }
        }
    }

    /// Files done (made, there or left) and their bytes, by the work list; one that may not be
    /// saved is not done.
    pub(super) fn done_counts(&self) -> (i64, i64, i64) {
        let Some(c) = &self.counted else {
            return (0, 0, 0);
        };
        let mut files = 0;
        let mut bytes = 0;
        for w in c
            .work
            .iter()
            .filter(|w| !w.folder && self.done.contains(&w.n))
        {
            files += 1;
            bytes += w.size;
        }
        files -= self.unsaved.len() as i64;
        bytes -= self.unsaved.iter().map(|m| m.size).sum::<i64>();
        let skipped =
            (self.there.len() + self.left.len() + self.unsaved.len() + c.left.len()) as i64;
        (files, bytes, skipped)
    }

    /// The words of the copies that may not be on `place`; empty when there is none.
    pub(super) fn unsaved_words(&self, place: &str) -> String {
        let paths: Vec<&[u8]> = self.unsaved.iter().map(|m| m.to.as_slice()).collect();
        crate::safe::unsaved::words(&paths, place, crate::safe::unsaved::Keep::Original)
    }

    /// The things the copy made whose folder it did not make: what Undo takes to the Safe
    /// Bin (a made folder goes whole, with everything the copy made in it).
    pub fn top_made(&self) -> Vec<Value> {
        let Some(c) = &self.counted else {
            return Vec::new();
        };
        let made_up = |up: Option<usize>| {
            up.and_then(|u| self.folders.get(&u))
                .is_some_and(|f| f.made)
        };
        let mut out = Vec::new();
        let by_n: HashMap<usize, &Work> = c.work.iter().map(|w| (w.n, w)).collect();
        let mut folders: Vec<(&usize, &FolderDone)> =
            self.folders.iter().filter(|(_, f)| f.made).collect();
        folders.sort_by_key(|(n, _)| **n);
        for (n, f) in folders {
            if by_n.get(n).is_some_and(|w| !made_up(w.up)) {
                out.push(json!({
                    "to": hex::encode(&f.to), "kind": "folder", "dev": f.dev, "ino": f.ino,
                }));
            }
        }
        for m in self.made.iter().chain(&self.unsaved) {
            if by_n.get(&m.n).is_some_and(|w| !made_up(w.up)) {
                out.push(json!({
                    "to": hex::encode(&m.to), "kind": "file", "dev": m.dev, "ino": m.ino,
                    "size": m.size, "mtime": m.mtime,
                }));
            }
        }
        out
    }
}
