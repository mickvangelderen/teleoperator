import type { Timing } from "./protocol";
import type { Subscription } from "./session";
import { median } from "./statistics";
import { consumptionSchedule } from "./wasm-client";

import { BROWSER_CLOCK_PRECISION_NS, type ClockEstimate } from "./clock";
const ns = (ms: number) => BigInt(Math.round(ms * 1e6));
const modulo = (value: bigint, interval: bigint) => ((value % interval) + interval) % interval;
export const SCHEDULE_UPDATE_INTERVAL_MS = 1000;

// A source that returns the requested future target identifies the publication
// slot directly. Historical poses and action-sync timestamps cannot identify it.
function predictedTransit(
  sub: Subscription, now: number, clock: ClockEstimate, validAfter: number,
): number | undefined {
  const predictions = sub.bundles[0]?.predictions;
  if (!predictions || predictions.length < 8) return;
  const { interval, phase, predictionOffset } = sub.request;
  const afterUpdate = sub.scheduleChangedAt === undefined ? undefined
    : ns(sub.scheduleChangedAt) + clock.offset + clock.delay;
  const firstDelivery = new Map<bigint, number>();
  for (const { packet, arrivedAt } of predictions) {
    if (arrivedAt < validAfter || arrivedAt > now || now - arrivedAt >= 2000) continue;
    const target = packet.predictedFor;
    if (target === null || target <= packet.timestamp || target < predictionOffset) continue;
    if (afterUpdate !== undefined && packet.timestamp <= afterUpdate) continue;
    const slot = target - predictionOffset;
    if (slot % interval !== phase || firstDelivery.has(slot)) continue;
    const elapsed = ns(arrivedAt) + clock.offset - slot;
    if (elapsed >= 0n) firstDelivery.set(slot, Number(elapsed) / 1e6);
  }
  if (firstDelivery.size < 8) return;
  const delays = [...firstDelivery.values()].sort((a, b) => a - b);
  return delays[Math.floor((delays.length - 1) * 0.9)];
}

// Browser frame callbacks estimate consumption opportunities, not physical scanout.
// renderToPhotonMs remains the user's display-delay estimate; no server horizon is assumed.
export class PublicationTiming {
  private lastFrame?: number;
  private intervals: number[] = [];
  private callbackDelays: number[] = [];
  private processing: { at: number; duration: number }[] = [];
  private clockAfter = -Infinity;

  reset(now: number) {
    this.lastFrame = undefined;
    this.intervals = []; this.callbackDelays = []; this.processing = [];
    this.clockAfter = now;
  }

  frame(frameTime: number, now: number) {
    if (!Number.isFinite(frameTime) || !Number.isFinite(now) || now < frameTime || now - frameTime > 250) {
      this.reset(now); return;
    }
    if (this.lastFrame !== undefined) {
      const interval = frameTime - this.lastFrame;
      if (interval <= 0 || interval > 250) this.reset(now);
      else { this.intervals.push(interval); this.intervals = this.intervals.slice(-12); }
    }
    this.lastFrame = frameTime;
    this.callbackDelays.push(now - frameTime);
    this.callbackDelays = this.callbackDelays.slice(-12);
  }

  received(duration: number, now: number) {
    if (Number.isFinite(duration) && duration >= 0) this.processing.push({ at: now, duration });
    this.processing = this.processing.filter(p => now - p.at < 2000).slice(-64);
  }

  schedule(current: Timing, now: number, renderToPhotonMs: number, clock?: ClockEstimate, transitMs?: number, maxRate = Infinity, sub?: Subscription): Timing | undefined {
    if (!clock || clock.at < this.clockAfter || now < clock.at || now - clock.at > 3000 || clock.delay < 0n
      || this.lastFrame === undefined || now - this.lastFrame > 250 || this.intervals.length < 4
      || !Number.isFinite(renderToPhotonMs) || renderToPhotonMs < 0 || renderToPhotonMs > 1000) return;
    let transit = transitMs ?? Number(clock.delay) / 2e6;
    if (!Number.isFinite(transit) || transit < 0 || transit > 1000) return;
    const typical = median(this.intervals);
    // Average ordinary frame intervals to avoid treating rAF timestamp rounding
    // as a refresh-rate change; exclude missed frames from the estimate.
    const ordinary = this.intervals.filter(interval => Math.abs(interval - typical) < typical / 4);
    const cadence = ordinary.reduce((sum, interval) => sum + interval, 0) / ordinary.length;
    if (!Number.isFinite(cadence) || cadence < 1 || cadence > 100) return;
    if (!(maxRate > 0)) return;
    const minimumInterval = BigInt(Math.ceil(1e9 / maxRate));
    const measuredInterval = BigInt(Math.ceil(cadence * 1e6));
    let interval = measuredInterval > minimumInterval ? measuredInterval : minimumInterval;
    const intervalError = interval > current.interval ? interval - current.interval : current.interval - interval;
    if (current.interval >= minimumInterval && intervalError <= current.interval / 1000n) interval = current.interval;
    // A predicted pose misses its intended frame when the complete packet is
    // late. Cover ordinary forward-path variation for streams that report their
    // target. Limit the extra acquisition time to one render period during stalls.
    const forward = sub && predictedTransit(sub, now, clock, this.clockAfter);
    if (forward !== undefined) transit = Math.max(transit, Math.min(forward, transit + cadence));
    const callbackDelay = median(this.callbackDelays);
    const frameJitter = median(this.intervals.map(i => Math.abs(i - cadence)));
    const costs = this.processing.filter(p => now - p.at < 2000).map(p => p.duration).sort((a, b) => a - b);
    const measuredCost = costs[Math.floor((costs.length - 1) * 0.9)];
    const resolution = Number(BROWSER_CLOCK_PRECISION_NS) / 1e6;
    // Bootstrap with a fixed decode and arrival allowance. Once ordinary
    // receive costs are known, budget for decoding and early frame callbacks.
    // The median probe transit estimate already includes typical queueing.
    const measured = costs.length >= 8;
    const receiveCost = Math.min(50, measured ? measuredCost + resolution : Math.max(1, measuredCost ?? 1));
    const earlyCallback = callbackDelay - Math.min(...this.callbackDelays);
    const arrivalMargin = measured
      ? resolution + earlyCallback + 2 * frameJitter
      : 2 + Math.min(50, 2 * frameJitter + Math.abs(transit - Number(clock.delay) / 2e6));
    const lead = transit + receiveCost + arrivalMargin;
    // Choose an upcoming render far enough away for the reliable update to reach the server.
    const anchor = this.lastFrame + callbackDelay;
    const framesAhead = Math.max(1, Math.ceil((now + transit + 2 + lead - anchor) / cadence));
    const renderAt = anchor + framesAhead * cadence;
    const effect = ns(renderAt + renderToPhotonMs);
    const schedule = consumptionSchedule(interval, effect, clock.offset, ns(transit), ns(receiveCost), ns(arrivalMargin + renderToPhotonMs));
    if (schedule) return { interval: schedule.interval, phase: schedule.phase, predictionOffset: schedule.prediction_offset };
  }
}

export function scheduleNeedsUpdate(current: Timing, next: Timing) {
  if (current.interval !== next.interval) return true;
  const distance = modulo(next.phase - current.phase, current.interval);
  const phaseError = distance < current.interval - distance ? distance : current.interval - distance;
  const delayError = next.predictionOffset - current.predictionOffset;
  // Avoid churn from timestamp quantization, callback jitter and small probe changes.
  return phaseError > 1_000_000n || delayError > 500_000n || delayError < -500_000n;
}
