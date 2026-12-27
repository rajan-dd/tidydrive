//! Files of a Windows or NAS share whose content is not on that computer (OneDrive and its
//! like): named, never copied, matched or shown as the zeros a read of them gives. The shares
//! here are plain folders; a file's Windows attributes are made up by the extended attribute the
//! kernel's CIFS client shows (`user.cifs.dosattrib`), which any file system here can keep. The
//! same against a real Samba server and the server's kernel: see `tests/6-online` of the formats
//! work.

mod common;
#[path = "common/drives.rs"]
mod drive_kit;
#[path = "common/server.rs"]
mod running;
#[path = "common/safe.rs"]
mod safe_kit;
#[path = "common/shares.rs"]
mod share_kit;

use common::*;
use drive_kit::*;
use running::*;
use safe_kit::*;
use serde_json::{Value, json};
use share_kit::*;
use std::os::unix::fs::FileExt;
use std::path::Path;

const NAME: &str = "Family NAS";
/// OneDrive's file, not on the disk: sparse, reparse point, offline, recalled on reading.
const CLOUD: u32 = 0x0040_1620;

struct Set {
    place: Place,
    server: Server,
    _config: tidydrive::config::Config,
    _helper: FakeShares,
    owner: String,
}

fn text(reply: &Reply) -> String {
    String::from_utf8_lossy(&reply.body).into_owned()
}

/// Marks a made-up file as the CIFS client shows it: its Windows attributes.
fn attributes(path: &Path, bits: u32) {
    let ok = rustix::fs::setxattr(
        path,
        "user.cifs.dosattrib",
        &bits.to_le_bytes(),
        rustix::fs::XattrFlags::empty(),
    );
    ok.expect("the test's folder takes extended attributes");
}

/// A file of this size with not one block on the disk.
fn no_blocks(path: &Path, size: u64) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::File::create(path).unwrap().set_len(size).unwrap();
}

/// What a real file with a long empty start looks like: zeros, then something.
fn late(path: &Path, size: u64, at: u64) {
    no_blocks(path, size);
    let f = std::fs::File::options().write(true).open(path).unwrap();
    f.write_all_at(b"made-up content", at).unwrap();
}

impl Set {
    fn new(fill: impl FnOnce(&Path)) -> Set {
        Set::with(fill, None)
    }

    /// `fails`: one file of the share that cannot be opened, with the error number.
    fn with(fill: impl FnOnce(&Path), fails: Option<&str>) -> Set {
        let place = Place::new();
        // The Archive holds files of nothing but zeros, of the sizes the share's have.
        place.put("Photos/zeros-a.bin", &[0u8; 100_000]);
        place.put("Photos/zeros-b.bin", &[0u8; 400_000]);
        let root = place.dir.path().join("shares");
        let share = root.join(NAME);
        put_on(&share, "Docs/real.docx", &noise(4, 7000));
        fill(&share);
        let socket = place.dir.path().join("drives.sock");
        let drives_root = place.dir.path().join("drives");
        std::fs::create_dir_all(&drives_root).unwrap();
        let helper = fake_shares(&socket, &root, vec![connected(&root, NAME)], json!([]));
        let (server, config) = serve_env(
            &place,
            "data",
            "",
            &format!(
                "{}[drives]\nsocket='{}'\nroot='{}'\n",
                safety_extra(""),
                socket.display(),
                drives_root.display()
            ),
            &[
                ("TIDYDRIVE_SHARES_ROOT", root.display().to_string()),
                ("TIDYDRIVE_FAKE_MOUNT", share.display().to_string()),
                ("TIDYDRIVE_SHARE_FAIL", fails.unwrap_or("").to_string()),
            ],
        );
        let owner = server.login();
        server.scan(&owner);
        Set {
            place,
            server,
            _config: config,
            _helper: helper,
            owner,
        }
    }

    fn id(&self) -> String {
        format!("share:{}", key_of(NAME))
    }

    fn view(&self, rel: &str, more: &str) -> Reply {
        let path = format!(
            "/api/view?place={}&rel={}{more}",
            self.id(),
            hex_of(rel.as_bytes())
        );
        self.server.get(&path, &self.owner)
    }

