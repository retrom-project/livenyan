import assert from "node:assert/strict";
import {readFile} from "node:fs/promises";
import http from "node:http";
import path from "node:path";
import {after, before, test} from "node:test";
import {fileURLToPath} from "node:url";
import {chromium} from "playwright-core";

const __dirname = path.dirname(fileURLToPath(import.meta.url));
const repoRoot = path.resolve(__dirname, "../../..");
const releaseDir = process.env.LIVENYAN_RELEASE_DIR
  ? path.resolve(process.env.LIVENYAN_RELEASE_DIR)
  : null;

const MIME = {
  ".html": "text/html; charset=utf-8",
  ".mjs": "application/javascript; charset=utf-8",
  ".js": "application/javascript; charset=utf-8",
  ".wasm": "application/wasm",
  ".ttf": "font/ttf",
  ".gal": "application/octet-stream",
  ".lsb": "application/octet-stream",
};

const HARNESS_HTML = `<!doctype html>
<html>
<head><meta charset="utf-8"></head>
<body style="margin:0;background:#000">
<canvas id="screen" width="800" height="600"></canvas>
<script type="module">
import {abi, create} from "/release/livenyan.mjs";
globalThis.__bootTest = async (fixtureFiles) => {
  const errors = [];
  const canvas = document.getElementById("screen");
  const bytesMap = new Map(
    fixtureFiles.map((f) => [f.path, Uint8Array.from(atob(f.base64), (c) => c.charCodeAt(0))])
  );
  const files = fixtureFiles.map((f) => ({path: f.path, sizeBytes: bytesMap.get(f.path).length}));
  const instance = await create({
    canvas,
    files,
    readFile: async (filePath, offset, length) => {
      const buf = bytesMap.get(filePath);
      if (!buf) throw new Error("MISSING_FILE:" + filePath);
      return buf.slice(offset, offset + length);
    },
    workerURL: "/release/livenyan-worker.mjs",
    wasmURL: "/release/livenyan_bg.wasm",
    audioWorkletURL: "/release/audio-worklet.mjs",
    fontURL: "/release/font.ttf",
    identity: "browser-boot-fixture",
    onFailure: (err) => errors.push(String(err)),
    onExit: () => {},
  });
  const deadline = performance.now() + 8000;
  while (instance.frames() < 2 && performance.now() < deadline) {
    await new Promise((r) => setTimeout(r, 30));
  }
  const frames = instance.frames();
  const size = instance.size();
  const status = instance.status();
  const shot = await instance.screenshot();
  await instance.pause();
  await instance.resume();
  let exportError = null;
  try {
    await instance.export();
  } catch (err) {
    exportError = String(err?.message ?? err);
  }
  await instance.close();
  return {
    abi,
    crossOriginIsolated: globalThis.crossOriginIsolated,
    frames,
    size,
    status,
    shotSize: shot?.size ?? shot?.byteLength ?? 0,
    exportError,
    errors,
  };
};
</script>
</body>
</html>`;

let server;
let baseUrl;
let browser;

before(async () => {
  assert.ok(releaseDir, "LIVENYAN_RELEASE_DIR must point to a built release directory");
  server = http.createServer(async (req, res) => {
    const urlPath = (req.url || "/").split("?")[0];
    res.setHeader("Cross-Origin-Opener-Policy", "same-origin");
    res.setHeader("Cross-Origin-Embedder-Policy", "require-corp");
    res.setHeader("Cross-Origin-Resource-Policy", "same-origin");
    if (urlPath === "/") {
      res.writeHead(200, {"Content-Type": MIME[".html"]});
      res.end(HARNESS_HTML);
      return;
    }
    if (urlPath.startsWith("/release/")) {
      const rel = path.posix.normalize(urlPath.slice("/release/".length));
      if (rel.startsWith("..") || rel.includes("/")) {
        res.writeHead(403);
        res.end();
        return;
      }
      try {
        const data = await readFile(path.join(releaseDir, rel));
        res.writeHead(200, {"Content-Type": MIME[path.extname(rel)] || "application/octet-stream"});
        res.end(data);
      } catch {
        res.writeHead(404);
        res.end();
      }
      return;
    }
    res.writeHead(404);
    res.end();
  });
  await new Promise((resolve) => server.listen(0, "127.0.0.1", resolve));
  const {port} = server.address();
  baseUrl = `http://127.0.0.1:${port}`;
  browser = await chromium.launch({
    headless: true,
    ...(process.env.CHROME_BIN ? {executablePath: process.env.CHROME_BIN} : {}),
    args: ["--enable-unsafe-swiftshader"],
  });
});

after(async () => {
  await browser?.close();
  if (server) {
    await new Promise((resolve) => server.close(resolve));
  }
});

test("boots built livenyan WebGL2/Wasm worker on synthetic LiveMaker fixture and captures frame", async () => {
  const fixtureDir = path.join(repoRoot, "tests/fixtures/render");
  const fixtureFiles = await Promise.all(
    ["ゲームメイン.lsb", "pic.gal"].map(async (name) => ({
      path: name,
      base64: (await readFile(path.join(fixtureDir, name))).toString("base64"),
    }))
  );
  const page = await browser.newPage();
  const pageErrors = [];
  page.on("pageerror", (err) => pageErrors.push(String(err)));
  try {
    await page.goto(baseUrl, {waitUntil: "networkidle"});
    const result = await page.evaluate((files) => globalThis.__bootTest(files), fixtureFiles);
    assert.equal(result.abi, "livenyan-host-v1");
    assert.equal(result.crossOriginIsolated, true);
    assert.deepEqual(result.errors, []);
    assert.deepEqual(pageErrors, []);
    assert.ok(result.frames >= 2, `expected >= 2 rendered frames, got ${result.frames}`);
    assert.ok(result.size.width > 0 && result.size.height > 0, `invalid size: ${JSON.stringify(result.size)}`);
    assert.ok(result.shotSize > 0, `expected non-empty screenshot, got ${result.shotSize}`);
    assert.equal(result.status.progress, false);
    assert.equal(result.exportError, "LIVENYAN_NO_SAVE");
  } finally {
    await page.close();
  }
});
