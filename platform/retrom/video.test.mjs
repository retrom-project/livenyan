import test from "node:test";
import assert from "node:assert/strict";
import crypto from "node:crypto";
import {
  DEFAULT_DERIVED_MEDIA_MANIFEST_PATH,
  createVideoManager,
  loadDerivedVideoManifest,
} from "./video.mjs";

const SRC_ID = "a".repeat(64);
const sha256 = (bytes) => crypto.createHash("sha256").update(bytes).digest("hex");

function makeMemoryReader(map) {
  return async (path, offset, length) => {
    const buf = map.get(path);
    if (!buf) throw new Error(`missing:${path}`);
    return buf.subarray(offset, offset + length);
  };
}

function makeFakeVideo({playImpl} = {}) {
  const listeners = new Map();
  let rvfcNextId = 1;
  const rvfcCallbacks = new Map();
  const video = {
    playsInline: false,
    preload: "",
    loop: false,
    muted: false,
    volume: 1,
    crossOrigin: "",
    src: "",
    readyState: 4,
    videoWidth: 800,
    videoHeight: 600,
    currentTime: 0,
    playCalls: 0,
    pauseCalls: 0,
    loadCalls: 0,
    style: {},
    mounted: false,
    removed: false,
    setAttribute() {},
    remove() {
      video.mounted = false;
      video.removed = true;
    },
    addEventListener(type, fn) {
      if (!listeners.has(type)) listeners.set(type, new Set());
      listeners.get(type).add(fn);
    },
    removeEventListener(type, fn) {
      listeners.get(type)?.delete(fn);
    },
    emit(type) {
      for (const fn of [...(listeners.get(type) ?? [])]) fn();
    },
    removeAttribute(attr) {
      if (attr === "src") video.src = "";
    },
    load() {
      video.loadCalls++;
    },
    pause() {
      video.pauseCalls++;
    },
    play() {
      video.playCalls++;
      return playImpl ? playImpl(video) : Promise.resolve();
    },
    requestVideoFrameCallback(cb) {
      const id = rvfcNextId++;
      rvfcCallbacks.set(id, cb);
      return id;
    },
    cancelVideoFrameCallback(id) {
      rvfcCallbacks.delete(id);
    },
    fireVideoFrame() {
      const entries = [...rvfcCallbacks.entries()];
      rvfcCallbacks.clear();
      for (const [, cb] of entries) cb();
    },
    pendingRvfcCount() {
      return rvfcCallbacks.size;
    },
  };
  return video;
}

test("loadDerivedVideoManifest returns null when manifest is absent", async () => {
  const result = await loadDerivedVideoManifest(
    [{path: "game.exe", sizeBytes: 128}],
    async () => new Uint8Array(),
    DEFAULT_DERIVED_MEDIA_MANIFEST_PATH,
  );
  assert.equal(result, null);
});

