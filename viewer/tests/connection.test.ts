import { receive as receiveFixture, acknowledgments } from "./session-fixture";
import { setClock } from "./clock-fixture";
import { timing, NON_MAX } from "./protocol-wire";
import assert from "node:assert/strict";
import { test } from "node:test";
import { Connection, MAX_UNRELIABLE_BACKLOG } from "../src/connection";
import { preferredFormat, subscribe } from "./protocol-wire";
import type { Capabilities } from "./protocol-wire";
import { profiler } from "../src/performance";
class Channel {
  onmessage?: (event: { data: ArrayBuffer }) => void;
  readyState = "open"; bufferedAmount = 0; throwing = false; failAfter = Infinity; sent: Uint8Array[] = [];
  accumulate = false;
  send(bytes: Uint8Array) { if (this.throwing || this.sent.length >= this.failAfter) throw new Error("Send failed"); this.sent.push(bytes); if (this.accumulate) this.bufferedAmount += bytes.length; }
}
class Peer {
  static latest: Peer;
  sctp = { maxMessageSize: 65536 };
  control = new Channel(); tracking = new Channel(); closed = false;
  constructor() { Peer.latest = this; }
  createDataChannel(label: string) { return label === "reliable" ? this.control : this.tracking; }
  close() { this.closed = true; }
  iceGatheringState = "complete";
  localDescription = { type: "offer", sdp: "test", toJSON() { return { type: this.type, sdp: this.sdp }; } };
  async createOffer() { return this.localDescription; }
  async setLocalDescription() {}
  async setRemoteDescription() {}
  addEventListener() {}
  removeEventListener() {}
}
const caps = (): Capabilities => ({ skeletons: [], groups: [60], descriptors: [{id:"pose",name:"pose",description:"",kind:10,formats:[11],spaces:[2],group:0}] });
function connection(c = caps()) {
  const connection = new Connection(() => {});
  receiveFixture(connection.session, {tag:2,version:1}); receiveFixture(connection.session, {tag:3,capabilities:c}); connection.state.status = "Connected";
  return connection;
}
const request = {id:1,group:0,delivery: 1, ...timing(60),sequenceNumberFormat: null, bundles: [[{descriptor:0,format:11,space:2}]]};
test("connection attempts reset network measurements while preserving render diagnostics", async context => {
  let now = 2000;
  context.mock.method(performance, "now", () => now);
  context.mock.method(globalThis, "fetch", async (url: Parameters<typeof fetch>[0]) => url === "/api/health"
    ? new Response("{}") : new Response("Device unavailable", { status: 503 }));
  profiler.start();
  profiler.animationFrame(1950); profiler.animationFrame(1980);
  profiler.end("render", 1990);
  const viewerTimings = () => profiler.snapshot().metrics.filter(m => m.key !== "trackingArrival" && m.key !== "receive");
  const before = viewerTimings();
  const original = globalThis.RTCPeerConnection;
  Object.assign(globalThis, { RTCPeerConnection: Peer });
  try {
    for (let i = 0; i < 3; i++) {
      profiler.transfer("received", 100, 1900); profiler.transfer("sent", 20, 1950);
      profiler.trackingArrival(1, "old", 100, 1900); profiler.trackingArrival(1, "old", 100, 1950);
      profiler.end("receive", 1995); profiler.sampleTransfer(now);
      const c = new Connection(() => {});
      try {
        await c.connect();
        assert.equal(c.state.status, "Error");
        assert.equal(c.state.detail, "Signaling failed (503). Device unavailable");
        assert.deepEqual(viewerTimings(), before);
        const snapshot = profiler.snapshot();
        assert.ok(snapshot.transfer.every(m => m.samples.length === 0));
        assert.ok(snapshot.metrics.filter(m => m.key === "trackingArrival" || m.key === "receive").every(m => m.samples.length === 0));
        profiler.sampleTransfer(now);
        assert.ok(profiler.snapshot().transfer.every(m => m.summary?.current === 0), "Traffic counts start fresh too");
        profiler.trackingArrival(1, "old", 100, now);
        assert.deepEqual(profiler.snapshot().metrics.find(m => m.key === "trackingArrival")!.samples, [], "The first arrival has no previous connection baseline");
      } finally { c.close(); }
    }
    now = 2010; profiler.animationFrame(now);
    assert.equal(profiler.snapshot().metrics.find(m => m.key === "frame")!.summary?.current, 30, "The render timing baseline survives connection resets");
  } finally { profiler.stop(); Object.assign(globalThis, { RTCPeerConnection: original }); }
});

