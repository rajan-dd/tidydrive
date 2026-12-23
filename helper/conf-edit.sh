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
