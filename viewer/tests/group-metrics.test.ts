import assert from "node:assert/strict";
import { test } from "node:test";
import { GroupMetrics } from "../src/group-metrics";
import { groupLabel } from "../src/group-name";
import { Session } from "./session-fixture";
import type { Request, Packet } from "../src/protocol";
import { NON_MAX, timing } from "../src/protocol";
import { setClock } from "./clock-fixture";

const ns = (ms: number) => BigInt(Math.round(ms * 1e6));
function session(dynamicThird = false) {
  const s = new Session(); s.receive({ tag: 2, version: 1 });
  s.receive({ tag: 3, capabilities: { groups: [200, 200, 200], skeletons: dynamicThird ? [] : [{ joints: [{ parent: 0, pose_sample: 0, rest_pose_sample: 2 }] }], descriptors: [
    { id: "pose", name: "Pose", description: "", group: 0, kind: 10, formats: [10], spaces: [2] },
    { id: "button", name: "Button", description: "", group: 1, kind: 2, formats: [1], spaces: [] },
    { id: "rest", name: "Rest", description: "", group: 2, kind: 10, formats: [10], spaces: dynamicThird ? [2] : [5] },
  ] } });
  setClock(s, { offset: 0n, delay: 100_000n, at: 0 }); return s;
}
function subscribe(s: Session, id: number, group: number, changed = false, samples = 1) {
  const descriptor = s.capabilities!.descriptors[group];
  const bindings = Array.from({ length: samples }, () => ({ descriptor: group, format: descriptor.formats[0], space: descriptor.spaces[0] ?? 0 }));
  const request: Request = { id, group, delivery: 1, ...timing(60), sequenceNumberFormat: changed ? 2 : null, bundles: changed ? [[], bindings] : [bindings] };
  s.request(request); s.receive({ tag: 5, id }); return s.active.get(id)!;
}
// Metric fixtures specify already accepted/consumed snapshots, without deriving
// expected aggregates from the implementation under test.
function sample(s: Session, id: number, acquired: number, arrived: number, target: number | null = acquired) {
  const sub = s.active.get(id)!, index = sub.request.bundles[0].length ? 0 : 1;
  const values = sub.request.bundles[index].map(() => sub.request.group === 1 ? true : [0, 0, 0, 0, 0, 0, 1]);
  const packet: Packet = { id, timestamp: ns(acquired), predictedFor: target === null ? null : ns(target), sequenceNumber: sub.request.sequenceNumberFormat === null ? null : 0n, bundles: index ? [[], values] : [values] };
  sub.bundles[index] = { packet, values, arrivedAt: arrived, acquiredAtArrival: arrived, position: ns(acquired), predictions: [] };
  sub.acquiredAtArrival = arrived;
}

test("group summaries include inputs and give groups equal weight despite sample/subscription counts", () => {
  const s = session(); const a = subscribe(s, 1, 0, false, 70), b = subscribe(s, 2, 1), extra = subscribe(s, 3, 0);
  sample(s, 1, 980, 1000); sample(s, 2, 960, 1000); sample(s, 3, 990, 1000);
  // Seventy same-time pose bindings must not outweigh the input-only group.
  a.arrivals = Array(60).fill(1000); extra.arrivals = Array(20).fill(1000); b.arrivals = Array(40).fill(1000);
  const result = new GroupMetrics().update(s, 1000);
  assert.deepEqual(result.groups.map(g => [g.lag, g.arrival]), [[20, 80], [40, 40]]);
  assert.equal(result.lag, 30); assert.equal(result.arrival, 60);
  assert.ok(Math.abs(result.groups[0].requested! - 120) < 0.001, "Requested message rates sum within the group too");
});

