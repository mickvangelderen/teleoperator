import type { Timing } from "./protocol";
import { DASHBOARD_SUMMARY_MS, RollingRate } from "./statistics";

export type MissObservation = { at: number; missed: boolean };

type Schedule = Pick<Timing, "interval" | "phase">;
type Observation = {
  interval: bigint; phase: bigint; computeLead?: bigint;
  at: number; serverNow: bigint; availableSlot?: bigint;
  twiceLeftBoundary: bigint;
};

function slotAtOrBefore(at: bigint, phase: bigint, interval: bigint) {
  return at - ((at - phase) % interval + interval) % interval;
}

// One observer per continuous subscription. Freeze availability at compute,
// then use the neighboring actual frames to assign planned deadlines.
export class SampleMissWindow {
  private readonly expected = new RollingRate(DASHBOARD_SUMMARY_MS);
  private readonly missed = new RollingRate(DASHBOARD_SUMMARY_MS);
  private previous?: Observation;
  private lastCountedSlot?: bigint;
  observation?: MissObservation;

  pause() { this.previous = undefined; this.lastCountedSlot = undefined; }

  private count(at: number, due: bigint, available: bigint | undefined) {
    // A longer lead can move an already observed publication to a later frame.
    if (this.lastCountedSlot !== undefined && due <= this.lastCountedSlot) return;
    this.lastCountedSlot = due;
    this.observation = { at, missed: available === undefined || available < due };
    this.expected.add(at);
    if (this.observation.missed) this.missed.add(at);
  }

  update(now: number, serverNow: bigint | undefined, timing: Schedule, computeLead: bigint | undefined, availableSlot?: bigint) {
    this.observation = undefined;
    if (serverNow === undefined || serverNow < 0n) {
      this.pause();
    } else {
      const { interval } = timing, phase = timing.phase % interval;
      const previous = this.previous;
      if (!previous || serverNow < previous.serverNow) {
        this.lastCountedSlot = undefined;
        this.previous = { interval, phase, computeLead, at: now, serverNow, availableSlot, twiceLeftBoundary: 2n * serverNow };
      } else if (serverNow > previous.serverNow) {
        const twiceMidpoint = previous.serverNow + serverNow;
        // Finalize the prior compute with its frozen schedule and availability.
        // Only the right boundary needs the new frame's actual server time.
        if (previous.computeLead !== undefined) {
          const cutoff = previous.serverNow - previous.computeLead;
          const slot = slotAtOrBefore(cutoff + (previous.interval - 1n) / 2n, previous.phase, previous.interval);
          const twiceDeadline = 2n * (slot + previous.computeLead);
          if (slot >= 0n && twiceDeadline > previous.twiceLeftBoundary && twiceDeadline <= twiceMidpoint)
            this.count(previous.at, slot, previous.availableSlot);
        }
        if (computeLead === undefined && previous.computeLead === undefined
            && interval === previous.interval && phase === previous.phase) {
          // Both frames observed this manual schedule. Check the latest slot
          // crossed between them at this first following compute.
          const slot = slotAtOrBefore(serverNow, phase, interval);
          if (slot > previous.serverNow) this.count(now, slot, availableSlot);
        }
        this.previous = { interval, phase, computeLead, at: now, serverNow, availableSlot, twiceLeftBoundary: twiceMidpoint };
      }
    }
    return { missed: this.missed.rate(now), expected: this.expected.rate(now) };
  }
}
