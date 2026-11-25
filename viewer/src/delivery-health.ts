import { median } from "./statistics";

export type DeliveryStatus = "Inactive" | "Unknown" | "Fresh" | "Late" | "Stalled";
export type StreamDeliveryHealth = {
  id: number; group: number; generation: number; status: Exclude<DeliveryStatus, "Inactive">;
  deliveryMs?: number; thresholdMs?: number; latencyMs?: number; jitterMs?: number;
  intervalMs: number;
};
export type DeliveryHealth = {
  status: DeliveryStatus; atMs: number; streams: StreamDeliveryHealth[]; worst?: StreamDeliveryHealth;
};

export const stalledAcquisition = (lastAdvance: number, now: number, intervalMs: number) =>
  now - lastAdvance > Math.max(500, 3 * intervalMs);

export class DeliveryBaseline {
  private samples: { at: number; deliveryMs: number }[] = [];
  latencyMs?: number;
  jitterMs?: number;
  thresholdMs?: number;

  bootstrap(interval: number, networkLatency: number) {
    // Bootstrap from clock probes so the first queued packet cannot establish a healthy baseline.
    this.latencyMs ??= networkLatency;
    this.jitterMs ??= 0;
    return this.thresholdMs ??= networkLatency + 2 * interval;
  }

  observe(deliveryMs: number | undefined, at: number, interval: number, networkLatency: number) {
    if (deliveryMs === undefined || !Number.isFinite(deliveryMs) || deliveryMs < 0) {
      this.samples = []; this.latencyMs = this.jitterMs = this.thresholdMs = undefined;
      return;
    }
    // A late packet must not raise the threshold that classifies that delivery.
    if (deliveryMs > this.bootstrap(interval, networkLatency)) return;
    while (this.samples.length && (this.samples[0].at <= at - 2000 || this.samples.length >= 2048)) this.samples.shift();
    this.samples.push({ at, deliveryMs });
    this.latencyMs = median(this.samples.map(sample => sample.deliveryMs));
    // Three median absolute deviations allow ordinary jitter without following isolated stalls.
    this.jitterMs = 3 * median(this.samples.map(sample => Math.abs(sample.deliveryMs - this.latencyMs!)));
    this.thresholdMs = this.latencyMs + 2 * interval + this.jitterMs;
  }
}

export function summarizeDeliveryHealth(streams: StreamDeliveryHealth[], atMs: number): DeliveryHealth {
  const rank = { Fresh: 0, Unknown: 1, Late: 2, Stalled: 3 };
  let worst: StreamDeliveryHealth | undefined;
  for (const stream of streams) {
    if (!worst || rank[stream.status] > rank[worst.status] ||
      (rank[stream.status] === rank[worst.status] && (stream.deliveryMs ?? 0) / (stream.thresholdMs ?? 1) > (worst.deliveryMs ?? 0) / (worst.thresholdMs ?? 1))) worst = stream;
  }
  return { status: worst?.status ?? "Inactive", atMs, streams, worst };
}
