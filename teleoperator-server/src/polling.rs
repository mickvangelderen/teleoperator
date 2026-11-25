//! Deadlines for a serial device polling loop. The host owns the timer, device
//! queries and membership notifications. All times use its monotonic nanosecond clock.
use crate::{EncodedAcquisition, PublicationState, Result, Subscription};
use std::{
    collections::{BTreeMap, VecDeque},
    num::NonZeroUsize,
    sync::{
        Arc, Mutex, Weak,
        atomic::{AtomicBool, Ordering},
    },
};

pub const MIN_SLEEP_NS: u64 = 1_000_000;

#[derive(Debug)]
struct Estimate {
    samples: VecDeque<u64>,
    limit: NonZeroUsize,
}
impl Default for Estimate {
    fn default() -> Self {
        Self {
            samples: VecDeque::new(),
            limit: NonZeroUsize::new(3).unwrap(),
        }
    }
}
impl Estimate {
    fn observe(&mut self, elapsed: u64) {
        if self.samples.len() == self.limit.get() {
            self.samples.pop_front();
        }
        self.samples.push_back(elapsed);
    }
    fn maximum(&self, initial: u64) -> u64 {
        self.samples.iter().copied().max().unwrap_or(initial)
    }
}

/// Shared by all peers and polling loops of one operator.
#[derive(Clone, Default)]
pub struct PollingDomain(Arc<Mutex<DomainState>>);
#[derive(Default)]
struct DomainState {
    next_connection: u64,
    epoch: u64,
    draining: Option<u64>,
}
impl PollingDomain {
    /// Call at connection establishment. The callback wakes the connection's transport
    /// owner to deliver its final AtCapacity notice and close both channels.
    pub fn establish(&self, at_capacity: impl Fn() + Send + Sync + 'static) -> PollingConnection {
        let mut domain = self.0.lock().unwrap();
        let order = domain.next_connection;
        domain.next_connection = order.checked_add(1).expect("Connection order exhausted");
        PollingConnection(Arc::new(Connection {
            domain: self.clone(),
            order,
            ending: AtomicBool::new(false),
            at_capacity: Box::new(at_capacity),
            queues: Default::default(),
        }))
    }
}

#[derive(Clone)]
pub struct PollingConnection(Arc<Connection>);
struct Connection {
    domain: PollingDomain,
    order: u64,
    ending: AtomicBool,
    at_capacity: Box<dyn Fn() + Send + Sync>,
    queues: [Mutex<Estimate>; 2],
}
impl PollingConnection {
    /// Call when the entire transport has closed. Any further eviction must use
    /// observations made after this point, including on other loops of this operator.
    pub fn closed(&self) {
        self.0.ending.store(true, Ordering::Release);
        let mut domain = self.0.domain.0.lock().unwrap();
        if domain.draining == Some(self.0.order) {
            domain.draining = None;
            domain.epoch = domain
                .epoch
                .checked_add(1)
                .expect("Capacity epoch exhausted");
        }
    }
    pub(crate) fn ending(&self) -> bool {
        self.0.ending.load(Ordering::Acquire)
    }
}

/// Late transport feedback may refine an older pass. Keep chronological order
/// and count a single wake only once, regardless of how many subscriptions missed.
#[derive(Default)]
struct PassWindow(BTreeMap<u64, bool>);
impl PassWindow {
    fn observe(&mut self, pass: u64, missed: bool) -> bool {
        *self.0.entry(pass).or_default() |= missed;
        if self.0.len() > 12 {
            self.0.pop_first();
        }
        missed && self.0.values().filter(|m| **m).count() >= 8
    }
}

struct Member {
    connection: PollingConnection,
    publication: Weak<Mutex<PublicationState>>,
    registered_after: u64,
    outcomes: PassWindow,
}

#[derive(Default)]
struct Overload {
    epoch: u64,
    next_pass: u64,
    outcomes: PassWindow,
    members: BTreeMap<u64, Member>,
}

impl Overload {
    fn begin_pass(&mut self) -> u64 {
        self.next_pass = self
            .next_pass
            .checked_add(1)
            .expect("Polling passes exhausted");
        self.next_pass
    }

