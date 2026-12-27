// Upload: one file's sending, with how much of it has gone out. Run: npm run -s test
import assert from "node:assert/strict";
import { test } from "node:test";
import { useRunes } from "./runes.ts";

useRunes();
const { sendOne } = await import("../src/upload.svelte.ts");

/** A stand-in for XMLHttpRequest: it says the progress and the answer the test gives it. */
class FakeXhr {
  static answers: { status: number; body: string; loaded: number[] }[] = [];
  static sent: { url: string; headers: Record<string, string> }[] = [];
  static hang = false;
  upload: { onprogress: ((e: { loaded: number }) => void) | null } = { onprogress: null };
  onload: (() => void) | null = null;
  onerror: (() => void) | null = null;
  onabort: (() => void) | null = null;
  status = 0;
  responseText = "";
  url = "";
  headers: Record<string, string> = {};
  open(_method: string, url: string) { this.url = url; }
  setRequestHeader(k: string, v: string) { this.headers[k] = v; }
  abort() { this.onabort?.(); }
  send() {
    FakeXhr.sent.push({ url: this.url, headers: this.headers });
    if (FakeXhr.hang) return;
    const a = FakeXhr.answers.shift()!;
    queueMicrotask(() => {
      for (const loaded of a.loaded) this.upload.onprogress?.({ loaded });
      this.status = a.status;
      this.responseText = a.body;
      this.onload?.();
    });
  }
}
const g = globalThis as Record<string, unknown>;
g.XMLHttpRequest = FakeXhr;
g.fetch = async () => new Response("{}", { status: 200 });

const picked = { name: "a.mp4", size: 100, folders: "", file: { lastModified: 5 } as File };

test("the bytes of a file are told as they go out, not only when it has arrived", async () => {
  FakeXhr.answers = [{ status: 200, body: '{"ended":true}', loaded: [40, 90, 130] }];
  const seen: number[] = [];
  const r = await sendOne(7, 2, picked, new AbortController().signal, (n) => seen.push(n));
  assert.deepEqual(r, { ok: true, ended: true });
  // Never more than the file holds, and it starts from nothing.
  assert.deepEqual(seen, [0, 40, 90, 100]);
  assert.equal(FakeXhr.sent.at(-1)!.url, "/api/files/upload?job=7&n=2&size=100&mtime=5");
  assert.equal(FakeXhr.sent.at(-1)!.headers["X-TidyDrive"], "1");
});

test("too many at once: sent again, from nothing", async () => {
  FakeXhr.answers = [{ status: 429, body: "", loaded: [60] }, { status: 200, body: "{}", loaded: [100] }];
  const seen: number[] = [];
  const r = await sendOne(7, 0, picked, new AbortController().signal, (n) => seen.push(n));
  assert.equal(r.ok, true);
  assert.deepEqual(seen, [0, 60, 0, 100]);
});

test("a refusal gives the server's words; no answer is said", async () => {
  FakeXhr.answers = [{ status: 409, body: '{"error":"No room."}', loaded: [] }, { status: 500, body: "<html>", loaded: [] }];
  const cut = new AbortController();
  assert.deepEqual(await sendOne(1, 0, picked, cut.signal), { ok: false, status: 409, why: "No room." });
  assert.deepEqual(await sendOne(1, 0, picked, cut.signal), { ok: false, status: 500, why: "The server did not answer properly." });
});

test("Stop cuts the file on its way", async () => {
  FakeXhr.hang = true;
  const cut = new AbortController();
  const going = sendOne(1, 0, picked, cut.signal);
  cut.abort();
  assert.deepEqual(await going, { ok: false, status: 0, why: "Stopped." });
  const before = FakeXhr.sent.length;
  assert.deepEqual(await sendOne(1, 1, picked, cut.signal), { ok: false, status: 0, why: "Stopped." });
  assert.equal(FakeXhr.sent.length, before);
  FakeXhr.hang = false;
});