test("f64-only poses use an advertised default and publications can exceed the client message bound", () => {
  const original = globalThis.RTCPeerConnection;
  Object.assign(globalThis,{RTCPeerConnection:Peer});
  try {
    const c=caps(); assert.equal(preferredFormat(c.descriptors[0]),11);
    const first=connection(c); first.publish({...request,sequenceNumberFormat: null, bundles: [[{...request.bundles[0][0],format:preferredFormat(c.descriptors[0])}]]});
    assert.equal(first.state.status,"Connected");assert.equal(first.session.pending.size,1);first.close();
    const many=caps(); many.descriptors=Array.from({length:1200},(_,i)=>({...many.descriptors[0],id:String(i)}));
    const large=connection(many);large.publish({...request,sequenceNumberFormat: null, bundles: [many.descriptors.map((d,descriptor)=>({descriptor,format:preferredFormat(d),space:2}))]});
    assert.equal(large.state.status,"Connected");assert.equal(large.session.pending.size,1);assert.equal(Peer.latest.closed,false);
    large.close();
  } finally { Object.assign(globalThis,{RTCPeerConnection:original}); }
});
test("reliable send failures retire prepared subscription and unsubscription state", () => {
  const original = globalThis.RTCPeerConnection;
  Object.assign(globalThis,{RTCPeerConnection:Peer});
  try {
    for(const failure of ["closed","buffered","throw"]){
      const c=connection();
      if(failure==="closed")Peer.latest.control.readyState="closed";
      if(failure==="buffered")Peer.latest.control.bufferedAmount=1048576;
      if(failure==="throw")Peer.latest.control.throwing=true;
      c.publish(request);assert.equal(c.state.status,"Error");assert.equal(c.state.session,undefined);assert.equal(c.session.capabilities,undefined);assert.equal(c.session.phase,"closed");assert.equal(c.session.pending.size,0);assert.equal(Peer.latest.closed,true);
    }
    const c=connection();c.publish(request);receiveFixture(c.session, {tag:5,id:1});Peer.latest.control.throwing=true;c.unsubscribe(1);
    assert.equal(c.state.status,"Error");assert.equal(c.session.active.size,0);assert.equal(c.session.stopping.size,0);
  } finally {Object.assign(globalThis,{RTCPeerConnection:original});}
});

test("control messages send whole and reject the smaller negotiated limit", () => {
  const original=globalThis.RTCPeerConnection;Object.assign(globalThis,{RTCPeerConnection:Peer});
  try {
    const caps: Capabilities={skeletons:[],groups:[60],descriptors:Array.from({length:40},(_,i)=>({id:String(i),name:"",description:"",kind:2,formats:[1],spaces:[],group:0}))};
    const request={id:1,group:0,delivery:1,...timing(60),sequenceNumberFormat: null, bundles: [caps.descriptors.map((_,descriptor)=>({descriptor,format:1,space:0}))]};
    const c=connection(caps);c.publish(request);
    assert.equal(Peer.latest.control.sent.length,1);assert.deepEqual(Peer.latest.control.sent[0],subscribe(request));c.close();
    const limited=connection(caps);Peer.latest.sctp.maxMessageSize=128;limited.publish(request);
    assert.equal(Peer.latest.control.sent.length,0);assert.equal(limited.state.status,"Error");assert.equal(limited.session.pending.size,0);
  }finally{Object.assign(globalThis,{RTCPeerConnection:original});}
});

