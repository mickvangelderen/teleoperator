import { Client } from "./wasm-client";
import { publicationSlot } from "./publication-slot";
import type { Capabilities as PeerCapabilities, Channel, ClientEvent, ReceivedBundle as PeerBundle, Request as PeerRequest, Value as PeerValue } from "./wasm-client";
import { changedOnly, counterKind, publicationRate, width } from "./protocol";
import type { Capabilities, Packet, Request, Timing, Value } from "./protocol";
import { DeliveryBaseline, stalledAcquisition, summarizeDeliveryHealth } from "./delivery-health";
import type { StreamDeliveryHealth } from "./delivery-health";
import { BROWSER_CLOCK_PRECISION_NS, type ClockEstimate } from "./clock";

type ReceivedPrediction = { packet: Packet; values: Value[]; arrivedAt: number; acquiredAtArrival: number; position: bigint; previousAcquisition?: bigint };
export type ReceivedBundle = ReceivedPrediction & { predictions: ReceivedPrediction[]; consumed?: ReceivedPrediction };
export type Subscription = {
  request: Request; generation: number; scheduleChangedAt?: number; packet?: Packet; arrivedAt?: number; acquiredAtArrival?: number;
  bundles: (ReceivedBundle | undefined)[]; version: number;
  counters: Map<number, bigint>; deltas: Map<number, bigint>;
  arrivals: number[]; packets: number; bytes: number;
  /** Planned publication-to-compute duration. Manual schedules have no browser compute deadline. */
  computeLeadNs?: bigint;
  deliveryObservations: { slot: bigint; acquired: bigint; arrivedAt: number; gridChangedAt?: number }[];
  deliveryBaseline: DeliveryBaseline;
  deliveryMs?: number;
};
export const selectedBundle = (s: Subscription, index: number) => s.bundles[index]?.consumed ?? s.bundles[index];
const ns = (ms: number) => BigInt(Math.round(ms * 1e6));
const ms = (ns: bigint) => Number(ns) / 1e6;
const peerTiming = (t: Timing) => ({ interval: t.interval, phase: t.phase, prediction_offset: t.predictionOffset });
const sequenceFormats = [null, "U16", "U32", "U64"] as const;

function peerRequest(r: Request): PeerRequest {
  return { ...peerTiming(r), id: r.id, group: r.group, channel: r.delivery as Channel,
    sequence_number_format: sequenceFormats[r.sequenceNumberFormat ?? 0], bundles: r.bundles };
}

function catalog(c: PeerCapabilities): Capabilities {
  const descriptors = c.descriptors.map(({ revision_of, ...descriptor }) => {
    Object.freeze(descriptor.formats); Object.freeze(descriptor.spaces);
    return Object.freeze(revision_of == null ? descriptor : { ...descriptor, revision_of });
  });
  const skeletons = c.skeletons.map(joints => {
    for (const joint of joints) Object.freeze(joint);
    Object.freeze(joints);
    return Object.freeze({ joints });
  });
  Object.freeze(c.groups); Object.freeze(descriptors); Object.freeze(skeletons);
  return Object.freeze({ groups: c.groups, descriptors, skeletons });
}

function displayValue(value: PeerValue, format: number): Value {
  if ("Bit" in value) return value.Bit;
  if ("Numbers" in value) return value.Numbers.length === 1 ? value.Numbers[0] : value.Numbers;
  const integer = "Signed" in value ? value.Signed : value.Unsigned;
  return format === 5 || format === 9 ? integer : Number(integer);
}

