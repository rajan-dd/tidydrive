#!/bin/sh
# The modules that read the scanned tree must hold no call that could change anything on disk,
# and no other module may open the tree. (Writing rows to the index is SQL, not a file call.)
cd "$(dirname "$0")/.." || exit 2
bad=0
calls='std::fs::|tokio::fs|File::create|OpenOptions|File::options|create_dir|remove_file|remove_dir|fs::rename|renameat|unlinkat|unlink\(|mkdirat|mknodat|symlinkat|linkat|hard_link|set_permissions|chmod|chown|ftruncate|set_len|pwrite|io::write|utimens|setxattr|fallocate|copy_file_range|sendfile|O_WRONLY|O_RDWR|OFlags::(WRONLY|RDWR|CREATE|TRUNC|APPEND|TMPFILE)|Command::new|unsafe'
for file in src/fsread.rs src/gate.rs src/keeper.rs src/findings.rs src/explore.rs src/preview.rs src/panels.rs src/scan/*.rs; do
  if grep -nE "$calls" "$file"; then
    echo "PROBLEM: $file has a call that could write"; bad=1
  fi
done
# rename and remove in any other spelling, in the one module that touches the tree.
if grep -v 'f.write_str\|write!(f' src/fsread.rs | grep -nE '\b(rename|remove|write|create|delete|truncate)[a-z_]*\('; then
  echo "PROBLEM: src/fsread.rs has a writing word"; bad=1
fi
# Only fsread.rs may turn a name into an open file of the tree.
if grep -nE 'rustix::fs::(open|openat|statat)' $(find src -name '*.rs' ! -name fsread.rs); then
  echo "PROBLEM: a module other than fsread.rs opens by name"; bad=1
fi
# No unescaped HTML in the pages.
if grep -rnE '\{@html|innerHTML|outerHTML|insertAdjacentHTML|document\.write' web/src web/public; then
  echo "PROBLEM: the pages put in raw HTML"; bad=1
fi
[ $bad = 0 ] && echo "read-only check: ok"
exit $bad
