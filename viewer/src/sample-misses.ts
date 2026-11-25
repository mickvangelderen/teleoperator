import type { Timing } from "./protocol";
import { RollingRate } from "./statistics";

type Schedule = Pick<Timing, "interval" | "phase">;
type Observation = {
  interval: bigint; phase: bigint; computeLead?: bigint;
  at: number; cutoff: bigint; availableSlot?: bigint;
  twiceLeftBoundary: bigint;
};

function slotAtOrBefore(at: bigint, phase: bigint, interval: bigint) {
  return at - ((at - phase) % interval + interval) % interval;
}

// One observer per continuous subscription. Freeze availability at compute,
// then use the neighboring actual frames to assign planned deadlines.
export class SampleMissWindow {
  private readonly expected = new RollingRate(60_000);
  private readonly missed = new RollingRate(60_000);
  private previous?: Observation;

  pause() { this.previous = undefined; }

  private count(at: number, due: bigint, available: bigint | undefined) {
    this.expected.add(at);
    if (available === undefined || available < due) this.missed.add(at);
  }

  update(now: number, serverNow: bigint | undefined, timing: Schedule, computeLead: bigint | undefined, availableSlot?: bigint) {
    if (serverNow === undefined || serverNow < 0n) {
      this.pause();
    } else {
      const { interval } = timing, phase = timing.phase % interval;
      const cutoff = serverNow - (computeLead ?? 0n);
      const previous = this.previous;
      if (!previous || previous.interval !== interval || previous.phase !== phase
          || previous.computeLead !== computeLead || cutoff < previous.cutoff) {
        this.previous = { interval, phase, computeLead, at: now, cutoff, availableSlot, twiceLeftBoundary: 2n * cutoff };
      } else if (cutoff > previous.cutoff) {
        const twiceRightBoundary = previous.cutoff + cutoff;
        if (computeLead === undefined) {
          // No planned consuming frame. Observe the latest publication slot
          // crossed since the preceding compute, at this first following frame.
          const slot = slotAtOrBefore(cutoff, phase, interval);
          if (slot > previous.cutoff) this.count(now, slot, availableSlot);
        } else {
          // Closest scheduled slot to the prior compute, with half-period ties
          // going to the older slot. Count it only on its nearest real frame.
          const slot = slotAtOrBefore(previous.cutoff + (interval - 1n) / 2n, phase, interval);
          if (slot >= 0n && 2n * slot > previous.twiceLeftBoundary && 2n * slot <= twiceRightBoundary)
            this.count(previous.at, slot, previous.availableSlot);
        }
        previous.at = now;
        previous.cutoff = cutoff;
        previous.availableSlot = availableSlot;
        previous.twiceLeftBoundary = twiceRightBoundary;
      }
    }
    return { missed: this.missed.rate(now), expected: this.expected.rate(now) };
  }
}
