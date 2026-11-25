import { changedOnly, publicationRate, restGroup } from "./protocol";
import { selectedBundle } from "./session";
import type { Session, Subscription } from "./session";
import { DashboardAverage } from "./statistics";
import { staleBundle } from "./tracking-view";
import { publicationSlot } from "./publication-slot";
import { SampleMissWindow, type MissObservation } from "./sample-misses";

type History = { membership: string; arrival: DashboardAverage; lag: DashboardAverage; age: DashboardAverage };
export type GroupMetric = {
  group: number; key: string; continuous: boolean; onChange: boolean;
  missObservations: MissObservation[];
  arrival: number; requested?: number; lag?: number; age?: number;
  averageArrival?: number; averageLag?: number; averageAge?: number; missRate?: number;
};
const missPercent = (missed: number, expected: number) => expected ? 100 * missed / expected : undefined;
const mean = (values: (number | undefined)[]) => {
  const available = values.filter((value): value is number => value !== undefined && Number.isFinite(value));
  return available.length ? available.reduce((sum, value) => sum + value, 0) / available.length : undefined;
};

// One observation per render tick and acquisition group, independent of sample count.
export class GroupMetrics {
  private session?: Session;
  private histories = new Map<number, History>();
  private readonly missWindows = new WeakMap<Subscription, SampleMissWindow>();

  pauseMissObservation() {
    for (const sub of this.session?.active.values() ?? []) this.missWindows.get(sub)?.pause();
  }

  update(session: Session | undefined, now: number, renderToPhotonMs = 0) {
    if (session !== this.session) { this.histories.clear(); this.session = session; }
    const subscriptions = new Map<number, Subscription[]>();
    for (const sub of session?.active.values() ?? []) {
      const group = sub.request.group, members = subscriptions.get(group) ?? [];
      members.push(sub); subscriptions.set(group, members);
    }
    for (const group of this.histories.keys()) if (!subscriptions.has(group)) this.histories.delete(group);
    const groups: GroupMetric[] = [];
    // consume() leaves consumptionTime unset when the frame has no valid clock.
    const clock = session?.consumptionTime === undefined ? undefined : session.clockEstimate(now);
    const serverNow = clock && BigInt(Math.round(now * 1e6)) + clock.offset;
    let totalMissed = 0, totalExpected = 0;
    for (const [group, members] of [...subscriptions].sort(([a], [b]) => a - b)) {
      members.sort((a, b) => a.request.id - b.request.id);
      const membership = members.map(s => `${s.request.id}:${s.generation}`).join(",");
      let history = this.histories.get(group);
      if (!history || history.membership !== membership) {
        history = { membership, arrival: new DashboardAverage(), lag: new DashboardAverage(), age: new DashboardAverage() };
        this.histories.set(group, history);
      }
      const timed = members.filter(s => !changedOnly(s.request));
      const continuous = timed.length > 0 && !restGroup(session!.capabilities!, group);
      // This counts messages, including repeated acquisitions, not source samples.
      const arrival = members.reduce((sum, s) => sum + s.arrivals.filter(at => at > now - 1000 && at <= now).length, 0);
      let acquired: bigint | undefined, represented: bigint | undefined;
      let missing = false, missingTarget = false;
      const missObservations: MissObservation[] = [];
      let missed = 0, expected = 0;
      if (continuous) for (const sub of timed) {
        let missWindow = this.missWindows.get(sub);
        if (!missWindow) { missWindow = new SampleMissWindow(); this.missWindows.set(sub, missWindow); }
        const receipt = sub.bundles[0];
        const available = receipt && receipt.arrivedAt <= now
          ? publicationSlot(receipt.packet.timestamp, sub.request, receipt.previousAcquisition) : undefined;
        const counts = missWindow.update(now, serverNow, sub.request, sub.computeLeadNs, available);
        if (missWindow.observation) missObservations.push(missWindow.observation);
        missed += counts.missed; expected += counts.expected;
        // Age and lag describe the value actually used to compute this frame.
        const snapshot = staleBundle(sub, 0, now) ? undefined : selectedBundle(sub, 0);
        if (!snapshot) { missing = true; continue; }
        const packet = snapshot.packet;
        if (acquired === undefined || packet.timestamp < acquired) acquired = packet.timestamp;
        if (packet.predictedFor === null) missingTarget = true;
        else if (represented === undefined || packet.predictedFor < represented) represented = packet.predictedFor;
      }
      // Acquisition-to-compute and represented-time-to-effect have different
      // endpoints. Only the latter includes the render-to-photon estimate.
      const age = !missing && acquired !== undefined ? session!.sampleAge(acquired, now) : undefined;
      const lag = !missing && !missingTarget && represented !== undefined ? session!.sampleLag(represented, now, renderToPhotonMs) : undefined;
      totalMissed += missed; totalExpected += expected;
      groups.push({ group, key: `${group}:${membership}`, continuous, onChange: timed.length === 0, missObservations, missRate: missPercent(missed, expected),
        arrival, requested: timed.length ? timed.reduce((sum, s) => sum + publicationRate(s.request), 0) : undefined,
        lag, age, averageArrival: history.arrival.update(arrival, now), averageLag: history.lag.update(lag, now),
        averageAge: history.age.update(age, now) });
    }
    const continuous = groups.filter(group => group.continuous);
    return { groups, arrival: mean(continuous.map(g => g.averageArrival)), lag: mean(continuous.map(g => g.averageLag)),
      missRate: missPercent(totalMissed, totalExpected) };
  }
}
