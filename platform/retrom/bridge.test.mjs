import test from "node:test";
import assert from "node:assert/strict";
import {readFile} from "node:fs/promises";
import vm from "node:vm";
import {abi, create, normalizeTextHook} from "./bridge.mjs";

test("bridge exports fixed ABI and registers globalThis.retromLivenyan", () => {
  assert.equal(abi, "livenyan-host-v1");
  assert.equal(typeof create, "function");
  assert.equal(typeof normalizeTextHook, "function");
  assert.equal(globalThis.retromLivenyan?.abi, "livenyan-host-v1");
  assert.equal(globalThis.retromLivenyan?.create, create);
});

test("normalizeTextHook handles null/empty/same-realm/cross-realm buffers and rejects invalid inputs", () => {
  assert.equal(normalizeTextHook(undefined), null);
  assert.equal(normalizeTextHook(null), null);
  assert.equal(normalizeTextHook(new Uint8Array(0)), null);
  assert.equal(normalizeTextHook(new ArrayBuffer(0)), null);

  const src = new Uint8Array([0x52, 0x54, 0x58, 0x54, 0x54, 0x48, 0x4b, 0x31]);
  const fromView = normalizeTextHook(src.subarray(0, 8));
  assert.ok(fromView instanceof ArrayBuffer);
  assert.notEqual(fromView, src.buffer);
  assert.deepEqual(Array.from(new Uint8Array(fromView)), Array.from(src));

  const fromBuf = normalizeTextHook(src.buffer);
  assert.ok(fromBuf instanceof ArrayBuffer);
  assert.notEqual(fromBuf, src.buffer);
  assert.deepEqual(Array.from(new Uint8Array(fromBuf)), Array.from(src));

  for (const expr of [
    "new Uint8Array([1, 2, 3, 4])",
    "new Uint8Array([5, 6, 7]).buffer",
  ]) {
    const foreign = vm.runInNewContext(expr);
    const out = normalizeTextHook(foreign);
    assert.ok(out instanceof ArrayBuffer);
    assert.ok(out.byteLength > 0);
  }

  for (const invalid of ["not-bytes", 42, {bytes: [1]}, [1, 2, 3], true]) {
    assert.throws(() => normalizeTextHook(invalid), /LIVENYAN_TEXT_HOOK_INVALID/);
  }
});

test("bridge forwards and transfers normalized textHook and rejects invalid textHook before Worker spawn", async () => {
  const prevIso = globalThis.crossOriginIsolated;
  const prevWorker = globalThis.Worker;
  const prevFetch = globalThis.fetch;
  const prevAudioCtx = globalThis.AudioContext;
  const prevAudioNode = globalThis.AudioWorkletNode;
  const prevWindow = globalThis.window;

  const posted = [];
  let workerSpawns = 0;

  globalThis.crossOriginIsolated = true;
  globalThis.window = {addEventListener() {}, removeEventListener() {}};
  globalThis.fetch = async () => ({ok: true, arrayBuffer: async () => new ArrayBuffer(8)});
  globalThis.AudioContext = class {
    constructor() {
      this.sampleRate = 48000;
      this.audioWorklet = {addModule: async () => {}};
      this.destination = {};
    }
    createGain() {
      return {gain: {value: 1}, connect() {}, disconnect() {}};
    }
    resume() { return Promise.resolve(); }
    suspend() { return Promise.resolve(); }
    close() { return Promise.resolve(); }
  };
  globalThis.AudioWorkletNode = class {
    constructor() {
      this.port = {
        postMessage(msg) {
          msg?.port?.close?.();
        },
        close() {},
      };
      this.parameters = new Map();
    }
    connect() {}
    disconnect() {}
  };
  globalThis.Worker = class {
    constructor() {
      workerSpawns += 1;
    }
    postMessage(message, transfer = []) {
      posted.push({message, transfer});
      if (message.type === "start") {
        queueMicrotask(() => {
          this.onmessage?.({
            data: {type: "started", frames: 1, progress: false, revision: "0", changed: false},
          });
        });
      }
    }
    terminate() {}
  };

  const makeOptions = (extra = {}) => ({
    canvas: {
      width: 800,
      height: 600,
      style: {},
      addEventListener() {},
      removeEventListener() {},
      getBoundingClientRect: () => ({left: 0, top: 0, width: 800, height: 600}),
      transferControlToOffscreen: () => ({}),
    },
    files: [],
    readFile: async () => new Uint8Array(),
    fontURL: "font.ttf",
    workerURL: "worker.mjs",
    audioWorkletURL: "audio-worklet.mjs",
    wasmURL: "livenyan_bg.wasm",
    identity: "test",
    restore: null,
    onFailure: () => {},
    ...extra,
  });

  try {
    // 1. Null / omitted / empty textHook -> posts null and omits null from transfer list.
    for (const raw of [undefined, null, new Uint8Array(0), new ArrayBuffer(0)]) {
      posted.length = 0;
      const session = await create(makeOptions({textHook: raw}));
      assert.equal(posted.length, 1);
      assert.equal(posted[0].message.type, "start");
      assert.equal(posted[0].message.textHook, null);
      assert.ok(!posted[0].transfer.includes(null));
      await session.close();
    }

    // 2. Same-realm & cross-realm buffers -> cloned, transferred, caller buffer intact.
    const callerU8 = new Uint8Array([0x52, 0x54, 0x58, 0x54, 0x54, 0x48, 0x4b, 0x31]);
    for (const raw of [
      callerU8,
      callerU8.buffer,
      vm.runInNewContext("new Uint8Array([0x52, 0x54, 0x58, 0x54, 0x54, 0x48, 0x4b, 0x31])"),
      vm.runInNewContext("new Uint8Array([0x52, 0x54, 0x58, 0x54, 0x54, 0x48, 0x4b, 0x31]).buffer"),
    ]) {
      posted.length = 0;
      const session = await create(makeOptions({textHook: raw}));
      const sent = posted[0].message.textHook;
      assert.ok(sent instanceof ArrayBuffer);
      assert.ok(posted[0].transfer.includes(sent));
      assert.deepEqual(Array.from(new Uint8Array(sent)), Array.from(callerU8));
      await session.close();
    }
    assert.equal(callerU8.byteLength, 8);

    // 3. Invalid textHook rejects BEFORE spawning Worker.
    const spawnsBefore = workerSpawns;
    for (const invalid of ["bad", 123, {bytes: [1]}, [1, 2]]) {
      await assert.rejects(
        () => create(makeOptions({textHook: invalid})),
        /LIVENYAN_TEXT_HOOK_INVALID/,
      );
      assert.equal(workerSpawns, spawnsBefore, "Worker must not spawn on invalid textHook");
    }
  } finally {
    globalThis.crossOriginIsolated = prevIso;
    globalThis.Worker = prevWorker;
    globalThis.fetch = prevFetch;
    globalThis.AudioContext = prevAudioCtx;
    globalThis.AudioWorkletNode = prevAudioNode;
    globalThis.window = prevWindow;
  }
});