test("delivery health observers change during silence without disconnecting", async context => {
  context.mock.timers.enable({ apis: ["setInterval", "setTimeout"] });
  let now = 1000;
  context.mock.method(performance, "now", () => now);
  context.mock.method(globalThis, "fetch", async () => new Response(JSON.stringify({ type: "answer", sdp: "test" })));
  const original = globalThis.RTCPeerConnection;
  Object.assign(globalThis, { RTCPeerConnection: Peer });
  const updates: string[] = [], c = new Connection(state => updates.push(state.deliveryHealth.status));
  try {
    await c.connect();
    receiveFixture(c.session, { tag: 2, version: 1 }); receiveFixture(c.session, { tag: 3, capabilities: caps() });
    Peer.latest.control.onmessage!({ data: Uint8Array.of(8,99,0,0,0,1,0,0,0,97).buffer });
    receiveFixture(c.session, { tag: 5, id: 1 });
    setClock(c.session, { offset: 0n, delay: 20_000_000n, at: now });
    const bytes = new Uint8Array(77), view = new DataView(bytes.buffer);
    bytes[0] = 9; view.setUint32(1, 1, true); view.setBigUint64(13, NON_MAX, true);
    view.setBigUint64(5, 990_000_000n, true); view.setFloat64(69, 1, true);
    Peer.latest.tracking.onmessage!({ data: bytes.buffer });
    assert.equal(c.state.deliveryHealth.status, "Fresh");
    now = 1007;
    c.frame(1002, now, 20);
    assert.equal(c.state.deliveryHealth.atMs, now);
    assert.equal(c.state.deliveryHealth.worst?.deliveryMs, 10, "Later frames retain the measured delivery latency");
    now = 1544; context.mock.timers.tick(548);
    assert.equal(c.state.status, "Connected"); assert.equal(c.state.deliveryHealth.status, "Stalled");
    assert.ok(updates.includes("Stalled"));
    view.setBigUint64(5, 1_534_000_000n, true);
    Peer.latest.tracking.onmessage!({ data: bytes.buffer });
    assert.equal(c.state.deliveryHealth.status, "Fresh");
    c.close();
    assert.equal(c.state.deliveryHealth.status, "Inactive");
    const count = updates.length;
    now += 500; context.mock.timers.tick(500);
    assert.equal(updates.length, count, "Closing cancels delivery health polling");
  } finally { c.close(); Object.assign(globalThis, { RTCPeerConnection: original }); }
});

function timingFrames(c: Connection, start: number, photon = 20, count = 13, cadence = 1000 / 60) {
  let now = start;
  for (let i = 0; i < count; i++) { now = start + i * cadence; c.frame(now, now, photon); }
  return now;
}
const updates = () => Peer.latest.control.sent.filter(b => b[0] === 12);
const decodeSchedule = (bytes: Uint8Array) => {
  const v = new DataView(bytes.buffer, bytes.byteOffset, bytes.byteLength);
  assert.equal(bytes.length, 29);
  return { id: v.getUint32(1, true), interval: v.getBigUint64(5, true), phase: v.getBigUint64(13, true), delay: v.getBigUint64(21, true) };
};

test("automatic updates encode display refresh rate and its changes without exceeding device limits", context => {
  const original = globalThis.RTCPeerConnection;
  Object.assign(globalThis, { RTCPeerConnection: Peer });
  context.mock.method(performance, "now", () => 1000);
  try {
    for (const maxRate of [200, 90]) {
      const c = connection({ ...caps(), groups: [maxRate] });
      try {
        c.publish(request, true); receiveFixture(c.session, { tag: 5, id: 1 });
        setClock(c.session, { offset: 1_000_000_000n, delay: 6_000_000n, at: 1000 });
        timingFrames(c, 1000, 20, 13, 10);
        assert.equal(decodeSchedule(updates().at(-1)!).interval, maxRate === 200 ? 10_000_000n : 11_111_112n);
        setClock(c.session, { ...c.session.clockEstimate(2200)!, at: 2200 });
        timingFrames(c, 2200, 20, 20, 1000 / 144);
        assert.equal(decodeSchedule(updates().at(-1)!).interval, maxRate === 200 ? 6_944_445n : 11_111_112n);
        c.publish({ ...request, ...timing(30) }, false, 1);
        const manualCount = updates().length;
        timingFrames(c, 2400, 20, 150, 10);
        assert.equal(updates().length, manualCount, "Manual rate remains under user control");
        assert.equal(decodeSchedule(updates().at(-1)!).interval, 33_333_334n);
      } finally { c.close(); }
    }
  } finally { Object.assign(globalThis, { RTCPeerConnection: original }); }
});