/** UI projection of one Rust protocol session; browser timestamps are milliseconds. */
export class Session {
  private readonly client = new Client(BROWSER_CLOCK_PRECISION_NS, 4);
  phase: "selection" | "capabilities" | "ready" | "closed" = "selection";
  capabilities?: Capabilities;
  readonly active = new Map<number, Subscription>();
  readonly pending = new Map<number, Request & { computeLeadNs?: bigint }>();
  readonly stopping = new Set<number>();
  readonly outcomes = new Map<number, { status: "accepted" | "rejected" | "ended"; reason?: string }>();
  readonly revisions = new Map<number, { value: bigint; bits: number; timestamp: bigint; changedAt?: bigint }>();
  private nextGeneration = 1;
  private nextId = 1;
  detail = "Negotiating connection…";
  capacityBackoffMs?: number;
  discarded = 0;
  consumptionTime?: bigint;
  private clockObservations: { delay: bigint; at: number }[] = [];
  start() { this.client.command("Start"); }
  retire() {
    if (this.phase === "closed") return;
    this.client.free();
    this.phase = "closed"; this.capabilities = undefined;
    this.active.clear(); this.pending.clear(); this.stopping.clear(); this.outcomes.clear(); this.revisions.clear();
    this.clockObservations = []; this.consumptionTime = undefined;
  }
  request(request: Request, computeLeadNs?: bigint) {
    this.client.command({ Subscribe: peerRequest(request) });
    this.outcomes.delete(request.id);
    this.pending.set(request.id, { ...request, computeLeadNs, bundles: request.bundles.map(b => b.map(s => ({ ...s }))) });
  }
  stop(id: number) {
    if (!this.active.has(id)) throw new Error("No accepted subscription available to stop");
    this.client.command({ Unsubscribe: { id } });
    this.stopping.add(id); this.active.delete(id);
  }
  allocateId() {
    while (this.active.has(this.nextId) || this.pending.has(this.nextId) || this.stopping.has(this.nextId)) this.nextId++;
    if (this.nextId > 0xffffffff) throw new Error("Subscription ids exhausted; reconnect");
    return this.nextId++;
  }
  changeSchedule(id: number, timing: Timing, now = performance.now(), computeLeadNs?: bigint) {
    this.client.command({ UpdateSchedule: { id, timing: peerTiming(timing) } });
    const sub = this.active.get(id)!;
    if (sub.request.interval !== timing.interval || sub.request.phase !== timing.phase) {
      sub.scheduleChangedAt = now;
    }
    sub.computeLeadNs = computeLeadNs;
    if (sub.request.interval !== timing.interval) sub.deliveryBaseline = new DeliveryBaseline();
    Object.assign(sub.request, { interval: timing.interval, phase: timing.phase, predictionOffset: timing.predictionOffset });
  }
  requestProbe() { this.client.command("Probe"); }
  deliveryLeadMs(id: number) {
    const value = this.client.deliveryLead(id);
    return value === null ? undefined : ms(value);
  }
  missedDeliveryBudget(id: number, budgetNs: bigint, sinceMs: number) {
    return budgetNs > 0n && this.client.missedDeliveryBudget(id, budgetNs, ns(sinceMs));
  }
  nextSendSize() { return this.client.nextSendSize(); }
  prepare(now: number) { return this.client.prepare(ns(now)); }
  submitted(token: bigint, accepted: boolean) { this.client.submitted(token, accepted); }

