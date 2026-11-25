import type { Timing } from "./protocol";

// V1 carries acquisition time and the schedule, but no publication slot ID.
// Pick the closest slot, breaking a half-period tie towards the earlier one.
export function publicationSlot(acquired: bigint, timing: Pick<Timing, "interval" | "phase">, previousAcquisition?: bigint) {
  const { interval, phase } = timing;
  const rounded = acquired + (interval - 1n) / 2n;
  const nearest = rounded - ((rounded - phase) % interval + interval) % interval;
  // A burst can contain two distinct acquisitions near the same slot. If the
  // earlier one fit it more closely, the later acquisition belongs to the next.
  if (previousAcquisition !== undefined && previousAcquisition < acquired && acquired > nearest) {
    const priorDistance = previousAcquisition > nearest ? previousAcquisition - nearest : nearest - previousAcquisition;
    if (priorDistance < acquired - nearest) return nearest + interval;
  }
  return nearest;
}
