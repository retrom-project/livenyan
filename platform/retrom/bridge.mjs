// Retrom LiveNyan host bridge (GPL-3.0-or-later).
// All game bytes arrive through the host's bounded Range reader.
import {attachInput} from "./input.mjs";
import {openAudio} from "./audio.mjs";
import {createVideoManager, loadDerivedVideoManifest} from "./video.mjs";
import {createInputGate} from "./io-guard.mjs";

export const abi = "livenyan-host-v1";

export function normalizeTextHook(raw) {
  if (raw == null) return null;
  if (
    raw instanceof ArrayBuffer ||
    Object.prototype.toString.call(raw) === "[object ArrayBuffer]"
  ) {
    if (raw.byteLength === 0) return null;
    return new Uint8Array(raw).slice().buffer;
  }
  if (ArrayBuffer.isView(raw)) {
    if (raw.byteLength === 0) return null;
    return new Uint8Array(raw.buffer, raw.byteOffset, raw.byteLength).slice().buffer;
  }
  throw new Error("LIVENYAN_TEXT_HOOK_INVALID");
}

export function normalizeSoundfont(raw) {
  if (raw == null) return null;
  if (
    raw instanceof ArrayBuffer ||
    Object.prototype.toString.call(raw) === "[object ArrayBuffer]"
  ) {
    if (raw.byteLength === 0) return null;
    return new Uint8Array(raw).slice().buffer;
  }
  if (ArrayBuffer.isView(raw)) {
    if (raw.byteLength === 0) return null;
    return new Uint8Array(raw.buffer, raw.byteOffset, raw.byteLength).slice().buffer;
  }
  throw new Error("LIVENYAN_SOUNDFONT_INVALID");
}

const SYNC_GROUP_MAX_FILES = 128;
const SYNC_MAX_GROUPS = 4;
const FONT_CHUNK_BYTES = 1024 * 1024;
const TEXT_CODEPAGE_BYTES = 131072;
const TEXT_REPLACE_MAX_BYTES = 4 * 1024 * 1024;

function normalizeSafeRelativePath(value, code) {
  if (typeof value !== "string") throw new Error(code);
  const normalized = value.trim().replaceAll("\\", "/");
  if (
    !normalized ||
    normalized.startsWith("/") ||
    normalized.endsWith("/") ||
    normalized.includes("\0") ||
    normalized.includes(":")
  ) {
    throw new Error(code);
  }
  for (const part of normalized.split("/")) {
    if (!part || part === "." || part === "..") throw new Error(code);
  }
  return normalized;
}

function isRuntimeMetadataPath(path) {
  return path
    .replaceAll("\\", "/")
    .split("/")
    .some((part) => part.toLowerCase() === ".retrom");
}

function normalizeOverlayRoots(rawRoots) {
  if (rawRoots == null) return [];
  if (!Array.isArray(rawRoots)) throw new Error("LIVENYAN_OVERLAY_ROOT_INVALID");
  return rawRoots.map((root) => normalizeSafeRelativePath(root, "LIVENYAN_OVERLAY_ROOT_INVALID"));
}

function isUnderAnyOverlayRoot(path, overlayRoots) {
  if (!overlayRoots.length) return false;
  const normalized = path.replaceAll("\\", "/").toLowerCase();
  return overlayRoots.some((root) => normalized.startsWith(`${root.toLowerCase()}/`));
}

function syncPriority(path) {
  const lower = path.toLowerCase();
  const base = lower.slice(lower.lastIndexOf("/") + 1);
  if (base === "install.dat" || base === "install.exe" || base === "save.dat") return 5;
  if (
    base.endsWith(".ext") ||
    base.endsWith(".dat") ||
    /\.\d{3}$/.test(base) ||
    base.endsWith(".exe")
  ) {
    return 0;
  }
  if (
    base.endsWith(".lpb") ||
    base.endsWith(".lsb") ||
    base.endsWith(".lft") ||
    base.endsWith(".tsv") ||
    base.endsWith(".lpm") ||
    base.endsWith(".lcm")
  ) {
    return 1;
  }
  if (base.endsWith(".gal") || base.endsWith(".png") || base.endsWith(".jpg")) return 2;
  if (
    base.endsWith(".ogg") ||
    base.endsWith(".wav") ||
    base.endsWith(".mp3") ||
    base.endsWith(".mid") ||
    base.endsWith(".midi")
  ) {
    return 3;
  }
  return 4;
}

