import test from "node:test";
import assert from "node:assert/strict";
import {abi, create} from "./bridge.mjs";

test("bridge exports fixed ABI and registers globalThis.retromLivenyan", () => {
  assert.equal(abi, "livenyan-host-v1");
  assert.equal(typeof create, "function");
  assert.equal(globalThis.retromLivenyan?.abi, "livenyan-host-v1");
  assert.equal(globalThis.retromLivenyan?.create, create);
});
