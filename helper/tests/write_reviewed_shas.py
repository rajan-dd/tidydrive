"""Writes the sha256 of every file install.sh checks into its REVIEWED_SHAS (run at the hand-in,
after every change of a helper file): python3 -I tests/write_reviewed_shas.py (from helper/)."""
import hashlib
import os
import re

HELPER = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
FILES = ("tidydrive-drives.py", "tidydrive-drives.service", "conf-edit.sh", "ranges-check.py", "uninstall.sh",
         "12-tidydrive.rules")
lines = []
for name in FILES:
    with open(os.path.join(HELPER, name), "rb") as f:
        lines.append(f"{hashlib.sha256(f.read()).hexdigest()}  {name}")
p = os.path.join(HELPER, "install.sh")
with open(p) as f:
    s = f.read()
s = re.sub(r"^REVIEWED_SHAS='[^']*'$", "REVIEWED_SHAS='" + "\n".join(lines) + "'", s, count=1, flags=re.M)
with open(p, "w") as f:
    f.write(s)
print("\n".join(lines))
