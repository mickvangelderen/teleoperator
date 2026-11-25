import assert from "node:assert/strict";
import { test } from "node:test";
import { SparklineHistory } from "../src/sparkline-history";

test("mini graphs retain brief age peaks, missing data and signed values in a bounded thirty-second window", () => {
  const age = new SparklineHistory();
  age.add(100, 400, true); age.add(120, 5, true);
  assert.deepEqual(age.samples, [{ at: 100, value: 400 }]);
  age.add(200, undefined); age.add(300, -5); age.add(400, NaN);
  assert.deepEqual(age.samples.slice(1), [{ at: 200, value: undefined }, { at: 300, value: -5 }, { at: 400, value: undefined }]);
  age.add(30_101, 5);
  assert.equal(age.samples[0].at, 200);
  for (let now = 30_200; now < 65_000; now++) age.add(now, now);
  assert.ok(age.samples.length === 300);
  assert.equal(age.samples.at(-1)!.value, 64_999, "Non-peak lines use the latest reading in each bucket");
});

test("a sub-100ms peak survives recovery and missing readings only within its observed bucket", () => {
  const age = new SparklineHistory();
  age.add(1000, 20, true); age.add(1020, 800, true); age.add(1040, 20, true);
  age.add(1050, undefined, true); age.add(1099, NaN, true);
  assert.deepEqual(age.samples, [{ at: 1000, value: 800 }]);
  age.add(1100, undefined, true); age.add(1120, undefined, true);
  age.add(1200, -12, true); age.add(1220, undefined, true);
  assert.deepEqual(age.samples, [{ at: 1000, value: 800 }, { at: 1100, value: undefined }, { at: 1200, value: -12 }],
    "An entirely missing bucket remains a gap; known negative ages never become zero");
});

test("miss points pool due updates in their actual compute bucket and leave unused buckets empty", () => {
  const h = new SparklineHistory();
  h.addMisses(1090, [{ at: 1090, missed: true }]);
  h.addMisses(1105, [{ at: 1090, missed: false }, { at: 1105, missed: false }]);
  h.addMisses(1150, [{ at: 1140, missed: true }, { at: 1150, missed: false }]);
  h.addMisses(1210, []);
  assert.deepEqual(h.samples.map(s => s.value), [50, 100 / 3, undefined]);
  h.addMisses(31_201, []);
  assert.deepEqual(h.samples.map(s => s.value), [undefined]);
});
