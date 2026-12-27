// In Folders the file keys act on what is shown when nothing is ticked; the help says so.
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { test } from "node:test";

test("each file key's help names what is shown in Folders", () => {
  const lines = readFileSync(new URL("../src/keytable.ts", import.meta.url), "utf8").split("\n");
  for (const id of ["file-copy", "file-move", "file-rename", "file-delete", "edit-copy", "edit-cut"]) {
    const row = lines.find((l) => l.trimStart().startsWith(`"${id}":`));
    assert.match(row ?? "", /the file or folder that is shown/, id);
  }
});