async function openDirectSyncGroups(options, files, overlayRoots) {
  if (
    !options.syncClientURL ||
    typeof options.openSyncGroup !== "function" ||
    !Array.isArray(files) ||
    !files.length
  ) {
    return {syncClientURL: undefined, syncGroups: []};
  }
  const seen = new Set();
  const candidates = files
    .filter((file) => {
      if (!file || !(file.sizeBytes > 0) || seen.has(file.path)) return false;
      if (isRuntimeMetadataPath(file.path) && !isUnderAnyOverlayRoot(file.path, overlayRoots)) {
        return false;
      }
      seen.add(file.path);
      return true;
    })
    .sort((a, b) => {
      const pa = syncPriority(a.path);
      const pb = syncPriority(b.path);
      if (pa !== pb) return pa - pb;
      return (b.sizeBytes || 0) - (a.sizeBytes || 0);
    });
  const syncGroups = [];
  let syncClientURL = options.syncClientURL;
  for (
    let offset = 0;
    offset < candidates.length && syncGroups.length < SYNC_MAX_GROUPS;
    offset += SYNC_GROUP_MAX_FILES
  ) {
    const chunk = candidates.slice(offset, offset + SYNC_GROUP_MAX_FILES).map((file) => file.path);
    const group = await options.openSyncGroup(chunk);
    if (group?.syncClientURL) syncClientURL = group.syncClientURL;
    syncGroups.push(group);
  }
  return {syncClientURL, syncGroups};
}

async function readExactFileBytes(file, readFile, readFailedCode) {
  const out = new Uint8Array(file.sizeBytes);
  for (let offset = 0; offset < file.sizeBytes;) {
    const length = Math.min(FONT_CHUNK_BYTES, file.sizeBytes - offset);
    const chunk = await readFile(file.path, offset, length);
    if (!chunk || chunk.length !== length) throw new Error(readFailedCode);
    out.set(chunk, offset);
    offset += length;
  }
  return out.buffer;
}

async function readOverlayFont(files, readFile, overlayFontPath) {
  if (overlayFontPath == null || overlayFontPath === "") return null;
  const normalized = normalizeSafeRelativePath(overlayFontPath, "LIVENYAN_OVERLAY_FONT_INVALID");
  const lower = normalized.toLowerCase();
  const file = files.find((entry) => entry && entry.path.replaceAll("\\", "/").toLowerCase() === lower);
  if (!file || !(file.sizeBytes > 0)) throw new Error("LIVENYAN_OVERLAY_FONT_NOT_FOUND");
  return readExactFileBytes(file, readFile, "LIVENYAN_OVERLAY_FONT_READ_FAILED");
}

async function readTextCodepage(files, readFile, textCodepagePath, overlayRoots) {
  if (textCodepagePath == null || textCodepagePath === "") return null;
  const normalized = normalizeSafeRelativePath(textCodepagePath, "LIVENYAN_TEXT_CODEPAGE_INVALID");
  if (!isUnderAnyOverlayRoot(normalized, overlayRoots)) {
    throw new Error("LIVENYAN_TEXT_CODEPAGE_INVALID");
  }
  const lower = normalized.toLowerCase();
  const file = files.find((entry) => entry && entry.path.replaceAll("\\", "/").toLowerCase() === lower);
  if (!file || file.sizeBytes !== TEXT_CODEPAGE_BYTES) {
    throw new Error("LIVENYAN_TEXT_CODEPAGE_INVALID");
  }
  return readExactFileBytes(file, readFile, "LIVENYAN_TEXT_CODEPAGE_READ_FAILED");
}

async function readOverlayTextReplace(files, readFile, overlayRoots) {
  for (const root of overlayRoots) {
    const target = `${root}/metadata/text-replace.json`.toLowerCase();
    const file = files.find((entry) => entry && entry.path.replaceAll("\\", "/").toLowerCase() === target);
    if (!file) continue;
    if (!(file.sizeBytes > 0) || file.sizeBytes > TEXT_REPLACE_MAX_BYTES) {
      throw new Error("LIVENYAN_TEXT_REPLACE_INVALID");
    }
    return readExactFileBytes(file, readFile, "LIVENYAN_TEXT_REPLACE_READ_FAILED");
  }
  return null;
}

