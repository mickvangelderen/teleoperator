import type { Packet, Timing } from "./protocol";
import { RollingRate } from "./statistics";

type SelectedSample = { packet: Pick<Packet, "timestamp" | "predictedFor">; previousAcquisition?: bigint };
type Observation = {
  interval: bigint; phase: bigint; lead: bigint;
  at: number; cutoff: bigint; selectedSlot?: bigint;
  twiceLeftBoundary: bigint;
};

function nearestSlot(at: bigint, phase: bigint, interval: bigint) {
  const rounded = at + (interval - 1n) / 2n;
  return rounded - ((rounded - phase) % interval + interval) % interval;
}

function publicationSlot(sample: SelectedSample, timing: Timing) {
  const { interval, phase, predictionOffset } = timing;
  const { timestamp: acquired, predictedFor } = sample.packet;
  // An actual forward prediction can identify the requested target exactly.
  // Ignore off-grid targets and targets implausibly far from acquisition.
  if (predictedFor !== null && predictedFor > acquired) {
    const slot = predictedFor - predictionOffset;
    if ((slot - phase) % interval === 0n && slot > acquired - interval && slot < acquired + interval) return slot;
  }
  const nearest = nearestSlot(acquired, phase, interval);
  const prior = sample.previousAcquisition;
  // A burst can deliver two distinct acquisitions nearest the same slot before
  // either is consumed. If the earlier acquisition fits that slot more closely,
  // attribute the later one to the next slot. Use only the observed pair.
  if (prior !== undefined && prior < acquired && acquired > nearest) {
    const priorDistance = prior > nearest ? prior - nearest : nearest - prior;
    if (priorDistance < acquired - nearest) return nearest + interval;
  }
  return nearest;
}

// One observer per continuous subscription. Match actual compute frames in
// server nanoseconds, and expire their observations using local milliseconds.
export class SampleMissWindow {
  private readonly expected = new RollingRate(60_000);
  private readonly missed = new RollingRate(60_000);
  private previous?: Observation;

  pause() { this.previous = undefined; }

  update(now: number, serverNow: bigint | undefined, timing: Timing, sample: SelectedSample | undefined, displayDelay = 0n) {
    if (serverNow === undefined || serverNow < 0n) {
      this.pause();
    } else {
      const { interval, predictionOffset } = timing;
      const phase = timing.phase % interval;
      // Scheduled effect = publication + predictionOffset. A manual prediction
      // shorter than the display delay cannot make publication due before it occurs.
      const lead = predictionOffset > displayDelay ? predictionOffset - displayDelay : 0n;
      const cutoff = serverNow - lead;
      const selectedSlot = sample && publicationSlot(sample, timing);
      const previous = this.previous;
      if (!previous || previous.interval !== interval || previous.phase !== phase
          || previous.lead !== lead || cutoff < previous.cutoff) {
        this.previous = { interval, phase, lead, at: now, cutoff, selectedSlot, twiceLeftBoundary: 2n * cutoff };
      } else if (cutoff > previous.cutoff) {
        // The nearest scheduled slot is the only update this frame can need.
        // Half-interval ties go to the older slot.
        const slot = nearestSlot(previous.cutoff, phase, interval);
        const twiceRightBoundary = previous.cutoff + cutoff;
        // The slot must also be closest to this actual frame, bounded by the
        // midpoints to its neighbors. A tie belongs to the earlier frame.
        if (slot >= 0n && 2n * slot > previous.twiceLeftBoundary && 2n * slot <= twiceRightBoundary) {
          this.expected.add(previous.at);
          if (previous.selectedSlot === undefined || previous.selectedSlot < slot) this.missed.add(previous.at);
        }
        previous.at = now;
        previous.cutoff = cutoff;
        previous.selectedSlot = selectedSlot;
        previous.twiceLeftBoundary = twiceRightBoundary;
      }
    }
    return { missed: this.missed.rate(now), expected: this.expected.rate(now) };
  }
}