    fn note(&self, name: &str) -> String {
        let path = format!(
            "/api/place/list?place={}&rel={}",
            self.id(),
            hex_of(b"Docs")
        );
        let l = self.server.get(&path, &self.owner).json();
        let rows = l["rows"].as_array().unwrap().clone();
        let row = rows.into_iter().find(|r| r["name"] == name).unwrap();
        row["note"].as_str().unwrap_or("").to_string()
    }

    fn plan(&self, pick: Option<Value>) -> Reply {
        let mut ask = json!({"part": self.id()});
        if let Some(p) = pick {
            ask["pick"] = p;
        }
        self.server
            .post("/api/drives/plan", &self.owner, &ask.to_string())
    }

    fn copy(&self, pick: Option<Value>) -> Value {
        let plan = self.plan(pick);
        assert_eq!(plan.code, 200, "{}", text(&plan));
        let id = plan.json()["id"].as_i64().unwrap();
        let go = self.server.post(
            "/api/drives/copy",
            &self.owner,
            &json!({"id": id}).to_string(),
        );
        assert_eq!(go.code, 200, "{}", text(&go));
        wait_copy(&self.server, &self.owner, id)
    }

    /// A download as a browser gets it: what the answer says its length is, and the bytes that
    /// came before it ended, well or not.
    fn download(&self, rel: &str, more: &str) -> (u16, usize, Vec<u8>) {
        use std::io::{Read, Write};
        let mut s = std::net::TcpStream::connect(("127.0.0.1", self.server.port)).unwrap();
        write!(
            s,
            "GET /api/view?place={}&rel={}&download=1 HTTP/1.1\r\nConnection: close\r\nHost: {}\r\nCookie: {}\r\n{more}\r\n",
            self.id(),
            hex_of(rel.as_bytes()),
            self.server.host(),
            self.owner
        )
        .unwrap();
        let (mut all, mut block) = (Vec::new(), vec![0u8; 65536]);
        while let Ok(n @ 1..) = s.read(&mut block) {
            all.extend_from_slice(&block[..n]);
        }
        let cut = all.windows(4).position(|w| w == b"\r\n\r\n").unwrap();
        let head = String::from_utf8_lossy(&all[..cut]).to_lowercase();
        let len = head
            .lines()
            .find_map(|l| l.strip_prefix("content-length: "));
        (
            head.split(' ').nth(1).unwrap().parse().unwrap(),
            len.unwrap().parse().unwrap(),
            all[cut + 4..].to_vec(),
        )
    }

    /// Every file of this name in the Archive.
    fn in_archive(&self, name: &str) -> Vec<Vec<u8>> {
        files_below(&self.place.root())
            .into_iter()
            .filter(|(p, _)| Path::new(p).file_name().is_some_and(|n| n == name))
            .map(|(_, bytes)| bytes)
            .collect()
    }

    fn not_copied(&self) -> String {
        String::from_utf8_lossy(&self.in_archive("not-copied.csv")[0]).into_owned()
    }

    fn pick(rels: &[&str]) -> Value {
        let inc: Vec<String> = rels.iter().map(|p| hex_of(p.as_bytes())).collect();
        json!({"include": inc})
    }

    fn zip(&self, rel: &str) -> Reply {
        let things = json!([{"place": self.id(), "rel": hex_of(rel.as_bytes())}]);
        let ask = json!({"things": things}).to_string();
        let made = self.server.post("/api/zip", &self.owner, &ask);
        assert_eq!(made.code, 200, "{}", text(&made));
        let token = made.json()["token"].as_str().unwrap().to_string();
        self.server.get(&format!("/api/zip/{token}"), &self.owner)
    }
}

/// Files the server marks: one the Archive would match by its zeros, one it has not.
fn marked(share: &Path) {
    put_on(share, "Docs/cloud.docx", &[0u8; 100_000]);
    attributes(&share.join("Docs/cloud.docx"), CLOUD);
    put_on(share, "Docs/recall.docx", &[0u8; 5_000]);
    attributes(&share.join("Docs/recall.docx"), 0x0040_0020);
    // Real bytes behind the mark: reading them would make a Windows computer download it.
    put_on(share, "Docs/tier.docx", &noise(8, 9_000));
    attributes(&share.join("Docs/tier.docx"), 0x1020);
    // Kept on that computer, deduplicated there, or only sparse: read as any file.
    put_on(share, "Docs/here.docx", &noise(5, 4_000));
    attributes(&share.join("Docs/here.docx"), 0x0420);
    put_on(share, "Docs/dedup.docx", &noise(6, 4_100));
    attributes(&share.join("Docs/dedup.docx"), 0x0620);
}

