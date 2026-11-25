export const DASHBOARD_HISTORY_MS = 30_000;
export const DASHBOARD_SUMMARY_MS = 5_000;

export class Latest<T> {
  pending: T | null = null;
  coalesced = 0;
  consumed = 0;
  put(value: T) { if (this.pending !== null) this.coalesced++; this.pending = value; }
  take(): T | null { const value = this.pending; this.pending = null; if (value !== null) this.consumed++; return value; }
}

// Sum of values in (now - windowMs, now], including partial startup windows.
export class RollingRate {
  constructor(private readonly windowMs = 1000) {}
  private samples: { at: number; value: number }[] = [];
  private first = 0;
  private total = 0;
  get count() { return this.samples.length - this.first; }
  add(at: number, value = 1) {
    this.rate(at);
    this.samples.push({ at, value });
    this.total += value;
    return this.total;
  }
  rate(now: number) {
    while (this.first < this.samples.length && this.samples[this.first].at <= now - this.windowMs)
      this.total -= this.samples[this.first++].value;
    if (this.first === this.samples.length) this.total = 0;
    if (this.first > 512 || (this.first > 0 && this.first === this.samples.length)) {
      this.samples = this.samples.slice(this.first); this.first = 0;
    }
    return this.total;
  }
  clear() { this.samples.length = 0; this.first = 0; this.total = 0; }
}

export class DashboardAverage {
  private readonly samples = new RollingRate(DASHBOARD_SUMMARY_MS);
  reset() { this.samples.clear(); }
  update(value: number | undefined, now: number): number | undefined {
    if (value === undefined) { this.reset(); return undefined; }
    return this.samples.add(now, value) / this.samples.count;
  }
}

export function median(values: number[]) {
  values.sort((a, b) => a - b);
  const mid = Math.floor(values.length / 2);
  return values.length % 2 ? values[mid] : (values[mid - 1] + values[mid]) / 2;
}
