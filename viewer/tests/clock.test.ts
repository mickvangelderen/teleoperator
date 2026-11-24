import assert from "node:assert/strict";
import { test } from "node:test";
import { Client } from "../src/wasm-client";
import { BROWSER_CLOCK_PRECISION_NS } from "../src/clock";

const origin = 9_007_199_254_740_993n;
const ns = (ms: number) => BigInt(Math.round(ms * 1e6));

class ProbePeer {
  readonly peer: Client;
  constructor(precision = BROWSER_CLOCK_PRECISION_NS, startup = 4) {
    this.peer = new Client(precision, startup);
    this.peer.command("Start");
    const offer = this.peer.prepare(0n)!;
    this.peer.submitted(offer.token, true);
    this.peer.receive(2, Uint8Array.of(2, 1, 0), 0n);
    this.peer.receive(2, new Uint8Array([3, ...new Uint8Array(12)]), 0n);
    this.peer.poll();
  }
  exchange(t1: bigint, t2: bigint, t3: bigint, t4: bigint) {
    this.peer.command("Probe");
    const probe = this.peer.prepare(t1)!;
    this.peer.submitted(probe.token, true);
    const reply = new Uint8Array(21), view = new DataView(reply.buffer);
    reply[0] = 11;
    reply.set(probe.bytes.subarray(1), 1);
    view.setBigUint64(5, t2, true); view.setBigUint64(13, t3, true);
    this.peer.receive(1, reply, t4);
    const result = this.peer.poll().find(e => "Clock" in e);
    assert.ok(result && "Clock" in result);
    return result.Clock;
  }
  probe(at: number, drift = 0, phase = 0, forward = 1, back = 1) {
    const t2 = origin + ns((at + forward) * (1 + drift) + phase);
    return this.exchange(ns(at), t2, t2, ns(at + forward + back));
  }
  estimate(at: number) { return this.peer.clockEstimate(ns(at))!; }
}

test("four probes preserve the minimum-delay mapping above the JS integer precision limit", () => {
  const c = new ProbePeer();
  for (let i=0;i<4;i++) c.probe(i*250,0,0,i===1?30:1,1);
  assert.equal(c.estimate(1000).offset_ns, origin);
  c.peer.free();
});

test("clock learns positive and negative drift and holds frequency through probe loss", () => {
  for (const drift of [-0.0002,0.0002]) {
    const c = new ProbePeer();
    for (let i=0;i<2400;i++) c.probe(i*250,drift);
    const current=c.estimate(600000), later=c.estimate(620000);
    assert.ok(Math.abs(current.rate-drift)<0.00001);
    assert.ok(Math.abs(Number(current.offset_ns-origin-ns(600000*drift)))<100000);
    assert.ok(Math.abs(Number(later.offset_ns-origin-ns(620000*drift)))<300000);
    assert.equal(later.rate,current.rate);
    for(let i=2481;i<2880;i++) c.probe(i*250,drift,1);
    assert.ok(Math.abs(Number(c.estimate(720000).offset_ns-origin-ns(720000*drift+1)))<150000);
    c.peer.free();
  }
});

test("isolated asymmetric and low-delay spikes do not teach a spurious rate; repeated origin changes realign", () => {
  const c=new ProbePeer();
  for(let i=0;i<800;i++) c.probe(i*250);
  c.probe(200000,0,5,0.25,0.25);
  c.probe(200250);
  assert.equal(c.estimate(200252).offset_ns,origin);
  c.probe(200500,0,0,80,1);
  for(let i=803;i<820;i++) c.probe(i*250);
  assert.equal(c.estimate(205000).rate,0);
  c.probe(205000,0,5,0.25,0.25); c.probe(205250,0,5,0.25,0.25);
  assert.ok(c.estimate(205252).rate>0);
  for(let i=822;i<850;i++) c.probe(i*250,0,2000);
  assert.equal(c.estimate(212500).offset_ns,origin+2_000_000_000n);
  assert.equal(c.estimate(212500).rate,0);
  c.peer.free();
});

test("four-timestamp observations use the precision supplied by the browser", () => {
  for (const precision of [BROWSER_CLOCK_PRECISION_NS,2_000_000n]) {
    const c=new ProbePeer(precision);
    const first=c.exchange(1000n,1200n,1300n,1300n);
    assert.equal(first.observation.residual_ns,100n);
    assert.equal(first.observation.delay_ns,precision);
    const second=c.exchange(2000n,2200n,2300n,2050n);
    assert.equal(second.observation.residual_ns,225n);
    assert.equal(second.observation.delay_ns,precision);
    c.peer.free();
  }
});

test("estimated mapping and holdover are independent of render frequency", () => {
  const frequent=new ProbePeer(), sparse=new ProbePeer();
  for(const c of [frequent,sparse]) {
    for(let i=0;i<800;i++) c.probe(i*250,0.0001,i>=790?5:0);
  }
  const original=frequent.estimate(200000), offset=original.offset_ns;
  for(let i=1;i<2000;i++) frequent.estimate(200000+i*16.7);
  assert.equal(frequent.estimate(235000).offset_ns,sparse.estimate(235000).offset_ns);
  assert.equal(original.offset_ns,offset);
  frequent.peer.free(); sparse.peer.free();
});
