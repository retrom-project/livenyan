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
