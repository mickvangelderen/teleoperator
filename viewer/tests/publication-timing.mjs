import assert from "node:assert/strict";

// Exercise the browser's actual Connection encoder with controlled timing evidence.
// No server-specific horizon or physical display timing is inferred by this check.
export async function checkPublicationTimingModel(page) {
  const results = await page.evaluate(async () => {
    const connectionUrl = performance.getEntriesByType("resource").find(e => new URL(e.name).pathname === "/src/connection.ts")?.name ?? "/src/connection.ts";
    const { receive } = await import("/tests/session-fixture.ts");
    const { Connection } = await import(connectionUrl);
    const { timing } = await import("/src/protocol.ts");
    const realPeer = window.RTCPeerConnection;
    class Channel {
      readyState = "open"; bufferedAmount = 0; sent = [];
      send(bytes) { this.sent.push(bytes.slice()); }
    }
    class Peer {
      static latest;
      control = new Channel(); tracking = new Channel(); sctp = { maxMessageSize: 65536 };
      constructor() { Peer.latest = this; }
      createDataChannel(label) { return label === "reliable" ? this.control : this.tracking; }
      close() {}
    }
    const ns = ms => BigInt(Math.round(ms * 1e6)), mod = (a, b) => (a % b + b) % b;
    const results = [];
    window.RTCPeerConnection = Peer;
    try {
      for (const transit of [0.5, 12, 80]) for (const offset of [9_007_199_254_740_993n, -900_000_000n]) {
        const c = new Connection(() => {}), frames = [];
        receive(c.session, { tag: 2, version: 1 });
        receive(c.session, { tag: 3, capabilities: { skeletons: [], groups: [90], descriptors: [{ id: "pose", name: "pose", description: "", kind: 10, formats: [11], spaces: [2], group: 0 }] } });
        c.publish({ id: 1, group: 0, delivery: 1, ...timing(60), sequenceNumberFormat: null, bundles: [ [{ descriptor: 0, format: 11, space: 2 }]] }, true);
        receive(c.session, { tag: 5, id: 1 });
        let count = 0;
        for (let i = 0; i < 260; i++) {
          const now = 1000 + i * 1000 / 60;
          const photon = i < 90 ? 20 : i < 180 ? 60 : 0;
          const clockOffset = offset + ns(i < 180 ? 0 : 3);
          c.session.clockEstimate = () => ({ offset: clockOffset, delay: ns(2 * transit), at: now });
          c.frame(now, now, photon);
          const sent = Peer.latest.control.sent.filter(b => b[0] === 12);
          if (sent.length === count) continue;
          count = sent.length;
          const bytes = sent.at(-1), v = new DataView(bytes.buffer);
          const interval = v.getBigUint64(5, true), phase = v.getBigUint64(13, true), delay = v.getBigUint64(21, true);
          const earliest = ns(now + transit + 2) + clockOffset;
          const publication = earliest + mod(phase - earliest, interval);
          const target = publication + delay;
          const localRender = Number(target - clockOffset) / 1e6 - photon;
          const frameError = Math.abs((localRender - now) / (1000 / 60) - Math.round((localRender - now) / (1000 / 60))) * (1000 / 60);
          const lag = c.session.sampleLag(target, localRender, photon);
          const signedLag = c.session.sampleLag(target + ns(3), localRender, photon);
          frames.push({ at: now, photon, interval: String(interval), delay: Number(delay) / 1e6, frameError, lag, signedLag });
        }
        c.close();
        results.push({ transit, frames });
      }
      return results;
    } finally { window.RTCPeerConnection = realPeer; }
  });
  for (const result of results) {
    assert.ok(result.frames.length >= 3 && result.frames.length <= 5);
    assert.deepEqual([...new Set(result.frames.map(f => f.photon))], [20, 60, 0]);
    result.frames.forEach((frame, i) => {
      assert.equal(frame.interval, "16666667");
      assert.ok(Math.abs(frame.delay - result.transit - 3 - frame.photon) < 0.001);
      assert.ok(frame.frameError < 0.001, JSON.stringify(frame));
      assert.ok(Math.abs(frame.lag) < 0.001);
      assert.ok(Math.abs(frame.signedLag + 3) < 0.001, "Future predictions retain a negative sample lag");
      if (i) assert.ok(frame.at - result.frames[i - 1].at >= 1000);
    });
  }
}