test("miss percentage pools observed subscription deadlines across groups at different rates", () => {
  const s = session(), metrics = new GroupMetrics();
  subscribe(s, 1, 0, false, 70); s.changeSchedule(1, timing(50));
  subscribe(s, 2, 1); s.changeSchedule(2, timing(25));
  subscribe(s, 3, 2); // Rest and on-change streams never contribute a deadline.
  subscribe(s, 4, 1, true);
  const dropped = new Set([10, 28, 90]);
  let result;
  for (let frame = 0; frame <= 201; frame++) {
    const now = 1200 + frame * 10;
    if (frame % 2 === 0 && !dropped.has(frame)) sample(s, 1, now - 1, now);
    if (frame % 4 === 0) sample(s, 2, now - 2, now, null);
    s.consume(now);
    result = metrics.update(s, now);
    if (frame < 2) assert.equal(result.missRate, undefined, "No observed deadline yet");
    if (frame === 9) assert.equal(result.missRate, 0, "Intentional 100 Hz frame reuses contribute no misses");
  }
  assert.deepEqual(result!.groups.map(g => g.missRate), [3, 0, undefined]);
  assert.equal(result!.missRate, 2, "Three misses out of 100 + 50 due updates, independent of binding count");
  s.stop(2);
  assert.equal(metrics.update(s, 3210).missRate, 3, "Three missed of the remaining 100 expected updates");

  subscribe(s, 1, 0); s.consume(3220);
  assert.equal(metrics.update(s, 3220).missRate, undefined, "A replacement starts its own observation window");
});

test("a fresh publication arriving just after every intended frame misses every deadline", () => {
  for (const jitter of [-0.1, 0.1]) for (const late of [false, true]) {
    const s = session(), metrics = new GroupMetrics();
    subscribe(s, 1, 1); s.changeSchedule(1, timing(100), 0, 0n);
    const deliver = (deadline: number, at: number) => {
      const bytes = Buffer.alloc(21);
      bytes.writeUInt32LE(1); bytes.writeBigUInt64LE(ns(deadline - 1), 4); bytes.writeBigUInt64LE(NON_MAX, 12);
      bytes[20] = (deadline / 10) % 2;
      assert.ok(s.tracking(bytes, at));
    };
    s.consume(90); metrics.update(s, 90);
    deliver(90, 90.2);
    for (const deadline of [100, 110, 120, 130]) {
      const now = deadline + jitter;
      if (!late) deliver(deadline, now - 0.2);
      s.consume(now);
      const result = metrics.update(s, now);
      assert.equal(s.active.get(1)!.bundles[0]!.packet.timestamp, ns(deadline - (late ? 11 : 1)));
      if (deadline > 100) assert.equal(result.missRate, late ? 100 : 0);
      if (late) deliver(deadline, now + 0.2);
    }
    s.retire();
  }
});

test("identical receipts yield the same auto miss rate for missing, misleading and varying prediction timing", () => {
  // 50 Hz publication, 100 Hz consumption, with a 14 ms planned delivery lead.
  // The third publication arrives immediately after its consuming frame.
  for (const mode of ["missing", "misleading", "variable"] as const) {
    const s = session(), metrics = new GroupMetrics(), sub = subscribe(s, 1, 1);
    const rates = [];
    s.changeSchedule(1, timing(50, 0n, ns(80)), 0, ns(14));
    const deliver = (slot: number, at: number) => {
      const bytes = Buffer.alloc(21);
      const represented = mode === "missing" ? NON_MAX
        : ns(mode === "misleading" ? slot + 120 : slot + (slot % 40 ? 60 : -12));
      bytes.writeUInt32LE(1); bytes.writeBigUInt64LE(ns(slot - 2), 4); bytes.writeBigUInt64LE(represented, 12);
      assert.ok(s.tracking(bytes, at));
    };
    for (let frame = 0; frame < 10; frame++) {
      const now = 1004 + frame * 10;
      if (mode === "variable") {
        s.changeSchedule(1, timing(50, 0n, ns(frame % 2 ? 5 : 95)), now - 1, ns(14));
      }
      const due = frame % 2 === 1, slot = now - 14;
      if (due && frame !== 5) deliver(slot, now - 0.2);
      const photon = mode === "variable" && frame % 2 ? 35 : 0;
      s.consume(now, photon);
      const result = metrics.update(s, now, photon);
      rates.push(result.missRate);
      if (due && frame === 5) deliver(slot, now + 0.2);
      if (mode === "misleading" && frame === 3) {
        assert.equal(sub.bundles[0]?.packet.timestamp, ns(1018));
        assert.equal(result.groups[0].age, 36, "An older prediction can be used while the new update is available");
      }
    }
    assert.deepEqual(rates, [undefined, undefined, 0, 0, 0, 0, 100 / 3, 100 / 3, 25, 25], mode);
    s.retire();
  }
});