test("automatic schedules encode bounded updates, preserve delivery health, and follow display delay", context => {
  const original = globalThis.RTCPeerConnection;
  Object.assign(globalThis, { RTCPeerConnection: Peer });
  context.mock.method(performance, "now", () => 1000);
  const c = connection();
  try {
    c.publish(request, true); receiveFixture(c.session, { tag: 5, id: 1 });
    const sub = c.session.active.get(1)!, baseline = sub.deliveryBaseline;
    timingFrames(c, 1000);
    assert.equal(updates().length, 0, "Missing clocks never produce guessed phase updates");
    setClock(c.session, { offset: 1_234_567_890n, delay: 20_000_000n, at: 1200 });
    timingFrames(c, 1216.6666667);
    assert.equal(updates().length, 1);
    const first = decodeSchedule(updates()[0]);
    assert.equal(first.interval, 16_666_667n);
    assert.equal(first.delay, 33_000_000n, "10 ms transit + 1 ms decode + 2 ms margin + 20 ms photon delay");
    assert.ok(first.phase >= 0n && first.phase < first.interval);
    assert.equal(sub.deliveryBaseline, baseline, "Phase changes must not erase the delivery baseline");
    timingFrames(c, 1433.3333333, 60, 46);
    assert.equal(updates().length, 1, "Updates are limited to once a second per subscription");
    timingFrames(c, 2200, 60);
    assert.equal(updates().length, 2);
    const changed = decodeSchedule(updates()[1]);
    assert.equal(changed.delay - first.delay, 40_000_000n);
    timingFrames(c, 2416.6666667, 60, 100);
    assert.equal(updates().length, 2, "Steady timing does not churn every frame or probe");
    c.close(); timingFrames(c, 5000, 0);
    assert.equal(updates().length, 2);
  } finally { c.close(); Object.assign(globalThis, { RTCPeerConnection: original }); }
});

test("live delivery settings replace the complete automatic compute lead on the next frame", context => {
  context.mock.method(performance, "now", () => 1000);
  const original = globalThis.RTCPeerConnection;
  Object.assign(globalThis, { RTCPeerConnection: Peer });
  const c = connection({ ...caps(), groups: [100] });
  try {
    c.publish(request, true); receiveFixture(c.session, { tag: 5, id: 1 });
    c.publish(request, false); receiveFixture(c.session, { tag: 5, id: 2 });
    const automatic = c.session.active.get(1)!, manual = c.session.active.get(2)!;
    const manualTiming = { ...manual.request };
    setClock(c.session, { offset: 0n, delay: 2_000_000n, at: 1000 });
    let now = timingFrames(c, 1000, 20, 13, 10);
    const estimated = automatic.computeLeadNs!;
    const effectPhase = () => (automatic.request.phase + automatic.request.predictionOffset) % automatic.request.interval;
    const reference = effectPhase();
    for (const lead of [2, 2.125, 0, 17.5, 0.001]) {
      c.setDeliverySettings({ maxMissPercent: 5, fixedLeadMs: lead });
      now += 10; c.frame(now, now, 20);
      assert.equal(automatic.computeLeadNs, BigInt(Math.round(lead * 1e6)));
      assert.equal(decodeSchedule(updates().at(-1)!).delay, automatic.computeLeadNs! + 20_000_000n);
      assert.equal(effectPhase(), reference, "The intended effect is independent of how early publication occurs");
    }
    c.setDeliverySettings({ maxMissPercent: 5 }); now += 10; c.frame(now, now, 20);
    assert.equal(automatic.computeLeadNs, estimated);
    // On an accepted subscription, use first receipts whose upper tail exceeds
    // the cold decode and transit allowances. Both directions retime immediately.
    for (let i = 0; i < 20; i++) {
      const slot = BigInt(now - 500 + i * 10) * 1_000_000n;
      automatic.deliveryObservations.push({ slot, acquired: slot, arrivedAt: Number(slot) / 1e6 + (i < 15 ? 1 : 7) });
    }
    for (const [maxMissPercent, lead] of [[0, 8], [100, 4], [10, 8]]) {
      c.setDeliverySettings({ maxMissPercent });
      now += 10; c.frame(now, now, 20);
      assert.equal(automatic.computeLeadNs, BigInt(lead) * 1_000_000n);
      assert.equal(decodeSchedule(updates().at(-1)!).delay, automatic.computeLeadNs! + 20_000_000n);
    }
    assert.ok(updates().every(bytes => decodeSchedule(bytes).id === 1));
    assert.equal(manual.computeLeadNs, undefined);
    assert.deepEqual(manual.request, manualTiming);
  } finally { c.close(); Object.assign(globalThis, { RTCPeerConnection: original }); }
});