/// Files no attribute tells of: all that shows is that they read as nothing but zeros.
fn unmarked(share: &Path) {
    no_blocks(&share.join("Docs/hollow.docx"), 100_000);
    no_blocks(&share.join("Docs/hollow-new.docx"), 90_001);
    // Zeros that do take room on that computer.
    put_on(share, "Docs/full.docx", &[0u8; 400_000]);
    // Begun to be downloaded: only its start is there.
    no_blocks(&share.join("Docs/part.mp4"), 3_000_000);
    let f = std::fs::File::options()
        .write(true)
        .open(share.join("Docs/part.mp4"))
        .unwrap();
    f.write_all_at(&noise(7, 65_536), 0).unwrap();
    // Real files that begin with zeros.
    late(&share.join("Docs/late.img"), 3_000_000, 2_100_000);
    late(&share.join("Docs/tail.img"), 300_000, 299_000);
}

const ONLINE: &str = "online only, not on this share";
const UNSURE: &str = "cannot tell whether its content is on this share";

#[test]
fn the_list_of_a_folder_says_what_is_online_only() {
    let s = Set::new(marked);
    for name in ["cloud.docx", "recall.docx", "tier.docx"] {
        assert_eq!(s.note(name), ONLINE, "{name}");
    }
    for name in ["here.docx", "dedup.docx", "real.docx"] {
        assert_eq!(s.note(name), "", "{name}");
    }
}

#[test]
fn a_marked_file_is_not_copied_and_not_matched() {
    let s = Set::new(marked);
    let c = s.copy(None);
    assert_eq!(c["state"], "done", "{c}");
    assert_eq!((&c["copied"], &c["skipped"]), (&json!(3), &json!(0)), "{c}");
    assert_eq!(c["online"], 3, "{c}");
    let said = c["message"].as_str().unwrap();
    assert!(
        said.contains("3 files are online only, not on this share; not copied."),
        "{said}"
    );
    for name in ["cloud.docx", "recall.docx", "tier.docx"] {
        assert!(s.in_archive(name).is_empty(), "{name}");
        let line = format!("Docs/{name},\"{ONLINE}\"");
        assert!(s.not_copied().contains(&line), "{}", s.not_copied());
    }
    assert_eq!(s.in_archive("here.docx"), [noise(5, 4_000)]);
    assert_eq!(s.in_archive("dedup.docx"), [noise(6, 4_100)]);
}

#[test]
fn a_plan_of_ticked_files_leaves_out_what_is_online_only() {
    let s = Set::new(marked);
    let p = s.plan(Some(Set::pick(&["Docs"])));
    assert_eq!(p.code, 200, "{}", text(&p));
    let said = text(&p);
    assert!(said.contains("Chosen: 3 files"), "{said}");
    assert!(
        said.contains("3 files are online only, not on this share"),
        "{said}"
    );
    let p = s.plan(Some(Set::pick(&["Docs/cloud.docx"])));
    assert_eq!(p.code, 409, "{}", text(&p));
    assert!(text(&p).contains(ONLINE), "{}", text(&p));
}

#[test]
fn a_marked_file_is_not_shown_or_downloaded() {
    let s = Set::new(marked);
    for name in ["cloud.docx", "recall.docx", "tier.docx"] {
        for more in ["&download=1", "&what=1", ""] {
            let r = s.view(&format!("Docs/{name}"), more);
            assert_eq!(r.code, 409, "{name} {more}: {}", text(&r));
            assert!(text(&r).contains(ONLINE), "{}", text(&r));
        }
    }
    for name in ["here.docx", "dedup.docx"] {
        assert_eq!(s.view(&format!("Docs/{name}"), "&download=1").code, 200);
    }
}

