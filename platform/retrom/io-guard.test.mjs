import test from "node:test";
import assert from "node:assert/strict";
import {
  IO_BUSY_INDEX,
  IO_EPOCH_INDEX,
  STALL_EPOCH_THRESHOLD_MS,
  createInputGate,
  createWorkerIoGuard,
} from "./io-guard.mjs";
import {attachInput} from "./input.mjs";

test("createWorkerIoGuard deducts blocking I/O time from LiveNyan virtual clock and tracks epoch", () => {
  const shared = new SharedArrayBuffer(16);
  const state = new Int32Array(shared, 0, 4);
  let clock = 500;
  const guard = createWorkerIoGuard(state, () => clock);

  assert.equal(guard.virtualNow(), 500);
  guard.enterStep();
  guard.withBlockingRead(() => {
    assert.equal(Atomics.load(state, IO_BUSY_INDEX), 1);
    clock = 1300; // 800ms blocking read
    assert.equal(guard.virtualNow(), 500);
  });
  assert.equal(Atomics.load(state, IO_BUSY_INDEX), 1);
  guard.leaveStep();

  assert.equal(Atomics.load(state, IO_BUSY_INDEX), 0);
  assert.equal(Atomics.load(state, IO_EPOCH_INDEX), 1);
  assert.equal(guard.totalStallMs(), 800);
  assert.equal(guard.isStaleEpoch(0), true);
  assert.equal(guard.isStaleEpoch(1), false);

  clock = 1316;
  assert.equal(guard.virtualNow(), 516);

  // Short blocking read under threshold does not bump epoch.
  guard.enterStep();
  guard.withBlockingRead(() => {
    clock += STALL_EPOCH_THRESHOLD_MS - 10;
  });
  guard.leaveStep();
  assert.equal(Atomics.load(state, IO_EPOCH_INDEX), 1);
  assert.equal(guard.virtualNow(), 516);
});

test("createInputGate + attachInput isolate stale clicks/keys during LiveNyan I/O stalls", () => {
  const shared = new SharedArrayBuffer(16);
  const state = new Int32Array(shared, 0, 4);
  const gate = createInputGate(state);
  const canvas = Object.assign(new EventTarget(), {
    width: 800,
    height: 600,
    focus() {},
    setPointerCapture() {},
    getBoundingClientRect: () => ({left: 0, top: 0, width: 800, height: 600}),
  });
  const win = new EventTarget();
  const prevWindow = globalThis.window;
  Object.defineProperty(globalThis, "window", {value: win, writable: true, configurable: true});
  try {
    const sent = [];
    const detach = attachInput(canvas, values => sent.push(values), () => {}, () => ({width: 800, height: 600}), gate);

    // Pre-stall Ctrl hold is forwarded.
    win.dispatchEvent(Object.assign(new Event("keydown"), {keyCode: 17, key: "Control", ctrlKey: true, altKey: false, isComposing: false, metaKey: false, repeat: false}));
    assert.deepEqual(sent, [[4, 0, 0, 17, 0, null]]);
    sent.length = 0;

    // During I/O stall: drop clicks/wheel/new keys, allow release of pre-stall held Ctrl.
    Atomics.store(state, IO_BUSY_INDEX, 1);
    canvas.dispatchEvent(Object.assign(new Event("pointerdown"), {button: 0, clientX: 50, clientY: 50, pointerId: 1}));
    canvas.dispatchEvent(Object.assign(new Event("pointerup"), {button: 0, clientX: 50, clientY: 50, pointerId: 1}));
    canvas.dispatchEvent(Object.assign(new Event("pointerdown"), {button: 2, clientX: 50, clientY: 50, pointerId: 2}));
    canvas.dispatchEvent(Object.assign(new Event("wheel"), {clientX: 50, clientY: 50, deltaY: 100}));
    win.dispatchEvent(Object.assign(new Event("keydown"), {keyCode: 13, key: "Enter", ctrlKey: false, altKey: false, isComposing: false, metaKey: false, repeat: false}));
    assert.deepEqual(sent, []);

    win.dispatchEvent(Object.assign(new Event("keyup"), {keyCode: 17, key: "Control", ctrlKey: false, altKey: false, isComposing: false, metaKey: false, repeat: false}));
    assert.deepEqual(sent, [[5, 0, 0, 17, 0, null]]);
    sent.length = 0;

    // After stall: release of inputs started during stall is swallowed; new click works.
    Atomics.store(state, IO_BUSY_INDEX, 0);
    canvas.dispatchEvent(Object.assign(new Event("pointerup"), {button: 2, clientX: 50, clientY: 50, pointerId: 2}));
    win.dispatchEvent(Object.assign(new Event("keyup"), {keyCode: 13, key: "Enter", ctrlKey: false, altKey: false, isComposing: false, metaKey: false, repeat: false}));
    assert.deepEqual(sent, []);

    canvas.dispatchEvent(Object.assign(new Event("pointerdown"), {button: 0, clientX: 120, clientY: 120, pointerId: 3}));
    canvas.dispatchEvent(Object.assign(new Event("pointerup"), {button: 0, clientX: 120, clientY: 120, pointerId: 3}));
    assert.equal(sent.length, 4);
    assert.deepEqual(sent[1], [2, 120, 120, 1, 0, null]);
    assert.deepEqual(sent[3], [3, 120, 120, 1, 0, null]);
    detach();
  } finally {
    Object.defineProperty(globalThis, "window", {value: prevWindow, writable: true, configurable: true});
  }
});