test("two acquisitions delivered between consumption frames can belong to adjacent publication slots", () => {
  const s = session(), metrics = new GroupMetrics(), sub = subscribe(s, 1, 1);
  const slot = 85_931_123_270n, interval = 9_991_667n;
  s.changeSchedule(1, { interval, phase: slot % interval, predictionOffset: 180_000_000n }, 0, 3_767_132n);
  setClock(s, { at: 0, offset: 56_011_592_456n, delay: 3_886_319n });
  const frame = (now: number) => { s.consume(now); return metrics.update(s, now); };
  frame(29_916);
  // Input publications and compute callbacks from a paired device trace.
  // Both acquisitions independently round to the earlier slot.
  const first = 85_920_852_153n, second = 85_925_624_914n;
  for (const [at, acquired] of [[29_916.1, first], [29_916.4, second]] as const) {
    const bytes = Buffer.alloc(21);
    bytes.writeUInt32LE(1); bytes.writeBigUInt64LE(acquired, 4); bytes.writeBigUInt64LE(NON_MAX, 12);
    assert.ok(s.tracking(bytes, at));
  }
  assert.equal(sub.bundles[0]?.previousAcquisition, first);
  frame(29_924.5);
  assert.equal(frame(29_933.9).missRate, 0);
  assert.equal(frame(29_943.5).missRate, 50, "The same acquisition is now one slot old");
});

test("overlapping subscriptions count arrivals even when an older value is selected", () => {
  const s = session(), metrics = new GroupMetrics(), slow = subscribe(s, 1, 0);
  s.changeSchedule(1, timing(50)); subscribe(s, 2, 0); s.changeSchedule(2, timing(100));
  sample(s, 1, 999, 1000); const old = slow.bundles[0]!;
  let result;
  for (const now of [1000, 1010, 1020, 1030]) {
    sample(s, 2, now - 1, now);
    if (now === 1020) {
      sample(s, 1, 1019, 1020);
      slow.bundles[0]!.consumed = old;
    }
    s.consume(now); result = metrics.update(s, now);
    if (now === 1020) assert.equal(result.groups[0].age, 21, "Age measures the older value actually used");
  }
  assert.equal(result!.groups[0].missRate, 0, "Both subscriptions had their due update available");
  assert.equal(result!.missRate, result!.groups[0].missRate);
});

test("headline is the mean of group averages, while raw traces retain staggered spikes", () => {
  const s = session(), metrics = new GroupMetrics(); subscribe(s, 1, 0); subscribe(s, 2, 1);
  const values = [[0, 90], [90, 0], [90, 18]];
  let result;
  for (const [i, [a, b]] of values.entries()) {
    const now = 1000 + i * 100;
    sample(s, 1, now - a, now); sample(s, 2, now - b, now);
    s.active.get(1)!.arrivals = Array(a).fill(now); s.active.get(2)!.arrivals = Array(b).fill(now);
    result = metrics.update(s, now);
    assert.deepEqual(result.groups.map(g => [g.lag, g.arrival]), [[a, a], [b, b]], "Graph inputs remain unsmoothed");
  }
  assert.deepEqual(result!.groups.map(g => [g.averageLag, g.averageArrival]), [[60, 60], [36, 36]]);
  assert.equal(result!.lag, 48); assert.equal(result!.arrival, 48);
  sample(s, 1, 1300, 1300); sample(s, 2, 1300, 1300);
  result = metrics.update(s, 3300);
  assert.equal(result.lag, undefined, "Stale snapshots cannot contribute a lag");
  assert.equal(result.groups[0].arrival, 0, "Silence is zero raw arrivals");
  assert.equal(result.arrival, 36, "The silent frame and three earlier frames still contribute to the five-second mean");
  sample(s, 1, 3290, 3300); sample(s, 2, 3270, 3300);
  result = metrics.update(s, 3300); assert.equal(result.lag, 20, "Missing data clears old average history");
});

test("rest and changed-only subscriptions retain arrival traces but never dilute continuous headlines", () => {
  const s = session(), metrics = new GroupMetrics(); subscribe(s, 1, 0); const changed = subscribe(s, 2, 1, true), rest = subscribe(s, 3, 2);
  sample(s, 1, 980, 1000); sample(s, 2, 0, 0); sample(s, 3, 0, 0);
  s.active.get(1)!.arrivals = Array(60).fill(1000); changed.arrivals = [1000]; rest.arrivals = [1000];
  const result = metrics.update(s, 1000);
  assert.equal(result.groups.length, 3); assert.equal(result.lag, 20); assert.equal(result.arrival, 60);
  assert.deepEqual(result.groups.map(g => g.continuous), [true, false, false]);
  s.stop(1); const retained = metrics.update(s, 1001);
  assert.equal(retained.lag, undefined); assert.equal(retained.arrival, undefined);
  assert.equal(retained.groups.length, 2);
});