export async function create(options) {
  const {canvas, files, readFile, onFailure, onExit, onSize} = options;
  if (!globalThis.crossOriginIsolated || typeof SharedArrayBuffer !== "function") {
    throw new Error("LIVENYAN_ISOLATION_REQUIRED");
  }
  const textHook = normalizeTextHook(options.textHook);
  const shared = new SharedArrayBuffer(16 + 1024 * 1024);
  const state = new Int32Array(shared, 0, 4);
  const data = new Uint8Array(shared, 16);
  let worker;
  let audio;
  let video;
  let disposeInput;
  let stopped = false;
  let readyState = false;
  let nextId = 0;
  let frames = 0;
  let closing;
  let soundfontHandled = false;
  let status = {progress: false, revision: "0", changed: false};
  let size = {width: canvas.width || 800, height: canvas.height || 600};
  let untransferredPorts = [];
  const pending = new Map();

  const command = (type, values = {}) =>
    new Promise((resolve, reject) => {
      if (stopped) {
        reject(new Error("LIVENYAN_STOPPED"));
        return;
      }
      const id = ++nextId;
      pending.set(id, {resolve, reject});
      worker.postMessage({type, id, ...values});
    });

  const notify = (type, values = {}) => {
    if (!stopped && (type !== "input" || readyState)) {
      worker.postMessage({type, ...values});
    }
  };

  const close = () =>
    (closing ??= (async () => {
      stopped = true;
      disposeInput?.();
      video?.close();
      for (const port of untransferredPorts) {
        try {
          port.close();
        } catch {}
      }
      untransferredPorts = [];
      Atomics.store(state, 0, -2);
      Atomics.notify(state, 0);
      worker?.terminate();
      for (const {reject} of pending.values()) reject(new Error("LIVENYAN_STOPPED"));
      pending.clear();
      await audio?.close();
    })());

  const failure = (error) => {
    if (!stopped) {
      onFailure(error);
      void close().catch(onFailure);
    }
  };

  try {
    worker = new Worker(options.workerURL, {type: "module", name: "Retrom LiveNyan"});
    worker.onerror = (event) => failure(new Error(event.message || "LIVENYAN_WORKER_ERROR"));

    const ready = new Promise((resolve, reject) => {
      pending.set(0, {resolve, reject});
      worker.onmessage = async (event) => {
        const message = event.data;
        if (stopped) return;
        if (message.type === "size") {
          size = {width: message.width, height: message.height};
          canvas.style.aspectRatio = `${message.width} / ${message.height}`;
          onSize?.(message.width, message.height);
        } else if (message.type === "read") {
          try {
            const file = files[message.file];
            if (
              !file ||
              !Number.isSafeInteger(message.offset) ||
              message.offset < 0 ||
              !Number.isSafeInteger(message.length) ||
              message.length < 1 ||
              message.length > data.length ||
              message.offset + message.length > file.sizeBytes
            ) {
              throw new Error("LIVENYAN_READ_INVALID");
            }
            const bytes = await readFile(file.path, message.offset, message.length);
            if (stopped || Atomics.load(state, 0) !== 1) return;
            if (bytes.length !== message.length) throw new Error("LIVENYAN_READ_LENGTH_MISMATCH");
            data.set(bytes);
            Atomics.store(state, 1, bytes.length);
            Atomics.store(state, 0, 2);
            Atomics.notify(state, 0);
          } catch (error) {
            Atomics.store(state, 0, -1);
            Atomics.notify(state, 0);
            failure(error);
          }
        } else if (message.type === "started" || message.type === "status") {
          frames = message.frames;
          status = {
            progress: message.progress,
            revision: message.revision,
            changed: message.changed,
          };
          if (message.type === "started") {
            pending.get(0)?.resolve();
            pending.delete(0);
          }
        } else if (message.type === "result") {
          const call = pending.get(message.id);
          pending.delete(message.id);
          if (message.error) call?.reject(new Error(message.error));
          else call?.resolve(message.value);
        } else if (message.type === "video-commands") {
          if (video && Array.isArray(message.commands)) {
            for (const cmd of message.commands) video.handleCommand(cmd);
          }
        } else if (message.type === "need-soundfont") {
          if (soundfontHandled) return;
          soundfontHandled = true;
          void (async () => {
            try {
              let raw = null;
              if (typeof options.loadSoundfont === "function") {
                raw = await options.loadSoundfont();
              } else if (typeof options.soundfontURL === "string" && options.soundfontURL) {
                const response = await fetch(options.soundfontURL);
                if (!response.ok) throw new Error("LIVENYAN_SOUNDFONT_LOAD_FAILED");
                raw = await response.arrayBuffer();
              }
              if (stopped) return;
              const buffer = normalizeSoundfont(raw);
              if (buffer) {
                worker.postMessage({type: "soundfont", buffer}, [buffer]);
              } else {
                worker.postMessage({type: "soundfont", buffer: null});
              }
            } catch (error) {
              if (stopped) return;
              console.warn("livenyan soundfont:", error);
              worker.postMessage({type: "soundfont", buffer: null});
            }
          })();
        } else if (message.type === "failure") {
          failure(new Error(message.error));
        } else if (message.type === "exit") {
          video?.handleCommand({type: "stopAll"});
          onExit?.();
        }
      };
    });
    void ready.catch(() => {});

    const overlayRoots = normalizeOverlayRoots(options.overlayRoots);
    const [font, overlayFont, textCodepage, textReplace, derivedMedia, directSync] =
      await Promise.all([
        fetch(options.fontURL).then((response) => {
          if (!response.ok) throw new Error("LIVENYAN_FONT_LOAD_FAILED");
          return response.arrayBuffer();
        }),
        readOverlayFont(files, readFile, options.overlayFontPath),
        readTextCodepage(files, readFile, options.textCodepagePath, overlayRoots),
        readOverlayTextReplace(files, readFile, overlayRoots),
        loadDerivedVideoManifest(files, readFile, options.derivedMediaManifestPath),
        openDirectSyncGroups(options, files, overlayRoots),
      ]);

    if (derivedMedia?.records.length) {
      video = createVideoManager({
        records: derivedMedia.records,
        readFile,
        onFrame: (videoId, bitmap) => {
          if (stopped) {
            bitmap.close?.();
            return;
          }
          worker.postMessage({type: "video-frame", videoId, bitmap}, [bitmap]);
        },
        onEnded: (videoId) => notify("video-ended", {videoId}),
        onError: (error) => {
          console.warn("livenyan video:", error);
        },
      });
    }

    untransferredPorts = directSync.syncGroups.map((group) => group.port).filter(Boolean);
    audio = await openAudio(options.audioWorkletURL);
    const inputGate = createInputGate(state);
    disposeInput = attachInput(
      canvas,
      (values) => notify("input", {values, ioEpoch: inputGate.epoch()}),
      () => {
        audio.resume().catch(failure);
        video?.unlock();
      },
      () => size,
      inputGate,
    );

    const offscreen = canvas.transferControlToOffscreen();
    const transfer = [
      offscreen,
      font,
      ...(overlayFont ? [overlayFont] : []),
      ...(textCodepage ? [textCodepage] : []),
      ...(textReplace ? [textReplace] : []),
      ...(textHook ? [textHook] : []),
      audio.port,
      ...untransferredPorts,
    ];
    untransferredPorts = [];

    worker.postMessage(
      {
        type: "start",
        files,
        canvas: offscreen,
        shared,
        wasmURL: options.wasmURL,
        identity: options.identity,
        restore: options.restore,
        textEncoding: options.textEncoding ?? "auto",
        overlayRoots,
        overlayFont,
        textCodepage,
        textReplace,
        textHook,
        derivedVideos: derivedMedia
          ? derivedMedia.records.map((r) => [
              r.key,
              r.output,
              r.width,
              r.height,
              r.durationMs,
              r.hasAudio,
            ])
          : [],
        syncClientURL: directSync.syncClientURL,
        syncGroups: directSync.syncGroups,
        font,
        sampleRate: audio.sampleRate,
        audioPort: audio.port,
      },
      transfer,
    );

    await ready;
    readyState = true;

    return {
      frames: () => frames,
      status: () => status,
      size: () => ({...size}),
      export: () => command("export"),
      acknowledge: (revision) => {
        if (status.revision === revision) status = {...status, changed: false};
        notify("acknowledge", {revision});
      },
      screenshot: () => command("screenshot"),
      pause: async () => {
        disposeInput.release();
        video?.setHostPaused(true);
        await command("pause");
        await audio.pause();
      },
      resume: async () => {
        await command("resume");
        await audio.resume();
        video?.setHostPaused(false);
      },
      volume: (value) => {
        audio.volume(value);
        video?.setMasterVolume(value);
      },
      close,
    };
  } catch (error) {
    await close();
    throw error;
  }
}

globalThis.retromLivenyan = Object.freeze({abi, create});