#[test]
fn a_zip_names_a_marked_file_and_holds_nothing_of_it() {
    let s = Set::new(marked);
    let r = s.zip("Docs");
    assert_eq!(r.code, 200, "{}", text(&r));
    let body = text(&r);
    assert!(body.contains("Files that are online only"), "no word of it");
    // Its name stands in the read-this only: an entry has it twice more.
    for name in ["cloud.docx", "recall.docx", "tier.docx"] {
        assert_eq!(body.matches(name).count(), 1, "{name}");
    }
    assert!(body.matches("here.docx").count() >= 2);
}

/// A file kept on its disk in a way that cannot be read from here (one a Windows server
/// deduplicated: "not supported") is left out of the zip and named; the rest arrives whole. It
/// cut the zip of the whole share. A disk error still ends it broken.
#[test]
fn a_file_that_cannot_be_read_from_here_does_not_cut_the_zip() {
    let fill = |share: &Path| put_on(share, "Docs/dedup.bin", &noise(5, 7000));
    for (fails, whole) in [("dedup.bin:95", true), ("dedup.bin:5", false)] {
        let s = Set::with(fill, Some(fails));
        let r = s.zip("Docs");
        assert_eq!(r.code, 200, "{}", text(&r));
        // The end of a zip sent in pieces: a broken one has none.
        assert_eq!(r.body.ends_with(b"0\r\n\r\n"), whole, "{fails}");
        if whole {
            let body = text(&r);
            assert!(
                body.contains("in a way that TidyDrive can't read"),
                "{body}"
            );
            assert_eq!(body.matches("dedup.bin").count(), 1);
            assert!(body.matches("real.docx").count() >= 2);
        }
    }
}

#[test]
fn a_file_of_nothing_but_zeros_is_not_copied_and_not_matched() {
    let s = Set::new(unmarked);
    let c = s.copy(None);
    assert_eq!(c["state"], "done", "{c}");
    // Kept, as they may be so by their nature, and named.
    let said = c["message"].as_str().unwrap();
    assert!(
        said.contains(
            "2 files have long parts that are nothing but zeros: Docs/late.img, Docs/tail.img."
        ),
        "{said}"
    );
    // Neither "already in the Archive" (which holds files of the same zeros) nor copied.
    assert_eq!((&c["copied"], &c["skipped"]), (&json!(3), &json!(0)), "{c}");
    assert_eq!(c["failed"], 4, "{c}");
    for name in ["hollow.docx", "hollow-new.docx", "full.docx"] {
        assert!(s.in_archive(name).is_empty(), "{name}");
        let list = s.not_copied();
        let line = list.lines().find(|l| l.contains(name)).unwrap_or_default();
        assert!(line.contains(UNSURE), "{list}");
    }
    assert!(s.in_archive("part.mp4").is_empty());
    assert!(
        s.not_copied()
            .contains("as if only a part of it is on this share"),
        "{}",
        s.not_copied()
    );
    // Real files that begin with zeros arrive whole.
    for (name, len, at) in [
        ("late.img", 3_000_000, 2_100_000),
        ("tail.img", 300_000, 299_000),
    ] {
        let got = &s.in_archive(name)[0];
        assert_eq!(got.len(), len, "{name}");
        assert_eq!(&got[at..at + 15], b"made-up content", "{name}");
    }
    // No part-file is left of the ones taken away.
    let left: Vec<String> = files_below(&s.place.root())
        .into_iter()
        .map(|(p, _)| p.to_string_lossy().into_owned())
        .filter(|p| p.contains("tidydrive-part"))
        .collect();
    assert!(left.is_empty(), "{left:?}");
}

#[test]
fn a_file_of_nothing_but_zeros_is_not_shown_downloaded_or_zipped() {
    let s = Set::new(unmarked);
    for name in ["hollow.docx", "hollow-new.docx", "full.docx"] {
        for more in ["&download=1", "&what=1", ""] {
            let r = s.view(&format!("Docs/{name}"), more);
            assert_eq!(r.code, 409, "{name} {more}: {}", text(&r));
            assert!(text(&r).contains("nothing but zeros"), "{}", text(&r));
        }
    }
    for (name, len) in [("late.img", 3_000_000), ("tail.img", 300_000)] {
        let r = s.view(&format!("Docs/{name}"), "&download=1");
        assert_eq!((r.code, r.body.len()), (200, len), "{name}");
    }
    let body = text(&s.zip("Docs"));
    for name in ["hollow.docx", "hollow-new.docx", "full.docx"] {
        assert_eq!(body.matches(name).count(), 1, "{name}");
    }
    assert!(body.matches("late.img").count() >= 2);
    assert!(body.contains("only a part of them is on the share"));
}