    // Sustained misses can be distributed across a loop or concentrated on one
    // subscription. A cheap stream on a different phase must not hide starvation.
    fn observation(&mut self, key: u64, epoch: u64, pass: u64, missed: bool) {
        let Some(member) = self.members.get(&key) else {
            return;
        };
        if member.connection.ending() || pass <= member.registered_after {
            return;
        }
        let owner = member.connection.0.domain.clone();
        let mut domain = owner.0.lock().unwrap();
        if domain.draining.is_some() || domain.epoch != epoch {
            return;
        }
        if self.epoch != epoch {
            self.epoch = epoch;
            self.outcomes = PassWindow::default();
            for member in self.members.values_mut() {
                member.outcomes = PassWindow::default();
            }
        }
        let loop_overloaded = self.outcomes.observe(pass, missed);
        let member_overloaded = self
            .members
            .get_mut(&key)
            .unwrap()
            .outcomes
            .observe(pass, missed);
        if !loop_overloaded && !member_overloaded {
            return;
        }
        let victim = self
            .members
            .values()
            .filter(|member| {
                !member.connection.ending()
                    && member.publication.upgrade().is_some_and(|p| {
                        let p = p.lock().unwrap();
                        !p.retired && p.error.is_none()
                    })
            })
            .map(|member| &member.connection)
            .max_by_key(|conn| conn.0.order);
        if let Some(victim) = victim {
            victim.0.ending.store(true, Ordering::Release);
            domain.draining = Some(victim.0.order);
            drop(domain);
            (victim.0.at_capacity)();
        }
    }
}

struct Demand {
    state: Arc<Mutex<PublicationState>>,
    connection: PollingConnection,
    queue: usize,
    duration: Estimate,
}

/// One instance per serial polling loop, shared across all contributing connections.
#[derive(Default)]
pub struct PollingLoop {
    demands: BTreeMap<u64, Demand>,
    allowance: Estimate,
    overload: Arc<Mutex<Overload>>,
}

pub struct PollQuery {
    pub key: u64,
    state: Arc<Mutex<PublicationState>>,
    revision: u64,
    pub slot: u64,
    pub target: u64,
    pass: u64,
    deadline: i128,
    start: i128,
    started: u64,
    duration: u64,
    epoch: u64,
}

pub struct PollPlan {
    queries: VecDeque<PollQuery>,
    visited: bool,
    allowance: u64,
}
fn clock(time: i128) -> u64 {
    time.max(0) as u64
}

impl PollPlan {
    /// First timer deadline. Rebuild the plan whenever membership or timing changes.
    pub fn wake(&self) -> Option<u64> {
        self.queries
            .front()
            .map(|q| clock(q.start - self.allowance as i128))
    }
}

pub enum PollStep {
    Idle,
    WaitUntil(u64),
    Skipped,
    Query(PollQuery),
}

impl PollQuery {
    fn applies(&self, demand: &Demand, state: &PublicationState) -> bool {
        !demand.connection.ending()
            && Arc::ptr_eq(&self.state, &demand.state)
            && !state.retired
            && state.error.is_none()
            && state.schedule_revision == self.revision
            && state.next_wake() == Some(self.slot)
    }
}

#[derive(Clone)]
pub(crate) struct PollDelivery {
    key: u64,
    pass: u64,
    connection: PollingConnection,
    queue: usize,
    overload: Arc<Mutex<Overload>>,
    epoch: u64,
    deadline: i128,
    slot: u64,
    acquired_at: u64,
}
impl std::fmt::Debug for PollDelivery {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PollDelivery")
            .field("slot", &self.slot)
            .finish_non_exhaustive()
    }
}
impl PollDelivery {
    pub(crate) fn submitted(self, now: u64) {
        if let Some(delay) = now.checked_sub(self.acquired_at) {
            self.connection.0.queues[self.queue]
                .lock()
                .unwrap()
                .observe(delay);
        }
        // Refine the acquisition's recorded pass only if late polling also
        // contributed to an actual missed submission time.
        if self.acquired_at <= self.slot
            && self.acquired_at as i128 > self.deadline
            && now > self.slot
        {
            self.overload
                .lock()
                .unwrap()
                .observation(self.key, self.epoch, self.pass, true);
        }
    }
}

