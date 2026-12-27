# Sourced by install.sh and uninstall.sh. Edits of a PVE CT config, main section only
# (the lines before the first [snapshot] header). Snapshots are never changed.
# Usage: conf_add_line <file> <line> > new   (adds the line at the end of the main section once)
#        conf_drop_line <file> <line> > new  (removes exactly that line from the main section)
#        conf_main <file>                    (prints the main section)
conf_add_line() {
  awk -v l="$2" '
    BEGIN{main=1; have=0}
    main && $0 == l {have=1}
    /^\[/ && main {if(!have)print l; main=0; print ""; print; next}
    main && /^[[:space:]]*$/ {next}
    {print}
    END{if(main && !have)print l}' "$1"
}
conf_drop_line() {
  awk -v l="$2" '
    BEGIN{main=1}
    /^\[/ && main {main=0; print ""; print; next}
    main && (/^[[:space:]]*$/ || $0 == l) {next}
    {print}' "$1"
}
conf_main() {
  awk '/^\[/{exit} {print}' "$1"
}
# The rule file for the helper's own device maps ($RULE): as it was in the backup folder $1, or away
# when there was none.
rule_back() {
  if [ -f "$1/12-tidydrive.rules" ]; then cp -p "$1/12-tidydrive.rules" "$RULE"; else rm -f "$RULE"; fi
  rules_again
}
rules_again() {
  command -v udevadm >/dev/null || return 0
  udevadm control --reload || echo "note: udev did not read its rules again; they count from the next restart"
}
# A helper from before the drive formats update does not know what the newer one opens below a drive
# (device maps, arrays, locks, bindfs), and could neither eject nor change such a drive. So the
# newer one closes all of it before the old one is put back, which then opens the drives itself.
# The helper must be stopped. $1 the helper to put back, $2 the newer one (default: the one installed).
# Gives 0 when all is closed or $1 knows them itself; 3, with words, when something is in use.
close_shown_drives() {
  local new=${2:-/usr/local/sbin/tidydrive-drives} rc=0
  ! grep -q -e '"--close-all"' "$1" || return 0
  grep -q -e '"--close-all"' "$new" || return 0
  timeout -k 5 600 python3 -I "$new" --close-all || rc=$?
  [ "$rc" = 0 ] || [ "$rc" = 3 ] || { echo "note: the drives could not be closed first ($rc). A drive that cannot be ejected later: unplug it and restart the server."; rc=0; }
  return "$rc"
}
