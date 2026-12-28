// Retrom LiveNyan browser video playback & scene-layer bitmap capture (GPL-3.0-or-later).

export const DEFAULT_DERIVED_MEDIA_MANIFEST_PATH = ".retrom/media/livemaker/manifest.json";
export const DERIVED_MEDIA_DIR_PREFIX = ".retrom/media/livemaker/";
const DERIVED_MEDIA_MANIFEST_MAX_BYTES = 1024 * 1024;
const DERIVED_MEDIA_MANIFEST_CHUNK_BYTES = 1024 * 1024;
const DERIVED_MEDIA_CLIP_CHUNK_BYTES = 2 * 1024 * 1024;
const HEX_64_RE = /^[0-9a-f]{64}$/i;

function clamp01(value) {
  return Number.isFinite(value) ? Math.max(0, Math.min(1, value)) : 1;
}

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

export function normalizeDerivedMediaKey(value) {
  if (typeof value !== "string") return "";
  let s = value.trim().replaceAll("\\", "/");
  while (s.startsWith("./")) s = s.slice(2);
  return s.toLowerCase();
}

async function readExactChunks(path, sizeBytes, chunkBytes, readFile, failCode) {
  const chunks = [];
  let offset = 0;
  while (offset < sizeBytes) {
    const length = Math.min(chunkBytes, sizeBytes - offset);
    const chunk = await readFile(path, offset, length);
    if (!chunk || chunk.length !== length) throw new Error(failCode);
    chunks.push(chunk instanceof Uint8Array ? chunk : new Uint8Array(chunk));
    offset += length;
  }
  return chunks;
}

function concatChunks(chunks, totalBytes) {
  if (chunks.length === 1 && chunks[0].byteLength === totalBytes) {
    return chunks[0];
  }
  const out = new Uint8Array(totalBytes);
  let offset = 0;
  for (const chunk of chunks) {
    out.set(chunk, offset);
    offset += chunk.byteLength;
  }
  return out;
}

async function defaultSha256Hex(chunks, totalBytes) {
  const subtle = globalThis.crypto?.subtle;
  if (!subtle || typeof subtle.digest !== "function") return null;
  const bytes = concatChunks(chunks, totalBytes);
  const digest = await subtle.digest("SHA-256", bytes);
  const view = new Uint8Array(digest);
  let hex = "";
  for (let i = 0; i < view.length; i++) {
    hex += view[i].toString(16).padStart(2, "0");
  }
  return hex;
}

export async function loadDerivedVideoManifest(files, readFile, manifestPath) {
  const rawPath =
    manifestPath == null || manifestPath === ""
      ? DEFAULT_DERIVED_MEDIA_MANIFEST_PATH
      : normalizeSafeRelativePath(manifestPath, "LIVENYAN_DERIVED_MEDIA_MANIFEST_INVALID");
  if (!Array.isArray(files) || !files.length) return null;

  const filesByLowerPath = new Map();
  for (const entry of files) {
    if (!entry || typeof entry.path !== "string") continue;
    filesByLowerPath.set(entry.path.replaceAll("\\", "/").toLowerCase(), entry);
  }

  const manifestFile = filesByLowerPath.get(rawPath.toLowerCase());
  if (!manifestFile) return null;

  if (
    !Number.isSafeInteger(manifestFile.sizeBytes) ||
    manifestFile.sizeBytes <= 0 ||
    manifestFile.sizeBytes > DERIVED_MEDIA_MANIFEST_MAX_BYTES
  ) {
    throw new Error("LIVENYAN_DERIVED_MEDIA_MANIFEST_INVALID");
  }

  const manifestChunks = await readExactChunks(
    manifestFile.path,
    manifestFile.sizeBytes,
    DERIVED_MEDIA_MANIFEST_CHUNK_BYTES,
    readFile,
    "LIVENYAN_DERIVED_MEDIA_MANIFEST_READ_FAILED",
  );
  const manifestBytes = concatChunks(manifestChunks, manifestFile.sizeBytes);

  let parsed;
  try {
    const text = new TextDecoder("utf-8", {fatal: true}).decode(manifestBytes);
    parsed = JSON.parse(text);
  } catch {
    throw new Error("LIVENYAN_DERIVED_MEDIA_MANIFEST_INVALID");
  }

  if (
    !parsed ||
    typeof parsed !== "object" ||
    Array.isArray(parsed) ||
    parsed.kind !== "LIVEMAKER_DERIVED_MEDIA" ||
    parsed.schemaVersion !== 1 ||
    typeof parsed.sourceIdentity !== "string" ||
    !HEX_64_RE.test(parsed.sourceIdentity) ||
    !Array.isArray(parsed.records)
  ) {
    throw new Error("LIVENYAN_DERIVED_MEDIA_MANIFEST_INVALID");
  }

  const seenKeys = new Set();
  const records = [];
  for (const record of parsed.records) {
    if (!record || typeof record !== "object" || Array.isArray(record)) {
      throw new Error("LIVENYAN_DERIVED_MEDIA_MANIFEST_INVALID");
    }
    const key = normalizeDerivedMediaKey(record.key);
    if (!key || seenKeys.has(key)) {
      throw new Error("LIVENYAN_DERIVED_MEDIA_MANIFEST_INVALID");
    }
    seenKeys.add(key);

    const output = normalizeSafeRelativePath(
      record.output,
      "LIVENYAN_DERIVED_MEDIA_MANIFEST_INVALID",
    );
    const outputLower = output.toLowerCase();
    if (!outputLower.startsWith(DERIVED_MEDIA_DIR_PREFIX) || !outputLower.endsWith(".mp4")) {
      throw new Error("LIVENYAN_DERIVED_MEDIA_MANIFEST_INVALID");
    }
    if (
      record.mime !== "video/mp4" ||
      !Number.isSafeInteger(record.width) ||
      record.width <= 0 ||
      !Number.isSafeInteger(record.height) ||
      record.height <= 0 ||
      !Number.isSafeInteger(record.durationMs) ||
      record.durationMs < 0 ||
      typeof record.hasAudio !== "boolean" ||
      !Number.isSafeInteger(record.sizeBytes) ||
      record.sizeBytes <= 0 ||
      typeof record.sha256 !== "string" ||
      !HEX_64_RE.test(record.sha256)
    ) {
      throw new Error("LIVENYAN_DERIVED_MEDIA_MANIFEST_INVALID");
    }

    const fileEntry = filesByLowerPath.get(outputLower);
    if (!fileEntry || fileEntry.sizeBytes !== record.sizeBytes) {
      throw new Error("LIVENYAN_DERIVED_MEDIA_CLIP_MISSING");
    }

    records.push({
      key,
      output,
      filePath: fileEntry.path,
      mime: record.mime,
      width: record.width,
      height: record.height,
      durationMs: record.durationMs,
      hasAudio: record.hasAudio,
      sizeBytes: record.sizeBytes,
      sha256: record.sha256.toLowerCase(),
    });
  }

  return {
    sourceIdentity: parsed.sourceIdentity.toLowerCase(),
    records,
  };
}