impl PollingLoop {
    /// Estimate timer lateness using the largest of the last `length` actual
    /// wake observations. Retain the initial 1 ms estimate until one full
    /// history of actual wakes has arrived. Query and queue histories are independent.
    pub fn with_wakeup_history(length: NonZeroUsize) -> Self {
        Self {
            allowance: Estimate {
                limit: length,
                samples: VecDeque::from([MIN_SLEEP_NS]),
            },
            ..Default::default()
        }
    }

    /// The host's key identifies one source lease (including its connection).
    pub fn insert(&mut self, key: u64, sub: &Subscription, connection: &PollingConnection) {
        sub.publication.lock().unwrap().polled = true;
        let mut overload = self.overload.lock().unwrap();
        let registered_after = overload.next_pass;
        overload.members.insert(
            key,
            Member {
                connection: connection.clone(),
                publication: Arc::downgrade(&sub.publication),
                registered_after,
                outcomes: PassWindow::default(),
            },
        );
        self.demands.insert(
            key,
            Demand {
                state: sub.publication.clone(),
                connection: connection.clone(),
                queue: usize::from(sub.request.channel - 1),
                duration: Estimate::default(),
            },
        );
    }
    pub fn remove(&mut self, key: u64) {
        self.demands.remove(&key);
        let mut overload = self.overload.lock().unwrap();
        overload.members.remove(&key);
        if overload.members.is_empty() {
            overload.outcomes = PassWindow::default();
        }
    }

    /// Observe expiry only; an interruption by changed demand has no timer sample.
    pub fn woke(&mut self, scheduled: u64, now: u64) {
        if let Some(late) = now.checked_sub(scheduled) {
            self.allowance.observe(late);
        }
    }

    pub fn plan(&self) -> PollPlan {
        let pass = self.overload.lock().unwrap().begin_pass();
        let mut queries: Vec<_> = self
            .demands
            .iter()
            .filter_map(|(&key, demand)| {
                if demand.connection.ending() {
                    return None;
                }
                // Do not nest the domain and publication locks.
                let epoch = demand.connection.0.domain.0.lock().unwrap().epoch;
                let delay = demand.connection.0.queues[demand.queue]
                    .lock()
                    .unwrap()
                    .maximum(0);
                let state = demand.state.lock().unwrap();
                if state.retired || state.error.is_some() {
                    return None;
                }
                let slot = state.next_wake()?;
                Some(PollQuery {
                    pass,
                    key,
                    state: demand.state.clone(),
                    revision: state.schedule_revision,
                    slot,
                    target: state.timing().target_at(slot)?,
                    deadline: slot as i128 - delay as i128,
                    duration: demand.duration.maximum(0),
                    start: 0,
                    started: 0,
                    epoch,
                })
            })
            .collect();
        queries.sort_by_key(|q| (q.deadline, q.key));
        let mut next_start = i128::MAX;
        for q in queries.iter_mut().rev() {
            q.start = q.deadline.min(next_start) - q.duration as i128;
            next_start = q.start;
        }
        PollPlan {
            queries: queries.into(),
            visited: false,
            allowance: self.allowance.maximum(MIN_SLEEP_NS),
        }
    }

    /// Recheck the clock just before each query. A subscription appears at most once in a pass.
    pub fn next(&mut self, plan: &mut PollPlan, now: u64) -> PollStep {
        while let Some(q) = plan.queries.front() {
            let Some(demand) = self.demands.get(&q.key) else {
                plan.queries.pop_front();
                continue;
            };
            let mut state = demand.state.lock().unwrap();
            if !q.applies(demand, &state) {
                plan.queries.pop_front();
                continue;
            }
            if q.start > now as i128 + MIN_SLEEP_NS as i128 {
                if plan.visited {
                    // A fast stream served in this batch can have another slot before
                    // this slower stream. Include it when choosing the next timer.
                    return PollStep::Idle;
                }
                let wake = clock(q.start - plan.allowance as i128);
                // An allowance larger than the threshold can wake us well before
                // the start. Wait for the execution window without spinning.
                let wake = if wake > now {
                    wake
                } else {
                    clock(q.start - MIN_SLEEP_NS as i128)
                };
                return PollStep::WaitUntil(wake);
            }
            plan.visited = true;
            let mut q = plan.queries.pop_front().unwrap();
            if now as i128 + q.duration as i128 > q.deadline {
                // A queue delay alone can make a deadline impossible when the slot
                // first becomes eligible. That skip is no evidence of device overload.
                let queue_only = state.eligible_since as i128 + q.duration as i128 > q.deadline
                    && now as i128 + q.duration as i128 <= q.slot as i128;
                state.advance(q.slot, now);
                drop(state);
                self.overload
                    .lock()
                    .unwrap()
                    .observation(q.key, q.epoch, q.pass, !queue_only);
                return PollStep::Skipped;
            }
            q.started = now;
            return PollStep::Query(q);
        }
        PollStep::Idle
    }

