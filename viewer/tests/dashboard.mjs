import assert from "node:assert/strict";
import { spawn } from "node:child_process";
import { mkdir } from "node:fs/promises";
import { fileURLToPath } from "node:url";
import { setTimeout as pause } from "node:timers/promises";
import { chromium } from "playwright-core";
import { checkCapacityRecovery } from "./capacity-browser.mjs";

// Isolated UI validation: no operator server, no connection to a running viewer.
const port = Number(process.env.VIEWER_TEST_PORT ?? 5174), url = `http://127.0.0.1:${port}`;
assert.ok(port !== 5173 && Number.isInteger(port) && port > 0 && port < 65536);
const server = spawn(process.execPath, [fileURLToPath(new URL("../node_modules/vite/bin/vite.js", import.meta.url)), "--host", "127.0.0.1", "--port", String(port), "--strictPort"], {
  cwd: fileURLToPath(new URL("../", import.meta.url)), env: { ...process.env, XR_OPERATOR_URL: "http://127.0.0.1:1" }, stdio: ["ignore", "pipe", "pipe"],
});
let output = "", browser;
server.stdout.on("data", data => { output = (output + data).slice(-8192); });
server.stderr.on("data", data => { output = (output + data).slice(-8192); });
const exited = new Promise(resolve => server.once("exit", resolve));
try {
  const deadline = Date.now() + 10000;
  while (true) {
    assert.equal(server.exitCode, null, output);
    assert.ok(Date.now() < deadline, `Private viewer did not start: ${output}`);
    try { if (output.includes(`:${port}/`) && (await fetch(url)).ok) break; } catch { /* Wait for our private listener. */ }
    await pause(50);
  }
  browser = await chromium.launch({ executablePath: process.env.CHROMIUM_EXECUTABLE ?? "/opt/google/chrome/chrome", headless: true });
  await mkdir(fileURLToPath(new URL("../../.artifacts/viewer/dashboard/", import.meta.url)), { recursive: true });
  const page = await browser.newPage({ viewport: { width: 1440, height: 1000 } }), errors = [];
  page.on("pageerror", error => errors.push(error.message));
  await page.addInitScript(() => {
    // Drive the browser UI independently of services on the developer's LAN.
    window.EventSource = class {
      constructor() { window.testDiscovery = this; this.closed = false; }
      snapshot(endpoints) { this.onmessage({ data: JSON.stringify(endpoints) }); }
      close() { this.closed = true; }
    };
  });
  await page.goto(url);
  await page.waitForFunction(() => document.querySelector("#poses").dataset.assets === "ready");
  await checkCapacityRecovery(page);
  assert.equal(await page.title(), "Teleoperator protocol");
  assert.equal(await page.locator("header .brand").innerText(), "×\nTeleoperator protocol");
  assert.equal(await page.getByRole("heading", { level: 1 }).count(), 1);
  assert.equal(await page.getByRole("heading", { name: "Teleoperator protocol", level: 1 }).count(), 1);
  assert.equal(await page.locator(".page-heading, .header-note, footer").count(), 0);
  assert.doesNotMatch(await page.locator("body").innerText(), /A window into your device|DEVICE OBSERVABILITY|OPERATOR \/ CONNECTION/);
  assert.equal(await page.locator("header #connect").count(), 1);
  const dialog = page.getByRole("dialog", { name: "Choose an operator" });
  assert.equal(await dialog.isVisible(), true);
  assert.equal(await dialog.getByLabel("Operator address").inputValue(), "http://127.0.0.1:1");
  assert.equal(await page.locator("header #status").textContent(), "Disconnected");
  assert.equal(await page.locator("#sample-miss-rate").textContent(), "—");
  assert.equal(await page.locator("#render-to-photon").inputValue(), "0");
  await page.keyboard.press("Tab");
  assert.equal(await dialog.getByRole("button", { name: "Close operator picker" }).evaluate(el => el === document.activeElement), true);
  await page.keyboard.press("Escape");
  assert.equal(await dialog.isVisible(), false);
  assert.equal(await page.evaluate(() => window.testDiscovery.closed), true);
  assert.equal(await page.locator("#choose-operator").evaluate(el => el === document.activeElement), true);
  await page.keyboard.press("Enter");
  assert.equal(await dialog.isVisible(), true);

  // Real Session decoding/consumption and dashboard rendering with independent
  // synthetic input publications; the fixture never opens an operator connection.
  await page.evaluate(async () => {
    const { Connection } = await import("/src/connection.ts");
    const { timing } = await import("/src/protocol.ts");
    const { GroupMetrics } = await import("/src/group-metrics.ts");
    const { receive, tracking } = await import("/tests/session-fixture.ts");
    const measure = GroupMetrics.prototype.update;
    GroupMetrics.prototype.update = function (...args) { return window.frameMetrics = measure.apply(this, args); };
    const connect = Connection.prototype.connect, close = Connection.prototype.close;
    Connection.prototype.connect = async function () {
      const session = this.session;
      receive(session, { tag: 2, version: 1 });
      receive(session, { tag: 3, capabilities: { groups: [200, 200, 200], skeletons: [], descriptors: [0, 1, 2].map(group => ({ id: `input-${group}`, name: `Input ${group}`, description: "", group, kind: 2, formats: [1], spaces: [] })) } });
      session.clockEstimate = now => ({ offset: 0n, delay: 100000n, at: now });
      for (let group = 0; group < 3; group++) {
        const binding = [{ descriptor: group, format: 1, space: 0 }];
        session.request({ id: group + 1, group, delivery: 1, ...timing(60), sequenceNumberFormat: 2, bundles: group === 2 ? [[], binding] : [binding] });
        receive(session, { tag: 5, id: group + 1 });
      }
      let sequence = 0;
      const fixture = window.dashboardFixture = { session, lags: [20, 80], acquiredAges: [0, 0], missingTargets: [false, false], paused: false };
      const publish = () => {
        const now = performance.now();
        for (const group of [0, 1]) {
          if (group === 1 && fixture.paused) continue;
          const bytes = new Uint8Array(25), view = new DataView(bytes.buffer);
          view.setUint32(0, group + 1, true); view.setBigUint64(4, BigInt(Math.round((now - fixture.acquiredAges[group]) * 1e6)), true);
          view.setBigUint64(12, fixture.missingTargets[group] ? 0xffffffffffffffffn : BigInt(Math.round((now - fixture.lags[group]) * 1e6)), true); view.setUint32(20, sequence, true); bytes[24] = 1;
          tracking(session, bytes, now);
          session.active.get(group + 1).arrivals = Array(group ? 20 : 60).fill(now);
        }
        sequence++;
      };
      fixture.publish = publish;
      publish(); this.fixtureTimer = setInterval(publish, 20);
      this.state.status = "Connected"; this.state.detail = "UI metric fixture"; this.update(this.state);
    };
    Connection.prototype.close = function () { clearInterval(this.fixtureTimer); close.call(this); };
    window.restoreDashboard = () => { Connection.prototype.connect = connect; Connection.prototype.close = close; GroupMetrics.prototype.update = measure; };
  });
  await dialog.getByRole("button", { name: "Connect" }).click();
  await page.waitForFunction(() => document.querySelector("#arrival-rate").textContent === "40.0 Hz");
  await page.waitForTimeout(5100);
  assert.equal(await page.locator("header #status").textContent(), "Connected");
  const lag = parseFloat(await page.locator("#sample-lag").textContent());
  assert.ok(lag >= 50 && lag < 85, `Input group lag mean: ${lag}`);
  assert.equal(await page.locator("#lag-chart path").count(), 2);
  assert.equal(await page.locator(".arrival-actual-line").count(), 3);
  const lagColors = await page.locator("#lag-chart path").evaluateAll(lines => lines.map(e => e.getAttribute("stroke")));
  assert.equal(new Set(lagColors).size, 2);
  assert.deepEqual(await page.locator("#miss-chart path").evaluateAll(lines => lines.map(line => line.getAttribute("stroke"))), lagColors);
  await page.locator("#miss-metric").focus();
  assert.equal(await page.locator("#miss-chart-tooltip").isVisible(), true);
  assert.match(await page.locator("#miss-chart-tooltip").textContent(), /last 30 s/);
  assert.match(await page.locator("#miss-chart-tooltip").textContent(), /first frame at or after publication/);
  assert.match(await page.locator("#miss-chart-tooltip").textContent(), /had not arrived by that frame/);
  assert.match(await page.locator("#miss-chart-tooltip").textContent(), /divides all misses by all expected updates/);
  assert.equal(await page.locator("#miss-chart-tooltip .group-value").count(), 2);
  assert.match(await page.locator("#sample-miss-rate").textContent(), /^\d+\.\d %$/);
  assert.deepEqual(lagColors, (await page.locator(".arrival-actual-line").evaluateAll(lines => lines.map(e => e.getAttribute("stroke")))).slice(0, 2));
  await page.locator("#lag-metric").focus();
  assert.equal(await page.locator("#lag-chart-tooltip").isVisible(), true);
  assert.match(await page.locator("#lag-chart-tooltip").textContent(), /The headline averages the available groups equally/);
  await page.keyboard.press("Escape");
  await page.locator("header #connect").focus();
  assert.equal(await page.locator("#age-metric .metric-label").textContent(), "SAMPLE AGE");
  await page.evaluate(() => {
    window.dashboardFixture.acquiredAges = [20, 20]; window.dashboardFixture.lags = [10, 10];
  });
  for (const delay of [5, 0, 30]) {
    await page.locator("#render-to-photon").fill(String(delay));
    await page.waitForFunction(delay => window.frameMetrics.groups.slice(0, 2).every(g => Math.abs(g.lag - g.age - (delay - 10)) < 0.00001), delay);
    await page.waitForTimeout(5100);
    const values = await page.evaluate(() => ({ age: parseFloat(document.querySelector("#sample-age").textContent), lag: parseFloat(document.querySelector("#sample-lag").textContent) }));
    assert.ok(Math.abs(values.lag - values.age - (delay - 10)) < 0.1, `Actual displayed endpoints differ only by represented offset and photon delay: ${JSON.stringify(values)}`);
  }
  await page.locator("#age-metric .metric-label").hover();
  assert.match(await page.locator("#age-chart-tooltip").textContent(), /How much time passed between obtaining the sample and using it to compute the frame\./);
  assert.match(await page.locator("#age-chart-tooltip").textContent(), /No render-to-photon delay/);
  await page.screenshot({ path: fileURLToPath(new URL("../../.artifacts/viewer/dashboard/sample-age-tooltip.png", import.meta.url)) });
  await page.locator("#lag-metric .metric-label").hover();
  assert.match(await page.locator("#lag-chart-tooltip").textContent(), /How far the time the sample represents falls behind the expected display time\./);
  await page.screenshot({ path: fileURLToPath(new URL("../../.artifacts/viewer/dashboard/sample-lag-tooltip.png", import.meta.url)) });
  await page.evaluate(() => { window.dashboardFixture.missingTargets[1] = true; });
  await page.waitForFunction(() => window.frameMetrics.groups[1].averageLag === undefined && Number.isFinite(window.frameMetrics.groups[1].averageAge));
  assert.equal(await page.locator('#lag-chart-tooltip [data-group="1"] .group-value').textContent(), "—");
  assert.match(await page.locator('#age-chart-tooltip [data-group="1"] .group-value').textContent(), /ms$/);
  await page.locator("#render-to-photon").fill("0");
  await page.evaluate(() => { window.dashboardFixture.missingTargets = [false, false]; window.dashboardFixture.acquiredAges = [0, 0]; window.dashboardFixture.lags = [20, 80]; });
  await page.waitForTimeout(5100);
  await page.mouse.move(0, 0); await page.locator("header #connect").focus();
  const pulse = await page.evaluate(async () => {
    const { GroupMetrics } = await import("/src/group-metrics.ts");
    const { receive, tracking } = await import("/tests/session-fixture.ts");
    const update = GroupMetrics.prototype.update, observed = [];
    GroupMetrics.prototype.update = function (session, now, photon) {
      const result = update.call(this, session, now, photon);
      observed.push({ at: now, lag: result.groups[0]?.lag }); return result;
    };
    const frame = () => new Promise(resolve => requestAnimationFrame(resolve));
    try {
      const deadline = performance.now() + 3000;
      do {
        await frame();
        if (performance.now() > deadline) throw new Error("Could not place the pulse within a graph bucket");
      } while (performance.now() % 100 >= 20);
      const fixture = window.dashboardFixture;
      fixture.lags[0] = 600; fixture.publish();
      await frame();
      fixture.lags[0] = 20; fixture.publish();
      await frame();
      const high = observed.find(sample => sample.lag > 500);
      const recovered = high && observed.find(sample => sample.at > high.at && sample.lag < 100);
      return { high, recovered };
    } finally { GroupMetrics.prototype.update = update; window.dashboardFixture.lags[0] = 20; }
  });
  assert.ok(pulse.high && pulse.recovered, "A one-frame sample lag spike and recovery reached the dashboard");
  assert.equal(Math.floor(pulse.high.at / 100), Math.floor(pulse.recovered.at / 100), "Spike and recovery share a graph bucket");
  await page.waitForTimeout(120);
  assert.ok(parseFloat(await page.locator("#sample-lag").textContent()) < 100, "The five-second headline average smooths a single-frame spike");
  assert.ok(await page.locator("#lag-chart path").first().evaluate(el => /[ML][^,]+,4\.00/.test(el.getAttribute("d"))), "Raw lag trace retains the spike");
  const beforePause = await page.evaluate(() => {
    window.dashboardFixture.lags[0] = 20; window.dashboardFixture.paused = true;
    return window.frameMetrics.groups[1].missRate;
  });
  await page.waitForFunction(() => document.querySelector('#lag-chart-tooltip [data-group="1"] .group-value').textContent === "—");
  await page.waitForFunction(before => window.frameMetrics.groups[1].missRate > before, beforePause);
  assert.match(await page.locator('#miss-chart-tooltip [data-group="1"] .group-value').textContent(), /^\d+\.\d %$/);
  assert.match(await page.locator("#miss-chart path").last().getAttribute("d"), /L/);
  const available = await page.evaluate(() => ({
    headline: document.querySelector("#sample-lag").textContent,
    known: document.querySelector('#lag-chart-tooltip [data-group="0"] .group-value').textContent,
    missing: document.querySelector('#lag-chart-tooltip [data-group="1"] .group-note').textContent,
  }));
  assert.equal(available.headline, available.known, "One missing group does not hide the known group average");
  assert.equal(available.missing, "Unavailable");
  assert.ok((await page.locator("#lag-chart path").first().getAttribute("d")).includes("L"), "Known group trace remains visible");
  await page.locator("#lag-metric .metric-label").hover();
  assert.equal(await page.locator("#lag-chart-tooltip").isVisible(), true);
  assert.match(await page.locator('#lag-chart-tooltip [data-group="0"] .group-label').textContent(), /Inputs/);
  await page.locator("#lag-chart-tooltip").hover();
  assert.equal(await page.locator("#lag-chart-tooltip").isVisible(), true);
  await page.screenshot({ path: fileURLToPath(new URL("../../.artifacts/viewer/dashboard/available-average-tooltip.png", import.meta.url)) });
  await page.evaluate(() => { window.dashboardFixture.paused = false; window.dashboardFixture.lags[0] = 20; });
  await page.waitForFunction(() => document.querySelector("#sample-lag").textContent.endsWith(" ms"));

  const screenshots = fileURLToPath(new URL("../../.artifacts/viewer/dashboard/", import.meta.url));
  await mkdir(screenshots, { recursive: true });
  for (const width of [1440, 820, 800, 390, 320]) {
    await page.setViewportSize({ width, height: 1000 });
    assert.equal(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth), true, `No horizontal overflow at ${width}`);
    const controls = await page.locator("header .brand, header #choose-operator, header #status, header #connect").evaluateAll(nodes => nodes.map(node => { const r = node.getBoundingClientRect(); return { x: r.x, right: r.right, y: r.y, bottom: r.bottom }; }));
    assert.ok(controls.every(r => r.x >= 0 && r.right <= width), `Header controls fit at ${width}`);
    const header = await page.locator("header").boundingBox(), metrics = await page.locator(".metrics").boundingBox();
    assert.ok(metrics.y - (header.y + header.height) < 75, "No unused hero spacing");
    for (const metric of await page.locator(".metrics viewer-metric").all()) {
      await page.mouse.move(0, 0); await page.locator("header #connect").focus();
      await metric.locator(".metric-label").hover();
      const tooltip = metric.locator('[role="tooltip"]');
      assert.equal(await tooltip.isVisible(), true, "Every dashboard label opens its tooltip");
      assert.match(await tooltip.textContent(), /5 s/);
      assert.match(await metric.locator("svg").getAttribute("aria-label"), /5 s[\s\S]*last 30 s/);
      const bounds = await tooltip.boundingBox();
      assert.ok(bounds.x >= 0 && bounds.x + bounds.width <= width, `Tooltip fits ${width}px: ${await metric.getAttribute("id")} at ${JSON.stringify(bounds)}`);
      await tooltip.hover(); assert.equal(await tooltip.isVisible(), true, "Pointer can enter every tooltip");
      await page.mouse.move(0, 0); await metric.focus();
      assert.equal(await tooltip.isVisible(), true, "Every dashboard tile supports keyboard focus");
      await page.keyboard.press("Escape"); assert.equal(await tooltip.isVisible(), false);
    }
    await page.locator("header #connect").focus(); await page.mouse.move(0, 0);
    await page.screenshot({ path: `${screenshots}${width}.png` });
  }
  // Drive the dashboard's normal frame callback with known receipts and compute times.
  const windows = await page.evaluate(async () => {
    const { timing } = await import("/src/protocol.ts");
    const fixture = window.dashboardFixture, session = fixture.session;
    const raf = window.requestAnimationFrame;
    const animate = await new Promise(resolve => { window.requestAnimationFrame = fn => { resolve(fn); return 0; }; });
    const base = Math.ceil(performance.now() / 1000) * 1000 + 60_000;
    let now = base, value = 100;
    window.requestAnimationFrame = () => 0;
    Object.defineProperty(performance, "now", { configurable: true, value: () => now });
    session.latestNetworkLatency = () => value;
    try {
      for (const id of [1, 2]) session.changeSchedule(id, timing(10), now);
      const step = (offset, reading, representedLag = reading) => {
        now = base + offset; value = reading;
        fixture.acquiredAges = [value, value]; fixture.lags = [representedLag, representedLag]; fixture.publish();
        for (const id of [1, 2]) session.active.get(id).arrivals = Array(value).fill(now);
        animate(now);
      };
      const numbers = () => ["#sample-age", "#sample-lag", "#arrival-rate", "#estimated-latency",
        '#age-chart-tooltip [data-group="0"] .group-value', '#lag-chart-tooltip [data-group="0"] .group-value',
        '#arrival-chart-tooltip [data-group="0"] .group-value', "#sample-miss-rate", '#miss-chart-tooltip [data-group="0"] .group-value']
        .map(selector => parseFloat(document.querySelector(selector).textContent));
      step(0, 100); step(100, 100); step(4000, 10);
      const atFour = numbers();
      step(5000, 10); const atFive = numbers();
      step(5100, 10); const expired = numbers();
      // The non-spatial renderer counts actual renders in the preceding second.
      // At 11.9 s the summary includes 91..99 fps plus one idle observation.
      for (let t = 6000; t < 7000; t += 10) step(t, 10);
      step(11_900, 10); const fpsBefore = document.querySelector("#frame-rate").textContent;
      step(12_000, 10); const fpsAfter = document.querySelector("#frame-rate").textContent;
      const missPath = () => document.querySelector("#miss-chart path").getAttribute("d");
      step(30_100, 10); const history = missPath();
      step(30_200, 10); const after = missPath();
      // A single forward prediction gives a known negative lag on this compute.
      step(36_200, 10, -60); const ahead = document.querySelector("#sample-lag").textContent;
      return { atFour, atFive, expired, fpsBefore, fpsAfter, history, after, ahead };
    } finally {
      delete performance.now; delete session.latestNetworkLatency;
      window.requestAnimationFrame = raf; raf(animate);
    }
  });
  assert.deepEqual(windows.atFour, [70, 70, 70, 70, 70, 70, 70, 50, 50]);
  assert.deepEqual(windows.atFive, [40, 40, 40, 40, 40, 40, 40, 33.3, 33.3]);
  assert.deepEqual(windows.expired, [10, 10, 10, 10, 10, 10, 10, 0, 0]);
  assert.equal(windows.ahead, "-60.00 ms");
  assert.deepEqual([windows.fpsBefore, windows.fpsAfter], ["86 fps", "1 fps"]);
  assert.match(windows.history, /M0\.000,4\.00l0,0/, "The raw missed deadline remains on the left edge at 30 seconds");
  assert.doesNotMatch(windows.after, /[ML][^,]+,4\.00/, "The missed deadline leaves the plot after 30 seconds");
  await page.locator("header #connect").click();
  await page.waitForFunction(() => document.querySelector("#status").textContent === "Disconnected");
  assert.equal(await page.locator("#sample-miss-rate").textContent(), "—");
  assert.equal(await page.locator("#miss-chart path").count(), 0);
  await page.evaluate(() => window.restoreDashboard());
  await page.route("**/api/offer", route => route.fulfill({ status: 503, body: "Test unavailable" }));
  await page.route("**/api/health", route => route.fulfill({ json: { source: "test" } }));
  await page.locator("header #connect").click();
  await page.locator("#error").waitFor({ state: "visible" });
  assert.equal(await page.locator("#status").innerText(), "Disconnected");
  assert.equal(await page.locator("#workspace-title").innerText(), "Operator disconnected");
  assert.equal(await page.locator("subscription-editor").count(), 0);
  assert.match(await page.locator("#error").innerText(), /127\.0\.0\.1:1/);
  assert.equal(await page.locator("#connect").innerText(), "Retry");
  const address = "http://192.168.1.42:8082";
  await page.getByRole("button", { name: "Choose operator" }).click();
  await page.getByLabel("Operator address").fill(address + "/");
  await page.locator("#error").waitFor({ state: "hidden" });
  const requests = ["health", "offer"].map(route => page.waitForRequest(r => r.url().endsWith("/api/" + route)));
  await page.getByLabel("Operator address").press("Enter");
  for (const request of await Promise.all(requests)) assert.equal(await request.headerValue("X-Operator-Address"), address);
  await page.waitForFunction(() => !document.querySelector("#error").hidden);
  assert.ok((await page.locator("#error").innerText()).includes(address));
  assert.equal(await page.locator("#target").inputValue(), address);
  await page.route("**/api/health", route => route.fulfill({ headers: { "X-Operator-Response": "1" }, json: { tracking: false } }));
  await page.reload();
  await page.waitForFunction(value => document.querySelector("#target").value === value, address);
  await dialog.getByRole("button", { name: new RegExp(address + ".*HTTP reachable · input unavailable") }).waitFor();
  const discovered = { name: "Lab operator", address: "http://192.0.2.2:8123" };
  await page.evaluate(endpoint => window.testDiscovery.snapshot([endpoint]), discovered);
  assert.equal(await dialog.getByLabel("Operator address").inputValue(), address);
  await dialog.getByRole("button", { name: /Lab operator/ }).click();
  assert.equal(await dialog.getByLabel("Operator address").inputValue(), discovered.address);
  await page.evaluate(() => window.testDiscovery.snapshot([]));
  assert.equal(await dialog.getByRole("button", { name: /Lab operator/ }).count(), 0);
  assert.equal(await dialog.getByLabel("Operator address").inputValue(), discovered.address);
  await dialog.getByRole("button", { name: /Use default/ }).click();
  assert.equal(await dialog.getByLabel("Operator address").inputValue(), "http://127.0.0.1:1");
  assert.deepEqual(errors, []);
  console.log("PASS: compact header/footer cleanup, keyboard/connection/error controls, 0 ms default, distinct sample age and sample lag endpoints and photon delay, grouped lag/arrival headlines and raw traces, missing-data behavior, 1440/800/390/320 px layouts");
} finally {
  try { await browser?.close(); } finally {
    if (server.exitCode === null && server.signalCode === null) server.kill("SIGTERM");
    await Promise.race([exited, pause(3000)]);
    if (server.exitCode === null && server.signalCode === null) server.kill("SIGKILL");
    await exited;
  }
}