export function createVideoManager({
  records = [],
  readFile,
  onFrame,
  onEnded,
  onError,
  createVideoElement = () => document.createElement("video"),
  mountContainer = () => (typeof document !== "undefined" ? document.body : null),
  createBitmap = (video) => globalThis.createImageBitmap(video),
  createObjectURL = (blob) => URL.createObjectURL(blob),
  revokeObjectURL = (url) => URL.revokeObjectURL(url),
  sha256Hex = defaultSha256Hex,
  rAF = (fn) => globalThis.requestAnimationFrame(fn),
  cancelRAF = (handle) => globalThis.cancelAnimationFrame(handle),
} = {}) {
  const recordsByOutput = new Map();
  for (const record of records) {
    recordsByOutput.set(record.output.toLowerCase(), record);
  }

  const players = new Map();
  const urlCache = new Map();
  const createdUrls = new Set();

  let masterVolume = 1;
  let hostPaused = false;
  let userUnlocked = false;
  let closed = false;

  const getOrLoadClipURL = (output) => {
    const key = output.toLowerCase();
    const cached = urlCache.get(key);
    if (cached) return cached;

    const record = recordsByOutput.get(key);
    if (!record) {
      return Promise.reject(new Error(`LIVENYAN_DERIVED_MEDIA_UNKNOWN:${output}`));
    }

    const promise = (async () => {
      const chunks = await readExactChunks(
        record.filePath ?? record.output,
        record.sizeBytes,
        DERIVED_MEDIA_CLIP_CHUNK_BYTES,
        readFile,
        "LIVENYAN_DERIVED_MEDIA_CLIP_READ_FAILED",
      );
      if (closed) return null;

      if (typeof sha256Hex === "function") {
        const digest = await sha256Hex(chunks, record.sizeBytes);
        if (digest != null && digest.toLowerCase() !== record.sha256.toLowerCase()) {
          throw new Error("LIVENYAN_DERIVED_MEDIA_CLIP_HASH_MISMATCH");
        }
      }
      if (closed) return null;

      const blob = new Blob(chunks, {type: record.mime || "video/mp4"});
      const url = createObjectURL(blob);
      if (closed) {
        try {
          revokeObjectURL(url);
        } catch {}
        return null;
      }
      createdUrls.add(url);
      return url;
    })().catch((error) => {
      urlCache.delete(key);
      throw error;
    });

    urlCache.set(key, promise);
    return promise;
  };

  const applyVolume = (entry) => {
    const effective = clamp01(entry.volume * masterVolume);
    try {
      entry.video.volume = effective;
    } catch {}
  };

  const stopCaptureLoop = (entry) => {
    if (entry.rvfcHandle != null) {
      try {
        entry.video.cancelVideoFrameCallback?.(entry.rvfcHandle);
      } catch {}
      entry.rvfcHandle = null;
    }
    if (entry.rafHandle != null) {
      try {
        cancelRAF(entry.rafHandle);
      } catch {}
      entry.rafHandle = null;
    }
  };

  const captureFrame = (entry) => {
    if (
      closed ||
      entry.disposed ||
      entry.captureInFlight ||
      entry.video.readyState < 2 ||
      !(entry.video.videoWidth > 0) ||
      !(entry.video.videoHeight > 0)
    ) {
      return;
    }
    entry.captureInFlight = true;
    let pending;
    try {
      pending = Promise.resolve(createBitmap(entry.video));
    } catch {
      entry.captureInFlight = false;
      return;
    }
    pending
      .then((bitmap) => {
        if (!bitmap) return;
        if (closed || entry.disposed) {
          bitmap.close?.();
          return;
        }
        onFrame?.(entry.id, bitmap);
      })
      .catch(() => {})
      .finally(() => {
        entry.captureInFlight = false;
      });
  };

  const startCaptureLoop = (entry) => {
    stopCaptureLoop(entry);
    if (closed || entry.disposed || entry.ended) return;

    if (typeof entry.video.requestVideoFrameCallback === "function") {
      const onVideoFrame = () => {
        entry.rvfcHandle = null;
        if (closed || entry.disposed || entry.ended) return;
        captureFrame(entry);
        entry.rvfcHandle = entry.video.requestVideoFrameCallback(onVideoFrame);
      };
      entry.rvfcHandle = entry.video.requestVideoFrameCallback(onVideoFrame);
    } else if (typeof rAF === "function") {
      const onRaf = () => {
        entry.rafHandle = null;
        if (closed || entry.disposed || entry.ended) return;
        if (
          entry.video.readyState >= 2 &&
          entry.video.currentTime !== entry.lastCapturedTime
        ) {
          entry.lastCapturedTime = entry.video.currentTime;
          captureFrame(entry);
        }
        entry.rafHandle = rAF(onRaf);
      };
      entry.rafHandle = rAF(onRaf);
    }
  };

  const finishEntry = (entry, error) => {
    if (entry.disposed || entry.ended) return;
    entry.ended = true;
    stopCaptureLoop(entry);
    if (error) onError?.(error);
    if (!closed) onEnded?.(entry.id);
  };

  const startPlayWithFallback = async (entry) => {
    if (closed || entry.disposed || entry.ended || entry.vmPaused || hostPaused) return;
    try {
      await entry.video.play();
    } catch (error) {
      if (closed || entry.disposed || entry.ended || entry.vmPaused || hostPaused) return;
      if (error?.name === "AbortError") return;
      if (error?.name === "NotAllowedError" && !entry.video.muted) {
        entry.video.muted = true;
        entry.needsUnmute = entry.hasAudio;
        try {
          await entry.video.play();
          return;
        } catch (retryError) {
          if (closed || entry.disposed || entry.ended || entry.vmPaused || hostPaused) return;
          if (retryError?.name === "AbortError") return;
          finishEntry(entry, retryError);
          return;
        }
      }
      finishEntry(entry, error);
    }
  };

  const syncPlayState = (entry) => {
    if (closed || entry.disposed || entry.ended || !entry.srcAttached) return;
    if (entry.vmPaused || hostPaused) {
      try {
        entry.video.pause();
      } catch {}
    } else {
      void startPlayWithFallback(entry);
    }
  };

  const disposePlayer = (id) => {
    const entry = players.get(id);
    if (!entry) return;
    players.delete(id);
    entry.disposed = true;
    stopCaptureLoop(entry);
    entry.video.removeEventListener?.("loadeddata", entry.onLoadedData);
    entry.video.removeEventListener?.("ended", entry.onVideoEnded);
    entry.video.removeEventListener?.("error", entry.onVideoError);
    try {
      entry.video.pause();
    } catch {}
    try {
      entry.video.removeAttribute?.("src");
      entry.video.src = "";
      entry.video.load?.();
    } catch {}
    try {
      if (typeof entry.video.remove === "function") entry.video.remove();
      else entry.video.parentNode?.removeChild?.(entry.video);
    } catch {}
  };

  const startPlayer = (cmd) => {
    disposePlayer(cmd.id);
    if (closed) return;

    const record = recordsByOutput.get(String(cmd.output || "").toLowerCase());
    if (!record) {
      onError?.(new Error(`LIVENYAN_DERIVED_MEDIA_UNKNOWN:${cmd.output}`));
      onEnded?.(cmd.id);
      return;
    }

    const video = createVideoElement();
    video.playsInline = true;
    video.preload = "auto";
    video.loop = Boolean(cmd.repeat);
    video.muted = !record.hasAudio;
    video.crossOrigin = "anonymous";
    video.tabIndex = -1;
    video.setAttribute?.("aria-hidden", "true");
    if (video.style) {
      video.style.position = "fixed";
      video.style.left = "0px";
      video.style.top = "0px";
      video.style.width = "1px";
      video.style.height = "1px";
      video.style.opacity = "0.001";
      video.style.pointerEvents = "none";
      video.style.zIndex = "-1";
    }
    const container = typeof mountContainer === "function" ? mountContainer() : mountContainer;
    if (container && typeof container.appendChild === "function") {
      try {
        container.appendChild(video);
      } catch {}
    }

    const entry = {
      id: cmd.id,
      output: record.output,
      hasAudio: record.hasAudio,
      video,
      vmPaused: Boolean(cmd.paused),
      volume: clamp01(cmd.volume),
      repeat: Boolean(cmd.repeat),
      needsUnmute: false,
      srcAttached: false,
      ended: false,
      disposed: false,
      captureInFlight: false,
      lastCapturedTime: -1,
      rvfcHandle: null,
      rafHandle: null,
      onLoadedData: null,
      onVideoEnded: null,
      onVideoError: null,
    };

    applyVolume(entry);

    entry.onLoadedData = () => {
      if (closed || entry.disposed) return;
      entry.lastCapturedTime = entry.video.currentTime;
      captureFrame(entry);
    };
    entry.onVideoEnded = () => {
      if (closed || entry.disposed || entry.repeat) return;
      captureFrame(entry);
      finishEntry(entry, null);
    };
    entry.onVideoError = () => {
      if (closed || entry.disposed) return;
      const mediaError = entry.video.error;
      const details = [];
      if (mediaError?.code != null) details.push(`code=${mediaError.code}`);
      if (mediaError?.message) details.push(`message=${mediaError.message}`);
      const suffix = details.length > 0 ? ` (${details.join(", ")})` : "";
      finishEntry(entry, new Error(`LIVENYAN_VIDEO_DECODE_ERROR:${entry.output}${suffix}`));
    };

    video.addEventListener("loadeddata", entry.onLoadedData);
    video.addEventListener("ended", entry.onVideoEnded);
    video.addEventListener("error", entry.onVideoError);
    players.set(cmd.id, entry);

    void getOrLoadClipURL(record.output)
      .then((url) => {
        if (!url || closed || entry.disposed) return;
        entry.srcAttached = true;
        entry.video.src = url;
        startCaptureLoop(entry);
        if (!entry.vmPaused && !hostPaused) {
          void startPlayWithFallback(entry);
        }
      })
      .catch((error) => {
        if (!entry.disposed) finishEntry(entry, error);
      });
  };

  return {
    handleCommand(cmd) {
      if (closed || !cmd) return;
      switch (cmd.type) {
        case "play":
          startPlayer(cmd);
          break;
        case "stop":
          disposePlayer(cmd.id);
          break;
        case "stopAll":
          for (const id of [...players.keys()]) disposePlayer(id);
          break;
        case "pause": {
          const entry = players.get(cmd.id);
          if (entry) {
            entry.vmPaused = Boolean(cmd.paused);
            syncPlayState(entry);
          }
          break;
        }
        case "volume": {
          const entry = players.get(cmd.id);
          if (entry) {
            entry.volume = clamp01(cmd.volume);
            applyVolume(entry);
          }
          break;
        }
        case "repeat": {
          const entry = players.get(cmd.id);
          if (entry) {
            entry.repeat = Boolean(cmd.repeat);
            entry.video.loop = entry.repeat;
          }
          break;
        }
      }
    },
    unlock() {
      if (closed) return;
      userUnlocked = true;
      for (const entry of players.values()) {
        if (entry.disposed || entry.ended) continue;
        if (entry.needsUnmute) {
          entry.needsUnmute = false;
          entry.video.muted = false;
          applyVolume(entry);
        }
      }
    },
    setHostPaused(paused) {
      hostPaused = Boolean(paused);
      for (const entry of players.values()) {
        syncPlayState(entry);
      }
    },
    setMasterVolume(value) {
      masterVolume = clamp01(value);
      for (const entry of players.values()) {
        applyVolume(entry);
      }
    },
    activeCount: () => players.size,
    isUserUnlocked: () => userUnlocked,
    close() {
      if (closed) return;
      closed = true;
      for (const id of [...players.keys()]) disposePlayer(id);
      for (const url of createdUrls) {
        try {
          revokeObjectURL(url);
        } catch {}
      }
      createdUrls.clear();
      urlCache.clear();
    },
  };
}
