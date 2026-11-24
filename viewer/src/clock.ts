// Millisecond projection of the Rust clock estimate for browser scheduling and metrics.
export type ClockEstimate = { offset: bigint; delay: bigint; at: number };
export const BROWSER_CLOCK_PRECISION_NS = 100_000n; // Non-isolated floor: https://www.w3.org/TR/hr-time/#dfn-coarsen-time
