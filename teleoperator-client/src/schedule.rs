//! Opt-in publication timing policy. All times and durations use nanoseconds.
use serde::{Deserialize, Serialize};
use std::collections::VecDeque;
use teleoperator_core::Timing;

use crate::clock::ClockEstimate;

/// PRO-0026 phase for an expected local consumption instant. Supply measured
/// transit, application processing and margin separately in their own units.
pub fn consumption_schedule(
    interval: u64,
    local_consumption: u64,
    offset_ns: i128,
    transit: u64,
    processing: u64,
    margin: u64,
) -> Option<Timing> {
    if interval == 0 || interval == u64::MAX {
        return None;
    }
    let prediction_offset = transit.checked_add(processing)?.checked_add(margin)?;
    let scheduled = i128::from(local_consumption)
        .checked_add(offset_ns)?
        .checked_sub(i128::from(prediction_offset))?;
    let timing = Timing {
        interval,
        phase: scheduled.rem_euclid(i128::from(interval)) as u64,
        prediction_offset,
    };
    timing.validate().ok()?;
    Some(timing)
}

const WINDOW: usize = 8;

#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
pub struct DeliveryObservation {
    pub acquired_at: u64,
    pub received_at: u64,
    pub clock: ClockEstimate,
    /// Upper bound on server-minus-local offset, supplied by the host.
    pub upper_offset_ns: i128,
    /// Unwrapped receiver sequence position when available.
    pub position: Option<i128>,
}

#[derive(Debug, Default)]
pub struct DeliveryLead {
    history: VecDeque<(u64, u64)>,
    accepted: Option<(u64, u64)>,
    examined_at: Option<u64>,
    changed: Option<(u64, Option<i128>)>,
    anchor: Option<(i128, Option<i128>)>,
    unattributed: usize,
}

impl DeliveryLead {
    /// An update can be in flight across channels. Supply an upper bound on
    /// the server clock at update time to exclude earlier acquisitions.
    pub fn schedule_changed(&mut self, now: u64, upper_server_time: Option<i128>) {
        self.changed = Some((now, upper_server_time));
        self.anchor = None;
    }

    pub fn estimate(&self) -> Option<u64> {
        if self.unattributed >= WINDOW {
            return None;
        }
        self.accepted.map(|(_, delay)| delay)
    }

    /// An early phase update responds only to a newly admitted delivery estimate.
    pub fn missed_budget_since(&self, budget: u64, since: u64) -> bool {
        let cutoff = self.changed.map_or(since, |(at, _)| since.max(at));
        budget > 0
            && self
                .accepted
                .is_some_and(|(at, delay)| at > cutoff && delay > budget)
    }

    /// Publications carry no slot identifier. Estimate slot-to-receipt from
    /// acquisition time when the sequence and receipt bounds agree. After
    /// eight unattributable arrivals, fall back to clock probes.
    pub fn observe(&mut self, timing: Timing, sample: DeliveryObservation, precision_ns: u64) {
        if timing.validate().is_err()
            || sample.received_at < sample.clock.observed_at
            || sample.received_at - sample.clock.observed_at > 2_000_000_000
        {
            return;
        }
        let acquired = i128::from(sample.acquired_at);
        if let Some((changed, upper)) = self.changed {
            let settle = timing
                .interval
                .saturating_mul(3)
                .max(sample.clock.delay_ns.saturating_mul(2));
            if sample.received_at.saturating_sub(changed) < settle
                || (self.anchor.is_none() && upper.is_some_and(|t| acquired <= t))
            {
                return;
            }
        }
        let local = i128::from(sample.received_at);
        let Some(upper) = local.checked_add(sample.upper_offset_ns) else {
            return;
        };
        if upper < acquired {
            return;
        }
        let interval = i128::from(timing.interval);
        let slot = |time: i128| time - (time - i128::from(timing.phase)).rem_euclid(interval);
        // Acquisition can finish on either side of the planned slot. Use the
        // nearest slot as an estimate, breaking half-interval ties toward the
        // older one. Sequence progress can move a cached acquisition forward.
        // The receipt bound still excludes a slot that has not arrived yet.
        let first_slot = i128::from(timing.phase % timing.interval);
        let mut lower_slot = slot(acquired + (interval - 1) / 2).max(first_slot);
        if let (Some((at, Some(previous))), Some(position)) = (self.anchor, sample.position) {
            if position <= previous {
                return;
            }
            let earliest = position
                .checked_sub(previous)
                .and_then(|n| n.checked_mul(interval))
                .and_then(|span| at.checked_add(span));
            let Some(earliest) = earliest else {
                self.anchor = None;
                return;
            };
            lower_slot = lower_slot.max(earliest);
        }
        let latest_slot = slot(upper);
        if latest_slot != lower_slot {
            if lower_slot > latest_slot {
                self.anchor = None;
            }
            self.unattributed = (self.unattributed + 1).min(WINDOW);
            return;
        }
        if self
            .anchor
            .is_some_and(|(previous, _)| previous >= lower_slot)
        {
            return;
        }
        self.anchor = Some((lower_slot, sample.position));
        self.unattributed = 0;
        let Some(delay) = local
            .checked_add(sample.clock.offset_ns)
            .and_then(|at| at.checked_sub(lower_slot))
            .and_then(|d| u64::try_from(d).ok())
        else {
            return;
        };
        self.filter(sample.received_at, delay, timing.interval, precision_ns);
    }

    fn filter(&mut self, received: u64, delay: u64, interval: u64, precision: u64) {
        if self.history.len() == WINDOW {
            self.history.pop_front();
        }
        self.history.push_back((received, delay));
        if self.history.len() < WINDOW {
            return;
        }
        let &(time, best) = self
            .history
            .iter()
            .rev()
            .min_by_key(|(_, delay)| delay)
            .unwrap();
        if self.examined_at.is_some_and(|t| t >= time) {
            return;
        }
        self.examined_at = Some(time);
        if let Some((prev_time, prev_delay)) = self.accepted {
            let sum = self
                .history
                .iter()
                .map(|(_, d)| (d.abs_diff(best) as f64).powi(2))
                .sum::<f64>();
            let jitter = (sum / (WINDOW - 1) as f64).sqrt().max(precision as f64);
            if best.abs_diff(prev_delay) as f64 > 3.0 * jitter
                && time.saturating_sub(prev_time) < 2_u64.saturating_mul(interval)
            {
                return;
            }
        }
        self.accepted = Some((time, best));
    }
}
