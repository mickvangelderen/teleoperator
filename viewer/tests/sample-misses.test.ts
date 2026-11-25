import assert from "node:assert/strict";
import { test } from "node:test";
import { SampleMissWindow } from "../src/sample-misses";
import { timing } from "../src/protocol";

const ms = (value: number) => BigInt(Math.round(value * 1e6));

const sample = (timestamp: bigint, predictedFor: bigint | null = null, previousAcquisition?: bigint) =>
  ({ packet: { timestamp, predictedFor }, previousAcquisition });

test("phase and prediction lead select consuming frames while late or missing acquisitions miss", () => {
  const window = new SampleMissWindow();
  const epoch = 10_000_000_000_000_000n;
  const schedule = timing(50, ms(3), ms(5)); // Publications at 3, 23, 43…; compute deadlines at 8, 28, 48…
  const frame = (time: number, acquired?: number) => window.update(time, epoch + ms(time), schedule,
    acquired === undefined ? undefined : sample(epoch + ms(acquired)));
  assert.deepEqual(frame(0), { missed: 0, expected: 0 });
  frame(8, 2);
  assert.deepEqual(frame(18, 2), { missed: 0, expected: 1 });
  frame(28, 2);
  assert.deepEqual(frame(38, 24), { missed: 1, expected: 2 }); // A late acquisition is available after the deadline.
  frame(48, 24);
  assert.deepEqual(frame(58, 24), { missed: 2, expected: 3 }, "The late prior-slot acquisition cannot fill the next deadline");
  frame(67, 62); frame(68, 62); // Available on an intervening frame and still selected at the deadline.
  assert.deepEqual(frame(78, 62), { missed: 2, expected: 4 });
  frame(128, 122);
  assert.deepEqual(frame(138, 122), { missed: 2, expected: 5 }, "Unobserved publication cycles add nothing");
  frame(148);
  assert.deepEqual(frame(158), { missed: 3, expected: 6 });
});

test("a sample available early stays fresh at its own deadline; half-interval ties favor the older slot", () => {
  const window = new SampleMissWindow(), schedule = timing(50, 0n, ms(30));
  const frame = (time: number, acquired: number) => window.update(time, ms(time), schedule, sample(ms(acquired)));
  frame(30, 0); frame(50, 39);
  assert.deepEqual(frame(70, 39), { missed: 0, expected: 1 });
  assert.deepEqual(frame(90, 50), { missed: 0, expected: 2 });
  assert.deepEqual(frame(100, 50), { missed: 1, expected: 3 });
});

test("an early acquisition with a matching actual prediction target identifies its intended publication", () => {
  // Paired device trace and viewer callbacks. Acquisition was 5.558 ms
  // before the actual slot in a 9.992 ms interval.
  const slot = 85_931_123_270n, acquired = 85_925_565_539n, target = 85_934_890_402n;
  const interval = 9_991_667n, schedule = { interval, phase: slot % interval, predictionOffset: target - slot };
  for (const represented of [target, target + 1n, target + interval, null]) {
    const window = new SampleMissWindow();
    window.update(0, target - interval, schedule, undefined);
    window.update(10, target, schedule, sample(acquired, represented));
    assert.deepEqual(window.update(20, target + interval, schedule, undefined),
      { expected: 1, missed: represented === target ? 0 : 1 });
  }
});

test("manual prediction shorter than render-to-photon never requires a future publication", () => {
  const window = new SampleMissWindow(), schedule = timing(50);
  for (const now of [100, 120, 140]) window.update(now, ms(now), schedule, sample(ms(now - 1)), ms(100));
  assert.deepEqual(window.update(150, ms(150), schedule, sample(ms(139)), ms(100)), { missed: 0, expected: 2 });
});

test("a rolling minute expires by consumption time; pauses and changed schedules discard pending frame matches", () => {
  const window = new SampleMissWindow(), schedule = timing(50);
  const frame = (time: number, acquired?: number) => window.update(time, ms(1000 + time), schedule,
    acquired === undefined ? undefined : sample(ms(1000 + acquired)));
  frame(0); frame(20); frame(40, 39); frame(50, 39);
  assert.deepEqual(window.update(60_019, undefined, schedule, undefined), { missed: 1, expected: 2 });
  assert.deepEqual(frame(60_020), { missed: 0, expected: 1 });
  schedule.phase = ms(4);
  assert.deepEqual(frame(60_040), { missed: 0, expected: 0 });
  assert.deepEqual(frame(60_050), { missed: 1, expected: 1 });
  window.pause();
  assert.deepEqual(frame(60_104), { missed: 1, expected: 1 });
});
