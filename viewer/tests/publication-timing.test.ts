import assert from "node:assert/strict";
import { test } from "node:test";
import { Session } from "./session-fixture";
import { timing } from "../src/protocol";
import { PublicationTiming, scheduleNeedsUpdate } from "../src/publication-timing";
import type { ClockEstimate } from "../src/clock";
import type { Timing } from "../src/protocol";

const ns = (ms: number) => BigInt(Math.round(ms * 1e6));
const mod = (a: bigint, b: bigint) => (a % b + b) % b;
const schedule = (rate = 60) => timing(rate) as Timing;
function frames(timing: PublicationTiming, start: number, cadence = 1000 / 60, count = 13) {
  let frame = start;
  for (let i = 0; i < count; i++) { frame = start + i * cadence; timing.frame(frame, frame + 1); }
  return frame + 1;
}

test("phase aligns publication plus prediction offset with display time across offsets, latency and rates", () => {
  for (const offset of [9_007_199_254_740_993n, -900_000_000n]) for (const transit of [0.5, 12, 80]) for (const rate of [30, 60, 90]) {
    const timing = new PublicationTiming(), cadence = 1000 / 90;
    const now = frames(timing, 1000, cadence);
    timing.received(2, now);
    const clock = { offset, delay: ns(2 * transit), at: now };
    const next = timing.schedule(schedule(rate), now, 20, clock, transit)!;
    assert.equal(next.interval, schedule(90).interval, "Automatic publication follows the observed display cadence");
    assert.ok(next.phase >= 0 && next.phase < next.interval);
    const lead = transit + 2 + 2;
    const renderAt = now + Math.ceil((2 * transit + 2 + 2 + 2) / cadence) * cadence;
    assert.equal(next.phase, mod(ns(renderAt - lead) + offset, next.interval));
    assert.ok(Math.abs(Number(next.predictionOffset) / 1e6 - (lead + 20)) < 1e-5);
    const publication = ns(renderAt - lead) + offset;
    assert.ok(Math.abs(Number(publication + next.predictionOffset - offset) / 1e6 - (renderAt + 20)) < 1e-5);
    assert.ok(Number(publication - offset) / 1e6 + transit + 2 <= renderAt - 1.999, "Arrival leaves decoding and margin before render");
  }
});

test("display delay changes prediction target without moving the publication away from its frame", () => {
  const timing = new PublicationTiming(), now = frames(timing, 1000);
  const clock = { offset: 123_456_789n, delay: ns(20), at: now };
  const before = timing.schedule(schedule(), now, 20, clock)!;
  for (const photon of [0, 60, 1000]) {
    const after = timing.schedule(before, now, photon, clock)!;
    assert.equal(after.phase, before.phase);
    assert.equal(after.predictionOffset - before.predictionOffset, ns(photon - 20));
    assert.equal(scheduleNeedsUpdate(before, after), true);
  }
});

test("timing waits for fresh clock and frame evidence after missing data, visibility or stalls", () => {
  const timing = new PublicationTiming();
  let now = frames(timing, 1000);
  let clock: ClockEstimate = { offset: 0n, delay: ns(10), at: now };
  assert.ok(timing.schedule(schedule(), now, 20, clock));
  assert.equal(timing.schedule(schedule(), now, 20), undefined);
  assert.equal(timing.schedule(schedule(), now, 20, { ...clock, at: now - 3001 }), undefined);
  timing.reset(now + 10);
  now = frames(timing, now + 20);
  assert.equal(timing.schedule(schedule(), now, 20, clock), undefined, "Pre-resume probes do not authorize timing changes");
  clock = { ...clock, at: now };
  assert.ok(timing.schedule(schedule(), now, 20, clock));
  now += 400;
  timing.frame(now, now);
  assert.equal(timing.schedule(schedule(), now, 20, clock), undefined);
  now = frames(timing, now + 16);
  assert.equal(timing.schedule(schedule(), now, 20, clock), undefined);
  assert.ok(timing.schedule(schedule(), now, 20, { ...clock, at: now }));
  assert.equal(timing.schedule(schedule(), now, -1, { ...clock, at: now }), undefined);
  assert.equal(timing.schedule(schedule(), now, 20, { ...clock, at: now }, 1001), undefined);
});

test("callback timestamps within browser clock precision retain timing history", () => {
  const tracker = new PublicationTiming();
  const clock = { offset: 0n, delay: ns(4), at: 1000 };
  for (let i = 0; i < 12; i++) {
    const stamp = 1000 + i * 10;
    tracker.frame(stamp, stamp - (i % 2 ? 0.100000003 : 0));
    tracker.received(0.3, stamp);
  }
  const next = tracker.schedule(schedule(100), 1110, 0, clock)!;
  assert.equal(next.computeLeadNs, ns(2.5));
  assert.equal(mod(next.phase + next.computeLeadNs, next.interval), 0n);

  tracker.frame(1120, 1119.899);
  assert.equal(tracker.schedule(schedule(100), 1120, 0, clock), undefined);
});

