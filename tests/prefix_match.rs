//! Planning BB carry (code review of the hotfix, SHOULD 2): one hidden-prefix match for every
//! place that asks it. `under_prefix` (at or below), `holds_prefix` (one at or below the path)
//! and `touches_prefix` (either) agree with each other, in any capitals and with stray slashes.
//! Made-up names only (file 13).

use tidydrive::db::{holds_prefix, path_keys, prefix_keys, touches_prefix, under_prefix};

#[test]
fn one_match_for_under_holds_and_touches() {
    let hidden = vec![prefix_keys("Owner/Private")];
    let cases: [(&str, bool, bool); 7] = [
        // path, under, holds
        ("Owner/Private", true, true),
        ("owner/PRIVATE/", true, true),
        ("Owner/Private/notes/a.txt", true, false),
        ("Owner", false, true),
        ("", false, true),
        ("Owner/Album", false, false),
        ("Owner/Private copy", false, false),
    ];
    for (path, under, holds) in cases {
        let p = path.as_bytes();
        assert_eq!(under_prefix(p, &hidden), under, "under {path}");
        assert_eq!(holds_prefix(p, &hidden), holds, "holds {path}");
        assert_eq!(touches_prefix(p, &hidden), under || holds, "touches {path}");
    }
    assert_eq!(path_keys(b"/Owner//Private/"), prefix_keys("owner/private"));
    // No prefix: nothing matches, the root included.
    assert!(!touches_prefix(b"", &[]));
    assert!(!holds_prefix(b"Owner", &[vec![]]));
}
