import assert from "node:assert/strict";

// The caller supplies a failing signaling endpoint; no device is needed.
export async function checkFrameRate(page) {
  const counts = await page.evaluate(async () => {
    const { SpatialView } = await import("/src/spatial.ts");
    const { profiler } = await import("/src/performance.ts");
    const renderFrame = SpatialView.prototype.renderFrame;
    const view = await new Promise(resolve => {
      SpatialView.prototype.renderFrame = function () {
        SpatialView.prototype.renderFrame = renderFrame;
        renderFrame.call(this); resolve(this);
      };
    });
    window.frameRateView = view;
    const continuous = view.continuous, enabled = profiler.enabled;
    try {
      view.setContinuousRendering(false);
      await new Promise(resolve => setTimeout(resolve, 1100));
      const idle = view.frameRate(performance.now());
      profiler.stop();
      view.setView("iso", 1); view.renderFrame();
      const rendered = view.frameRate(performance.now());
      view.renderFrame();
      const unchanged = view.frameRate(performance.now());
      profiler.reset();
      const reset = view.frameRate(performance.now());
      profiler.start();
      return { idle, rendered, unchanged, reset, restarted: view.frameRate(performance.now()) };
    } finally {
      view.setContinuousRendering(continuous);
      if (enabled) profiler.start(); else profiler.stop();
    }
  });
  assert.deepEqual(counts, { idle: 0, rendered: 1, unchanged: 1, reset: 1, restarted: 1 }, "FPS counts renders independently of animation callbacks and profiling");
  try {
    for (let attempt = 0; attempt < 3; attempt++) {
      const response = page.waitForResponse(r => r.url().endsWith("/api/offer") && r.status() === 503);
      const count = await page.evaluate(() => {
        const now = performance.now(), view = window.frameRateView;
        const before = view.frameRate(now);
        document.querySelector("#connect").click();
        return { before, after: view.frameRate(now) };
      });
      assert.ok(count.before > 0);
      assert.equal(count.after, count.before, "Connecting preserves the renderer's frame count");
      await response;
      await page.locator("#error").waitFor({ state: "visible" });
      assert.equal(await page.locator("#status").innerText(), "Disconnected");
      assert.match(await page.locator("#error").textContent(), /Signaling failed \(503\)/);
      assert.equal(await page.locator("#sample-summary").isVisible(), false);
      assert.equal(await page.locator("#subscription-prompt").innerText(), await page.locator("#error").innerText());
    }
  } finally { await page.evaluate(() => { delete window.frameRateView; }); }
}

