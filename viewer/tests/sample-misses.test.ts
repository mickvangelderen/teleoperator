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

test("the five-second miss summary expires by compute time across pauses and schedule changes", () => {
  const window = new SampleMissWindow(), schedule = timing(50);
  const frame = (time: number, slot?: number, lead = 0n) => window.update(time, ms(1000 + time), schedule, lead,
    slot === undefined ? undefined : ms(1000 + slot));
  frame(0); frame(20); frame(40, 40); frame(50, 40);
  assert.deepEqual(window.update(5_019, undefined, schedule, 0n), { missed: 1, expected: 2 });
  assert.deepEqual(frame(5_020), { missed: 0, expected: 1 });
  schedule.phase = ms(4);
  assert.deepEqual(frame(5_040), { missed: 0, expected: 0 });
  assert.deepEqual(frame(5_050), { missed: 1, expected: 1 });
  assert.deepEqual(frame(5_064, undefined, ms(5)), { missed: 1, expected: 1 });
  window.pause();
  assert.deepEqual(frame(5_104), { missed: 1, expected: 1 });
});

test("the next real frame finalizes a pending miss under the schedule used at compute", () => {
  const original = timing(100, ms(1)), lead = ms(4);
  for (const [schedule, nextLead] of [
    [original, lead],                         // Uninterrupted baseline.
    [timing(100, ms(7)), lead],                // Phase only.
    [original, ms(19)],                        // Lead makes the new cutoff go backwards.
    [timing(50, ms(7)), ms(19)],               // Interval, phase and lead.
    [timing(50, ms(7)), undefined],            // Switch to manual observation.
  ] as const) {
    for (const onTime of [false, true]) {
      const w = new SampleMissWindow(), expected = { expected: 1, missed: onTime ? 0 : 1 };
      w.update(95.1, ms(95.1), original, lead);
      w.update(105.1, ms(105.1), original, lead, ms(onTime ? 101 : 91)); // Slot 101 was due at 105.
      assert.deepEqual(w.update(114.9, ms(114.9), schedule, nextLead, ms(111)), expected);
      assert.deepEqual(w.update(114.9, ms(114.9), schedule, nextLead, ms(111)), expected);
    }
  }
});

test("a longer lead cannot count the same publication twice across a retime", () => {
  const w = new SampleMissWindow(), schedule = timing(100);
  const frame = (at: number, lead: number, available: number) =>
    w.update(at, ms(at), schedule, ms(lead), ms(available));
  frame(95, 5, 90);
  frame(105, 5, 90); // Slot 100 missed at compute 105.
  assert.deepEqual(frame(115, 15, 100), { expected: 1, missed: 1 });
  assert.deepEqual(frame(125, 15, 110), { expected: 1, missed: 1 }, "Moving slot 100 to compute 115 cannot score it again");
  assert.deepEqual(frame(135, 15, 120), { expected: 2, missed: 1 }, "The next distinct slot still counts");
});

test("a retime between 50 Hz updates skips the intentional 100 Hz reuse", () => {
  const w = new SampleMissWindow(), slow = timing(50);
  w.update(95, ms(95), slow, ms(5), ms(80));
  w.update(105, ms(105), slow, ms(5), ms(100)); // Due and available.
  assert.deepEqual(w.update(115, ms(115), slow, ms(5), ms(100)), { expected: 1, missed: 0 });
  const next = timing(50, ms(18)); // Slot 118 due at 125 under the new schedule.
  assert.deepEqual(w.update(125, ms(125), next, ms(7), ms(100)), { expected: 1, missed: 0 });
  assert.deepEqual(w.update(135, ms(135), next, ms(7), ms(118)), { expected: 2, missed: 1 });
});
