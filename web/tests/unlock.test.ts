// The Unlock dialog of a locked drive. Run: npm run -s test
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { test } from "node:test";
import { recoveryDigits } from "../src/unlock.ts";

// The recovery key of a public test image of cryptsetup.
const KEY = "235818-357951-253979-013365-241120-245575-342914-591910";

test("a recovery key is ready with its 48 digits, however it is spaced", () => {
  for (const typed of [KEY, KEY.replaceAll("-", ""), ` ${KEY.replaceAll("-", " ")}\n`]) {
    assert.deepEqual(recoveryDigits(typed), { count: 48, ready: true, wrong: "" });
  }
  assert.deepEqual(recoveryDigits(""), { count: 0, ready: false, wrong: "" });
  assert.deepEqual(recoveryDigits(KEY.slice(0, 10)), { count: 9, ready: false, wrong: "" });
});

test("a slip is said by its group", () => {
  assert.match(recoveryDigits(KEY.replace("253979", "253978")).wrong, /group 3/);
  assert.match(recoveryDigits("999999").wrong, /group 1/);
  assert.match(recoveryDigits(KEY + "1").wrong, /more than 48/);
  assert.match(recoveryDigits("23581a").wrong, /digits only/);
});

test("the dialog lets go of the secret, and no browser is asked to keep it", () => {
  const page = readFileSync(new URL("../src/pages/UnlockDrive.svelte", import.meta.url), "utf8");
  assert.match(page, /onclose=\{closed\}/);
  assert.match(page, /onDestroy\(forget\)/);
  assert.doesNotMatch(page, /localStorage|sessionStorage|console\./);
  const inputs = page.match(/<input[^]*?\/>/g) ?? [];
  assert.ok(inputs.length >= 1);
  // "new-password": browsers do not obey "off" on a password field, and would fill in, or write
  // over, the saved login of TidyDrive itself (review 1, S4).
  for (const i of inputs) {
    assert.match(i, /autocomplete=\{kind === "password" \? "new-password" : "off"\}/);
    assert.match(i, /name=\{kind === "password" \? "drive-password" : "drive-recovery-key"\}/);
  }
});