export async function checkMetricAverages(page) {
  const result = await page.evaluate(async () => {
    const sessionUrl = performance.getEntriesByType("resource").find(e => new URL(e.name).pathname === "/src/session.ts")?.name ?? "/src/session.ts";
    const { Session } = await import(sessionUrl);
    const { SpatialView } = await import("/src/spatial.ts");
    const requestFrame = window.requestAnimationFrame, sampleAge = Session.prototype.sampleAge, sampleLag = Session.prototype.sampleLag;
    const deliveryHealth = Session.prototype.deliveryHealth, latency = Session.prototype.latestNetworkLatency;
    const { interceptPublications } = await import("/tests/session-fixture.ts");
    const frameRate = SpatialView.prototype.frameRate;
    const subscriptions = new Set();
    let estimate = 50, usedOldFrameTime = false;
    window.requestAnimationFrame = callback => requestFrame(time => callback(time - 250));
    Session.prototype.sampleAge = function (_timestamp, now) {
      if (performance.now() - now > 100) usedOldFrameTime = true;
      return estimate;
    };
    Session.prototype.sampleLag = function (timestamp, now, photon = 0) {
      const age = this.sampleAge(timestamp, now);
      return age === undefined ? undefined : age + photon;
    };
    Session.prototype.latestNetworkLatency = () => estimate;
    SpatialView.prototype.frameRate = () => Math.max(0, estimate ?? 0);
    Session.prototype.deliveryHealth = function (now) {
      const result = deliveryHealth.call(this, now);
      // These injected display values are not observations for the real
      // transport baseline; keep the fixture's status consistent with them.
      result.status = estimate === undefined ? "Unknown" : "Fresh";
      for (const stream of result.streams) {
        stream.status = estimate === undefined ? "Unknown" : "Fresh";
        stream.deliveryMs = estimate;
        stream.thresholdMs = estimate === undefined ? undefined : estimate + 20;
      }
      return result;
    };
    const restore = interceptPublications(Session.prototype, (session, _, arrived, deliver) => {
      const packet = deliver();
      if (packet) {
        const sub = session.active.get(packet.id);
        if (sub.request.bundles[0].length > 0) {
          // This display fixture provides a represented instant for every group.
          packet.predictedFor ??= packet.timestamp;
          sub.arrivals = Array(Math.max(0, estimate ?? 0)).fill(arrived);
          subscriptions.add(sub);
        }
      }
      return packet;
    });
    const read = () => Object.fromEntries(["sample-lag", "sample-age", "estimated-latency", "arrival-rate", "frame-rate", "delivery-health-detail"].map(id => [id, document.getElementById(id).textContent]));
    const wait = ms => new Promise(resolve => setTimeout(resolve, ms));
    try {
      await wait(2100);
      const baseline = read();
      estimate = 1000; await wait(200);
      const spike = read();
      const graphSpikes = ["#lag-chart path", ".sample-age-line", "#latency-chart path", ".arrival-actual-line", "#frame-chart path"].map(selector => {
        const path = document.querySelector(selector).getAttribute("d");
        const y = [...path.matchAll(/[ML]-?[\d.]+,(-?[\d.]+)/g)].map(match => Number(match[1]));
        return { selector, changed: Math.abs(y.at(-1) - y.at(-4)) > 1 };
      });
      estimate = 75; await wait(2100);
      const sustained = read();
      estimate = undefined; await wait(100);
      const missing = read();
      estimate = -3; await wait(100);
      const ahead = read()["sample-lag"];
      const input = document.querySelector("#render-to-photon");
      input.value = "30"; input.dispatchEvent(new Event("input", { bubbles: true }));
      await wait(2100);
      const changed = read()["sample-lag"];
      input.value = "-1"; input.dispatchEvent(new Event("input", { bubbles: true }));
      await wait(100);
      const invalid = read()["sample-lag"];
      return { baseline, spike, graphSpikes, sustained, missing, ahead, changed, invalid, usedOldFrameTime };
    } finally {
      window.requestAnimationFrame = requestFrame; Session.prototype.sampleAge = sampleAge; Session.prototype.sampleLag = sampleLag;
      Session.prototype.deliveryHealth = deliveryHealth; Session.prototype.latestNetworkLatency = latency;
      restore(); SpatialView.prototype.frameRate = frameRate;
      for (const sub of subscriptions) sub.arrivals.length = 0;
      const input = document.querySelector("#render-to-photon");
      input.value = "0"; input.dispatchEvent(new Event("input", { bubbles: true }));
    }
  });
  const expected = value => ({ "sample-lag": `${value}.00 ms`, "sample-age": `${value}.0 ms`, "estimated-latency": `${value}.00 ms`, "arrival-rate": `${value}.0 Hz`, "frame-rate": `${value} fps`, "delivery-health-detail": `Delivery: fresh · ${value}.0 ms · late above ${value + 20}.0 ms` });
  assert.deepEqual(result.baseline, expected(50));
  for (const id of ["sample-lag", "sample-age", "estimated-latency", "arrival-rate", "frame-rate"]) {
    const value = parseFloat(result.spike[id]);
    assert.ok(value > 50 && value < 1000, `${id} includes the brief spike in its average: ${result.spike[id]}`);
  }
  const delivery = result.spike["delivery-health-detail"].match(/^Delivery: fresh · ([\d.]+) ms · late above ([\d.]+) ms$/);
  assert.ok(delivery && Number(delivery[1]) > 50 && Number(delivery[1]) < 1000);
  assert.ok(Math.abs(Number(delivery[2]) - Number(delivery[1]) - 20) < 0.01, "The displayed threshold averages the same frames as the delivery time");
  for (const graph of result.graphSpikes) assert.equal(graph.changed, true, `${graph.selector} must still show the raw spike`);
  assert.deepEqual(result.sustained, expected(75), "All displayed values follow sustained changes within two seconds");
  for (const id of ["sample-lag", "sample-age", "estimated-latency", "delivery-health-detail"]) assert.equal(result.missing[id], id === "delivery-health-detail" ? "Delivery: unknown · — · late above —" : "—", "Missing estimates clear display history immediately");
  assert.equal(result.ahead, "-3.00 ms");
  assert.equal(result.changed, "27.00 ms", "Configured display delay changes lag at estimated effect exactly once");
  assert.deepEqual(result.invalid, result.changed, "Invalid display delays do not affect the calculation");
  assert.equal(result.usedOldFrameTime, false, "Sample lag uses current time rather than the earlier frame timestamp");
}

export async function checkFrameRefresh(page) {
  const result = await page.evaluate(async () => {
    const { profiler } = await import("/src/performance.ts");
    const table = document.querySelector("#subscriptions");
    const nodes = [...table.querySelectorAll("*")];
    let frames = 0, updates = 0, charts = 0, replacements = 0, unchangedAvailability = 0;
    const end = profiler.end, transfer = profiler.sampleTransfer;
    profiler.end = function (metric, start) {
      if (metric === "ui") updates++;
      return end.call(this, metric, start);
    };
    profiler.sampleTransfer = function (...args) { charts++; return transfer.apply(this, args); };
    const observer = new MutationObserver(records => {
      for (const record of records) {
        if (record.type === "childList") replacements += [...record.addedNodes, ...record.removedNodes].filter(n => n.nodeType === Node.ELEMENT_NODE).length;
        else if (record.oldValue === record.target.getAttribute("data-available")) unchangedAvailability++;
      }
    });
    observer.observe(table, { subtree: true, childList: true, attributes: true, attributeFilter: ["data-available"], attributeOldValue: true });
    try {
      await new Promise(resolve => {
        const tick = () => { if (++frames === 60) resolve(); else requestAnimationFrame(tick); };
        requestAnimationFrame(tick);
      });
      const current = table.querySelectorAll("*");
      return { frames, updates, charts, replacements, unchangedAvailability, retained: current.length === nodes.length && nodes.every((node, i) => current[i] === node) };
    } finally {
      profiler.end = end; profiler.sampleTransfer = transfer; observer.disconnect();
    }
  });
  assert.ok(Math.abs(result.updates - result.frames) <= 1, `UI must update with animation frames: ${JSON.stringify(result)}`);
  assert.ok(Math.abs(result.charts - result.frames) <= 1, "Performance panel must update with animation frames");
  assert.equal(result.retained, true);
  assert.equal(result.replacements, 0);
  assert.equal(result.unchangedAvailability, 0);
  return result;
}
