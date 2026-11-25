import type { Timing } from "./protocol";
import { RollingRate } from "./statistics";

type Observation = {
  interval: bigint; phase: bigint; lead: bigint;
  at: number; cutoff: bigint; acquired?: bigint; credited?: bigint;
  twiceLeftBoundary: bigint;
};

// One observer per continuous subscription. Match actual compute frames in
// server nanoseconds, and expire their observations using local milliseconds.
export class SampleMissWindow {
  private readonly expected = new RollingRate(60_000);
  private readonly missed = new RollingRate(60_000);
  private previous?: Observation;

  pause() { this.previous = undefined; }

  update(now: number, serverNow: bigint | undefined, timing: Timing, acquired: bigint | undefined, displayDelay = 0n) {
    if (serverNow === undefined || serverNow < 0n) {
      this.pause();
    } else {
      const { interval, predictionOffset } = timing;
      const phase = timing.phase % interval;
      // Scheduled effect = publication + predictionOffset. A manual prediction
      // shorter than the display delay cannot make publication due before it occurs.
      const lead = predictionOffset > displayDelay ? predictionOffset - displayDelay : 0n;
      const cutoff = serverNow - lead;
      const previous = this.previous;
      if (!previous || previous.interval !== interval || previous.phase !== phase
          || previous.lead !== lead || cutoff < previous.cutoff) {
        this.previous = { interval, phase, lead, at: now, cutoff, acquired, twiceLeftBoundary: 2n * cutoff };
      } else if (cutoff > previous.cutoff) {
        // The nearest scheduled slot is the only update this frame can need.
        // Half-interval ties go to the older slot.
        const rounded = previous.cutoff + (interval - 1n) / 2n;
        const slot = rounded - ((rounded - phase) % interval + interval) % interval;
        const twiceRightBoundary = previous.cutoff + cutoff;
        // The slot must also be closest to this actual frame, bounded by the
        // midpoints to its neighbors. A tie belongs to the earlier frame.
        if (slot >= 0n && 2n * slot > previous.twiceLeftBoundary && 2n * slot <= twiceRightBoundary) {
          this.expected.add(previous.at);
          // The wire has no slot ID. Estimate the selected acquisition's slot
          // by the same nearest-publication rule, independent of arrival order.
          const sample = previous.acquired;
          if (sample !== undefined && 2n * (slot - sample) < interval
              && (previous.credited === undefined || sample > previous.credited)) {
            previous.credited = sample;
          } else this.missed.add(previous.at);
        }
        previous.at = now;
        previous.cutoff = cutoff;
        previous.acquired = acquired;
        previous.twiceLeftBoundary = twiceRightBoundary;
      }
    }
    return { missed: this.missed.rate(now), expected: this.expected.rate(now) };
  }
}