/// Review 1, MUST 2: the zeros of a file that is there only in part never arrive as a whole file.
#[test]
fn a_download_of_a_file_only_partly_there_fails_and_is_never_whole() {
    let asks = ["", "Range: bytes=0-\r\n", "Range: bytes=70000-\r\n"];
    let s = Set::new(|share| {
        for i in 0..asks.len() {
            let at = share.join(format!("Docs/part{i}.mp4"));
            no_blocks(&at, 3_000_000);
            let f = std::fs::File::options().write(true).open(&at).unwrap();
            f.write_all_at(&noise(7, 65_536), 0).unwrap();
        }
        put_on(share, "Docs/whole.mp4", &noise(9, 200_000));
    });
    for (i, more) in asks.into_iter().enumerate() {
        let (code, len, came) = s.download(&format!("Docs/part{i}.mp4"), more);
        // A part asked for is answered with the whole, so that it can be judged.
        assert_eq!((code, len), (200, 3_000_000), "{more}");
        assert!(came.len() < len, "{more}: it came as if whole");
    }
    // Asked again, as a browser does by itself: refused at once, with the reason.
    let r = s.view("Docs/part0.mp4", "&download=1");
    assert_eq!(r.code, 409, "{}", text(&r));
    assert!(
        text(&r).contains("Long parts of this file") && text(&r).contains("with Upload"),
        "{}",
        text(&r)
    );
    let what = s.view("Docs/part0.mp4", "&what=1").json();
    let note = what["note"].as_str().unwrap_or("");
    assert!(note.contains("Long parts of this file"), "{what}");
    for _ in 0..2 {
        assert_eq!(s.view("Docs/whole.mp4", "&download=1").code, 200);
    }
    let (code, len, came) = s.download("Docs/whole.mp4", "");
    assert_eq!((code, len), (200, 200_000));
    assert!(came == noise(9, 200_000), "a whole one comes as it is");
}

/// A preview asks for parts, and cannot be judged: it says so, and gives the bytes there are.
#[test]
fn a_preview_says_when_a_part_may_be_missing() {
    let mp4 = [b"\0\0\0\x18ftypisom".as_slice(), &noise(3, 65_000)].concat();
    let s = Set::new(|share| {
        no_blocks(&share.join("Docs/part.mp4"), 3_000_000);
        let f = std::fs::File::options()
            .write(true)
            .open(share.join("Docs/part.mp4"))
            .unwrap();
        f.write_all_at(&mp4, 0).unwrap();
        put_on(
            share,
            "Docs/whole.mp4",
            &[&mp4[..], &noise(4, 200_000)].concat(),
        );
        let f = std::fs::File::create(share.join("Docs/part.doc")).unwrap();
        f.set_len(3_000_000).unwrap();
        f.write_all_at(&mp4, 0).unwrap();
        no_blocks(&share.join("Docs/hollow.mp4"), 3_000_000);
    });
    let what = |name: &str| s.view(&format!("Docs/{name}"), "&what=1").json();
    let note = what("part.mp4")["note"].clone();
    assert!(
        note.as_str()
            .is_some_and(|n| n.contains("Only a part of this file may be on the share")),
        "{note}"
    );
    assert!(what("whole.mp4")["note"].is_null());
    // A kind that may be so by its nature downloads, and the page says it before.
    let note = what("part.doc")["note"].clone();
    assert!(
        note.as_str()
            .is_some_and(|n| n.contains("Download cannot tell")),
        "{note}"
    );
    let ask = |name: &str, range: &str| {
        let path = format!(
            "/api/view?place={}&rel={}",
            s.id(),
            hex_of(format!("Docs/{name}").as_bytes())
        );
        s.server.get_with(&path, &s.owner, &[("Range", range)])
    };
    let r = ask("part.mp4", "bytes=4-11");
    assert_eq!((r.code, r.body.as_slice()), (206, b"ftypisom".as_slice()));
    let r = ask("hollow.mp4", "bytes=4-11");
    assert_eq!(r.code, 409, "{}", text(&r));
}

