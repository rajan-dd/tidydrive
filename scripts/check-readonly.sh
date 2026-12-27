#!/bin/sh
# The modules that read the scanned tree must hold no call that could change anything on disk,
# and no other module may open the tree. (Writing rows to the index is SQL, not a file call.)
cd "$(dirname "$0")/.." || exit 2
bad=0
calls='std::fs::|tokio::fs|File::create|OpenOptions|File::options|create_dir|remove_file|remove_dir|fs::rename|renameat|unlinkat|unlink\(|mkdirat|mknodat|symlinkat|linkat|hard_link|set_permissions|chmod|chown|ftruncate|set_len|pwrite|io::write|utimens|setxattr|fallocate|copy_file_range|sendfile|O_WRONLY|O_RDWR|OFlags::(WRONLY|RDWR|CREATE|TRUNC|APPEND|TMPFILE)|Command::new|unsafe'
for file in src/fsread.rs src/gate.rs src/keeper.rs src/findings.rs src/explore.rs src/preview.rs src/panels.rs src/scan/*.rs src/safe/verify.rs src/safe/plan.rs src/safe/manifest.rs src/safe/mirror.rs src/safe/copy/plan.rs src/drive_copy/plan.rs src/drive_copy/pick.rs src/drive_copy/landing.rs src/drives/scan.rs src/drives/browse.rs src/paths.rs src/places/*.rs src/view.rs src/safe/reindex.rs src/immich/map.rs src/immich/check.rs; do
  if grep -nE "$calls" "$file"; then
    echo "PROBLEM: $file has a call that could write"; bad=1
  fi
done
# online.rs reads marks and the mount table by path, and nothing else of a drive or share.
if sed '/^mod tests/,$d' src/online.rs | grep -nE 'setxattr|removexattr|File::|OpenOptions|OFlags|pwrite|Command::new|unsafe|fs::(write|rename|remove|create|copy|set_|hard)'; then
  echo "PROBLEM: src/online.rs has a call that could write"; bad=1
fi
# rename and remove in any other spelling, in the one module that touches the tree.
if grep -v 'f.write_str\|write!(f' src/fsread.rs | grep -nE '\b(rename|remove|write|create|delete|truncate)[a-z_]*\('; then
  echo "PROBLEM: src/fsread.rs has a writing word"; bad=1
fi
# Only fsread.rs (to read) and safe/disk.rs (the Safe Bin) turn a name into an open file of the tree.
if grep -nE 'rustix::fs::(open|openat|statat)' $(find src -name '*.rs' ! -name fsread.rs ! -path src/safe/disk.rs); then
  echo "PROBLEM: a module other than fsread.rs and safe/disk.rs opens by name"; bad=1
fi
# Only safe/disk.rs renames, removes or makes anything in the tree, and only through rustix.
if grep -nE 'renameat|unlinkat|mkdirat|RenameFlags' $(find src -name '*.rs' ! -path src/safe/disk.rs); then
  echo "PROBLEM: something other than safe/disk.rs renames or removes"; bad=1
fi
# Only safe/disk.rs makes a second name (a hard link), in link_new (file 15 E1).
if grep -nE 'linkat|hard_link([^_]|$)' $(find src -name '*.rs' ! -path src/safe/disk.rs); then
  echo "PROBLEM: something other than safe/disk.rs makes a second name"; bad=1
fi
if [ "$(grep -cE '(^|[^n])linkat\(' src/safe/disk.rs)" != 1 ] || [ "$(grep -c 'rustix::fs::linkat(' src/safe/disk.rs)" != 1 ] || grep -q 'hard_link' src/safe/disk.rs; then
  echo "PROBLEM: safe/disk.rs links outside link_new"; bad=1
fi
# A rename in the tree never replaces anything.
if grep -n 'renameat' src/safe/disk.rs | grep -v 'renameat_with' ; then
  echo "PROBLEM: safe/disk.rs has a rename that could replace"; bad=1
fi
grep -q 'RenameFlags::NOREPLACE' src/safe/disk.rs || { echo "PROBLEM: renames are not NOREPLACE"; bad=1; }
# History is only ever added to (HI-03): no statement changes or removes a line, and the file
# is opened to append.
if grep -rniE '(update|delete from|replace into|drop table|insert or replace into) +history\b' src; then
  echo "PROBLEM: a statement changes or removes History"; bad=1
fi
if grep -nE 'truncate|\.write\(true\)|File::create' src/safe/history.rs; then
  echo "PROBLEM: the History file could be overwritten"; bad=1
fi
# No unescaped HTML in the pages.
if grep -rnE '\{@html|innerHTML|outerHTML|insertAdjacentHTML|document\.write' web/src web/public; then
  echo "PROBLEM: the pages put in raw HTML"; bad=1
fi
# A frame or an embedded object only in the Preview pane, which shows a file from the view route.
if grep -rnE '<(iframe|object|embed)\b' web/src | grep -v '^web/src/pages/Preview.svelte:'; then
  echo "PROBLEM: a frame or an object outside the Preview pane"; bad=1
fi
[ $bad = 0 ] && echo "read-only check: ok"
exit $bad
