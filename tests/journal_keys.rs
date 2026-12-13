//! Planning (after the move job's `moving` line lost its path under the journal's own `at`):
//! Journal::add refuses a line that carries a key the journal sets itself, never overwriting it.

use serde_json::json;
use tidydrive::safe::journal::Journal;

#[test]
fn a_line_with_a_key_the_journal_sets_is_refused_never_overwritten() {
    let dir = tempfile::tempdir().unwrap();
    let j = Journal::jobs(dir.path());
    let e = j
        .add(1, json!({"moving": 0, "at": "4e6577"}), 7)
        .unwrap_err();
    assert!(format!("{e:#}").contains("'at'"), "{e:#}");
    assert!(j.lines(1).is_empty(), "nothing written");
    j.add(1, json!({"moving": 0, "to": "4e6577"}), 7).unwrap();
    let lines = j.lines(1);
    assert_eq!(lines[0]["to"], "4e6577");
    assert_eq!(lines[0]["at"], 7);
}
