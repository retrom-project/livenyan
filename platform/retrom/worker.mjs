// Retrom LiveNyan Web Worker (GPL-3.0-or-later).
// Bounded on-demand Range transport only; no downloader or resource cache.
import init, {WebEngine} from "../../build/retrom/pkg/livenyan_web.js";
import {SaveStore} from "./save-store.mjs";
import {createWorkerIoGuard} from "./io-guard.mjs";

const FRAME_MS = 1000 / 60;
let engine = null;
let canvas = null;
let detachContextListeners = null;
let store = null;
let state = null;
let data = null;
let ioGuard = null;
let stopped = false;
let paused = false;
let frames = 0;
let hasUserInput = false;
let soundfontRequested = false;
let request = 0;
let nextTick = 0;
let syncReaders = [];
const syncByFile = new Map();

const post = (value) => globalThis.postMessage(value);

function closeSyncReaders() {
  for (const reader of syncReaders) {
    try {
      reader.close();
    } catch {}
  }
  syncReaders = [];
  syncByFile.clear();
}

const MAX_SYNC_READ_BYTES = 4 * 1024 * 1024;

function tryReadDirect(direct, offset, out) {
  if (typeof direct.reader.tryReadInto !== "function") return null;
  if (out.length === 0) return 0;
  let copied = 0;
  while (copied < out.length) {
    const length = Math.min(out.length - copied, MAX_SYNC_READ_BYTES);
    const n = direct.reader.tryReadInto(
      direct.fileId,
      offset + copied,
      out.subarray(copied, copied + length),
    );
    if (n === null) return null;
    if (n !== length) throw new Error("LIVENYAN_READ_FAILED");
    copied += n;
  }
  return copied;
}

globalThis.livenyanReadAt = (id, offset, out) => {
  const direct = syncByFile.get(id);
  if (direct) {
    const hot = tryReadDirect(direct, offset, out);
    if (hot !== null) return hot;
    const readDirect = () => {
      let copied = 0;
      while (copied < out.length) {
        const length = Math.min(out.length - copied, MAX_SYNC_READ_BYTES);
        const n = direct.reader.readInto(
          direct.fileId,
          offset + copied,
          out.subarray(copied, copied + length),
        );
        if (n !== length) throw new Error("LIVENYAN_READ_FAILED");
        copied += n;
      }
      return copied;
    };
    return ioGuard ? ioGuard.withBlockingRead(readDirect) : readDirect();
  }
  const readFallback = () => {
    for (let copied = 0; copied < out.length;) {
      if (Atomics.load(state, 0) === -2) throw new Error("LIVENYAN_READ_ABORTED");
      const length = Math.min(out.length - copied, data.length);
      Atomics.store(state, 0, 1);
      post({type: "read", file: id, offset: offset + copied, length});
      while (Atomics.load(state, 0) === 1) Atomics.wait(state, 0, 1);
      if (Atomics.load(state, 0) !== 2 || Atomics.load(state, 1) !== length) {
        throw new Error("LIVENYAN_READ_FAILED");
      }
      out.set(data.subarray(0, length), copied);
      copied += length;
    }
    return out.length;
  };
  return ioGuard ? ioGuard.withBlockingRead(readFallback) : readFallback();
};

globalThis.livenyanSaveUserFile = (path, bytes) => {
  if (!store) return;
  store.write(path, bytes, {allowProgress: hasUserInput});
  post({type: "status", ...store.status(), frames});
};

function scheduleTick(now) {
  if (stopped || paused) return;
  const delay = Math.max(0, nextTick - now);
  request = setTimeout(() => tick(performance.now()), delay);
}

function flushVideoCommands() {
  if (stopped || !engine || typeof engine.takeVideoCommands !== "function") return;
  const commands = engine.takeVideoCommands();
  if (commands && commands.length > 0) {
    post({type: "video-commands", commands});
  }
}

function flushSoundfontRequest() {
  if (
    stopped ||
    soundfontRequested ||
    !engine ||
    typeof engine.takeSoundfontRequest !== "function"
  ) {
    return;
  }
  if (engine.takeSoundfontRequest()) {
    soundfontRequested = true;
    post({type: "need-soundfont"});
  }
}