test("retained acquisitions and skipped slots do not advance the automatic publication phase", context => {
  context.mock.method(performance, "now", () => 1000);
  const original = globalThis.RTCPeerConnection;
  Object.assign(globalThis, { RTCPeerConnection: Peer });
  const c = connection();
  try {
    c.publish(request, true);
    receiveFixture(c.session, { tag: 5, id: 1 });
    setClock(c.session, { offset: 0n, delay: 2_000_000n, at: 1000 });
    timingFrames(c, 1000, 0);
    const initial = decodeSchedule(updates().at(-1)!);
    const packet = new Uint8Array(77), view = new DataView(packet.buffer);
    packet[0] = 9;
    view.setUint32(1, 1, true);
    view.setBigUint64(13, NON_MAX, true);
    view.setFloat64(69, 1, true);
    // One acquisition per three publication opportunities. Repeat it once and
    // skip one slot, keeping transport and the consumer cadence constant.
    for (let i = 0; i < 126; i++) {
      const frame = 1200 + (i + 1) * 1000 / 60;
      const acquired = Math.round((frame - (i % 3) * 1000 / 60 - 12) * 1e6);
      if (i % 3 < 2) {
        view.setBigUint64(5, BigInt(acquired), true);
        assert.ok(c.session.unreliable(packet, frame - 2));
      }
      c.frame(frame, frame, 0);
      const delivery = c.session.deliveryHealth(frame).worst!.deliveryMs!;
      assert.ok(Math.abs(delivery - 10) < 0.001, "Repeated and skipped slots preserve first delivery");
    }
    assert.equal(updates().length, 1, "Source age must not change the timing sent on the wire");
    assert.equal(initial.delay, 4_000_000n);
  } finally { c.close(); Object.assign(globalThis, { RTCPeerConnection: original }); }
});

test("manual timing remains untouched and pending replacements cannot receive updates", context => {
  const original = globalThis.RTCPeerConnection;
  Object.assign(globalThis, { RTCPeerConnection: Peer });
  context.mock.method(performance, "now", () => 1000);
  const c = connection();
  try {
    setClock(c.session, { offset: 1_000_000_000n, delay: 10_000_000n, at: 1000 });
    c.publish(request); receiveFixture(c.session, { tag: 5, id: 1 });
    timingFrames(c, 1000);
    assert.equal(updates().length, 0, "Explicit schedules remain manual");
    c.publish({ ...request, ...timing(30) }, true, 1);
    assert.equal(c.isAutomatic(1), true);
    const before = updates().length;
    c.publish({ ...request, delivery: 2 }, true, 1);
    timingFrames(c, 1216.6666667, 60);
    assert.equal(updates().length, before, "Do not race a replacement selection with schedule changes");
    const pending = [...c.session.pending.keys()][0];
    receiveFixture(c.session, { tag: 6, id: pending, reason: "test rejection" });
    timingFrames(c, 1433.3333333, 60);
    assert.ok(updates().length > before, "Rejected replacement leaves old automatic subscription active");
    c.publish({ ...request, sequenceNumberFormat: 2, bundles: [[], ...request.bundles] }, true, 1);
    const onChangeCount = updates().length;
    timingFrames(c, 1650, 60, 100);
    assert.equal(updates().length, onChangeCount);
    receiveFixture(c.session, { tag: 6, id: [...c.session.pending.keys()][0], reason: "test rejection" });
    c.publish({ ...request, ...timing(60, 1_000_000n, 7_000_000n) }, false, 1);
    assert.equal(c.isAutomatic(1), false);
    const manual = updates().length;
    timingFrames(c, 3316.6666667, 0);
    assert.equal(updates().length, manual);
    c.unsubscribe(1);
    assert.equal(c.isAutomatic(1), false);
    timingFrames(c, 3533.3333333);
    assert.equal(updates().length, manual);
  } finally { c.close(); Object.assign(globalThis, { RTCPeerConnection: original }); }
});

