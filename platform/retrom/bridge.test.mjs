import test from "node:test";
import assert from "node:assert/strict";
import {abi, create} from "./bridge.mjs";

test("bridge exports fixed ABI and registers globalThis.retromLivenyan", () => {
  assert.equal(abi, "livenyan-host-v1");
  assert.equal(typeof create, "function");
  assert.equal(globalThis.retromLivenyan?.abi, "livenyan-host-v1");
  assert.equal(globalThis.retromLivenyan?.create, create);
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