function tick(now) {
  if (stopped || paused || !engine) return;
  if (!nextTick || now - nextTick > FRAME_MS * 4) nextTick = now + FRAME_MS;
  else nextTick += FRAME_MS;
  try {
    ioGuard.enterStep();
    let exited = false;
    try {
      exited = engine.step(ioGuard.virtualNow());
      flushVideoCommands();
      flushSoundfontRequest();
      const engineFrames = typeof engine.frames === "function" ? engine.frames() : 0;
      frames = engineFrames > frames ? engineFrames : frames + 1;
      post({type: "status", ...store.status(), frames});
    } finally {
      ioGuard.leaveStep();
    }
    if (exited || engine.exited()) {
      stopped = true;
      clearTimeout(request);
      ioGuard?.reset();
      closeSyncReaders();
      post({type: "video-commands", commands: [{type: "stopAll"}]});
      post({type: "exit"});
      return;
    }
  } catch (error) {
    fail(error);
    return;
  }
  const after = performance.now();
  if (after - nextTick > FRAME_MS * 4) nextTick = after + FRAME_MS;
  scheduleTick(after);
}

function fail(error) {
  stopped = true;
  clearTimeout(request);
  ioGuard?.reset();
  closeSyncReaders();
  post({type: "failure", error: String(error?.stack || error)});
}

async function attachSyncReaders(message) {
  if (!message.syncClientURL || !Array.isArray(message.syncGroups) || !message.syncGroups.length) {
    return;
  }
  const {createSyncGroupContentReader} = await import(/* @vite-ignore */ message.syncClientURL);
  const indexByPath = new Map(message.files.map((file, index) => [file.path, index]));
  for (const group of message.syncGroups) {
    const reader = createSyncGroupContentReader({
      files: group.files.map(({fileId, objectKey, sizeBytes}) => ({fileId, objectKey, sizeBytes})),
      port: group.port,
      buffer: group.buffer,
      sessionId: group.sessionId,
      channelId: group.channelId,
      epoch: group.epoch,
      l1BudgetBytes: group.l1BudgetBytes,
    });
    syncReaders.push(reader);
    for (const entry of group.files) {
      const index = indexByPath.get(entry.path);
      if (index !== undefined) syncByFile.set(index, {reader, fileId: entry.fileId});
    }
  }
}

function attachCanvasContextListeners(targetCanvas) {
  detachContextListeners?.();
  detachContextListeners = null;
  if (!targetCanvas || typeof targetCanvas.addEventListener !== "function") return;
  const onLost = (event) => {
    event?.preventDefault?.();
    if (!stopped && engine && typeof engine.handleContextLost === "function") {
      try {
        engine.handleContextLost();
      } catch (error) {
        console.warn("livenyan webglcontextlost:", error);
      }
    }
  };
  const onRestored = () => {
    if (!stopped && engine && typeof engine.handleContextRestored === "function") {
      try {
        engine.handleContextRestored();
      } catch (error) {
        fail(error);
      }
    }
  };
  targetCanvas.addEventListener("webglcontextlost", onLost);
  targetCanvas.addEventListener("webglcontextrestored", onRestored);
  detachContextListeners = () => {
    targetCanvas.removeEventListener?.("webglcontextlost", onLost);
    targetCanvas.removeEventListener?.("webglcontextrestored", onRestored);
  };
}

