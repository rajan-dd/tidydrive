// The Decide dialog's list (UI bug from the screenshot thread). Run: npm run -s test
import assert from "node:assert/strict";
import { test } from "node:test";
import { otherChanges } from "../src/decide.ts";

test("the folder made Main is never listed, and another of its name is named by its path", () => {
  const changes = [
    { id: 1, said: "Archive", after: "holds_main" },
    { id: 2, said: "Backup 2019 › Photos", after: "whole" },
    { id: 3, said: "Photos", after: "main" },
    { id: 4, said: "Backup 2019 › Photos › Trip 2019", after: "whole" },
    { id: 5, said: "Photos › Trip 2019", after: "in_main" },
    { id: 9, said: "Photos", after: "whole" },
    { id: 8, said: "Photos › Old", after: "whole" },
  ];
  const shown = otherChanges(changes, 3);
  assert.deepEqual(shown.map((c) => c.id), [1, 2, 4, 5]);
  assert.ok(shown.every((c) => !(c.said === "Photos" && c.after === "whole")));
  assert.equal(shown[1].said, "Backup 2019 › Photos", "named by its whole path");
});