test("bridge rejects invalid overlayRoots and textCodepagePath outside active overlayRoot", async () => {
  const prevIso = globalThis.crossOriginIsolated;
  const prevWorker = globalThis.Worker;
  const prevFetch = globalThis.fetch;
  globalThis.crossOriginIsolated = true;
  globalThis.Worker = class {
    terminate() {}
  };
  globalThis.fetch = async () => ({ok: true, arrayBuffer: async () => new ArrayBuffer(8)});
  try {
    const canvas = {width: 800, height: 600, style: {}, transferControlToOffscreen: () => ({})};
    await assert.rejects(
      () =>
        create({
          canvas,
          files: [],
          readFile: async () => new Uint8Array(),
          fontURL: "font.ttf",
          workerURL: "worker.mjs",
          overlayRoots: ["../escape"],
          onFailure: () => {},
        }),
      /LIVENYAN_OVERLAY_ROOT_INVALID/,
    );
    await assert.rejects(
      () =>
        create({
          canvas,
          files: [{path: ".retrom/patches/chs/metadata/text-codepage.bin", sizeBytes: 131072}],
          readFile: async () => new Uint8Array(131072),
          fontURL: "font.ttf",
          workerURL: "worker.mjs",
          overlayRoots: [],
          textCodepagePath: ".retrom/patches/chs/metadata/text-codepage.bin",
          onFailure: () => {},
        }),
      /LIVENYAN_TEXT_CODEPAGE_INVALID/,
    );
    await assert.rejects(
      () =>
        create({
          canvas,
          files: [{path: ".retrom/media/livemaker/manifest.json", sizeBytes: 16}],
          readFile: async () => new TextEncoder().encode('{"kind":"WRONG"}'),
          fontURL: "font.ttf",
          workerURL: "worker.mjs",
          derivedMediaManifestPath: ".retrom/media/livemaker/manifest.json",
          onFailure: () => {},
        }),
      /LIVENYAN_DERIVED_MEDIA_MANIFEST_INVALID/,
    );
  } finally {
    globalThis.crossOriginIsolated = prevIso;
    globalThis.Worker = prevWorker;
    globalThis.fetch = prevFetch;
  }
});

test("worker ignores fire-and-forget video messages without emitting RPC results", async () => {
  const prevPostMessage = globalThis.postMessage;
  const prevOnMessage = globalThis.onmessage;
  const posted = [];
  globalThis.postMessage = (message) => posted.push(message);
  try {
    await import(`./worker.mjs?test=${Date.now()}`);
    assert.equal(typeof globalThis.onmessage, "function");
    let closed = false;
    await globalThis.onmessage({
      data: {
        type: "video-frame",
        videoId: 1,
        id: 1,
        bitmap: {close: () => { closed = true; }},
      },
    });
    assert.equal(closed, true);
    await globalThis.onmessage({
      data: {type: "video-ended", videoId: 1, id: 1},
    });
    assert.deepEqual(
      posted.filter((m) => m.type === "result"),
      [],
    );
    await globalThis.onmessage({data: {type: "pause", id: 1}});
    const results = posted.filter((m) => m.type === "result");
    assert.equal(results.length, 1);
    assert.equal(results[0].id, 1);
    assert.equal(results[0].error, undefined);
  } finally {
    globalThis.postMessage = prevPostMessage;
    globalThis.onmessage = prevOnMessage;
  }
});

test("worker registers webglcontextlost (preventDefault) and webglcontextrestored listeners", async () => {
  const src = await readFile(new URL("./worker.mjs", import.meta.url), "utf8");
  assert.match(src, /addEventListener\("webglcontextlost"/);
  assert.match(src, /preventDefault/);
  assert.match(src, /handleContextLost/);
  assert.match(src, /addEventListener\("webglcontextrestored"/);
  assert.match(src, /handleContextRestored/);
});
