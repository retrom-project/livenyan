import test from "node:test";
import assert from "node:assert/strict";
import {readFile} from "node:fs/promises";
import vm from "node:vm";
import {abi, create, normalizeSoundfont, normalizeTextHook} from "./bridge.mjs";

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
    await globalThis.onmessage({
      data: {type: "soundfont", buffer: null, id: 1},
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
  assert.match(src, /takeSoundfontRequest/);
  assert.match(src, /setSoundfont/);
  assert.match(src, /need-soundfont/);
});

test("normalizeSoundfont accepts null/empty/Uint8Array/ArrayBuffer/cross-realm and rejects invalid inputs", () => {
  assert.equal(normalizeSoundfont(undefined), null);
  assert.equal(normalizeSoundfont(null), null);
  assert.equal(normalizeSoundfont(new Uint8Array(0)), null);
  assert.equal(normalizeSoundfont(new ArrayBuffer(0)), null);

  const src = new Uint8Array([0x52, 0x49, 0x46, 0x46, 1, 2, 3, 4]);
  const fromView = normalizeSoundfont(src);
  assert.ok(fromView instanceof ArrayBuffer);
  assert.notEqual(fromView, src.buffer);
  assert.deepEqual(Array.from(new Uint8Array(fromView)), Array.from(src));

  const fromBuf = normalizeSoundfont(src.buffer);
  assert.ok(fromBuf instanceof ArrayBuffer);
  assert.notEqual(fromBuf, src.buffer);
  assert.deepEqual(Array.from(new Uint8Array(fromBuf)), Array.from(src));

  const foreign = vm.runInNewContext("new Uint8Array([0x52, 0x49, 0x46, 0x46])");
  const out = normalizeSoundfont(foreign);
  assert.ok(out instanceof ArrayBuffer);
  assert.deepEqual(Array.from(new Uint8Array(out)), [0x52, 0x49, 0x46, 0x46]);

  for (const invalid of ["sf2", 42, {bytes: [1]}, [1, 2, 3]]) {
    assert.throws(() => normalizeSoundfont(invalid), /LIVENYAN_SOUNDFONT_INVALID/);
  }
});

test("bridge loads soundfont strictly lazily on need-soundfont and degrades gracefully on missing/failing loader", async () => {
  const prevIso = globalThis.crossOriginIsolated;
  const prevWorker = globalThis.Worker;
  const prevFetch = globalThis.fetch;
  const prevAudioCtx = globalThis.AudioContext;
  const prevAudioNode = globalThis.AudioWorkletNode;
  const prevWindow = globalThis.window;
  const prevWarn = console.warn;

  const posted = [];
  let activeWorker = null;
  const warnings = [];

  globalThis.crossOriginIsolated = true;
  globalThis.window = {addEventListener() {}, removeEventListener() {}};
  globalThis.fetch = async () => ({ok: true, arrayBuffer: async () => new ArrayBuffer(8)});
  console.warn = (...args) => warnings.push(args.join(" "));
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
        postMessage(msg) { msg?.port?.close?.(); },
        close() {},
      };
      this.parameters = new Map();
    }
    connect() {}
    disconnect() {}
  };
  globalThis.Worker = class {
    constructor() {
      activeWorker = this;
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
    onFailure: () => { throw new Error("unexpected onFailure"); },
    ...extra,
  });

  const flushMicrotasks = () => new Promise((resolve) => setTimeout(resolve, 10));

  try {
    // 1. Lazy: 0 loadSoundfont calls until worker posts need-soundfont; then transfers ArrayBuffer once.
    let loadCalls = 0;
    const sf2Payload = new Uint8Array([0x52, 0x49, 0x46, 0x46, 9, 8, 7, 6]);
    const session1 = await create(
      makeOptions({
        loadSoundfont: async () => {
          loadCalls += 1;
          return sf2Payload;
        },
      }),
    );
    assert.equal(loadCalls, 0, "loadSoundfont must NOT be called before need-soundfont");

    activeWorker.onmessage({data: {type: "need-soundfont"}});
    activeWorker.onmessage({data: {type: "need-soundfont"}}); // duplicate must be ignored
    await flushMicrotasks();
    assert.equal(loadCalls, 1);
    const sfMsgs1 = posted.filter((p) => p.message.type === "soundfont");
    assert.equal(sfMsgs1.length, 1);
    assert.ok(sfMsgs1[0].message.buffer instanceof ArrayBuffer);
    assert.ok(sfMsgs1[0].transfer.includes(sfMsgs1[0].message.buffer));
    assert.deepEqual(Array.from(new Uint8Array(sfMsgs1[0].message.buffer)), Array.from(sf2Payload));
    await session1.close();

    // 2. Failing loadSoundfont warns once, posts buffer: null, and does NOT call onFailure.
    posted.length = 0;
    warnings.length = 0;
    let failed = false;
    const session2 = await create(
      makeOptions({
        onFailure: () => { failed = true; },
        loadSoundfont: async () => {
          throw new Error("NETWORK_DOWN");
        },
      }),
    );
    activeWorker.onmessage({data: {type: "need-soundfont"}});
    await flushMicrotasks();
    assert.equal(failed, false, "soundfont failure must never crash the session");
    assert.equal(warnings.length, 1);
    const sfMsgs2 = posted.filter((p) => p.message.type === "soundfont");
    assert.equal(sfMsgs2.length, 1);
    assert.equal(sfMsgs2[0].message.buffer, null);
    await session2.close();

    // 3. Missing loadSoundfont posts buffer: null cleanly without failing.
    posted.length = 0;
    const session3 = await create(makeOptions({onFailure: () => { failed = true; }}));
    activeWorker.onmessage({data: {type: "need-soundfont"}});
    await flushMicrotasks();
    assert.equal(failed, false);
    const sfMsgs3 = posted.filter((p) => p.message.type === "soundfont");
    assert.equal(sfMsgs3.length, 1);
    assert.equal(sfMsgs3[0].message.buffer, null);
    await session3.close();
  } finally {
    globalThis.crossOriginIsolated = prevIso;
    globalThis.Worker = prevWorker;
    globalThis.fetch = prevFetch;
    globalThis.AudioContext = prevAudioCtx;
    globalThis.AudioWorkletNode = prevAudioNode;
    globalThis.window = prevWindow;
    console.warn = prevWarn;
  }
});