test("continuous and changed-only streams in one group contribute arrivals once and only continuous lag", () => {
  const s = session(), metrics = new GroupMetrics();
  const continuous = subscribe(s, 1, 0), changed = subscribe(s, 2, 0, true), input = subscribe(s, 3, 1);
  sample(s, 1, 980, 1000); sample(s, 2, 0, 0); sample(s, 3, 960, 1000);
  continuous.arrivals = Array(60).fill(1000); changed.arrivals = Array(10).fill(1000); input.arrivals = Array(30).fill(1000);
  const result = metrics.update(s, 1000);
  assert.equal(result.groups.length, 2);
  assert.deepEqual(result.groups.map(g => [g.group, g.arrival, g.lag]), [[0, 70, 20], [1, 30, 40]]);
  assert.equal(result.arrival, 50); assert.equal(result.lag, 30);
  assert.equal(changed.bundles[1]!.packet.timestamp, 0n, "Retained timestamps remain unchanged");
  s.stop(1);
  const retainedOnly = metrics.update(s, 1000);
  assert.equal(retainedOnly.arrival, 30); assert.equal(retainedOnly.lag, 40);
  assert.equal(retainedOnly.groups[0].arrival, 10, "Changed-only arrivals remain visible after leaving the headline");
});

test("missing groups are excluded without hiding known averages or inventing timing", () => {
  const s = session(), metrics = new GroupMetrics(); subscribe(s, 1, 0); subscribe(s, 2, 1);
  sample(s, 1, 980, 1000);
  let result = metrics.update(s, 1000);
  assert.equal(result.lag, 20); assert.equal(result.groups[0].lag, 20); assert.equal(result.groups[1].lag, undefined);
  sample(s, 2, 980, 0); assert.equal(metrics.update(s, 1000).lag, 20);
  sample(s, 2, 960, 1000); assert.equal(metrics.update(s, 1000).lag, 30);
  sample(s, 2, 960, 1000, null); assert.equal(metrics.update(s, 1000).lag, 20, "Unknown target excludes only its group");
  sample(s, 2, 960, 1000);
  setClock(s, undefined); assert.equal(metrics.update(s, 1000).lag, undefined);
  setClock(s, { offset: 0n, delay: 100_000n, at: 0 });
  assert.equal(metrics.update(s, 30001).lag, undefined);
});

test("consumed prediction timestamps and original acquisitions remain authoritative", () => {
  const s = session(), metrics = new GroupMetrics(); const sub = subscribe(s, 1, 0);
  sample(s, 1, 980, 1000, 1010);
  const snapshot = sub.bundles[0]!, timestamp = snapshot.packet.timestamp;
  const later = { ...snapshot, packet: { ...snapshot.packet, predictedFor: ns(1100) } };
  sub.bundles[0] = { ...later, consumed: snapshot };
  assert.equal(metrics.update(s, 1000).lag, -10, "Use the consumed target rather than the newest received target");
  assert.equal(metrics.update(s, 1000).lag, -10);
  for (let now = 1100; now <= 1600; now += 100) {
    sub.arrivals.push(now); sub.bundles[0]!.arrivedAt = now;
    metrics.update(s, now);
  }
  assert.equal(metrics.update(s, 1600).lag, undefined, "Repeated deliveries cannot refresh the source acquisition");
  assert.equal(snapshot.packet.timestamp, timestamp); assert.equal(snapshot.acquiredAtArrival, 1000);
});

test("replacement, membership changes and disconnect reset only the affected group histories", () => {
  const s = session(), metrics = new GroupMetrics(); subscribe(s, 1, 0); subscribe(s, 2, 1);
  sample(s, 1, 1000, 1100); sample(s, 2, 1060, 1100);
  const oldKey = metrics.update(s, 1100).groups[0].key;
  subscribe(s, 1, 0); sample(s, 1, 1190, 1200); sample(s, 2, 1200, 1200);
  let result = metrics.update(s, 1200);
  assert.notEqual(result.groups[0].key, oldKey); assert.equal(result.lag, 15);
  subscribe(s, 3, 0); result = metrics.update(s, 1200); assert.equal(result.lag, 40 / 3, "The available group retains its history when a member of another group is missing");
  s.stop(3); result = metrics.update(s, 1200); assert.equal(result.groups[0].averageLag, 10);
  s.stop(1); assert.equal(metrics.update(s, 1200).groups.length, 1);
  s.retire(); assert.deepEqual(metrics.update(s, 1201), { groups: [], arrival: undefined, lag: undefined, missRate: undefined });
});