  control(bytes: Uint8Array, arrivedAt = performance.now(), consumerClock?: () => number) {
    return this.accept(2, bytes, arrivedAt, consumerClock);
  }
  unreliable(bytes: Uint8Array, arrivedAt: number, consumerClock?: () => number) {
    return this.accept(1, bytes, arrivedAt, consumerClock);
  }
  private accept(channel: Channel, bytes: Uint8Array, arrivedAt: number, consumerClock?: () => number) {
    const result = this.client.receiveMessage(channel, bytes, ns(arrivedAt));
    if (result === "discarded") { this.discarded++; return null; }
    if (typeof result === "object") {
      const sub = this.active.get(result.publication)!;
      sub.packets++; sub.bytes += bytes.length - 1; sub.arrivals.push(arrivedAt);
      while (sub.arrivals[0] < arrivedAt - 1000) sub.arrivals.shift();
      sub.deltas.clear();
    }
    let packet: Packet | null = null;
    for (const event of this.client.poll()) {
      if ("Publication" in event) {
        const { id, bundles } = event.Publication;
        packet = this.publish(this.active.get(id)!, bundles, arrivedAt, consumerClock);
      } else this.project(event);
    }
    return packet;
  }
  clockEstimate(now: number): ClockEstimate | undefined {
    if (this.phase === "closed") return;
    const c = this.client.clockEstimate(ns(now));
    if (c) return { offset: c.offset_ns, delay: c.delay_ns, at: ms(c.observed_at) };
  }
  sampleAge(acquired: bigint, computeTime: number) {
    return this.elapsedSince(acquired, computeTime);
  }
  sampleLag(represented: bigint, computeTime: number, renderToPhotonMs = 0) {
    const elapsed = this.elapsedSince(represented, computeTime);
    return elapsed === undefined ? undefined : elapsed + renderToPhotonMs;
  }
  private elapsedSince(timestamp: bigint, now: number) {
    const clock = this.clockEstimate(now);
    if (!clock || now < clock.at || now - clock.at > 30_000) return undefined;
    return ms(ns(now) + clock.offset - timestamp);
  }
  consume(now: number, offsetMs = 0) {
    const clock = this.clockEstimate(now);
    const target = clock && now >= clock.at && now - clock.at <= 30_000
      ? ns(now + offsetMs) + clock.offset : undefined;
    this.consumptionTime = target;
    for (const sub of this.active.values()) {
      if (!sub.bundles.some(b => b && b.predictions.length > 1)) continue;
      const keys = this.client.selectedKeys(sub.request.id, target !== undefined && target >= 0n && target < 0xffffffffffffffffn ? target : null);
      sub.bundles.forEach((bundle, index) => {
        const key = keys[index];
        if (bundle) bundle.consumed = key && bundle.predictions.length > 1
          ? bundle.predictions.findLast(p => p.position === key.position && ns(p.arrivedAt) === key.received_at && p.packet.predictedFor === key.predicted_for)
          : undefined;
      });
    }
  }
  // Policies can evaluate at their own control tick; delivery health is independent of sample validity.
  deliveryHealth(now: number) {
    const streams: StreamDeliveryHealth[] = [];
    for (const sub of this.active.values()) {
      if (changedOnly(sub.request)) continue;
      const intervalMs = 1000 / publicationRate(sub.request);
      const stalled = sub.acquiredAtArrival !== undefined && stalledAcquisition(sub.acquiredAtArrival, now, intervalMs);
      const deliveryMs = stalled ? undefined : sub.deliveryMs;
      if (deliveryMs !== undefined && sub.deliveryBaseline.thresholdMs === undefined) {
        const clock = this.clockEstimate(now);
        if (clock) sub.deliveryBaseline.bootstrap(intervalMs, Number(clock.delay) / 2e6);
      }
      const { thresholdMs, latencyMs, jitterMs } = sub.deliveryBaseline;
      streams.push({ id: sub.request.id, group: sub.request.group, generation: sub.generation, intervalMs,
        deliveryMs, thresholdMs, latencyMs, jitterMs,
        status: stalled ? "Stalled" : deliveryMs === undefined || thresholdMs === undefined ? "Unknown" : deliveryMs > thresholdMs ? "Late" : "Fresh" });
    }
    return summarizeDeliveryHealth(streams, now);
  }
  latestNetworkLatency(now: number) {
    const probe = this.clockObservations.at(-1);
    return probe && probe.at > now - 2000 && probe.at <= now ? Number(probe.delay) / 2e6 : undefined;
  }
  networkLatency(now: number) {
    // Each probe contributes once; rendering and publication cadence do not weight the median.
    const delays = this.clockObservations.filter(o => o.at > now - 2000 && o.at <= now)
      .map(o => Number(o.delay) / 2e6).sort((a, b) => a - b);
    if (!delays.length) return undefined;
    const mid = Math.floor(delays.length / 2);
    return delays.length % 2 ? delays[mid] : (delays[mid - 1] + delays[mid]) / 2;
  }
  private project(event: ClientEvent) {
    if ("Negotiated" in event) {
      this.phase = "capabilities"; this.detail = "Discovering device capabilities…";
    } else if ("Capabilities" in event) {
      this.capabilities = catalog(event.Capabilities);
      this.phase = "ready"; this.detail = "Ready. Select samples to publish.";
    } else if ("AtCapacity" in event) {
      this.retire();
      this.capacityBackoffMs = Number(event.AtCapacity.retry_after_ns) / 1e6;
      this.detail = "The operator is at capacity. Reconnect to start a new session.";
    } else if ("Accepted" in event) {
      const { id } = event.Accepted;
      const { computeLeadNs, ...request } = this.pending.get(id)!;
      if (!changedOnly(request)) this.client.enableDeliveryLead(id);
      this.pending.delete(id); this.outcome(id, "accepted");
      this.active.set(id, { request, computeLeadNs, deliveryObservations: [], bundles: request.bundles.map(() => undefined), version: 0, generation: this.nextGeneration++,
        counters: new Map(), deltas: new Map(), arrivals: [], packets: 0, bytes: 0, deliveryBaseline: new DeliveryBaseline() });
      this.detail = `Subscription ${id} accepted`;
    } else if ("Rejected" in event) {
      const { id, reason } = event.Rejected;
      this.pending.delete(id); this.outcome(id, "rejected", reason ?? undefined);
      this.detail = `Subscription ${id} rejected${reason == null ? "" : ": " + reason}`;
    } else if ("Ended" in event) {
      const { id, reason } = event.Ended;
      this.active.delete(id); this.stopping.delete(id); this.outcome(id, "ended", reason);
      this.detail = `Subscription ${id} ended: ${reason}`;
    } else if ("Clock" in event) {
      const { observation, update } = event.Clock, at = ms(observation.received_at);
      this.clockObservations = this.clockObservations.filter(o => at - o.at <= 30_000).slice(-127);
      this.clockObservations.push({ delay: observation.delay_ns, at });
      if (update === "OriginChanged") {
        for (const sub of this.active.values()) {
          sub.deliveryMs = undefined; sub.deliveryBaseline = new DeliveryBaseline();
          sub.deliveryObservations = [];
          for (const b of sub.bundles) if (b) { b.predictions = []; b.consumed = undefined; }
        }
      }
    }
  }
  private outcome(id: number, status: "accepted" | "rejected" | "ended", reason?: string) {
    this.outcomes.delete(id); this.outcomes.set(id, { status, reason });
    if (this.outcomes.size > 128) this.outcomes.delete(this.outcomes.keys().next().value!);
  }
  private publish(sub: Subscription, changes: PeerBundle[], arrivedAt: number, consumerClock?: () => number): Packet {
    const first = changes[0];
    const packet: Packet = { id: sub.request.id, timestamp: first.acquired_at, predictedFor: first.predicted_for,
      sequenceNumber: first.sequence, bundles: sub.request.bundles.map(() => null) };
    let newContinuous = false;
    for (const change of changes) {
      const index = Number(change.index), selections = sub.request.bundles[index], previous = sub.bundles[index];
      const values = change.values.map((value, i) => displayValue(value, selections[i].format));
      packet.bundles[index] = values;
      const acquired = !previous || packet.timestamp > previous.packet.timestamp;
      const received = { packet, values, position: change.position, arrivedAt, acquiredAtArrival: acquired ? arrivedAt : previous.acquiredAtArrival,
        previousAcquisition: acquired ? previous?.packet.timestamp : previous.previousAcquisition };
      // Retain the JS objects for Rust-selected prediction keys, so rendering needn't marshal joint values every frame.
      const predicted = packet.predictedFor !== null && packet.predictedFor > packet.timestamp;
      const predictions = predicted ? previous?.predictions ?? [] : [];
      if (predicted) {
        while (predictions.length && (predictions.length >= 256 || predictions[0].arrivedAt < arrivedAt - 2000)) predictions.shift();
        predictions.push(received);
      }
      sub.bundles[index] = { ...received, predictions };
      let flat = 0;
      for (let i = 0; i < index; i++) flat += sub.request.bundles[i].length;
      for (let i = 0; i < selections.length; i++) {
        const selection = selections[i], descriptor = this.capabilities!.descriptors[selection.descriptor];
        const value = values[i];
        if (descriptor.kind === 11) {
          const group = descriptor.revision_of!, old = this.revisions.get(group);
          if (!old || packet.timestamp >= old.timestamp) {
            const current = BigInt(value as number | bigint), bits = 8 * width(selection.format);
            const changed = old && BigInt.asUintN(Math.min(bits, old.bits), current) !== BigInt.asUintN(Math.min(bits, old.bits), old.value);
            this.revisions.set(group, { value: current, bits, timestamp: packet.timestamp, changedAt: changed ? packet.timestamp : old?.changedAt });
          }
        }
        if (counterKind(descriptor.kind)) {
          sub.counters.set(flat + i, BigInt(value as number | bigint));
          const delta = change.counter_deltas[i];
          if (delta != null) sub.deltas.set(flat + i, delta);
        }
      }
      if (index === 0 && acquired && selections.length) {
        sub.acquiredAtArrival = arrivedAt; newContinuous = true;
      }
    }
    if (!sub.packet || packet.timestamp >= sub.packet.timestamp) sub.packet = packet;
    sub.arrivedAt = arrivedAt; sub.version++;
    if (newContinuous) {
      const observations = sub.deliveryObservations;
      while (observations.length && (observations.length >= 256 || observations[0].arrivedAt <= arrivedAt - 2000)) observations.shift();
      // Attribute the first receipt on its own grid. Subsequent edits must
      // neither reinterpret earlier observations nor erase measured path variation.
      const slot = publicationSlot(packet.timestamp, sub.request, sub.bundles[0]!.previousAcquisition);
      observations.push({ slot, acquired: packet.timestamp, arrivedAt, gridChangedAt: sub.scheduleChangedAt });
      const deliveredAt = consumerClock?.() ?? arrivedAt;
      const elapsed = this.elapsedSince(packet.timestamp, deliveredAt);
      sub.deliveryMs = elapsed !== undefined && elapsed >= 0 ? elapsed : undefined;
      sub.deliveryBaseline.observe(sub.deliveryMs, deliveredAt, 1000 / publicationRate(sub.request), Number(this.clockEstimate(deliveredAt)?.delay ?? 0n) / 2e6);
    }
    return packet;
  }
}
