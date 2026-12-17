import { test } from "node:test";
import { deepStrictEqual, strictEqual } from "node:assert/strict";
import { createRafCoalescer } from "./rafCoalescer.ts";

function makeFakeRaf() {
  let nextId = 1;
  const callbacks = new Map<number, () => void>();
  const cancelled: number[] = [];
  return {
    schedulers: {
      requestFrame: (cb: () => void) => {
        const id = nextId++;
        callbacks.set(id, cb);
        return id;
      },
      cancelFrame: (id: number) => {
        cancelled.push(id);
        callbacks.delete(id);
      },
    },
    runFrame: () => {
      const entries = Array.from(callbacks.entries());
      callbacks.clear();
      for (const [, cb] of entries) {
        cb();
      }
    },
    pendingCount: () => callbacks.size,
    cancelled,
  };
}

test("createRafCoalescer coalesces multiple schedule calls into one animation-frame emission", () => {
  const raf = makeFakeRaf();
  const emitted: number[] = [];
  const coalescer = createRafCoalescer<number>((v) => emitted.push(v), raf.schedulers);

  coalescer.schedule(10);
  coalescer.schedule(20);
  coalescer.schedule(30);

  strictEqual(raf.pendingCount(), 1);
  strictEqual(emitted.length, 0);
  strictEqual(coalescer.hasPending(), true);

  raf.runFrame();
  deepStrictEqual(emitted, [30]);
  strictEqual(coalescer.hasPending(), false);
});

test("createRafCoalescer flush cancels pending rAF and emits the latest value synchronously", () => {
  const raf = makeFakeRaf();
  const emitted: number[] = [];
  const coalescer = createRafCoalescer<number>((v) => emitted.push(v), raf.schedulers);

  coalescer.schedule(100);
  coalescer.schedule(250);
  const flushed = coalescer.flush();

  strictEqual(flushed, 250);
  deepStrictEqual(emitted, [250]);
  strictEqual(raf.pendingCount(), 0);
  strictEqual(raf.cancelled.length, 1);
  strictEqual(coalescer.hasPending(), false);

  // Subsequent flush with nothing pending is a no-op
  strictEqual(coalescer.flush(), undefined);
  deepStrictEqual(emitted, [250]);
});

test("createRafCoalescer cancel drops pending updates without emitting", () => {
  const raf = makeFakeRaf();
  const emitted: number[] = [];
  const coalescer = createRafCoalescer<number>((v) => emitted.push(v), raf.schedulers);

  coalescer.schedule(42);
  coalescer.cancel();

  strictEqual(raf.pendingCount(), 0);
  strictEqual(coalescer.hasPending(), false);
  raf.runFrame();
  deepStrictEqual(emitted, []);
});
