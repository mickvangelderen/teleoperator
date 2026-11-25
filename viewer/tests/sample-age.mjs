import assert from "node:assert/strict";

export async function checkSampleAge(page, output) {
  await page.waitForFunction(() => document.querySelector("#age-metric").dataset.status === "Fresh");
  await page.waitForFunction(() => document.querySelector(".sample-age-line").getAttribute("d").includes("L"));
  const threshold = await page.locator("#delivery-health-detail").textContent();
  assert.match(threshold, /^Delivery: fresh · \d+\.\d ms · late above \d+\.\d ms$/);
  assert.equal(await page.locator("#age-chart > :not(path)").count(), 0, "The inline graph has no axes or labels");
  assert.equal(await page.locator(".metric").count(), 6);
  assert.equal(await page.locator(".metric-chart").count(), 6);
  assert.equal(await page.locator(".metrics #status").count(), 0);
  assert.equal(await page.locator(".arrival-requested-line").count(), 3, "On-change groups have no requested cadence line");
  assert.equal(await page.locator(".metric").last().getAttribute("id"), "frame-metric");
  assert.doesNotMatch(await page.locator(".metrics").innerText(), /average|rolling|one-way|Late above|Requested|\bFresh\b/);
  assert.equal(await page.locator("#delivery-status, #age-metric .status-dot, #requested-rate").count(), 0);
  assert.equal(await page.locator("#delivery-health-detail").isVisible(), false);
  await page.locator("#age-chart").hover();
  assert.equal(await page.locator("#delivery-health-detail").isVisible(), true);
  assert.match(await page.locator("#age-chart-tooltip").textContent(), /5 s averages/);
  assert.ok(await page.locator("#age-chart-tooltip .group-value").count() > 0);
  await page.locator("#arrival-chart").hover();
  assert.equal(await page.locator("#arrival-chart-tooltip").isVisible(), true);
  assert.match(await page.locator("#arrival-chart-tooltip").textContent(), /Solid.*Dashed/);
  assert.equal(await page.locator("#arrival-chart-tooltip .group-label").count(), 4);
  await page.mouse.move(0, 0);
  assert.equal(await page.locator("#arrival-chart-tooltip").isVisible(), false);
  const colors = await page.evaluate(() => ({
    controls: [...document.querySelectorAll(".subscription-list [data-action=select]")].map(e => e.style.getPropertyValue("--group-color")),
    arrival: [...document.querySelectorAll(".arrival-actual-line")].map(e => e.getAttribute("stroke")),
    age: [...document.querySelectorAll(".sample-age-line")].map(e => e.getAttribute("stroke")),
  }));
  assert.deepEqual(colors.arrival, colors.controls);
  assert.deepEqual(colors.age, colors.controls.slice(0, 3));
  assert.notEqual(colors.controls[0], colors.controls[1]);
  for (const card of await page.locator(".metric").all()) {
    const graph = await card.locator("svg").boundingBox(), value = await card.locator(".metric-value").boundingBox();
    assert.ok(graph.y >= value.y + value.height && graph.width > 150, "Graphs have their own full-width row");
  }
  await page.locator(".metrics").screenshot({ path: output + "sample-age-healthy.png" });
  await page.evaluate(async () => {
    const sessionUrl = performance.getEntriesByType("resource").find(e => new URL(e.name).pathname === "/src/session.ts")?.name ?? "/src/session.ts";
    const { Session } = await import(sessionUrl);
    const { interceptPublications } = await import("/tests/session-fixture.ts");
    const deliveryHealth = Session.prototype.deliveryHealth, changeSchedule = Session.prototype.changeSchedule;
    window.restoreDeliveryTraffic = () => { restore(); Session.prototype.deliveryHealth = deliveryHealth; Session.prototype.changeSchedule = changeSchedule; delete window.testDeliveryHealth; };
    // Isolate delivery silence from cadence changes, which deliberately reset the baseline.
    Session.prototype.changeSchedule = function (id, schedule) {
      const current = this.active.get(id)?.request;
      return changeSchedule.call(this, id, current ? { ...schedule, interval: current.interval } : schedule);
    };
    Session.prototype.deliveryHealth = function (...args) { return window.testDeliveryHealth = deliveryHealth.apply(this, args); };
    // Deliver valid samples with a measured transport delay, then exercise
    // actual silence separately once the renderer has shown the late samples.
    let paused = false;
    const restore = interceptPublications(Session.prototype, (_, bytes, at, deliver) => {
      if (paused) return null;
      const delayed = Uint8Array.from(bytes);
      const view = new DataView(delayed.buffer);
      view.setBigUint64(5, view.getBigUint64(5, true) - 180_000_000n, true);
      return deliver(delayed);
    });
    window.pauseDeliveryTraffic = () => { paused = true; };
  });
  try {
    await page.waitForFunction(() => document.querySelector("#age-metric").dataset.status === "Late");
    await page.waitForFunction(() => window.trackingScene.latest[2]?.poses.some(p => p.stale));
    const scene = await page.evaluate(async () => {
      const Color = window.trackingScene.bodyPoints.material.color.constructor;
      const view = window.trackingScene;
      const points = Array.from({ length: view.bodyPoints.geometry.drawRange.count }, (_, i) => new Color().fromBufferAttribute(view.bodyPoints.geometry.getAttribute("color"), i).getHexString());
      const models = [];
      for (const { group } of view.poses.values()) if (group.visible) group.traverse(object => {
        for (const m of [].concat(object.material ?? [])) if (m.color) models.push(m.color.getHexString());
      });
      return { points, models };
    });
    assert.ok(scene.points.length > 0 && scene.points.every(color => color === "c44235"), "Late delivery makes the live skeleton red");
    assert.ok(scene.models.length > 0 && scene.models.every(color => color === "c44235"), "Late delivery also makes headset and controllers red");
    await page.locator("#poses").screenshot({ path: output + "tracking-late.png" });
    const frozen = await page.evaluate(() => window.testDeliveryHealth.streams.map(s => ({ id: s.id, threshold: s.thresholdMs })));
    await page.evaluate(() => { window.pauseDeliveryTraffic(); delete window.pauseDeliveryTraffic; });
    await page.waitForFunction(() => document.querySelector("#age-metric").dataset.status === "Stalled" && document.querySelector("#sample-age").textContent === "—");
    assert.equal(await page.locator("#status").textContent(), "Connected");
    assert.deepEqual(await page.evaluate(() => window.testDeliveryHealth.streams.map(s => ({ id: s.id, threshold: s.thresholdMs }))), frozen, "Silence must not relax the underlying delivery threshold");
    assert.match(await page.locator("#delivery-health-detail").textContent(), /^Delivery: no new samples · — · late above \d+\.\d ms$/, "Delivery threshold stays explicitly separate from sample age");
    assert.deepEqual(await page.locator(".sample-age-line").evaluateAll(lines => lines.map(e => e.getAttribute("stroke"))), colors.age, "Lateness does not change group identity");
    await page.waitForFunction(() => parseFloat(document.querySelector("#arrival-rate").textContent) === 0);
    assert.ok(parseFloat(await page.locator("#frame-rate").textContent()) > 0, "Rendering continues during a delivery pause");
    assert.match(await page.locator("#estimated-latency").textContent(), /ms$/, "Clock probes continue independently of publication delivery");
    await page.locator(".metrics").screenshot({ path: output + "sample-age-late.png" });
    await page.locator("#continuous-render").uncheck();
    await page.waitForFunction(() => document.querySelector("#frame-rate").textContent === "0 fps");
    await page.locator("#skeleton-view").selectOption("rest");
    await page.waitForFunction(() => window.trackingScene.latest[2]?.poses.every(p => !p.stale) && window.trackingScene.bodyPoints.geometry.drawRange.count === 70);
    const rest = await page.evaluate(async () => {
      const Color = window.trackingScene.bodyPoints.material.color.constructor;
      return new Color().fromBufferAttribute(window.trackingScene.bodyPoints.geometry.getAttribute("color"), 0).getHexString();
    });
    assert.equal(rest, "78847d", "Rest poses stay neutral during live delivery pauses");
  } finally {
    await page.locator("#skeleton-view").selectOption("live");
    await page.locator("#continuous-render").check();
    await page.evaluate(() => { window.restoreDeliveryTraffic(); delete window.restoreDeliveryTraffic; });
  }
  await page.waitForFunction(() => document.querySelector("#age-metric").dataset.status === "Fresh");
}
