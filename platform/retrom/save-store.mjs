// Retrom LiveNyan save store (GPL-3.0-or-later).
// Partitions gameplay save slots (`slots/*`) vs global settings/blobs (`global/*`).
export const maximum = 128 * 1024 * 1024;
export const SAVE_FORMAT = "livenyan-save-files";
export const STATUS_SAVE_PATH = "global/statussavedata";

export function isSlotSave(path) {
  return path.startsWith("slots/") && path.length > "slots/".length;
}

export function isStatusSave(path) {
  return path === STATUS_SAVE_PATH;
}

export function savePath(path) {
  if (
    typeof path !== "string" ||
    !path ||
    path.length > 4096 ||
    path !== path.toLowerCase() ||
    path.startsWith("/") ||
    path.endsWith("/") ||
    /[\\:\x00-\x1f]/.test(path) ||
    path.split("/").some((part) => !part || part === "." || part === "..")
  ) {
    throw new Error("LIVENYAN_SAVE_PATH_INVALID");
  }
  if (!path.startsWith("slots/") && !path.startsWith("global/")) {
    throw new Error("LIVENYAN_SAVE_PATH_INVALID");
  }
  return path;
}

function toBase64(bytes) {
  let value = "";
  for (let offset = 0; offset < bytes.length; offset += 8192) {
    value += String.fromCharCode(...bytes.subarray(offset, offset + 8192));
  }
  return btoa(value);
}

export class SaveStore {
  constructor(scope, snapshot = null) {
    this.scope = scope;
    this.files = new Map();
    this.revision = 0;
    this.acknowledged = 0;
    this.slotRevision = 0;
    this.acknowledgedSlotRevision = snapshot ? 0 : null;
    this.exportedSlotRevisions = new Map();
    this.hasProgress = false;
    if (!snapshot) return;
    if (
      snapshot.format !== SAVE_FORMAT ||
      snapshot.version !== 1 ||
      snapshot.scope !== scope ||
      !Array.isArray(snapshot.files) ||
      JSON.stringify(snapshot).length > maximum
    ) {
      throw new Error("LIVENYAN_SAVE_INVALID");
    }
    let prevPath = null;
    for (const entry of snapshot.files) {
      const path = savePath(entry.path);
      if (prevPath !== null && path <= prevPath) {
        throw new Error("LIVENYAN_SAVE_INVALID");
      }
      prevPath = path;
      if (this.files.has(path) || typeof entry.data !== "string") {
        throw new Error("LIVENYAN_SAVE_INVALID");
      }
      const bytes = Uint8Array.from(atob(entry.data), (char) => char.charCodeAt(0));
      if (toBase64(bytes) !== entry.data) {
        throw new Error("LIVENYAN_SAVE_INVALID");
      }
      this.files.set(path, bytes);
    }
    this.check();
    this.hasProgress = this.hasSlots();
  }

  check() {
    let bytes = 0;
    for (const data of this.files.values()) bytes += data.length;
    if (this.files.size > 10000 || bytes > 64 * 1024 * 1024) {
      throw new Error("LIVENYAN_SAVE_LIMIT");
    }
  }

  hasSlots() {
    for (const [path, bytes] of this.files) {
      if (isSlotSave(path) && bytes.length > 0) return true;
    }
    return false;
  }

  write(path, bytes, options = undefined) {
    const allowProgress = options?.allowProgress ?? true;
    const triggerSync = options?.triggerSync ?? true;
    path = savePath(path);
    const previous = this.files.get(path);
    const copy = bytes.slice();
    if (
      previous?.length === copy.length &&
      previous.every((byte, index) => byte === copy[index])
    ) {
      return;
    }
    this.files.set(path, copy);
    try {
      this.check();
    } catch (error) {
      if (previous) this.files.set(path, previous);
      else this.files.delete(path);
      throw error;
    }
    if (!allowProgress) {
      return;
    }
    if (isSlotSave(path)) {
      this.hasProgress = this.hasSlots();
      this.revision += 1;
      this.slotRevision += 1;
    } else if (this.hasProgress && triggerSync) {
      this.revision += 1;
    }
  }

  remove(path, options = undefined) {
    const triggerSync = options?.triggerSync ?? true;
    path = savePath(path);
    const previous = this.files.get(path);
    if (this.files.delete(path)) {
      if (previous && isSlotSave(path)) {
        this.hasProgress = this.hasSlots();
        this.revision += 1;
        this.slotRevision += 1;
      } else if (this.hasProgress && triggerSync) {
        this.revision += 1;
      }
    }
  }

  status() {
    const progress = this.hasProgress;
    return {
      progress,
      revision: String(this.revision),
      changed: progress && this.revision !== this.acknowledged,
    };
  }

  acknowledge(revision) {
    if (String(this.revision) === revision) {
      this.acknowledged = this.revision;
    }
    if (this.exportedSlotRevisions.has(revision)) {
      this.acknowledgedSlotRevision = this.exportedSlotRevisions.get(revision);
      this.exportedSlotRevisions.delete(revision);
    }
  }

  export() {
    if (!this.status().progress) {
      throw new Error("LIVENYAN_NO_SAVE");
    }
    const snapshot = {
      format: SAVE_FORMAT,
      version: 1,
      scope: this.scope,
      files: [...this.files]
        .sort(([a], [b]) => (a < b ? -1 : a > b ? 1 : 0))
        .map(([path, bytes]) => ({path, data: toBase64(bytes)})),
    };
    if (JSON.stringify(snapshot).length > maximum) {
      throw new Error("LIVENYAN_SAVE_LIMIT");
    }
    const revision = String(this.revision);
    const screenshotUnchanged =
      this.acknowledgedSlotRevision !== null &&
      this.slotRevision === this.acknowledgedSlotRevision;
    this.exportedSlotRevisions.set(revision, this.slotRevision);
    if (this.exportedSlotRevisions.size > 32) {
      this.exportedSlotRevisions.delete(this.exportedSlotRevisions.keys().next().value);
    }
    return {snapshot, revision, screenshotUnchanged};
  }
}