    /// Release the device loop as soon as the physical sample is acquired. The
    /// host may send this token and the sample to a FIFO encoder on another thread.
    pub fn acquired(&mut self, q: PollQuery, acquired_at: u64, now: u64) -> Option<PollCompletion> {
        let demand = self.demands.get_mut(&q.key)?;
        let mut state = demand.state.lock().unwrap();
        if !q.applies(demand, &state) {
            return None;
        }
        state.advance(q.slot, now);
        if acquired_at > now || acquired_at == u64::MAX {
            state.error = Some("Invalid acquisition timestamp".into());
            return None;
        }
        if let Some(duration) = acquired_at.checked_sub(q.started) {
            demand.duration.observe(duration);
        }
        drop(state);
        // Advance the evidence window regardless of encoding, queue disposition
        // or deliberate silence. A polling-caused miss can refine this same pass.
        self.overload
            .lock()
            .unwrap()
            .observation(q.key, q.epoch, q.pass, false);
        Some(PollCompletion {
            state: q.state,
            revision: q.revision,
            delivery: PollDelivery {
                key: q.key,
                pass: q.pass,
                connection: demand.connection.clone(),
                queue: demand.queue,
                overload: self.overload.clone(),
                epoch: q.epoch,
                deadline: q.deadline,
                slot: q.slot,
                acquired_at,
            },
        })
    }

    /// Synchronous handoff for sources that encode on the device thread.
    pub fn complete(&mut self, q: PollQuery, acquisition: Result<EncodedAcquisition>, now: u64) {
        let acquired_at = acquisition.as_ref().map_or(now, |a| a.acquired_at);
        if let Some(completion) = self.acquired(q, acquired_at, now) {
            completion.finish(acquisition);
        }
    }
}

/// The host finishes acquired samples in FIFO order per subscription so every
/// observed value transition reaches acknowledgment bookkeeping.
pub struct PollCompletion {
    state: Arc<Mutex<PublicationState>>,
    revision: u64,
    delivery: PollDelivery,
}
impl PollCompletion {
    /// Offer this slot for transport as soon as encoding finishes, then wake the
    /// sender via its usual source-update signal. Obsolete leases and schedules
    /// cannot overwrite a new subscription or a newer prediction binding.
    pub fn finish(self, acquisition: Result<EncodedAcquisition>) {
        let delivery = self.delivery;
        let registry = delivery.overload.lock().unwrap();
        let Some(member) = registry.members.get(&delivery.key) else {
            return;
        };
        if delivery.connection.ending() || delivery.pass <= member.registered_after {
            return;
        }
        let mut state = self.state.lock().unwrap();
        drop(registry);
        if state.retired || state.error.is_some() || state.schedule_revision != self.revision {
            return;
        }
        let acquisition = match acquisition {
            Ok(a) if a.acquired_at == delivery.acquired_at => a,
            Ok(_) => {
                state.error = Some("Encoded acquisition timestamp changed".into());
                return;
            }
            Err(reason) => {
                state.error = Some(reason);
                return;
            }
        };
        state.observe(acquisition);
        if !state.has_values_to_send() {
            state.ready = None;
            return;
        }
        let late = delivery.acquired_at > delivery.slot;
        let (key, epoch, pass) = (delivery.key, delivery.epoch, delivery.pass);
        let overload = delivery.overload.clone();
        state.ready = Some(delivery);
        drop(state);
        if late {
            overload.lock().unwrap().observation(key, epoch, pass, true);
        }
    }
}

#[cfg(test)]
#[path = "polling_tests.rs"]
mod tests;
