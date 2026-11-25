use crate::*;
use std::collections::VecDeque;

#[derive(Clone, Debug)]
struct BundleState {
    revision: u64,
    pending: bool,
}
#[derive(Clone, Debug)]
struct SentPublication {
    sequence: u64,
    revisions: Vec<(usize, u64)>,
}
#[derive(Clone, Debug)]
pub struct Candidate {
    pub body: Vec<u8>,
    pub sequence: Option<u64>,
    revisions: Vec<(usize, u64)>,
}
pub const SENT_HISTORY_LIMIT: usize = 256;
#[derive(Debug)]
pub struct PublicationState {
    id: u32,
    timing: Timing,
    format: Option<SequenceNumberFormat>,
    continuous_empty: bool,
    source_notifies_changes: bool,
    pub(crate) polled: bool,
    pub(crate) retired: bool,
    pub(crate) schedule_revision: u64,
    pub(crate) eligible_since: u64,
    pub(crate) ready: Option<PollDelivery>,
    next_slot: Option<u64>,
    next_sequence: u64,
    states: Vec<BundleState>,
    latest: Option<EncodedAcquisition>,
    intermediate_values: Option<Vec<Vec<u8>>>,
    available: bool,
    history: VecDeque<SentPublication>,
    history_limit: usize,
    pub error: Option<String>,
}
impl PublicationState {
    pub fn new(r: &Request, now: u64) -> Self {
        Self {
            id: r.id,
            timing: r.timing(),
            format: r.sequence_number_format,
            continuous_empty: r.bundles[0].is_empty(),
            source_notifies_changes: false,
            polled: false,
            retired: false,
            schedule_revision: 0,
            eligible_since: now,
            ready: None,
            next_slot: r.timing().next_at(now),
            next_sequence: 0,
            states: r
                .bundles
                .iter()
                .map(|_| BundleState {
                    revision: 0,
                    pending: true,
                })
                .collect(),
            latest: None,
            intermediate_values: None,
            available: false,
            history: VecDeque::new(),
            history_limit: SENT_HISTORY_LIMIT,
            error: None,
        }
    }
    pub fn observe(&mut self, acquisition: EncodedAcquisition) {
        if self.error.is_some()
            || self
                .latest
                .as_ref()
                .is_some_and(|last| last.number >= acquisition.number)
        {
            return;
        }
        if acquisition.acquired_at == u64::MAX
            || acquisition.predicted_for == Some(u64::MAX)
            || acquisition.bundles.len() != self.states.len()
        {
            self.error = Some("Invalid acquisition timestamps or bundle count".into());
            return;
        }
        self.compare_values(&acquisition.bundles);
        self.intermediate_values = None;
        self.latest = Some(acquisition);
        self.available = true;
    }
    /// Native events can supersede an ACK state within one acquisition poll.
    /// Preserve these revisions without publishing intermediate physical samples.
    /// A deferred encoder applies native events and completions in source order.
    pub fn observe_values(&mut self, bundles: &[Vec<u8>]) {
        if bundles.len() != self.states.len() {
            self.error = Some("Invalid observation bundle count".into());
            return;
        }
        self.compare_values(bundles);
        self.intermediate_values = Some(bundles.to_vec());
        // Retire the preceding ready bytes. The acquisition following these
        // events still belongs to the same source and schedule generation.
        self.available = false;
        self.ready = None;
    }
    fn compare_values(&mut self, bundles: &[Vec<u8>]) {
        let previous = self
            .intermediate_values
            .as_ref()
            .or_else(|| self.latest.as_ref().map(|a| &a.bundles));
        for (i, state) in self.states.iter_mut().enumerate().skip(1) {
            if previous.is_none_or(|last| last[i] != bundles[i]) {
                if state.revision == u64::MAX {
                    self.history.clear();
                }
                state.revision = state.revision.wrapping_add(1);
                state.pending = true;
            }
        }
    }
    pub fn invalidate_acquisition(&mut self) {
        self.advance_revision();
        self.available = false;
        self.ready = None;
    }
    pub fn update(&mut self, timing: Timing, now: u64) {
        self.timing = timing;
        self.next_slot = timing.next_at(now);
        self.eligible_since = now;
        self.advance_revision();
        self.ready = None;
    }
    fn advance_revision(&mut self) {
        self.schedule_revision = self
            .schedule_revision
            .checked_add(1)
            .expect("Publication revision exhausted");
    }
    pub fn timing(&self) -> Timing {
        self.timing
    }
    /// For an on-change source, call at registration and whenever the source
    /// signals a change. Poll on the requested grid until all changes are ACKed.
    pub fn poll_on_source_change(&mut self, now: u64) {
        if self.continuous_empty {
            self.source_notifies_changes = true;
            self.invalidate_acquisition();
            self.next_slot = self
                .next_slot
                .and_then(|slot| self.timing.next_at(slot.max(now)));
            self.eligible_since = now;
        }
    }
    pub fn next_wake(&self) -> Option<u64> {
        if self.source_notifies_changes && self.available && !self.has_values_to_send() {
            return None;
        }
        self.next_slot
            .filter(|slot| self.timing.target_at(*slot).is_some())
    }
    pub fn requested_target(&self, now: u64) -> Option<u64> {
        self.timing
            .target_at(self.timing.next_at(now.max(self.next_wake()?))?)
    }
    /// Advance a served or skipped slot even if the query finished early.
    pub(crate) fn advance(&mut self, slot: u64, now: u64) {
        self.next_slot = slot
            .checked_add(1)
            .and_then(|t| self.timing.next_at(t.max(now)));
        self.eligible_since = now;
    }
    /// Host-driven sources can offer their latest observation on the subscription grid.
    pub fn opportunity(&mut self, now: u64) -> bool {
        let Some(due) = self.next_wake().filter(|due| *due <= now) else {
            return false;
        };
        // Select the most recent elapsed opportunity for a push source.
        let slot = due + (now - due) / self.timing.interval * self.timing.interval;
        self.advance(slot, now);
        self.timing.target_at(slot).is_some()
    }
    pub(crate) fn has_values_to_send(&self) -> bool {
        self.available
            && self.error.is_none()
            && (!self.continuous_empty || self.states.iter().skip(1).any(|s| s.pending))
    }
    pub fn candidate(&self) -> Option<Candidate> {
        let latest = self.latest.as_ref()?;
        if !self.has_values_to_send() {
            return None;
        }
        let mut revisions = Vec::new();
        let bundles: Vec<_> = latest
            .bundles
            .iter()
            .enumerate()
            .map(|(i, bytes)| {
                if i == 0 || self.states[i].pending {
                    if i > 0 {
                        revisions.push((i, self.states[i].revision));
                    }
                    Some(bytes.as_slice())
                } else {
                    None
                }
            })
            .collect();
        let sequence = self.format.map(|_| self.next_sequence);
        Some(Candidate {
            body: publication_body(
                self.id,
                latest.acquired_at,
                latest.predicted_for,
                self.format,
                sequence,
                &bundles,
            )
            .expect("Validated acquisition"),
            sequence,
            revisions,
        })
    }
    /// Call only after successful transport submission, including if acquisition changed during send.
    pub fn submitted(&mut self, candidate: Candidate) {
        let Some(format) = self.format else {
            return;
        };
        let sequence = candidate.sequence.expect("Sequenced candidate");
        debug_assert_eq!(sequence, self.next_sequence);
        self.next_sequence = format.next(sequence);
        self.history
            .retain(|entry| sequence.wrapping_sub(entry.sequence) & format.mask() < format.half());
        if !candidate.revisions.is_empty() {
            self.history.push_back(SentPublication {
                sequence,
                revisions: candidate.revisions,
            });
        }
        while self.history.len() > self.history_limit
            || self
                .history
                .iter()
                .map(|e| e.revisions.len())
                .sum::<usize>()
                > 4096
        {
            self.history.pop_front();
        }
    }
    pub fn acknowledge(&mut self, sequence: u64) {
        let Some(index) = self
            .history
            .iter()
            .position(|entry| entry.sequence == sequence)
        else {
            return;
        };
        let sent = self.history.remove(index).unwrap();
        for (i, revision) in sent.revisions {
            if self.states[i].revision == revision {
                self.states[i].pending = false;
            }
        }
    }
}

#[cfg(test)]
#[path = "publication_tests.rs"]
mod tests;
