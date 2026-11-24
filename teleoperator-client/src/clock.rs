//! Four-timestamp estimator and bounded software PLL from PRO-0021.
use serde::{Deserialize, Serialize};
use std::collections::VecDeque;

pub const PROBE_INTERVAL_NS: u64 = 250_000_000;
const WINDOW: usize = 8;
const RATE_LIMIT: f64 = 500e-6;
const TAU: f64 = 16.0 * (PROBE_INTERVAL_NS as f64 / 1e9);
const ALLAN_INTERCEPT: f64 = 2048.0;
const SPIKE_NS: i128 = 2_000_000;
const STEP_NS: i128 = 1_000_000_000;

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq)]
pub struct ClockEstimate {
    pub offset_ns: i128,
    pub delay_ns: u64,
    /// Monotonic receipt time of the selected exchange.
    pub observed_at: u64,
    pub rate: f64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ClockObservation {
    pub residual_ns: i128,
    pub delay_ns: u64,
    pub received_at: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum ClockUpdate {
    Observed,
    Aligned,
    OriginChanged,
}

#[derive(Clone, Copy, Debug)]
struct Mapping {
    at: u64,
    offset_ns: i128,
    fraction_ns: f64,
    rate: f64,
    phase: f64,
}

impl Mapping {
    // Integrate the clipped portion linearly, then the unclipped exponential.
    // Evaluating a mapping is pure: application rendering frequency cannot
    // perturb the controller or move the clock past a buffered receipt time.
    fn at(self, now: u64) -> Self {
        let mut dt = now.saturating_sub(self.at) as f64 / 1e9;
        let requested = self.rate + self.phase / TAU;
        let correction = requested.clamp(-RATE_LIMIT, RATE_LIMIT);
        let mut phase = self.phase;
        let mut change = 0.0;
        if requested != correction {
            let slope = self.rate - correction;
            let clipped = if slope == 0.0 {
                dt
            } else {
                ((TAU * (correction - self.rate) - phase) / slope).clamp(0.0, dt)
            };
            change = correction * clipped;
            phase += slope * clipped;
            dt -= clipped;
        }
        // exp_m1 preserves small phase changes during short capture intervals.
        let consumed = -phase * (-dt / TAU).exp_m1();
        change += self.rate * dt + consumed;
        let adjustment = change * 1e9 + self.fraction_ns;
        let whole = adjustment.round();
        Self {
            at: now,
            offset_ns: self.offset_ns + whole as i128,
            fraction_ns: adjustment - whole,
            rate: self.rate,
            phase: phase - consumed,
        }
    }
}

pub struct SoftwareClock {
    precision_ns: u64,
    startup_count: usize,
    mapping: Mapping,
    history: VecDeque<ClockObservation>,
    selected: Option<ClockObservation>,
    previous_residual_ns: i128,
    spike: Option<ClockObservation>,
}

impl Default for SoftwareClock {
    fn default() -> Self {
        Self::new(1, 4).unwrap()
    }
}

impl SoftwareClock {
    /// Host precision is the larger of monotonic read cost and resolution.
    /// The default policy collects four observations before stepping to the
    /// lowest-delay sample. The fixed 250 ms cadence sets the PLL gains.
    pub fn new(precision_ns: u64, startup_count: usize) -> Result<Self, String> {
        if precision_ns == 0 || !(1..=WINDOW).contains(&startup_count) {
            return Err("Precision must be positive and startup count must be in 1..=8".into());
        }
        Ok(Self {
            precision_ns,
            startup_count,
            mapping: Mapping {
                at: 0,
                offset_ns: 0,
                fraction_ns: 0.0,
                rate: 0.0,
                phase: 0.0,
            },
            history: VecDeque::new(),
            selected: None,
            previous_residual_ns: 0,
            spike: None,
        })
    }

    pub fn reset(&mut self) {
        *self = Self::new(self.precision_ns, self.startup_count).unwrap();
    }

    /// Capture at a host send or complete-receipt boundary. Supply boundary
    /// times in monotonic order with respect to the most recent clock update.
    pub fn capture(&self, local_ns: u64) -> i128 {
        i128::from(local_ns) + self.mapping.at(local_ns).offset_ns
    }

    pub fn estimate(&self, now: u64) -> Option<ClockEstimate> {
        let selected = self.selected?;
        (now >= self.mapping.at).then(|| ClockEstimate {
            offset_ns: self.mapping.at(now).offset_ns,
            delay_ns: selected.delay_ns,
            observed_at: selected.received_at,
            rate: self.mapping.rate,
        })
    }

    /// T1 and T4 are immutable captures from this clock. T2 and T3 use the
    /// server's publication clock. Constant one-way asymmetry is unobservable.
    pub fn observe(
        &mut self,
        t1: i128,
        t2: u64,
        t3: u64,
        t4: i128,
        received_at: u64,
    ) -> Result<(ClockObservation, ClockUpdate), String> {
        if t2 > t3 || t3 == u64::MAX || received_at < self.mapping.at {
            return Err("Invalid clock exchange timestamps".into());
        }
        // Use wide integer differences before converting any duration to seconds.
        let forward = i128::from(t2)
            .checked_sub(t1)
            .ok_or("Clock offset overflow")?;
        let backward = i128::from(t3)
            .checked_sub(t4)
            .ok_or("Clock offset overflow")?;
        let sum = forward
            .checked_add(backward)
            .ok_or("Clock offset overflow")?;
        let delay = t4
            .checked_sub(t1)
            .and_then(|x| x.checked_sub(i128::from(t3 - t2)))
            .ok_or("Clock delay overflow")?
            .max(self.precision_ns.into());
        let observed = ClockObservation {
            residual_ns: sum / 2,
            delay_ns: u64::try_from(delay).map_err(|_| "Unrepresentable clock delay")?,
            received_at,
        };
        if self.history.len() == WINDOW {
            self.history.pop_front();
        }
        self.history.push_back(observed);
        // Prefer the newest receipt on a tie, including precision-clamped RTTs.
        let best = *self
            .history
            .iter()
            .rev()
            .min_by_key(|o| o.delay_ns)
            .unwrap();
        if self.selected.is_none() {
            if self.history.len() < self.startup_count {
                return Ok((observed, ClockUpdate::Observed));
            }
            let mut mapping = self.mapping.at(received_at);
            mapping.offset_ns = mapping
                .offset_ns
                .checked_add(best.residual_ns)
                .ok_or("Clock offset overflow")?;
            self.mapping = mapping;
            self.history.clear();
            self.selected = Some(best);
            return Ok((observed, ClockUpdate::Aligned));
        }
        if best.received_at <= self.selected.unwrap().received_at {
            return Ok((observed, ClockUpdate::Observed));
        }
        let distance = best.residual_ns.abs_diff(self.previous_residual_ns);
        let threshold = SPIKE_NS.max(4 * i128::from(best.delay_ns));
        if distance > threshold as u128
            && !self.spike.is_some_and(|prior| {
                best.received_at > prior.received_at
                    && best.residual_ns.abs_diff(prior.residual_ns) <= SPIKE_NS as u128
            })
        {
            self.spike = Some(best);
            // One very fast excursion must never corroborate itself.
            self.history.retain(|o| *o != best);
            return Ok((observed, ClockUpdate::Observed));
        }
        self.spike = None;
        if best.residual_ns.unsigned_abs() > STEP_NS as u128 {
            self.mapping = self.mapping.at(received_at);
            self.mapping.rate = 0.0;
            self.mapping.phase = 0.0;
            self.mapping.fraction_ns = 0.0;
            self.previous_residual_ns = 0;
            self.selected = None;
            self.history.clear();
            self.history.push_back(best);
            return Ok((observed, ClockUpdate::OriginChanged));
        }
        let elapsed = (received_at - self.mapping.at) as f64 / 1e9;
        let residual = best.residual_ns as f64 / 1e9;
        let mut mapping = self.mapping.at(received_at);
        mapping.rate = (mapping.rate
            + residual * elapsed.min(ALLAN_INTERCEPT) / (4.0 * TAU).powi(2))
        .clamp(-RATE_LIMIT, RATE_LIMIT);
        mapping.phase = residual;
        self.mapping = mapping;
        self.selected = Some(best);
        self.previous_residual_ns = best.residual_ns;
        Ok((observed, ClockUpdate::Observed))
    }
}