test("cadence changes and clock drift move the phase while noise stays within the circular deadband", () => {
  const timing = new PublicationTiming(), now = frames(timing, 1000);
  const clock = { offset: 0n, delay: ns(10), at: now };
  const first = timing.schedule(schedule(), now, 20, clock)!;
  const drifted = timing.schedule(first, now, 20, { ...clock, offset: ns(3) })!;
  assert.equal(mod(drifted.phase - first.phase, first.interval), ns(3));
  assert.equal(scheduleNeedsUpdate(first, drifted), true);
  const nextNow = frames(timing, now + 1000 / 80, 1000 / 80);
  const changed = timing.schedule(first, nextNow, 20, { ...clock, at: nextNow })!;
  assert.equal(changed.interval, 12_500_000n);
  assert.equal(scheduleNeedsUpdate(first, changed), true);
  const wrapped = { ...first, phase: first.interval - 200_000n };
  assert.equal(scheduleNeedsUpdate(wrapped, { ...wrapped, phase: 200_000n }), false);
  assert.equal(scheduleNeedsUpdate(first, { ...first, predictionOffset: first.predictionOffset + 400_000n }), false);
  assert.equal(scheduleNeedsUpdate(first, { ...first, predictionOffset: first.predictionOffset - 600_000n }), true);
});

test("automatic rate follows 100 Hz rendering, respects device limits, and ignores isolated missed frames", () => {
  const timing = new PublicationTiming(), now = frames(timing, 1000, 10);
  const clock = { offset: 0n, delay: ns(6), at: now };
  const matched = timing.schedule(schedule(60), now, 20, clock, undefined, 200)!;
  assert.equal(matched.interval, 10_000_000n);
  assert.equal(scheduleNeedsUpdate(schedule(60), matched), true);
  const limited = timing.schedule(matched, now, 20, clock, undefined, 90)!;
  assert.equal(limited.interval, 11_111_112n, "Never exceed the group's advertised maximum rate");
  timing.frame(now + 29, now + 30);
  assert.equal(timing.schedule(matched, now + 30, 20, clock, undefined, 200)!.interval, matched.interval);
  const stalled = new PublicationTiming();
  for (const at of [1000, 1010, 1020, 1120, 1220]) stalled.frame(at, at + 1);
  assert.equal(stalled.schedule(matched, 1221, 20, { ...clock, at: 1221 }), undefined,
    "Mixed short frames and long stalls must not produce a guessed rate or interrupt rendering");
});

test("ordinary decode cost is covered without predicting extra frames after one processing stall", () => {
  const timing = new PublicationTiming(), now = frames(timing, 1000);
  const clock = { offset: 0n, delay: ns(10), at: now };
  for (let i = 0; i < 20; i++) timing.received(2, now);
  const before = timing.schedule(schedule(), now, 20, clock)!;
  timing.received(100, now);
  const after = timing.schedule(schedule(), now, 20, clock)!;
  assert.deepEqual(after, before, "One isolated stall must not determine the next two seconds of predictions");
  for (let i = 0; i < 20; i++) timing.received(4, now);
  assert.equal(timing.schedule(schedule(), now, 20, clock)!.predictionOffset - before.predictionOffset, ns(2));
});

test("a warm decode window replaces the startup allowances with measured frame and decode costs", () => {
  const tracker = new PublicationTiming(), now = frames(tracker, 1000, 10);
  const clock = { offset: 0n, delay: ns(4), at: now };
  const pathMs = 3;
  const cold = tracker.schedule(schedule(100), now, 0, clock, pathMs)!;
  for (let i = 0; i < 8; i++) tracker.received(0.4, now);
  const warm = tracker.schedule(schedule(100), now, 0, clock, pathMs)!;
  // At steady cadence there is one resolution allowance on the measured
  // decode duration and one on the frame deadline.
  assert.equal(warm.predictionOffset, ns(3 + 0.4 + 0.1 + 0.1));
  assert.ok(warm.predictionOffset < cold.predictionOffset);
  assert.equal(mod(warm.phase + warm.predictionOffset, warm.interval),
    mod(cold.phase + cold.predictionOffset, cold.interval));
});