/// Review 1, MUST 1: a real file with some padding is no file with a part missing.
#[test]
fn a_packed_file_with_written_zeros_inside_is_whole() {
    let mut padded = noise(11, 1_000_000);
    padded[65_536..131_072].fill(0);
    let s = Set::new(|share| put_on(share, "Docs/padded.mp4", &padded));
    assert_eq!(
        s.view("Docs/padded.mp4", "&download=1").body.len(),
        padded.len()
    );
    let c = s.copy(None);
    assert_eq!((&c["copied"], &c["failed"]), (&json!(2), &json!(0)), "{c}");
    assert!(
        !c["message"].as_str().unwrap().contains("long parts"),
        "{c}"
    );
    assert!(s.in_archive("padded.mp4") == [padded]);
}

/// A big file is not read whole to show it, and is not called empty for that. The copy reads it.
#[test]
fn a_big_file_with_its_content_far_inside_is_not_called_empty() {
    let s = Set::new(|share| late(&share.join("Docs/disk.vhd"), 70_000_000, 6_000_000));
    let r = s.view("Docs/disk.vhd", "&download=1");
    assert_eq!(r.code, 409, "{}", text(&r));
    assert!(
        text(&r).contains("only zeros at the places of this file where it looked")
            && text(&r).contains("Copy to Archive reads it whole"),
        "{}",
        text(&r)
    );
    let c = s.copy(None);
    assert_eq!((&c["copied"], &c["failed"]), (&json!(2), &json!(0)), "{c}");
    let got = &s.in_archive("disk.vhd")[0];
    assert_eq!(got.len(), 70_000_000);
    assert_eq!(&got[6_000_000..6_000_015], b"made-up content");
    assert!(
        c["message"]
            .as_str()
            .unwrap()
            .contains("1 file has long parts that are nothing but zeros: Docs/disk.vhd."),
        "{c}"
    );
}

/// A mark that cannot be read: the file is named and left out, the others come, and no word is
/// said of permission or of zeros.
#[test]
fn a_file_whose_mark_cannot_be_read_is_named_and_the_rest_comes() {
    let s = Set::new(|share| {
        put_on(share, "Docs/odd.docx", &noise(12, 5_000));
        // Two bytes in place of four: read as an error of the share (EIO).
        rustix::fs::setxattr(
            share.join("Docs/odd.docx"),
            "user.cifs.dosattrib",
            &[0u8; 2],
            rustix::fs::XattrFlags::empty(),
        )
        .unwrap();
    });
    assert_eq!(s.note("odd.docx"), "cannot be read here");
    assert_eq!(s.note("real.docx"), "");
    let p = s.plan(Some(Set::pick(&["Docs"])));
    assert_eq!(p.code, 200, "{}", text(&p));
    // Whether a drive was closed properly is not asked of a share.
    assert_eq!(p.json()["mayMiss"], "", "{}", text(&p));
    assert!(text(&p).contains("Chosen: 1 file "), "{}", text(&p));
    assert!(
        text(&p).contains("1 file cannot be read here"),
        "{}",
        text(&p)
    );
    let r = s.view("Docs/odd.docx", "&download=1");
    assert_ne!(r.code, 200);
    assert!(!text(&r).contains("may not read"), "{}", text(&r));
    let c = s.copy(None);
    assert_eq!(c["copied"], 1, "{c}");
    assert!(s.in_archive("odd.docx").is_empty());
    assert!(
        s.not_copied().contains("Docs/odd.docx"),
        "{}",
        s.not_copied()
    );
}

/// A folder with the mark is named, and what shows in it is copied; one on the way to a ticked
/// file is not counted as left out.
#[test]
fn a_marked_folder_is_named_and_looked_into() {
    let s = Set::new(|share| {
        put_on(share, "Away/in.docx", &noise(13, 5_000));
        attributes(&share.join("Away"), 0x0040_0010);
    });
    let c = s.copy(Some(Set::pick(&["Away/in.docx"])));
    assert_eq!((&c["copied"], &c["online"]), (&json!(1), &json!(0)), "{c}");
    let c = s.copy(None);
    assert_eq!(c["online"], 1, "{c}");
    // It was there already: a second name of it, and no second copy.
    assert_eq!((&c["copied"], &c["linked"]), (&json!(1), &json!(1)), "{c}");
    assert_eq!(s.in_archive("in.docx").len(), 2);
}

