//! Names that try to run something when pasted into a terminal.

use std::os::unix::ffi::OsStrExt;
use std::path::Path;
use tidydrive::findings::{shell_quote, spot_command};

/// What a real shell makes of the quoted text must be the name itself, and nothing may run.
#[test]
fn hostile_names_stay_names() {
    let dir = tempfile::tempdir().unwrap();
    for name in [
        "a'; rm -rf ~ #",
        "$(id)",
        "`id`",
        "a'b''c",
        "-rf",
        "--help",
        "a b;touch pwned",
        "\\",
        "'",
        "''",
        "a\"b",
        "$HOME",
        "*",
        "!!",
        "a & touch pwned",
        "x'$(touch pwned)'y",
        "é ગુજરાતી",
    ] {
        let quoted = shell_quote(name.as_bytes()).unwrap();
        let out = std::process::Command::new("sh")
            .arg("-c")
            .arg(format!("printf %s {quoted}"))
            .current_dir(dir.path())
            .env("HOME", dir.path())
            .output()
            .unwrap();
        assert_eq!(out.stdout, name.as_bytes(), "{name}");
        assert!(out.stderr.is_empty());
    }
    assert_eq!(
        std::fs::read_dir(dir.path()).unwrap().count(),
        0,
        "something ran"
    );
    assert_eq!(shell_quote(b"a'b").unwrap(), r"'a'\''b'");
}

#[test]
fn names_with_control_characters_get_no_command() {
    for name in [
        "a\nb",
        "a\rb",
        "a\tb",
        "\u{1b}[31m",
        "a\u{202e}b",
        "a\u{85}b",
        "a\u{2028}b",
        "\u{7f}",
    ] {
        assert_eq!(shell_quote(name.as_bytes()), None, "{name:?}");
    }
    assert_eq!(shell_quote(b"a\xff"), None);
}

/// Folders under `top` with these names, each holding one file with this content.
fn folders(top: &Path, all: &[(&str, &str)]) -> Vec<Vec<u8>> {
    all.iter()
        .map(|(name, content)| {
            let folder = top.join(name);
            std::fs::create_dir_all(folder.join("in")).unwrap();
            std::fs::write(folder.join("in/a.txt"), content).unwrap();
            folder.as_os_str().as_bytes().to_vec()
        })
        .collect()
}

/// Runs the Spot-check command as a person would; true when it says that all are the same.
fn says_same(paths: &[Vec<u8>], cwd: &Path) -> bool {
    let out = std::process::Command::new("sh")
        .arg("-c")
        .arg(spot_command("folder", paths).unwrap())
        .current_dir(cwd)
        .env("HOME", cwd)
        .output()
        .unwrap();
    let said = out.stdout.ends_with(b"same\n");
    assert_eq!(out.status.success(), said);
    assert!(out.stderr.is_empty());
    said
}

#[test]
fn every_copy_of_a_folder_is_compared() {
    let dir = tempfile::tempdir().unwrap();
    let top = dir.path();
    let same = folders(top, &[("a", "x"), ("b", "x"), ("c", "x"), ("d", "x")]);
    assert!(says_same(&same, top));
    assert!(says_same(&same[..2], top));
    // Only the third copy, or only the last of four, differs.
    let third = folders(top, &[("e", "x"), ("f", "x"), ("g", "y")]);
    assert!(!says_same(&third, top));
    let last = folders(top, &[("h", "x"), ("i", "x"), ("j", "x"), ("k", "y")]);
    assert!(!says_same(&last, top));
    assert_eq!(
        spot_command("folder", &[b"/a".to_vec(), b"/b".to_vec(), b"/c".to_vec()]).unwrap(),
        "diff -r -- '/a' '/b' && diff -r -- '/a' '/c' && echo same"
    );
    // One folder alone is never called the same.
    assert_eq!(spot_command("folder", &[b"/a".to_vec()]), None);
    assert_eq!(spot_command("folder", &[]), None);
}

#[test]
fn hostile_folder_names_run_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let cwd = tempfile::tempdir().unwrap();
    let names = [
        "a'; touch pwned #",
        "$(touch pwned)",
        "`touch pwned`",
        "x && touch pwned",
        "-rf",
        "--help",
        "x'$(touch pwned)'y",
        "é ગુજરાતી",
    ];
    let same: Vec<(&str, &str)> = names.iter().map(|n| (*n, "x")).collect();
    let mut paths = folders(dir.path(), &same);
    assert!(says_same(&paths, cwd.path()));
    paths.extend(folders(dir.path(), &[("z'; echo same #", "y")]));
    assert!(!says_same(&paths, cwd.path()));
    assert_eq!(std::fs::read_dir(cwd.path()).unwrap().count(), 0);
    assert_eq!(
        std::fs::read_dir(dir.path()).unwrap().count(),
        names.len() + 1
    );
    // A control character in any one name, first or last: no command for the whole finding.
    for kind in ["folder", "file"] {
        let (good, bad) = (b"/a".to_vec(), b"/a\nb".to_vec());
        for paths in [
            vec![good.clone(), good.clone(), bad.clone()],
            vec![bad.clone(), good.clone(), good.clone()],
        ] {
            assert_eq!(spot_command(kind, &paths), None);
        }
    }
}