test("visibility interruptions require a new clock and observed frames before realigning", context => {
  const original = globalThis.RTCPeerConnection;
  Object.assign(globalThis, { RTCPeerConnection: Peer });
  context.mock.method(performance, "now", () => 1000);
  const c = connection();
  try {
    c.publish(request, true); receiveFixture(c.session, { tag: 5, id: 1 });
    setClock(c.session, { offset: 1_000_000_000n, delay: 10_000_000n, at: 1000 });
    timingFrames(c, 1000);
    const before = updates().length;
    c.visibilityChanged(1250, false);
    timingFrames(c, 2000, 60);
    assert.equal(updates().length, before);
    c.visibilityChanged(2250, true);
    assert.equal(Peer.latest.tracking.sent.at(-1)?.[0], 10, "Resume requests a fresh clock probe");
    timingFrames(c, 2250, 60);
    assert.equal(updates().length, before);
    setClock(c.session, { offset: 1_003_000_000n, delay: 12_000_000n, at: 2450 });
    timingFrames(c, 2466.6666667, 60);
    assert.equal(updates().length, before + 1);
  } finally { c.close(); Object.assign(globalThis, { RTCPeerConnection: original }); }
});

test("accepted and rejected replacements retain timing ownership only for live subscription ids", async context => {
  context.mock.timers.enable({ apis: ["setInterval", "setTimeout"] });
  context.mock.method(performance, "now", () => 1000);
  context.mock.method(globalThis, "fetch", async () => new Response(JSON.stringify({ type: "answer", sdp: "test" })));
  const original = globalThis.RTCPeerConnection;
  Object.assign(globalThis, { RTCPeerConnection: Peer });
  const c = new Connection(() => {});
  try {
    await c.connect();
    receiveFixture(c.session, { tag: 2, version: 1 }); receiveFixture(c.session, { tag: 3, capabilities: caps() });
    const receive = (tag: number, id: number) => Peer.latest.control.onmessage!({ data: Uint8Array.of(tag, id, 0, 0, 0).buffer });
    Peer.latest.control.onmessage!({ data: Uint8Array.of(8, 99, 0, 0, 0, 1, 0, 0, 0, 97).buffer });
    receive(5, 1);
    c.publish({ ...request, delivery: 2 }, true, 1);
    Peer.latest.control.onmessage!({ data: Uint8Array.of(6, 2, 0, 0, 0, 0).buffer });
    assert.equal(c.isAutomatic(1), true); assert.equal(c.isAutomatic(2), false);
    c.publish({ ...request, delivery: 2 }, true, 1);
    receive(5, 3);
    assert.equal(c.session.active.has(1), false); assert.equal(c.session.active.has(3), true);
    assert.equal(c.isAutomatic(1), false); assert.equal(c.isAutomatic(3), true);
    setClock(c.session, { offset: 1_000_000_000n, delay: 10_000_000n, at: 1000 });
    timingFrames(c, 1000);
    assert.equal(decodeSchedule(updates().at(-1)!).id, 3);
    Peer.latest.control.throwing = true;
    timingFrames(c, 1216.6666667, 60, 60);
    assert.equal(c.state.status, "Error"); assert.equal(c.session.active.size, 0);
    assert.equal(c.isAutomatic(3), false);
  } finally { c.close(); Object.assign(globalThis, { RTCPeerConnection: original }); }
});

