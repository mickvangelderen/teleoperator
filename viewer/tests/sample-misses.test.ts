import assert from "node:assert/strict";
import { test } from "node:test";
import { SampleMissWindow } from "../src/sample-misses";
import { timing } from "../src/protocol";

const ms = (value: number) => BigInt(Math.round(value * 1e6));

test("publication phase and installed delivery lead match real frames to due updates", () => {
  const window = new SampleMissWindow();
  const epoch = 10_000_000_000_000_000n;
  const schedule = timing(50, ms(3)); // Publications at 3, 23, 43… arrive for compute at 8, 28, 48…
  const frame = (time: number, slot?: number) => window.update(time, epoch + ms(time), schedule, ms(5),
    slot === undefined ? undefined : epoch + ms(slot));
  assert.deepEqual(frame(0), { missed: 0, expected: 0 });
  frame(8, 3);
  assert.deepEqual(frame(18, 3), { missed: 0, expected: 1 });
  frame(28, 3);
  assert.deepEqual(frame(38, 23), { missed: 1, expected: 2 });
  frame(48, 23);
  assert.deepEqual(frame(58, 23), { missed: 2, expected: 3 }, "An update arriving late cannot fill the next deadline");
  frame(67, 63); frame(68, 63);
  assert.deepEqual(frame(78, 63), { missed: 2, expected: 4 });
  frame(128, 123);
  assert.deepEqual(frame(138, 123), { missed: 2, expected: 5 }, "Unobserved cycles add nothing");
  frame(148);
  assert.deepEqual(frame(158), { missed: 3, expected: 6 });
});

test("an update available early stays available at its own deadline", () => {
  const window = new SampleMissWindow(), schedule = timing(50);
  const frame = (time: number, slot: number) => window.update(time, ms(time), schedule, ms(30), ms(slot));
  frame(30, 0); frame(50, 40);
  assert.deepEqual(frame(70, 40), { missed: 0, expected: 1 });
  assert.deepEqual(frame(90, 40), { missed: 0, expected: 2 });
  assert.deepEqual(frame(100, 40), { missed: 1, expected: 3 });
});

test("without a planned compute deadline, the first frame at or after publication checks the latest due slot", () => {
  const window = new SampleMissWindow(), schedule = timing(50, ms(3), ms(85));
  const frame = (t: number, slot?: number) => window.update(t, ms(t), schedule, undefined, slot === undefined ? undefined : ms(slot));
  frame(1);
  assert.deepEqual(frame(2.9), { missed: 0, expected: 0 });
  assert.deepEqual(frame(12.9, 3), { missed: 0, expected: 1 });
  assert.deepEqual(frame(22.9, 3), { missed: 0, expected: 1 });
  assert.deepEqual(frame(23, 3), { missed: 1, expected: 2 });
  assert.deepEqual(frame(32.9, 23), { missed: 1, expected: 2 });
  assert.deepEqual(frame(75, 63), { missed: 1, expected: 3 });
});

test("a rolling minute expires by compute time and observation restarts when clock, phase or delivery lead changes", () => {
  const window = new SampleMissWindow(), schedule = timing(50);
  const frame = (time: number, slot?: number, lead = 0n) => window.update(time, ms(1000 + time), schedule, lead,
    slot === undefined ? undefined : ms(1000 + slot));
  frame(0); frame(20); frame(40, 40); frame(50, 40);
  assert.deepEqual(window.update(60_019, undefined, schedule, 0n), { missed: 1, expected: 2 });
  assert.deepEqual(frame(60_020), { missed: 0, expected: 1 });
  schedule.phase = ms(4);
  assert.deepEqual(frame(60_040), { missed: 0, expected: 0 });
  assert.deepEqual(frame(60_050), { missed: 1, expected: 1 });
  assert.deepEqual(frame(60_064, undefined, ms(5)), { missed: 1, expected: 1 });
  window.pause();
  assert.deepEqual(frame(60_104), { missed: 1, expected: 1 });
});