export async function checkAutomaticPublicationTiming(page) {
  await checkPublicationTimingModel(page);
  await page.evaluate(async () => {
    const connectionUrl = performance.getEntriesByType("resource").find(e => new URL(e.name).pathname === "/src/connection.ts")?.name ?? "/src/connection.ts";
    const { Connection } = await import(connectionUrl);
    const original = Connection.prototype.frame, send = RTCDataChannel.prototype.send;
    window.publicationTimingCheck = { updates: [], frameTimes: [], connection: undefined, restore() { Connection.prototype.frame = original; RTCDataChannel.prototype.send = send; } };
    Connection.prototype.frame = function (...args) {
      window.publicationTimingCheck.connection = this;
      window.publicationTimingCheck.frameTimes.push(args[0]);
      window.publicationTimingCheck.frameTimes = window.publicationTimingCheck.frameTimes.slice(-13);
      return original.apply(this, args);
    };
    RTCDataChannel.prototype.send = function (bytes) {
      if (bytes instanceof Uint8Array && bytes[0] === 12) {
        const v = new DataView(bytes.buffer, bytes.byteOffset, bytes.byteLength);
        const times = window.publicationTimingCheck.frameTimes;
        const intervals = times.slice(1).map((t,i) => t-times[i]).sort((a,b) => a-b);
        const frameCadence = intervals[Math.floor(intervals.length/2)];
        window.publicationTimingCheck.updates.push({ frameCadence, id: v.getUint32(1, true), at: performance.now(), interval: String(v.getBigUint64(5, true)), delay: Number(v.getBigUint64(21, true)) / 1e6 });
      }
      return send.call(this, bytes);
    };
  });
  try {
    await page.waitForFunction(() => window.publicationTimingCheck.connection?.session.active.size > 0);
    assert.equal(await page.locator('subscription-editor [data-field="automatic"]').isChecked(), true);
    const initial = await page.evaluate(() => {
      const c = window.publicationTimingCheck.connection;
      return [...c.session.active.values()].find(s => s.request.group === 0).request.id;
    });
    const missRate = page.getByRole("spinbutton", { name: /Max miss rate target/ });
    const fixedLead = page.getByRole("spinbutton", { name: /Fixed publication lead/ });
    assert.equal(await missRate.inputValue(), "5");
    assert.equal(await fixedLead.getAttribute("placeholder"), "Auto");
    assert.equal(await fixedLead.inputValue(), "");
    for (const target of ["0", "100", "2.5"]) {
      await missRate.fill(target);
      assert.equal(await page.evaluate(() => window.publicationTimingCheck.connection.timing.settings.maxMissPercent), Number(target));
    }
    for (const invalid of ["101", "-1", ""]) {
      await missRate.fill(invalid);
      assert.equal(await missRate.evaluate(input => input.validity.valid), false);
      assert.equal(await page.evaluate(() => window.publicationTimingCheck.connection.timing.settings.maxMissPercent), 2.5);
    }
    await missRate.fill("5");
    for (const lead of [2, 8, 2.125, 2, 0]) {
      await fixedLead.fill(String(lead));
      await page.waitForFunction(({ id, lead }) => {
        const { connection, updates } = window.publicationTimingCheck;
        const active = [...connection.session.active.values()].filter(sub => connection.isAutomatic(sub.request.id));
        return active.length > 0 && active.every(sub => sub.computeLeadNs === BigInt(Math.round(lead * 1e6)))
          && updates.findLast(update => update.id === id)?.delay === lead;
      }, { id: initial, lead });
    }
    await fixedLead.fill("-1");
    assert.equal(await fixedLead.evaluate(input => input.validity.valid), false);
    assert.equal(await page.evaluate(() => window.publicationTimingCheck.connection.timing.fixedLeadMs), 0);
    await fixedLead.fill("");
    await page.waitForFunction(id => {
      const { connection, updates } = window.publicationTimingCheck;
      return connection.session.active.get(id)?.computeLeadNs > 0n && updates.findLast(update => update.id === id)?.delay > 0;
    }, initial);
    await page.locator("#render-to-photon").fill("60");
    await page.waitForFunction(id => window.publicationTimingCheck.updates.some(u => u.id === id && u.delay >= 63 && u.delay < 90), initial);
    const automated = await page.evaluate(id => window.publicationTimingCheck.updates.findLast(u => u.id === id), initial);
    assert.equal(automated.id, initial, "Display delay changes use UpdateSchedule rather than replacement");
    assert.ok(Math.abs(Number(automated.interval) / 1e6 - automated.frameCadence) < 0.1, "Requested slots follow the observed browser cadence");
    await page.locator('subscription-editor [data-field="automatic"]').uncheck();
    await page.locator('.subscription-timing summary').click();
    await page.locator('subscription-editor [data-field="phase"]').fill("2");
    await page.locator('subscription-editor [data-field="predictionOffset"]').fill("5");
    await page.locator('subscription-editor [data-action="apply"]').click();
    await page.waitForFunction(id => window.publicationTimingCheck.updates.findLast(u => u.id === id)?.delay === 5, initial);
    const manualCount = await page.evaluate(id => window.publicationTimingCheck.updates.filter(u => u.id === id).length, initial);
    await missRate.fill("1");
    await fixedLead.fill("2");
    await page.waitForFunction(() => {
      const { connection } = window.publicationTimingCheck;
      return [...connection.session.active.values()].some(sub => connection.isAutomatic(sub.request.id) && sub.computeLeadNs === 2_000_000n);
    });
    await page.locator("#render-to-photon").fill("0");
    await page.waitForTimeout(1200);
    assert.equal(await page.evaluate(id => window.publicationTimingCheck.updates.filter(u => u.id === id).length, initial), manualCount, "Automatic updates respect manual control");
    await fixedLead.fill("");
    await missRate.fill("5");
    await page.locator('subscription-editor [data-field="automatic"]').check();
    await page.locator('subscription-editor [data-action="apply"]').click();
    await page.waitForFunction(id => window.publicationTimingCheck.connection.isAutomatic(id), initial);
    await page.locator("#render-to-photon").fill("20");
    await page.waitForFunction(id => { const update = window.publicationTimingCheck.updates.findLast(u => u.id === id); return update?.delay >= 23 && update.delay < 50; }, initial);
    assert.equal(await page.evaluate(() => {
      const check = window.publicationTimingCheck;
      return check.updates.every(u => check.connection.isAutomatic(u.id));
    }), true, "Only groups opted into display alignment are retimed");
    const retargeted = await page.evaluate(async () => {
      const spatialUrl = performance.getEntriesByType("resource").find(e => new URL(e.name).pathname === "/src/spatial.ts")?.name ?? "/src/spatial.ts";
      const { SpatialView } = await import(spatialUrl);
      const session = window.publicationTimingCheck.connection.session;
      const sub = [...session.active.values()].find(s => s.request.group === 0);
      const index = sub.request.bundles[0].findIndex(s => session.capabilities.descriptors[s.descriptor].id === "/user/head/input/pose");
      const { interceptPublications } = await import("/tests/session-fixture.ts");
      const { components, sequenceWidth, width } = await import("/src/protocol.ts");
      const { request } = sub, selections = request.bundles[0];
      const xOffset = 21 + sequenceWidth(request.sequenceNumberFormat)
        + Math.ceil((request.bundles.length - 1) / 8)
        + Math.ceil(selections.filter(s => s.format === 1).length / 8)
        + selections.slice(0, index).reduce((n, s) => n + components(session.capabilities.descriptors[s.descriptor].kind) * width(s.format), 0);
      if (selections[index].format !== 10 || request.sequenceNumberFormat !== null) throw Error("Expected continuous f32 head pose");
      const frame = () => new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(resolve)));
      let bytes, position;
      const restore = interceptPublications(session, (_, wire, at, deliver) => {
        if (new DataView(wire.buffer, wire.byteOffset).getUint32(1, true) !== request.id) return deliver();
        if (bytes) return null;
        bytes = wire.slice();
        return deliver();
      });
      const update = SpatialView.prototype.update;
      SpatialView.prototype.update = function (poses, sources, ...rest) {
        position = poses.poses[sources.indexOf("head")]?.position[0];
        return update.call(this, poses, sources, ...rest);
      };
      try {
        for (let i = 0; !bytes && i < 30; i++) await frame();
        if (!bytes) throw Error("Expected a live head publication");
        await frame();
        const v = new DataView(bytes.buffer), before = v.getFloat32(xOffset, true);
        const clock = session.clockEstimate(performance.now());
        const target = BigInt(Math.round((performance.now() + 15) * 1e6)) + clock.offset;
        v.setBigUint64(13, target, true);
        v.setFloat32(xOffset, before + 0.25, true);
        // Inject the new represented time through the real receiver while holding other head packets.
        Object.getPrototypeOf(session).unreliable.call(session, bytes, performance.now());
        await frame();
        return { before, after: position };
      } finally {
        restore();
        SpatialView.prototype.update = update;
      }
    });
    assert.ok(Math.abs(retargeted.after - retargeted.before - 0.25) < 1e-6, "A new prediction of the same acquisition must update the rendered pose");
  } finally {
    await page.locator("#fixed-lead-ms").fill("");
    await page.locator("#max-miss-percent").fill("5");
    await page.locator("#render-to-photon").fill("0");
    await page.evaluate(() => { window.publicationTimingCheck.restore(); delete window.publicationTimingCheck; });
  }
}