test("ACKs share a bounded unreliable backlog with probes and preserve replacement suppression",async context=>{
  context.mock.method(globalThis,"fetch",async()=>new Response(JSON.stringify({type:"answer",sdp:"test"})));
  const original=globalThis.RTCPeerConnection;Object.assign(globalThis,{RTCPeerConnection:Peer});
  const c=new Connection(()=>{});
  try {
    await c.connect();receiveFixture(c.session, {tag:2,version:1});receiveFixture(c.session, {tag:3,capabilities:caps()});
    const request={id:77,group:0,delivery:1,...timing(60),sequenceNumberFormat:2 as const,bundles:[[],[{descriptor:0,format:11,space:2}]]};
    c.session.request(request);receiveFixture(c.session, {tag:5,id:77});
    const channel=Peer.latest.tracking;channel.accumulate=true;
    c.visibilityChanged(performance.now(),true);assert.equal(channel.sent[0][0],10);assert.equal(channel.bufferedAmount,5);
    const message=(sequence:number)=>{
      const data=new Uint8Array(82),v=new DataView(data.buffer);data[0]=9;v.setUint32(1,77,true);v.setBigUint64(5,100n,true);v.setBigUint64(13,NON_MAX,true);v.setUint32(21,sequence,true);data[25]=1;v.setFloat64(74,1,true);
      channel.onmessage!({data:data.buffer});
    };
    message(0);message(1);message(2);
    assert.deepEqual(channel.sent.map(b=>b[0]),[10,13,13,13]);assert.equal(channel.bufferedAmount,32);
    channel.bufferedAmount=MAX_UNRELIABLE_BACKLOG-8;message(3);assert.equal(channel.sent.length,4,"An ACK must fit within the bound");
    channel.bufferedAmount=0;message(4);assert.equal(channel.sent.length,5,"A later repeat repairs a dropped ACK after pressure clears");
    c.session.request(request);message(5);assert.equal(channel.sent.length,5,"Pending replacement suppresses ACKs");
    receiveFixture(c.session, {tag:6,id:77,reason:"Rejected"});message(6);assert.equal(channel.sent.length,6);
    assert.equal(new DataView(channel.sent.at(-1)!.buffer).getUint32(5,true),6,"No suppressed ACK is replayed");
    assert.deepEqual(acknowledgments(c.session),[]);
  }finally{c.close();Object.assign(globalThis,{RTCPeerConnection:original});}
});

test("same-group subscriptions have independent timing ownership and targeted replacements", async context => {
  context.mock.timers.enable({ apis: ["setInterval", "setTimeout"] });
  context.mock.method(performance, "now", () => 1000);
  context.mock.method(globalThis, "fetch", async () => new Response(JSON.stringify({ type: "answer", sdp: "test" })));
  const original = globalThis.RTCPeerConnection;
  Object.assign(globalThis, { RTCPeerConnection: Peer });
  const c = new Connection(() => {});
  try {
    await c.connect();
    receiveFixture(c.session, { tag: 2, version: 1 }); receiveFixture(c.session, { tag: 3, capabilities: caps() });
    const receive = (tag: number, id: number) => Peer.latest.control.onmessage!({ data: Uint8Array.of(tag, id, 0, 0, 0).buffer });
    Peer.latest.control.onmessage!({ data: Uint8Array.of(8, 99, 0, 0, 0, 1, 0, 0, 0, 97).buffer });
    receive(5, 1);
    assert.deepEqual(c.publish(request, true), { kind: "pending", id: 2 });
    receive(5, 2);
    assert.equal(c.session.active.size, 2);
    assert.deepEqual(c.publish({ ...request, delivery: 2 }, true, 1), { kind: "pending", id: 3 });
    setClock(c.session, { offset: 1_000_000_000n, delay: 10_000_000n, at: 1000 });
    timingFrames(c, 1000);
    assert.ok(updates().length > 0);
    assert.ok(updates().every(bytes => decodeSchedule(bytes).id === 2), "Only the replaced subscription pauses automatic updates");
    receive(5, 3);
    assert.deepEqual([...c.session.active.keys()].sort(), [2, 3], "Acceptance stops the explicitly replaced id only");
    assert.equal(c.isAutomatic(2), true); assert.equal(c.isAutomatic(3), true);
    const second = c.session.active.get(2);
    assert.deepEqual(c.publish({ ...request, ...timing(30) }, false, 3), { kind: "pending", id: 4 }, "Changing back to the unreliable channel replaces id 3");
    Peer.latest.control.onmessage!({ data: Uint8Array.of(6, 4, 0, 0, 0, 0).buffer });
    assert.equal(c.session.active.get(2), second); assert.equal(c.session.active.has(3), true);
    c.unsubscribe(3); assert.equal(c.session.active.get(2), second);
  } finally { c.close(); Object.assign(globalThis, { RTCPeerConnection: original }); }
});