test("loadDerivedVideoManifest parses valid manifest and rejects malformed/mismatched entries", async () => {
  const clipBytes = new Uint8Array([0, 1, 2, 3, 4, 5, 6, 7]);
  const clipHash = sha256(clipBytes);
  const clipPath = ".retrom/media/livemaker/clip-0001-a1b2c3d4e5f6.mp4";
  const manifestObj = {
    kind: "LIVEMAKER_DERIVED_MEDIA",
    schemaVersion: 1,
    sourceIdentity: SRC_ID,
    records: [
      {
        key: "MOVIE\\タイトル2.wmv",
        output: clipPath,
        mime: "video/mp4",
        width: 800,
        height: 600,
        durationMs: 12340,
        hasAudio: true,
        sourceSize: 1000,
        sizeBytes: clipBytes.byteLength,
        sha256: clipHash,
      },
    ],
  };
  const manifestBytes = new TextEncoder().encode(JSON.stringify(manifestObj));
  const files = [
    {path: DEFAULT_DERIVED_MEDIA_MANIFEST_PATH, sizeBytes: manifestBytes.byteLength},
    {path: clipPath, sizeBytes: clipBytes.byteLength},
  ];
  const reader = makeMemoryReader(
    new Map([
      [DEFAULT_DERIVED_MEDIA_MANIFEST_PATH, manifestBytes],
      [clipPath, clipBytes],
    ]),
  );

  const loaded = await loadDerivedVideoManifest(files, reader, DEFAULT_DERIVED_MEDIA_MANIFEST_PATH);
  assert.equal(loaded.records.length, 1);
  assert.equal(loaded.records[0].key, "movie/タイトル2.wmv");
  assert.equal(loaded.records[0].output, clipPath);
  assert.equal(loaded.records[0].width, 800);
  assert.equal(loaded.records[0].height, 600);

  // Missing clip -> fail closed.
  await assert.rejects(
    () => loadDerivedVideoManifest([files[0]], reader, DEFAULT_DERIVED_MEDIA_MANIFEST_PATH),
    /LIVENYAN_DERIVED_MEDIA_CLIP_MISSING/,
  );

  // Size mismatch -> fail closed.
  await assert.rejects(
    () =>
      loadDerivedVideoManifest(
        [files[0], {path: clipPath, sizeBytes: clipBytes.byteLength + 1}],
        reader,
        DEFAULT_DERIVED_MEDIA_MANIFEST_PATH,
      ),
    /LIVENYAN_DERIVED_MEDIA_CLIP_MISSING/,
  );

  // Path traversal outside .retrom/media/livemaker/ -> fail closed.
  const badManifest = new TextEncoder().encode(
    JSON.stringify({
      ...manifestObj,
      records: [{...manifestObj.records[0], output: "../escape.mp4"}],
    }),
  );
  await assert.rejects(
    () =>
      loadDerivedVideoManifest(
        [{path: DEFAULT_DERIVED_MEDIA_MANIFEST_PATH, sizeBytes: badManifest.byteLength}],
        makeMemoryReader(new Map([[DEFAULT_DERIVED_MEDIA_MANIFEST_PATH, badManifest]])),
        DEFAULT_DERIVED_MEDIA_MANIFEST_PATH,
      ),
    /LIVENYAN_DERIVED_MEDIA_MANIFEST_INVALID/,
  );
});

