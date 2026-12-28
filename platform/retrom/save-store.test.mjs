import test from "node:test";
import assert from "node:assert/strict";
import {SAVE_FORMAT, STATUS_SAVE_PATH, SaveStore, isSlotSave, isStatusSave, savePath} from "./save-store.mjs";

test("SaveStore keeps global-only writes out of progress until a slot is saved", () => {
  const store = new SaveStore("sha256:test");
  assert.deepEqual(store.status(), {progress: false, revision: "0", changed: false});

  store.write("global/statussavedata", new Uint8Array([1, 2, 3]));
  assert.deepEqual(store.status(), {progress: false, revision: "0", changed: false});
  assert.throws(() => store.export(), /LIVENYAN_NO_SAVE/);

  store.write("slots/gamesavedata0", new Uint8Array([4, 5, 6, 7]));
  assert.deepEqual(store.status(), {progress: true, revision: "1", changed: true});

  const exported = store.export();
  assert.equal(exported.revision, "1");
  assert.equal(exported.screenshotUnchanged, false);
  assert.equal(exported.snapshot.format, SAVE_FORMAT);
  assert.equal(exported.snapshot.version, 1);
  assert.equal(exported.snapshot.scope, "sha256:test");
  assert.deepEqual(
    exported.snapshot.files.map((f) => f.path),
    ["global/statussavedata", "slots/gamesavedata0"],
  );

  store.acknowledge("1");
  assert.deepEqual(store.status(), {progress: true, revision: "1", changed: false});

  // Restore into a new store and verify byte-exact equality.
  const restored = new SaveStore("sha256:test", exported.snapshot);
  assert.deepEqual(restored.status(), {progress: true, revision: "0", changed: false});
  assert.deepEqual([...restored.files.get("slots/gamesavedata0")], [4, 5, 6, 7]);
  assert.deepEqual([...restored.files.get("global/statussavedata")], [1, 2, 3]);
});

test("savePath rejects invalid, uppercase, or unpartitioned paths", () => {
  assert.equal(isSlotSave("slots/gamesavedata0"), true);
  assert.equal(isSlotSave("global/statussavedata"), false);
  assert.equal(savePath("slots/gamesavedata0"), "slots/gamesavedata0");
  assert.equal(savePath("global/blobs.vf"), "global/blobs.vf");
  assert.throws(() => savePath("slots/GameSave0"), /LIVENYAN_SAVE_PATH_INVALID/);
  assert.throws(() => savePath("save.dat"), /LIVENYAN_SAVE_PATH_INVALID/);
  assert.throws(() => savePath("/slots/a"), /LIVENYAN_SAVE_PATH_INVALID/);
  assert.throws(() => savePath("slots/../a"), /LIVENYAN_SAVE_PATH_INVALID/);
});

test("SaveStore suppresses progress/revision bump for boot-time auto-init slot writes", () => {
  const store = new SaveStore("sha256:boot");
  store.write("slots/gamesavedata150", new Uint8Array([1, 2, 3]), {allowProgress: false});
  assert.deepEqual(store.status(), {progress: false, revision: "0", changed: false});
  assert.deepEqual([...store.files.get("slots/gamesavedata150")], [1, 2, 3]);

  // Once the player interacts and saves, progress flips true and revision increments.
  store.write("slots/gamesavedata0", new Uint8Array([9, 8, 7]), {allowProgress: true});
  assert.deepEqual(store.status(), {progress: true, revision: "1", changed: true});
  const exported = store.export();
  store.acknowledge("1");

  // Relaunching from the restored snapshot and re-running boot auto-save does not mark changed.
  const restored = new SaveStore("sha256:boot", exported.snapshot);
  restored.write("slots/gamesavedata150", new Uint8Array([4, 5, 6]), {allowProgress: false});
  assert.deepEqual(restored.status(), {progress: true, revision: "0", changed: false});
});

test("SaveStore stages silent status writes without bumping revision while explicit flushes and slots sync", () => {
  assert.equal(isStatusSave(STATUS_SAVE_PATH), true);
  assert.equal(isStatusSave("slots/gamesavedata0"), false);

  const store = new SaveStore("sha256:status");
  store.write("slots/gamesavedata0", new Uint8Array([1, 2, 3]));
  const firstExport = store.export();
  assert.equal(firstExport.screenshotUnchanged, false);
  store.acknowledge(firstExport.revision);
  assert.deepEqual(store.status(), {progress: true, revision: "1", changed: false});

  // Staged global status write (triggerSync: false) updates files without background PUT churn.
  store.write(STATUS_SAVE_PATH, new Uint8Array([10, 20]), {triggerSync: false});
  assert.deepEqual(store.status(), {progress: true, revision: "1", changed: false});
  const stagedExport = store.export();
  const stagedEntry = stagedExport.snapshot.files.find((f) => f.path === STATUS_SAVE_PATH);
  assert.ok(stagedEntry);
  assert.equal(stagedEntry.data, btoa(String.fromCharCode(10, 20)));
  assert.equal(stagedExport.screenshotUnchanged, true);

  // Explicit global flush (pause/exit/export) bumps revision with screenshotUnchanged=true.
  store.write(STATUS_SAVE_PATH, new Uint8Array([10, 21]));
  assert.deepEqual(store.status(), {progress: true, revision: "2", changed: true});
  const globalExport = store.export();
  assert.equal(globalExport.screenshotUnchanged, true);
  store.acknowledge(globalExport.revision);
  assert.deepEqual(store.status(), {progress: true, revision: "2", changed: false});

  // Genuine slot save bumps both revision and slotRevision (screenshotUnchanged=false).
  store.write("slots/gamesavedata1", new Uint8Array([9, 9]));
  assert.deepEqual(store.status(), {progress: true, revision: "3", changed: true});
  assert.equal(store.export().screenshotUnchanged, false);
});
