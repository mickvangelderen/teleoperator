import assert from "node:assert/strict";

// Exercise the production WebRTC connection against two successive in-page
// operators. Signaling never leaves the page.
export async function checkCapacityRecovery(page) {
  const result = await page.evaluate(async () => {
    const { Connection } = await import("/src/connection.ts");
    const { Server } = await import("/src/wasm-client.ts");
    const peers = [], connections = [], errors = [];
    const now = () => BigInt(Math.round(performance.now() * 1e6));
    const wait = async (check, label) => {
      const deadline = performance.now() + 10000;
      while (!check()) {
        if (errors.length) throw new Error(errors[0]);
        if (performance.now() > deadline) throw new Error(label);
        await new Promise(resolve => setTimeout(resolve, 10));
      }
    };
    const original = window.fetch;
    const attempts = [];
    window.fetch = async (path, init) => {
      if (path === "/api/health") return Response.json({ source: "fixture" });
      if (path !== "/api/offer") return original.call(window, path, init);
      attempts.push(performance.now());
      const format = attempts.length;
      const descriptor = { id: "sample-" + format, name: "", description: "", group: 0, kind: 1, formats: [format], spaces: [] };
      const server = new Server({ groups: [60], descriptors: [descriptor], skeletons: [] }, 65536);
      const pc = new RTCPeerConnection({ iceServers: [] });
      const peer = { server, pc, channels: {}, controls: [] };
      peers.push(peer);
      peer.flush = () => {
        for (let msg; (msg = server.prepare(now()));) {
          peer.channels[msg.channel].send(msg.bytes);
          server.submitted(msg.token, true);
        }
      };
      pc.ondatachannel = ({ channel }) => {
        const kind = channel.label === "reliable" ? 2 : 1;
        peer.channels[kind] = channel;
        channel.binaryType = "arraybuffer";
        channel.onmessage = ({ data }) => {
          if (peer.ending) return;
          try {
            const bytes = new Uint8Array(data);
            if (kind === 2) peer.controls.push(bytes[0]);
            server.receive(kind, bytes, now());
            peer.flush();
          } catch (err) { errors.push(String(err)); }
        };
      };
      await pc.setRemoteDescription(JSON.parse(init.body));
      await pc.setLocalDescription(await pc.createAnswer());
      await wait(() => pc.iceGatheringState === "complete", "ICE gathering");
      return Response.json(pc.localDescription);
    };
    try {
      const connect = async () => {
        const client = new Connection(() => {});
        connections.push(client);
        await client.connect("http://127.0.0.1:1");
        await wait(() => client.session.active.size === 1, "fresh subscription: " + client.state.detail);
        return client;
      };
      const old = await connect();
      const peer = peers[0];
      peer.ending = true;
      peer.channels[1].close();
      peer.server.atCapacity();
      const sent = performance.now();
      peer.flush();
      peer.channels[2].close();
      await wait(() => old.session.phase === "closed", "capacity disconnect");
      if (old.session.capacityBackoffMs === undefined) throw new Error(old.state.detail);
      const next = await connect();
      return {
        elapsed: attempts[1] - sent, backoff: old.session.capacityBackoffMs,
        oldActive: old.session.active.size, oldCatalog: !!old.session.capabilities,
        controls: peers.map(p => p.controls), id: next.session.capabilities.descriptors[0].id,
        format: [...next.session.active.values()][0].request.bundles[0][0].format,
      };
    } finally {
      for (const client of connections) client.close();
      for (const { server, pc } of peers) { pc.close(); server.free(); }
      window.fetch = original;
    }
  });
  assert.ok(result.backoff > 0 && result.elapsed >= result.backoff, JSON.stringify(result));
  assert.deepEqual(result.controls, [[1, 4], [1, 4]]);
  assert.equal(result.oldActive, 0);
  assert.equal(result.oldCatalog, false);
  assert.deepEqual([result.id, result.format], ["sample-2", 2]);
}