test("available group averages use arithmetic mean, including signed lags and zero", () => {
  const s = session(true), metrics = new GroupMetrics();
  for (const group of [0, 1, 2]) subscribe(s, group + 1, group);
  sample(s, 1, 998, 1000); sample(s, 2, 997, 1000); sample(s, 3, 960, 1000);
  assert.equal(metrics.update(s, 1000).lag, 15, "Mean of 2, 3, 40 is 15, not the median 3");
  sample(s, 3, 960, 1000, null);
  assert.equal(metrics.update(s, 1000).lag, 2.5);
  sample(s, 1, 998, 1000, null); sample(s, 2, 997, 1000, null);
  assert.equal(metrics.update(s, 1000).lag, undefined, "Dash only when no eligible group has data");
  sample(s, 1, 990, 1000, 1010); sample(s, 2, 1000, 1000);
  assert.equal(metrics.update(s, 1000).lag, -5, "Negative actual target lags and zero are retained");
});


test("metric labels reuse display group names and retain an unambiguous fallback", () => {
  const c = session().capabilities!;
  assert.equal(groupLabel(c, 0), "Poses · Group 0");
  assert.equal(groupLabel(c, 1), "Inputs · Group 1");
  assert.equal(groupLabel(c, 2), "Rest skeleton · Group 2");
  assert.equal(groupLabel(undefined, 7), "Group 7");
  assert.equal(groupLabel({ groups: [60], skeletons: [], descriptors: [] }, 0), "Group 0");
});


test("frame age and effect lag use distinct endpoints with the selected sample's real times", () => {
  const s = session(); subscribe(s, 1, 0);
  // A large server epoch detects conversion to Number before subtracting clocks.
  const epoch = 9_007_199_254_740_993n;
  setClock(s, { offset: epoch, delay: 100_000n, at: 0 });
  sample(s, 1, 100, 115, 110);
  const snapshot = s.active.get(1)!.bundles[0]!;
  snapshot.packet.timestamp += epoch; snapshot.packet.predictedFor! += epoch;
  const measure = (now: number, photon = 0) => new GroupMetrics().update(s, now, photon).groups[0];
  for (const [photon, lag] of [[0, 10], [5, 15], [30, 40]]) {
    s.consume(120, photon);
    const result = measure(120, photon);
    assert.equal(result.age, 20, "Acquisition-to-compute never includes photon delay");
    assert.equal(result.lag, lag, "Photon delay is added exactly once to represented-time-to-effect");
  }
  assert.equal(measure(105, 0).lag, -5, "Actual represented time ahead of compute remains signed");
  assert.equal(measure(125, 5).age, 25, "Genuine repeated use gets older");
  assert.equal(measure(125, 5).lag, 20);
  s.active.get(1)!.bundles[0]!.arrivedAt = 600;
  assert.equal(measure(616).age, undefined, "Repeated delivery cannot refresh an acquisition no longer used");
  assert.equal(measure(616).lag, undefined, "Idle time after the stale cutoff is not frame use");
  snapshot.packet.predictedFor = null;
  assert.equal(measure(120, 5).age, 20, "Unknown prediction does not hide a known acquisition");
  assert.equal(measure(120, 5).lag, undefined, "A requested horizon cannot invent represented time");
  setClock(s, undefined);
  assert.equal(measure(120, 5).age, undefined);
  assert.equal(measure(120, 5).lag, undefined);
});

test("both intervals use the selected prediction and conservatively retain each endpoint within a group", () => {
  const s = session(), first = subscribe(s, 1, 0); subscribe(s, 2, 0);
  sample(s, 1, 100, 115, 110);
  const used = first.bundles[0]!;
  sample(s, 1, 115, 119, 150);
  first.bundles[0]!.consumed = used;
  sample(s, 2, 105, 117, 108);
  const result = new GroupMetrics().update(s, 120, 5).groups[0];
  assert.equal(result.age, 20, "The selected older acquisition, not newest receipt, starts age");
  assert.equal(result.lag, 17, "Oldest represented time can come from another consumed subscription");
  assert.equal(result.averageAge, 20);
  assert.equal(first.bundles[0]!.packet.timestamp, ns(115), "Measuring does not rewrite acquisitions");
  assert.equal(used.packet.timestamp, ns(100));
});