async function start(message) {
  state = new Int32Array(message.shared, 0, 4);
  data = new Uint8Array(message.shared, 16);
  ioGuard = createWorkerIoGuard(state);
  await Promise.all([init({module_or_path: message.wasmURL}), attachSyncReaders(message)]);
  store = new SaveStore(message.identity, message.restore);
  canvas = message.canvas;
  attachCanvasContextListeners(canvas);
  engine = new WebEngine(
    canvas,
    message.files.map((file) => [file.path, file.sizeBytes]),
    [...store.files],
    new Uint8Array(message.font),
    message.overlayFont ? new Uint8Array(message.overlayFont) : null,
    Array.isArray(message.overlayRoots) ? message.overlayRoots : [],
    message.textCodepage ? new Uint8Array(message.textCodepage) : null,
    message.textReplace ? new Uint8Array(message.textReplace) : null,
    message.textEncoding ?? "auto",
    message.sampleRate || 48000,
    Array.isArray(message.derivedVideos) ? message.derivedVideos : [],
    message.textHook ? new Uint8Array(message.textHook) : null,
  );
  const width = engine.width();
  const height = engine.height();
  post({type: "size", width, height});

  if (message.audioPort) {
    message.audioPort.onmessage = (event) => {
      if (stopped || !engine) return;
      try {
        const frameCount = Math.max(128, Math.min(8192, Number(event.data) || 2048));
        const chunk = new Float32Array(frameCount * 2);
        engine.renderAudio(chunk);
        message.audioPort.postMessage(chunk, [chunk.buffer]);
      } catch (error) {
        fail(error);
      }
    };
  }

  ioGuard.enterStep();
  let exited = false;
  try {
    exited = engine.step(ioGuard.virtualNow());
    flushVideoCommands();
    flushSoundfontRequest();
    frames = Math.max(frames + 1, engine.frames());
  } finally {
    ioGuard.leaveStep();
  }
  post({type: "started", ...store.status(), frames});
  if (exited || engine.exited()) {
    stopped = true;
    closeSyncReaders();
    post({type: "video-commands", commands: [{type: "stopAll"}]});
    post({type: "exit"});
    return;
  }
  nextTick = performance.now() + FRAME_MS;
  scheduleTick(performance.now());
}

const RPC_MESSAGE_TYPES = new Set(["pause", "resume", "export", "screenshot"]);

globalThis.onmessage = async (event) => {
  const message = event.data;
  const expectsResult =
    typeof message?.id === "number" && RPC_MESSAGE_TYPES.has(message?.type);
  try {
    if (message.type === "start") {
      await start(message);
      return;
    }
    let value;
    switch (message.type) {
      case "input":
        if (!stopped && engine) {
          const kind = message.values?.[0];
          const isRelease = kind === 3 || kind === 5 || kind === 7;
          if (!ioGuard?.isStaleEpoch(message.ioEpoch) || isRelease) {
            if (kind === 2 || kind === 4 || kind === 6) hasUserInput = true;
            engine.input(...message.values);
            flushVideoCommands();
            flushSoundfontRequest();
          }
        }
        break;
      case "soundfont":
        if (!stopped && engine && typeof engine.setSoundfont === "function") {
          const bytes = message.buffer ? new Uint8Array(message.buffer) : null;
          engine.setSoundfont(bytes);
        }
        break;
      case "video-frame":
        if (message.bitmap) {
          try {
            if (!stopped && engine && typeof engine.uploadVideoFrame === "function") {
              engine.uploadVideoFrame(message.videoId, message.bitmap);
            }
          } finally {
            message.bitmap.close?.();
          }
        }
        break;
      case "video-ended":
        if (!stopped && engine && typeof engine.notifyVideoEnded === "function") {
          engine.notifyVideoEnded(message.videoId);
          flushVideoCommands();
          flushSoundfontRequest();
        }
        break;
      case "pause":
        paused = true;
        nextTick = 0;
        clearTimeout(request);
        if (engine) engine.pause(true, ioGuard ? ioGuard.virtualNow() : performance.now());
        break;
      case "resume":
        if (!stopped && paused) {
          if (engine) engine.pause(false, ioGuard ? ioGuard.virtualNow() : performance.now());
          paused = false;
          nextTick = 0;
          tick(performance.now());
        }
        break;
      case "export":
        if (engine && typeof engine.flushStatus === "function") {
          engine.flushStatus();
        }
        value = store.export();
        break;
      case "acknowledge":
        store.acknowledge(message.revision);
        post({type: "status", ...store.status(), frames});
        break;
      case "screenshot":
        value = await canvas.convertToBlob({type: "image/png"});
        break;
      case "close":
        stopped = true;
        clearTimeout(request);
        ioGuard?.reset();
        detachContextListeners?.();
        detachContextListeners = null;
        closeSyncReaders();
        if (engine) {
          engine.dispose();
          engine.free();
          engine = null;
        }
        break;
      default:
        throw new Error("LIVENYAN_COMMAND_INVALID");
    }
    if (expectsResult) post({type: "result", id: message.id, value});
  } catch (error) {
    if (expectsResult) post({type: "result", id: message.id, error: String(error?.message || error)});
    else fail(error);
  }
};