/// The attribute with two meanings (0x40000: recalled on opening, or "has extended attributes")
/// is no mark by itself: the bytes are looked at.
#[test]
fn a_file_with_extended_attributes_is_not_called_online_only() {
    let s = Set::new(|share| {
        put_on(share, "Docs/linux.docx", &noise(14, 5_000));
        attributes(&share.join("Docs/linux.docx"), 0x0004_0020);
        put_on(share, "Docs/none.docx", &[0u8; 5_000]);
        attributes(&share.join("Docs/none.docx"), 0x0004_0020);
    });
    assert_eq!(s.note("linux.docx"), "");
    let c = s.copy(None);
    assert_eq!((&c["copied"], &c["failed"]), (&json!(2), &json!(1)), "{c}");
    assert_eq!(s.in_archive("linux.docx"), [noise(14, 5_000)]);
    assert!(s.in_archive("none.docx").is_empty());
    assert!(
        s.not_copied().contains("copy it to a USB drive"),
        "{}",
        s.not_copied()
    );
}

/// Review 2, S3: what the copy will not read whole either is not sent to the copy.
#[test]
fn a_big_file_that_takes_no_room_is_not_said_to_be_read_whole() {
    let s = Set::new(|share| no_blocks(&share.join("Docs/vast.vhd"), 70_000_000));
    let r = s.view("Docs/vast.vhd", "&download=1");
    assert_eq!(r.code, 409, "{}", text(&r));
    assert!(
        text(&r).contains("takes no room there") && !text(&r).contains("Copy to Archive reads it"),
        "{}",
        text(&r)
    );
    let c = s.copy(None);
    assert_eq!((&c["copied"], &c["failed"]), (&json!(1), &json!(1)), "{c}");
    let list = s.not_copied();
    assert!(
        list.contains("found only zeros where it looked, and the share says"),
        "{list}"
    );
}

/// Review 2, S5: a Windows server with deduplication says next to no room for a whole file. Its
/// mark says that it keeps the content its own way, so the file is kept, and named.
#[test]
fn a_file_the_server_keeps_apart_is_kept_and_named() {
    let mut gap = noise(21, 1_000_000);
    gap[65_536..131_072].fill(0);
    let s = Set::new(|share| {
        for (name, bits) in [("dedup.mp4", 0x0620), ("plain.mp4", 0x20)] {
            let at = share.join("Docs").join(name);
            no_blocks(&at, 1_000_000);
            let f = std::fs::File::options().write(true).open(&at).unwrap();
            f.write_all_at(&gap[..65_536], 0).unwrap();
            f.write_all_at(&gap[131_072..], 131_072).unwrap();
            attributes(&at, bits);
        }
    });
    let c = s.copy(None);
    assert!(s.in_archive("plain.mp4").is_empty(), "{c}");
    assert!(s.in_archive("dedup.mp4") == [gap], "{c}");
    let said = c["message"].as_str().unwrap();
    assert!(said.contains("zeros: Docs/dedup.mp4."), "{said}");
}

/// Review 2, S2: the second copy finds the first one's file, and still says that it may not be
/// whole; the list names it.
#[test]
fn a_second_copy_says_again_that_long_parts_are_zeros() {
    let s = Set::new(|share| late(&share.join("Docs/part.doc"), 3_000_000, 100));
    let words = "1 file has long parts that are nothing but zeros: Docs/part.doc.";
    let c = s.copy(None);
    assert_eq!(c["copied"], 2, "{c}");
    assert!(c["message"].as_str().unwrap().contains(words), "{c}");
    assert!(
        s.not_copied()
            .contains("it is in the Archive, but long parts of it are zeros"),
        "{}",
        s.not_copied()
    );
    s.server.scan_when_free(&s.owner);
    let c = s.copy(None);
    assert_eq!((&c["copied"], &c["skipped"]), (&json!(0), &json!(2)), "{c}");
    assert!(c["message"].as_str().unwrap().contains(words), "{c}");
}