test("a newly admitted continuous-stream path delay can advance the schedule inside the ordinary update interval", context => {
  const original = globalThis.RTCPeerConnection;
  Object.assign(globalThis, { RTCPeerConnection: Peer });
  let now = 1000;
  context.mock.method(performance, "now", () => now);
  const c = connection();
  try {
    c.publish(request, true);
    receiveFixture(c.session, { tag: 5, id: 1 });
    for (const sent of [800, 850, 900, 950]) {
      c.session.requestProbe();
      const probe = c.session.prepare(sent)!;
      c.session.submitted(probe.token, true);
      const response = Buffer.alloc(21);
      response[0] = 11; response.set(probe.bytes.subarray(1), 1);
      const serverTime = BigInt(sent) * 1_000_000n + 200_000n;
      response.writeBigUInt64LE(serverTime, 5); response.writeBigUInt64LE(serverTime, 13);
      c.session.unreliable(response, sent + 0.4);
    }
    setClock(c.session, { offset: 0n, delay: 400_000n, at: now });
    timingFrames(c, now, 0);
    const sub = c.session.active.get(1)!;
    const initial = decodeSchedule(updates().at(-1)!);
    const count = updates().length;
    const emit = (i: number, delay: number) => {
      const slot = sub.request.phase + BigInt(i) * sub.request.interval;
      now = Number(slot) / 1e6 + delay;
      setClock(c.session, { offset: 0n, delay: 400_000n, at: now });
      const packet = Buffer.alloc(21 + 7 * 8);
      packet[0] = 9; packet.writeUInt32LE(1, 1);
      packet.writeBigUInt64LE(slot + 20_000n, 5); packet.writeBigUInt64LE(0xffffffffffffffffn, 13);
      packet.writeDoubleLE(1, 21 + 6 * 8); // Identity pose, with no reported prediction target.
      c.session.unreliable(packet, now);
      c.frame(now, now, 0);
    };
    for (let i = 80; i <= 89; i++) emit(i, 0.4);
    assert.equal(updates().length, count);
    emit(90, 6);
    assert.equal(updates().length, count);
    for (let i = 91; i <= 96; i++) emit(i, 6);
    assert.equal(updates().length, count, "Transient slow deliveries cannot change the applied lead");
    emit(97, 6);
    assert.equal(updates().length, count + 1);
    const wireLead = decodeSchedule(updates().at(-1)!).delay;
    assert.ok(wireLead > initial.delay);
    assert.equal(sub.computeLeadNs, wireLead, "The applied plan stores its compute lead explicitly");
    c.frame(now + 1, now + 1, 0);
    assert.equal(updates().length, count + 1, "The same evidence cannot send a second update");
    const path = c.session.deliveryLeadMs(1);
    assert.ok(path !== undefined && path > 5);
    c.session.changeSchedule(1, { ...sub.request, predictionOffset: 90_000_000n }, now);
    assert.equal(c.session.deliveryLeadMs(1), path, "Retargeting values preserves the native delivery filter");
    assert.equal(sub.computeLeadNs, undefined);
  } finally { c.close(); Object.assign(globalThis, { RTCPeerConnection: original }); }
});
