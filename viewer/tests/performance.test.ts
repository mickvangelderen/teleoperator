import { test } from "node:test";
import assert from "node:assert/strict";
import { GpuTimer, MetricHistory, profiler, summarize } from "../src/performance";

test("sparse measurements stay on the graph for 30 s and leave the table after 5 s", () => {
  const history = new MetricHistory();
  for (const [at, value] of [[9_999, 100], [10_000, 90], [15_000, 80], [35_000, 70],
    [35_001, 12], [38_000, 3], [39_000, 1], [40_000, 4], [40_001, 50]]) history.add(at, value);
  history.add(40_002, NaN); history.add(40_002, -1);
  const capture = history.snapshot(40_000);
  assert.deepEqual(capture.samples.map(sample => sample.value), [90, 80, 70, 12, 3, 1, 4]);
  assert.deepEqual(capture.summary, { average: 5, current: 4, median: 3.5, p95: 12, max: 12 });
  const quiet = history.snapshot(45_001);
  assert.deepEqual(quiet.samples.map(sample => sample.value), [70, 12, 3, 1, 4, 50]);
  assert.equal(quiet.summary, null);
  assert.deepEqual(history.snapshot(70_002).samples, []);
  history.clear();
  assert.deepEqual(history.snapshot(40_001), { samples: [], summary: null });
  assert.equal(summarize([{ value: 1 }, { value: 100 }, { value: 2 }])?.median, 2);
});

test("a 1 kHz series plots a full 30 s with its spikes and summarizes every recent sample", () => {
  const history = new MetricHistory();
  for (let at = 0; at <= 42_025; at++) {
    let value = 2;
    if (at === 20_011) value = 1_000;
    if (at > 37_025 && at % 10 === 0) value = 12;
    history.add(at, value);
  }
  const { samples, summary } = history.snapshot(42_025);
  assert.deepEqual(samples[0], { at: 12_025, value: 2 });
  assert.deepEqual(samples.at(-1), { at: 42_025, value: 2 });
  assert.ok(samples.some(sample => sample.at === 20_011 && sample.value === 1_000));
  assert.ok(samples.length < 2_500, "Canvas work stays bounded as the measurement rate rises");
  assert.deepEqual(summary, { average: 3, current: 2, median: 2, p95: 12, max: 12 });
});

test("payload graphs keep one-second transfer rates and table averages expire after 5 s", context => {
  let now = 40_000;
  context.mock.method(performance, "now", () => now);
  profiler.start();
  try {
    for (const [at, bytes] of [[10_000, 90_000], [35_000, 10_000], [36_000, 4_000], [36_300, 2_000]]) {
      profiler.transfer("received", bytes, at);
      profiler.sampleTransfer(at);
    }
    profiler.sampleTransfer(now);
    const capture = profiler.snapshot(), received = capture.transfer.find(series => series.key === "received")!;
    assert.equal(capture.windowMs, 30_000);
    assert.deepEqual(received.samples.map(sample => sample.value), [90, 10, 4, 6, 0]);
    assert.deepEqual(received.summary, { average: 10 / 3, current: 0, median: 4, p95: 6, max: 6 });
    now += 5_000;
    const quiet = profiler.snapshot().transfer.find(series => series.key === "received")!;
    assert.equal(quiet.summary, null);
    assert.deepEqual(quiet.samples.map(sample => sample.value), [10, 4, 6, 0]);
  } finally { profiler.stop(); }
});

function gpuFixture() {
  let available = false, disjoint = false, lost = false, deleted = 0, reads = 0;
  const statuses: string[] = [];
  const query = {} as WebGLQuery;
  const gl = {
    QUERY_RESULT_AVAILABLE: 1, QUERY_RESULT: 2,
    getExtension: () => ({ TIME_ELAPSED_EXT: 3, GPU_DISJOINT_EXT: 4 }),
    createQuery: () => query, beginQuery() {}, endQuery() {},
    deleteQuery() { deleted++; }, isContextLost: () => lost,
    getParameter: () => disjoint,
    getQueryParameter: (_query: WebGLQuery, key: number) => {
      if (key === 1) return available;
      reads++; return 2_500_000;
    },
  } as unknown as WebGL2RenderingContext;
  return {
    gl, query, statuses,
    timer: new GpuTimer(gl, status => statuses.push(status)),
    ready() { available = true; }, disjoint() { disjoint = true; }, loseContext() { lost = true; },
    deleted: () => deleted, reads: () => reads,
  };
}

test("GPU timing never reads an unfinished query or queues overlapping queries", context => {
  context.mock.timers.enable({ apis: ["setTimeout"] });
  const f = gpuFixture(), results: number[] = [];
  assert.equal(f.timer.begin(0), f.query);
  f.timer.end(f.query, ms => results.push(ms));
  assert.equal(f.reads(), 0);
  context.mock.timers.tick(16);
  assert.equal(f.reads(), 0);
  assert.equal(f.timer.begin(250), null);
  f.ready(); context.mock.timers.tick(16);
  assert.deepEqual(results, [2.5]); assert.equal(f.deleted(), 1);
  assert.equal(f.timer.begin(199), null);
  assert.equal(f.timer.begin(250), f.query);
  f.timer.end(f.query, ms => results.push(ms));
  f.timer.cancel(); context.mock.timers.tick(100);
  assert.deepEqual(results, [2.5]); assert.equal(f.deleted(), 2);
});

test("unreliable, lost-context, timed-out and unsupported GPU samples are not reported", context => {
  context.mock.timers.enable({ apis: ["setTimeout"] });
  let now = 0;
  context.mock.method(performance, "now", () => now);
  for (const failure of ["disjoint", "context", "timeout"]) {
    const f = gpuFixture(), results: number[] = [];
    const query = f.timer.begin(0);
    assert.ok(query);
    f.timer.end(query, ms => results.push(ms));
    if (failure === "disjoint") f.disjoint();
    if (failure === "context") f.loseContext();
    if (failure === "timeout") now += 2001;
    context.mock.timers.tick(16);
    assert.deepEqual(results, []);
    assert.equal(f.deleted(), 1); assert.equal(f.reads(), 0);
    assert.match(f.statuses.at(-1)!, /discarded|context lost/);
  }
  const statuses: string[] = [];
  const unsupported = new GpuTimer({ getExtension: () => null } as unknown as WebGL2RenderingContext, status => statuses.push(status));
  assert.equal(unsupported.begin(0), null);
  assert.match(statuses[0], /unavailable/);
});


test("arrival intervals are per stream, measured at reception and reset on a new stream", context => {
  context.mock.method(performance, "now", () => 1000);
  profiler.start();
  profiler.trackingArrival(1, "session:1:1", 100, 100);
  profiler.trackingArrival(2, "session:2:2", 200, 102);
  profiler.trackingArrival(1, "session:1:1", 100, 110);
  profiler.trackingArrival(2, "session:2:2", 200, 127);
  profiler.trackingArrival(1, "session:1:3", 100, 600);
  profiler.trackingArrival(1, "session:1:3", 100, 620);
  const snapshot = profiler.snapshot();
  assert.deepEqual(snapshot.metrics.find(m => m.key === "trackingArrival")!.samples, [{ at: 110, value: 10 }, { at: 127, value: 25 }, { at: 620, value: 20 }]);
  profiler.sampleTransfer(1000);
  assert.equal(profiler.snapshot().transfer.find(m => m.key === "tracking")!.summary!.current, 0.8);
  profiler.stop();
});