test("delivery timing uses distinct continuous acquisitions independently of represented times", () => {
  const session = new Session();
  session.receive({ tag: 2, version: 1 });
  session.receive({ tag: 3, capabilities: { groups: [100], skeletons: [], descriptors: [
    { id: "value", name: "", description: "", kind: 1, formats: [2], spaces: [], group: 0 },
  ] } });
  const request = { ...schedule(100), predictionOffset: ns(3), id: 1, group: 0, delivery: 1,
    bundles: [[{ descriptor: 0, format: 2, space: 0 }]], sequenceNumberFormat: null };
  session.request(request);
  session.receive({ tag: 5, id: 1 });
  const sub = session.active.get(1)!;
  const tracker = new PublicationTiming();
  const now = frames(tracker, 1000, 10);
  const clock = { offset: ns(5000), delay: ns(4), at: now };
  for (let i = 0; i < 8; i++) tracker.received(0.3, now);
  const estimate = () => tracker.schedule(request, now, 0, clock, 2, 100, sub)!;
  const baseline = estimate();
  let slot = 350;
  function publish(delay: number, targetOffset: number | null = 3, advance = true) {
    if (advance) slot += 10;
    const bytes = new Uint8Array(21), view = new DataView(bytes.buffer);
    view.setUint32(0, 1, true);
    view.setBigUint64(4, clock.offset + ns(slot - 0.5), true);
    view.setBigUint64(12, targetOffset === null ? 0xffffffffffffffffn : clock.offset + ns(slot + targetOffset), true);
    session.tracking(bytes, slot + delay);
  }
  for (const target of [3, 2, -1, null, 100, -15, null]) publish(8, target);
  for (let i = 1; i <= 5; i++) publish(8 + i, 3, false);
  assert.deepEqual(estimate(), baseline, "Repeated deliveries of an acquisition only count once");
  publish(8, null);
  const measured = estimate();
  assert.equal(measured.computeLeadNs - baseline.computeLeadNs, ns(6));
  assert.equal(mod(measured.phase + measured.predictionOffset, request.interval),
    mod(baseline.phase + baseline.predictionOffset, request.interval));
  const laterEffect = tracker.schedule(request, now, 50, clock, 2, 100, sub)!;
  assert.equal(laterEffect.computeLeadNs, measured.computeLeadNs);
  assert.equal(laterEffect.phase, measured.phase);
  assert.equal(laterEffect.predictionOffset - measured.predictionOffset, ns(50));

  const observations = sub.deliveryObservations;
  session.changeSchedule(1, { ...request, predictionOffset: ns(80) }, now);
  assert.equal(sub.deliveryObservations, observations);
  assert.equal(estimate().computeLeadNs, measured.computeLeadNs);
  for (const target of [-50, null, 180, 0]) {
    publish(8, target);
    assert.equal(estimate().computeLeadNs, measured.computeLeadNs);
  }
  publish(90, -40);
  assert.equal(estimate().computeLeadNs, measured.computeLeadNs, "An isolated stall does not set the budget");
  const nextGrid = { ...request, phase: ns(1) };
  session.changeSchedule(1, nextGrid, slot + 90, ns(7));
  assert.equal(sub.computeLeadNs, ns(7));
  assert.equal(sub.deliveryObservations, observations);
  assert.equal(estimate().computeLeadNs, measured.computeLeadNs, "Prior measurements retain their original publication grid");
  slot += 101;
  for (let i = 0; i < 10; i++) publish(90, null);
  assert.equal(estimate().computeLeadNs - baseline.computeLeadNs, ns(10), "One period bounds the variation margin");
  session.changeSchedule(1, nextGrid, now);
  assert.equal(sub.computeLeadNs, undefined, "A manual schedule has no browser compute plan");

  // Six slower ordinary packets in a hundred merit a longer lead. A single
  // delayed packet in the same window must not determine the schedule.
  const steady = new PublicationTiming(), later = frames(steady, 4000, 10);
  slot = 3000 + Number(nextGrid.phase) / 1e6;
  for (let i = 0; i < 93; i++) publish(2, null);
  for (let i = 0; i < 6; i++) publish(6, null);
  publish(35, null);
  for (let i = 0; i < 8; i++) steady.received(0.3, later);
  const next = steady.schedule(request, later, 0, { ...clock, at: later }, 2, 100, sub)!;
  assert.equal(next.computeLeadNs - baseline.computeLeadNs, ns(4));
  const plan = () => steady.schedule(request, later, 0, { ...clock, at: later }, 2, 100, sub)!;
  for (const [maxMissPercent, added] of [[100, 0], [10, 0], [2.5, 4], [0, 10], [5, 4]]) {
    steady.configure({ maxMissPercent });
    assert.equal(plan().computeLeadNs - baseline.computeLeadNs, ns(added));
  }
  for (const invalid of [-1, 101, NaN, Infinity]) {
    assert.throws(() => steady.configure({ maxMissPercent: invalid }), RangeError);
  }
  for (const invalid of [-1, NaN, Infinity, Number.MAX_VALUE]) {
    assert.throws(() => steady.configure({ maxMissPercent: 50, fixedLeadMs: invalid }), RangeError);
  }
  assert.equal(plan().computeLeadNs, next.computeLeadNs, "Invalid edits preserve the last valid settings");
});