test("createVideoManager handles autoplay fallback, single-in-flight bitmaps, controls, and strict cleanup", async () => {
  const clipBytes = new Uint8Array([10, 20, 30, 40, 50, 60]);
  const clipHash = sha256(clipBytes);
  const clipPath = ".retrom/media/livemaker/clip-0001-deadbeef0001.mp4";

  const createdVideos = [];
  const frames = [];
  const ended = [];
  const errors = [];
  const createdUrls = [];
  const revokedUrls = [];
  const mounted = [];
  let resolveSlowBitmap;
  let bitmapCalls = 0;

  const manager = createVideoManager({
    records: [
      {
        key: "movie/logo.wmv",
        output: clipPath,
        filePath: clipPath,
        mime: "video/mp4",
        width: 800,
        height: 600,
        durationMs: 3000,
        hasAudio: true,
        sizeBytes: clipBytes.byteLength,
        sha256: clipHash,
      },
    ],
    readFile: makeMemoryReader(new Map([[clipPath, clipBytes]])),
    onFrame: (id, bitmap) => frames.push({id, bitmap}),
    onEnded: (id) => ended.push(id),
    onError: (err) => errors.push(err),
    mountContainer: () => ({
      appendChild(el) {
        el.mounted = true;
        mounted.push(el);
      },
    }),
    createVideoElement: () => {
      const video = makeFakeVideo({
        playImpl: (v) => {
          // Simulate browser autoplay block before user gesture when unmuted.
          if (!v.muted && v.playCalls === 1) {
            const err = new Error("autoplay blocked");
            err.name = "NotAllowedError";
            return Promise.reject(err);
          }
          return Promise.resolve();
        },
      });
      createdVideos.push(video);
      return video;
    },
    createBitmap: () => {
      bitmapCalls++;
      if (bitmapCalls === 1) {
        return new Promise((resolve) => {
          resolveSlowBitmap = resolve;
        });
      }
      return Promise.resolve({id: bitmapCalls, closed: false, close() { this.closed = true; }});
    },
    createObjectURL: () => {
      const url = `blob:test-${createdUrls.length + 1}`;
      createdUrls.push(url);
      return url;
    },
    revokeObjectURL: (url) => revokedUrls.push(url),
  });

  manager.handleCommand({
    type: "play",
    id: 7,
    output: clipPath,
    repeat: false,
    volume: 0.5,
    paused: false,
  });

  // Wait for async readFile + sha256 + play retry microtasks.
  await new Promise((r) => setTimeout(r, 20));

  assert.equal(createdVideos.length, 1);
  const v = createdVideos[0];
  assert.equal(v.src, "blob:test-1");
  assert.equal(v.muted, true, "NotAllowedError should fall back to muted playback");
  assert.equal(v.playCalls, 2);
  assert.equal(v.volume, 0.5);

  // User gesture unlocks muted audio and respects masterVolume.
  manager.setMasterVolume(0.4);
  manager.unlock();
  assert.equal(v.muted, false);
  assert.ok(Math.abs(v.volume - 0.2) < 1e-6);

  // Single-in-flight bitmap guard: two back-to-back rVFC frames only trigger ONE createBitmap while in flight.
  v.fireVideoFrame();
  v.fireVideoFrame();
  assert.equal(bitmapCalls, 1);
  const firstBitmap = {id: 1, closed: false, close() { this.closed = true; }};
  resolveSlowBitmap(firstBitmap);
  await new Promise((r) => setTimeout(r, 10));
  assert.equal(frames.length, 1);
  assert.equal(frames[0].id, 7);
  assert.equal(firstBitmap.closed, false);

  // Pause & resume via VM and host.
  manager.handleCommand({type: "pause", id: 7, paused: true});
  assert.equal(v.pauseCalls, 1);
  manager.setHostPaused(true);
  manager.handleCommand({type: "pause", id: 7, paused: false});
  // Still host-paused, so play shouldn't fire yet.
  assert.equal(v.playCalls, 2);
  manager.setHostPaused(false);
  await new Promise((r) => setTimeout(r, 10));
  assert.equal(v.playCalls, 3);

  // Ended event fires onEnded(7) and stops capture loop.
  v.emit("ended");
  assert.deepEqual(ended, [7]);
  assert.equal(v.pendingRvfcCount(), 0);

  // Close revokes all created object URLs, detaches video element, and resets video src.
  manager.close();
  assert.equal(manager.activeCount(), 0);
  assert.equal(v.src, "");
  assert.equal(mounted.length, 1);
  assert.equal(v.removed, true);
  assert.equal(v.style.zIndex, "-1");
  assert.deepEqual(revokedUrls, ["blob:test-1"]);
  assert.equal(errors.length, 0);
});

