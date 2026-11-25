import { DASHBOARD_HISTORY_MS } from "./statistics";
import type { MissObservation } from "./sample-misses";

export const SPARKLINE_BUCKET_MS = 100;
const bucketAt = (at: number) => Math.floor(at / SPARKLINE_BUCKET_MS) * SPARKLINE_BUCKET_MS;

export class SparklineHistory {
  readonly samples: { at: number; value?: number; missed?: number; expected?: number }[] = [];
  add(now: number, value?: number, peak = false) {
    const at = bucketAt(now), last = this.samples.at(-1);
    if (value !== undefined && !Number.isFinite(value)) value = undefined;
    if (last?.at === at) {
      if (!peak) last.value = value;
      else if (value !== undefined) last.value = Math.max(last.value ?? value, value);
    }
    else this.samples.push({ at, value });
    while (this.samples.length && this.samples[0].at < now - DASHBOARD_HISTORY_MS) this.samples.shift();
  }

  addMisses(now: number, observations: readonly MissObservation[]) {
    this.add(now, undefined, true);
    for (const observation of observations) {
      // Automatic deadlines are finalized on the next frame and may belong to the preceding bucket.
      const at = bucketAt(observation.at);
      const bucket = this.samples.findLast(sample => sample.at === at);
      if (!bucket) continue;
      bucket.expected = (bucket.expected ?? 0) + 1;
      bucket.missed = (bucket.missed ?? 0) + Number(observation.missed);
      bucket.value = 100 * bucket.missed / bucket.expected;
    }
  }
}