test("createVideoManager fails closed on clip SHA-256 mismatch and closes late bitmaps after stop", async () => {
  const clipBytes = new Uint8Array([1, 2, 3, 4]);
  const clipPath = ".retrom/media/livemaker/clip-0001-bad000000000.mp4";
  const errors = [];
  const ended = [];

  const badManager = createVideoManager({
    records: [
      {
        key: "movie/corrupt.wmv",
        output: clipPath,
        filePath: clipPath,
        mime: "video/mp4",
        width: 640,
        height: 480,
        durationMs: 1000,
        hasAudio: false,
        sizeBytes: clipBytes.byteLength,
        sha256: "0".repeat(64),
      },
    ],
    readFile: makeMemoryReader(new Map([[clipPath, clipBytes]])),
    onEnded: (id) => ended.push(id),
    onError: (err) => errors.push(err),
    createVideoElement: () => makeFakeVideo(),
    createObjectURL: () => "blob:never",
    revokeObjectURL: () => {},
  });

  badManager.handleCommand({
    type: "play",
    id: 3,
    output: clipPath,
    repeat: false,
    volume: 1,
    paused: false,
  });
  await new Promise((r) => setTimeout(r, 20));
  assert.equal(errors.length, 1);
  assert.match(String(errors[0]), /LIVENYAN_DERIVED_MEDIA_CLIP_HASH_MISMATCH/);
  assert.deepEqual(ended, [3]);
  badManager.close();

  // Late bitmap resolving after stop() must be closed immediately (zero leak).
  let resolveBitmap;
  const createdVideos = [];
  const lateFrames = [];
  const goodManager = createVideoManager({
    records: [
      {
        key: "movie/ok.wmv",
        output: clipPath,
        filePath: clipPath,
        mime: "video/mp4",
        width: 640,
        height: 480,
        durationMs: 1000,
        hasAudio: false,
        sizeBytes: clipBytes.byteLength,
        sha256: sha256(clipBytes),
      },
    ],
    readFile: makeMemoryReader(new Map([[clipPath, clipBytes]])),
    onFrame: (id, bm) => lateFrames.push({id, bm}),
    createVideoElement: () => {
      const v = makeFakeVideo();
      createdVideos.push(v);
      return v;
    },
    createBitmap: () =>
      new Promise((resolve) => {
        resolveBitmap = resolve;
      }),
    createObjectURL: () => "blob:ok-1",
    revokeObjectURL: () => {},
  });
  goodManager.handleCommand({
    type: "play",
    id: 9,
    output: clipPath,
    repeat: true,
    volume: 1,
    paused: false,
  });
  await new Promise((r) => setTimeout(r, 20));
  createdVideos[0].fireVideoFrame();
  goodManager.handleCommand({type: "stop", id: 9});
  const lateBitmap = {closed: false, close() { this.closed = true; }};
  resolveBitmap(lateBitmap);
  await new Promise((r) => setTimeout(r, 10));
  assert.equal(lateFrames.length, 0);
  assert.equal(lateBitmap.closed, true, "late bitmap after stop must be closed");
  goodManager.close();
});

test("createVideoManager includes video.error code and message in LIVENYAN_VIDEO_DECODE_ERROR", async () => {
  const clipBytes = new Uint8Array([1, 2, 3, 4]);
  const clipPath = ".retrom/media/livemaker/clip-0014-decodefail.mp4";
  const createdVideos = [];
  const errors = [];
  const ended = [];

  const manager = createVideoManager({
    records: [
      {
        key: "movie/logo.wmv",
        output: clipPath,
        filePath: clipPath,
        mime: "video/mp4",
        width: 960,
        height: 540,
        durationMs: 2000,
        hasAudio: true,
        sizeBytes: clipBytes.byteLength,
        sha256: sha256(clipBytes),
      },
    ],
    readFile: makeMemoryReader(new Map([[clipPath, clipBytes]])),
    onEnded: (id) => ended.push(id),
    onError: (err) => errors.push(err),
    createVideoElement: () => {
      const v = makeFakeVideo();
      createdVideos.push(v);
      return v;
    },
    createObjectURL: () => "blob:decode-err",
    revokeObjectURL: () => {},
  });

  manager.handleCommand({
    type: "play",
    id: 11,
    output: clipPath,
    repeat: false,
    volume: 1,
    paused: false,
  });
  await new Promise((r) => setTimeout(r, 20));
  createdVideos[0].error = {code: 3, message: "PIPELINE_ERROR_DECODE"};
  createdVideos[0].emit("error");

  assert.equal(errors.length, 1);
  assert.equal(
    errors[0].message,
    `LIVENYAN_VIDEO_DECODE_ERROR:${clipPath} (code=3, message=PIPELINE_ERROR_DECODE)`,
  );
  assert.deepEqual(ended, [11]);
  manager.close();
});
