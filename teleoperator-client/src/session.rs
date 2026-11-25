use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::sync::Arc;

use crate::clock::{
    ClockEstimate, ClockObservation, ClockUpdate, PROBE_INTERVAL_NS, SoftwareClock,
};
use crate::schedule::{DeliveryLead, DeliveryObservation};
use serde::{Deserialize, Serialize};
use teleoperator_core::{
    self as wire, Capabilities, Channel, Message, Publication, Request, Timing, Value,
};

const PROBE_TTL: u64 = 10_000_000_000;
const MAX_OUTSTANDING: usize = 16;
const MAX_ACKS: usize = 128;
const MAX_CONTROLS: usize = 128;
const MAX_PREDICTIONS: usize = 256;

#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize)]
pub enum Phase {
    Idle,
    Selection,
    Capabilities,
    Ready,
    Closed,
}

/// One applied bundle, with metadata from its own publication. Counter changes
/// are differences modulo each selected representation, aligned with values.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ReceivedBundle {
    pub index: usize,
    pub acquired_at: u64,
    pub predicted_for: Option<u64>,
    pub received_at: u64,
    pub sequence: Option<u64>,
    pub position: i128,
    pub values: Vec<Value>,
    pub counter_deltas: Vec<Option<u64>>,
}

impl ReceivedBundle {
    /// Signed nanoseconds by which the represented sample time trails the expected
    /// display time. For motor control, `effect_at` is when the commanded output
    /// is expected to take effect. Both instants use the server clock.
    pub fn sample_lag(&self, effect_at: u64) -> Option<i128> {
        self.predicted_for
            .map(|target| i128::from(effect_at) - i128::from(target))
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub enum ClientEvent {
    Negotiated {
        version: u16,
    },
    Capabilities(Arc<Capabilities>),
    Accepted {
        id: u32,
    },
    Rejected {
        id: u32,
        reason: Option<String>,
    },
    Ended {
        id: u32,
        reason: String,
    },
    Publication {
        id: u32,
        bundles: Vec<Arc<ReceivedBundle>>,
    },
    Selected {
        id: u32,
        bundles: Vec<Option<Arc<ReceivedBundle>>>,
    },
    Clock {
        observation: ClockObservation,
        update: ClockUpdate,
        estimate: Option<ClockEstimate>,
    },
    DeliveryLead {
        id: u32,
        nanoseconds: Option<u64>,
    },
    /// Terminal notice. Wait at least this local delay before reconnecting to
    /// the operator. Start the next connection with a fresh ClientSession.
    AtCapacity {
        retry_after_ns: u64,
    },
    Closed {
        reason: String,
    },
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub enum ClientCommand {
    Start,
    Subscribe(Request),
    Unsubscribe {
        id: u32,
    },
    UpdateSchedule {
        id: u32,
        timing: Timing,
    },
    Tick {
        now: u64,
    },
    Probe,
    /// Choose the samples closest to an actual effect instant (server clock).
    Select {
        id: u32,
        effect_at: Option<u64>,
    },
    /// Opt in to the slot-to-receipt estimator for this subscription.
    ObserveDelivery {
        id: u32,
        sample: DeliveryObservation,
    },
    Disconnect,
}

#[derive(Debug)]
pub struct Outgoing {
    pub token: u64,
    pub channel: Channel,
    pub bytes: Vec<u8>,
}

struct Bundle {
    latest: Option<Arc<ReceivedBundle>>,
    predictions: VecDeque<Arc<ReceivedBundle>>,
}

impl Bundle {
    fn selected(&self, effect_at: Option<u64>) -> Option<Arc<ReceivedBundle>> {
        let Some(effect) = effect_at else {
            return self.latest.clone();
        };
        self.predictions
            .iter()
            .rev()
            .min_by_key(|b| {
                (
                    b.predicted_for.unwrap().abs_diff(effect),
                    std::cmp::Reverse(b.acquired_at),
                )
            })
            .cloned()
            .or_else(|| self.latest.clone())
    }
}

struct Active {
    request: Request,
    bundles: Vec<Bundle>,
    newest: Option<i128>,
    lead: Option<DeliveryLead>,
    automatic_lead: bool,
}

impl Active {
    fn new(request: Request) -> Self {
        let bundles = request
            .bundles
            .iter()
            .map(|_| Bundle {
                latest: None,
                predictions: VecDeque::new(),
            })
            .collect();
        Self {
            request,
            bundles,
            newest: None,
            lead: None,
            automatic_lead: false,
        }
    }

    fn apply(
        &mut self,
        caps: &Capabilities,
        packet: Publication,
        position: i128,
        at: u64,
    ) -> Vec<Arc<ReceivedBundle>> {
        self.newest = Some(self.newest.map_or(position, |n| n.max(position)));
        let mut changes = Vec::new();
        for (index, values) in packet.bundles.into_iter().enumerate() {
            let Some(values) = values else { continue };
            let bundle = &mut self.bundles[index];
            let previous = bundle.latest.as_ref();
            if previous.is_some_and(|b| {
                position < b.position || (packet.sequence.is_some() && b.position == position)
            }) {
                continue;
            }
            let counter_deltas = self.request.bundles[index]
                .iter()
                .zip(&values)
                .enumerate()
                .map(|(i, (binding, value))| {
                    if !matches!(
                        caps.descriptors[binding.descriptor as usize].kind,
                        3 | 4 | 6 | 7 | 11
                    ) {
                        return None;
                    }
                    let (Value::Unsigned(old), Value::Unsigned(new)) =
                        (&previous?.values[i], value)
                    else {
                        return None;
                    };
                    wire::counter_delta(*new, *old, binding.format).ok()
                })
                .collect();
            let received = Arc::new(ReceivedBundle {
                index,
                acquired_at: packet.acquired_at,
                predicted_for: packet.predicted_for,
                sequence: packet.sequence,
                received_at: at,
                position,
                values,
                counter_deltas,
            });
            if received
                .predicted_for
                .is_some_and(|t| t > received.acquired_at)
            {
                while bundle
                    .predictions
                    .front()
                    .is_some_and(|b| at.saturating_sub(b.received_at) > 2_000_000_000)
                    || bundle.predictions.len() >= MAX_PREDICTIONS
                {
                    bundle.predictions.pop_front();
                }
                bundle.predictions.push_back(received.clone());
            } else {
                bundle.predictions.clear();
            }
            bundle.latest = Some(received.clone());
            changes.push(received);
        }
        changes
    }
}

struct Control {
    bytes: Vec<u8>,
    schedule: Option<(u32, Timing)>,
}

struct InFlight {
    sent_at: u64,
    token: u64,
    /// Reliable controls can be retried on a refused transport submission.
    control: Option<Control>,
    probe: Option<u32>,
}

/// A valid publication may be older than every retained bundle and still
/// count as received and acknowledge its included on-change state.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum ReceiveOutcome {
    Publication(u32),
    Control,
    Clock,
    Discarded,
}

#[derive(Clone, Copy, Debug, Serialize)]
pub struct SelectionKey {
    pub position: i128,
    pub received_at: u64,
    pub predicted_for: Option<u64>,
}

struct ProbeBound {
    sent_at: u64,
    received_at: u64,
    offset: i128,
}

pub struct ClientSession {
    phase: Phase,
    capabilities: Option<Arc<Capabilities>>,
    pending: BTreeMap<u32, Request>,
    stopping: BTreeSet<u32>,
    active: BTreeMap<u32, Active>,
    events: VecDeque<ClientEvent>,
    controls: VecDeque<Control>,
    acks: VecDeque<(u32, Vec<u8>)>,
    probe_queued: bool,
    outstanding: BTreeMap<u32, (u64, i128)>,
    probe_bounds: VecDeque<ProbeBound>,
    next_probe: Option<u32>,
    next_probe_at: Option<u64>,
    next_token: u64,
    flight: Option<InFlight>,
    precision_ns: u64,
    clock: SoftwareClock,
    /// Host policy for complete inbound messages on either channel.
    pub receive_limit: usize,
    /// Maximum queued events. A full queue refuses input before changing state;
    /// drain events and retry with the original receipt timestamp.
    pub event_limit: usize,
    /// A polling consumer can disable publication notifications and read selected()
    /// while retaining all subscription and clock events.
    pub publication_events: bool,
}

impl Default for ClientSession {
    fn default() -> Self {
        Self::new(1, 4).unwrap()
    }
}

impl ClientSession {
    pub fn new(precision_ns: u64, startup_count: usize) -> Result<Self, String> {
        Ok(Self {
            phase: Phase::Idle,
            capabilities: None,
            pending: BTreeMap::new(),
            stopping: BTreeSet::new(),
            active: BTreeMap::new(),
            events: VecDeque::new(),
            controls: VecDeque::new(),
            acks: VecDeque::new(),
            probe_queued: false,
            outstanding: BTreeMap::new(),
            probe_bounds: VecDeque::new(),
            next_probe: Some(0),
            next_probe_at: None,
            next_token: 0,
            flight: None,
            precision_ns,
            clock: SoftwareClock::new(precision_ns, startup_count)?,
            receive_limit: 1_048_576,
            event_limit: 128,
            publication_events: true,
        })
    }

    pub fn phase(&self) -> Phase {
        self.phase
    }
    pub fn capabilities(&self) -> Option<&Capabilities> {
        self.capabilities.as_deref()
    }
    pub fn active_request(&self, id: u32) -> Option<&Request> {
        self.active.get(&id).map(|s| &s.request)
    }
    pub fn pending_request(&self, id: u32) -> Option<&Request> {
        self.pending.get(&id)
    }
    pub fn pop_event(&mut self) -> Option<ClientEvent> {
        self.events.pop_front()
    }
    #[cfg(all(feature = "webrtc", not(target_arch = "wasm32")))]
    pub(crate) fn restore_event(&mut self, event: ClientEvent) {
        self.events.push_front(event);
    }
    pub fn clock_estimate(&self, now: u64) -> Option<ClockEstimate> {
        self.clock.estimate(now)
    }
    pub fn selected(
        &self,
        id: u32,
        effect_at: Option<u64>,
    ) -> Option<Vec<Option<Arc<ReceivedBundle>>>> {
        Some(
            self.active
                .get(&id)?
                .bundles
                .iter()
                .map(|b| b.selected(effect_at))
                .collect(),
        )
    }

    /// References to retained observations, avoiding copies of their values on
    /// every consumption tick. effect_at is in the server clock domain.
    pub fn selected_keys(
        &self,
        id: u32,
        effect_at: Option<u64>,
    ) -> Option<Vec<Option<SelectionKey>>> {
        self.active.get(&id).map(|sub| {
            sub.bundles
                .iter()
                .map(|bundle| {
                    bundle.selected(effect_at).map(|b| SelectionKey {
                        position: b.position,
                        received_at: b.received_at,
                        predicted_for: b.predicted_for,
                    })
                })
                .collect()
        })
    }

    /// T2 follows the host's send instant. Bound the offset with recent probes,
    /// allowing for the host's measured precision and 1000 ppm of relative drift.
    pub fn upper_offset(&self, now: u64) -> Option<i128> {
        self.probe_bounds
            .iter()
            .filter(|b| now >= b.received_at && now - b.received_at <= 2_000_000_000)
            .map(|b| {
                b.offset
                    + i128::from(self.precision_ns)
                    + i128::from((now - b.sent_at).div_ceil(1000))
            })
            .min()
    }

    /// Opt in a subscription without identifying any device class in the library.
    pub fn enable_delivery_lead(&mut self, id: u32) -> Result<(), String> {
        let active = self
            .active
            .get_mut(&id)
            .ok_or("Unknown active subscription")?;
        active.lead.get_or_insert_with(DeliveryLead::default);
        active.automatic_lead = true;
        Ok(())
    }
    pub fn delivery_lead(&self, id: u32) -> Option<u64> {
        self.active.get(&id)?.lead.as_ref()?.estimate()
    }
    pub fn missed_delivery_budget(&self, id: u32, budget: u64, since: u64) -> bool {
        self.active
            .get(&id)
            .and_then(|s| s.lead.as_ref())
            .is_some_and(|lead| lead.missed_budget_since(budget, since))
    }

    fn event_capacity(&self) -> Result<(), String> {
        if self.events.len() >= self.event_limit {
            return Err("Client event queue is full; drain events and retry".into());
        }
        Ok(())
    }

    fn enqueue(&mut self, message: &Message) -> Result<(), String> {
        if self.controls.len() >= MAX_CONTROLS {
            return Err("Reliable send queue is full".into());
        }
        let schedule = match message {
            Message::UpdateSchedule { id, timing } => Some((*id, *timing)),
            _ => None,
        };
        self.controls.push_back(Control {
            bytes: wire::encode(message),
            schedule,
        });
        Ok(())
    }

    /// Call once per connection, after its two channels have been established.
    pub fn start(&mut self) -> Result<(), String> {
        if self.phase != Phase::Idle {
            return Err("Session already started".into());
        }
        self.enqueue(&Message::Offer(vec![1]))?;
        self.phase = Phase::Selection;
        Ok(())
    }

    /// A pending same-id replacement suppresses acknowledgments immediately.
    /// Use a fresh id if old unordered messages must be isolated completely.
    pub fn subscribe(&mut self, request: Request) -> Result<(), String> {
        self.check_request(request.id)?;
        let max_body = self
            .capabilities
            .as_ref()
            .ok_or("Capabilities unavailable")?
            .validate_request(&request)?;
        if max_body >= self.receive_limit {
            return Err("Publication exceeds client receive limit".into());
        }
        self.enqueue(&Message::Subscribe(request.clone()))?;
        self.acks.retain(|(id, _)| *id != request.id);
        self.pending.insert(request.id, request);
        Ok(())
    }

    fn check_request(&self, id: u32) -> Result<(), String> {
        if self.phase != Phase::Ready
            || self.pending.contains_key(&id)
            || self.stopping.contains(&id)
        {
            return Err("Request conflicts with session phase or pending operation".into());
        }
        Ok(())
    }

    pub fn unsubscribe(&mut self, id: u32) -> Result<(), String> {
        self.check_request(id)?;
        self.enqueue(&Message::Unsubscribe { id })?;
        self.stopping.insert(id);
        self.acks.retain(|(sub, _)| *sub != id);
        Ok(())
    }

    pub fn update_schedule(
        &mut self,
        id: u32,
        interval: u64,
        phase: u64,
        prediction_offset: u64,
    ) -> Result<(), String> {
        self.check_request(id)?;
        let timing = Timing {
            interval,
            phase,
            prediction_offset,
        };
        timing.validate()?;
        if !self.active.contains_key(&id) {
            return Err("Unknown active subscription".into());
        }
        self.enqueue(&Message::UpdateSchedule { id, timing })
    }

    pub fn command(&mut self, command: ClientCommand) -> Result<(), String> {
        match command {
            ClientCommand::Start => self.start(),
            ClientCommand::Subscribe(request) => self.subscribe(request),
            ClientCommand::Unsubscribe { id } => self.unsubscribe(id),
            ClientCommand::UpdateSchedule { id, timing } => {
                self.update_schedule(id, timing.interval, timing.phase, timing.prediction_offset)
            }
            ClientCommand::Probe => self.request_probe(),
            ClientCommand::Tick { now } => self.tick(now),
            ClientCommand::Disconnect => {
                self.disconnect();
                Ok(())
            }
            ClientCommand::Select { id, effect_at } => {
                self.event_capacity()?;
                if effect_at == Some(u64::MAX) {
                    return Err("Invalid effect instant".into());
                }
                let bundles = self
                    .selected(id, effect_at)
                    .ok_or("Unknown active subscription")?;
                self.events.push_back(ClientEvent::Selected { id, bundles });
                Ok(())
            }
            ClientCommand::ObserveDelivery { id, sample } => {
                self.event_capacity()?;
                let active = self
                    .active
                    .get_mut(&id)
                    .ok_or("Unknown active subscription")?;
                let lead = active.lead.get_or_insert_with(DeliveryLead::default);
                lead.observe(active.request.timing(), sample, self.precision_ns);
                self.events.push_back(ClientEvent::DeliveryLead {
                    id,
                    nanoseconds: lead.estimate(),
                });
                Ok(())
            }
        }
    }

    pub fn request_probe(&mut self) -> Result<(), String> {
        if !matches!(self.phase, Phase::Capabilities | Phase::Ready) {
            return Err("Clock probes require negotiation".into());
        }
        self.next_probe.ok_or("Clock request ids exhausted")?;
        self.probe_queued = true;
        Ok(())
    }

    pub fn next_deadline(&self) -> Option<u64> {
        self.next_probe_at
    }

    pub fn tick(&mut self, now: u64) -> Result<(), String> {
        if now == u64::MAX {
            return Err("Invalid local instant".into());
        }
        self.expire_probes(now);
        if self.next_probe_at.is_some_and(|due| now >= due) {
            self.request_probe()?;
            self.next_probe_at = now
                .checked_add(PROBE_INTERVAL_NS)
                .filter(|&t| t != u64::MAX);
        }
        Ok(())
    }

    fn expire_probes(&mut self, now: u64) {
        self.outstanding
            .retain(|_, (at, _)| now.saturating_sub(*at) <= PROBE_TTL);
    }

    pub fn next_send(&self) -> Option<Channel> {
        self.next_send_size().map(|(channel, _)| channel)
    }

    /// Inspect backpressure before supplying the final send-boundary timestamp.
    pub fn next_send_size(&self) -> Option<(Channel, usize)> {
        if self.flight.is_some() {
            return None;
        }
        if let Some(control) = self.controls.front() {
            return Some((Channel::Reliable, control.bytes.len()));
        }
        if let Some((_, bytes)) = self.acks.front() {
            return Some((Channel::Unreliable, bytes.len()));
        }
        (self.probe_queued && self.outstanding.len() < MAX_OUTSTANDING)
            .then_some((Channel::Unreliable, 5))
    }

    /// Call immediately before submitting bytes to the transport. Do not
    /// keep a prepared message waiting in an application queue. Report refusal
    /// with complete_send(token, false); a reliable control is then retryable.
    pub fn prepare_send(&mut self, sent_at: u64) -> Result<Option<Outgoing>, String> {
        if sent_at == u64::MAX {
            return Err("Invalid local instant".into());
        }
        if self.flight.is_some() {
            return Err("A send result is outstanding".into());
        }
        self.expire_probes(sent_at);
        let Some((channel, _)) = self.next_send_size() else {
            return Ok(None);
        };
        let token = self.next_token;
        self.next_token = token.checked_add(1).ok_or("Send tokens exhausted")?;
        let mut flight = InFlight {
            sent_at,
            token,
            control: None,
            probe: None,
        };
        let bytes = if let Some(control) = self.controls.pop_front() {
            let bytes = control.bytes.clone();
            flight.control = Some(control);
            bytes
        } else if let Some((_, bytes)) = self.acks.pop_front() {
            bytes
        } else {
            let id = self.next_probe.ok_or("Clock request ids exhausted")?;
            self.next_probe = id.checked_add(1);
            self.probe_queued = false;
            self.next_probe_at = self
                .next_probe
                .and_then(|_| sent_at.checked_add(PROBE_INTERVAL_NS))
                .filter(|&t| t != u64::MAX);
            self.outstanding
                .insert(id, (sent_at, self.clock.capture(sent_at)));
            flight.probe = Some(id);
            wire::clock_request(id)
        };
        self.flight = Some(flight);
        Ok(Some(Outgoing {
            token,
            channel,
            bytes,
        }))
    }

    pub fn complete_send(&mut self, token: u64, submitted: bool) -> Result<(), String> {
        if self.flight.as_ref().map(|f| f.token) != Some(token) {
            return Err("Unknown send token".into());
        }
        let flight = self.flight.take().unwrap();
        if let Some(control) = flight.control {
            if !submitted {
                self.controls.push_front(control);
            } else if let Some((id, timing)) = control.schedule {
                let upper = self
                    .upper_offset(flight.sent_at)
                    .map(|offset| i128::from(flight.sent_at) + offset);
                if let Some(active) = self.active.get_mut(&id) {
                    let grid_changed = active.request.interval != timing.interval
                        || active.request.phase != timing.phase;
                    active.request.interval = timing.interval;
                    active.request.phase = timing.phase;
                    active.request.prediction_offset = timing.prediction_offset;
                    if grid_changed && let Some(lead) = active.lead.as_mut() {
                        lead.schedule_changed(flight.sent_at, upper);
                    }
                }
            }
        }
        if !submitted && let Some(id) = flight.probe {
            self.outstanding.remove(&id);
        }
        Ok(())
    }

    /// Feed exactly one complete binary message. Capture received_at before
    /// parsing, allocating, dispatching to a task, or invoking a language binding.
    pub fn receive(
        &mut self,
        channel: Channel,
        bytes: &[u8],
        received_at: u64,
    ) -> Result<(), String> {
        self.receive_message(channel, bytes, received_at)
            .map(|_| ())
    }

    /// Process one message and report whether the receiver recognized it,
    /// including duplicate publications which produced no applied bundle.
    pub fn receive_message(
        &mut self,
        channel: Channel,
        bytes: &[u8],
        received_at: u64,
    ) -> Result<ReceiveOutcome, String> {
        if received_at == u64::MAX {
            return Err("Invalid local instant".into());
        }
        if self.phase == Phase::Closed {
            return Err("Session closed".into());
        }
        if self.publication_events || bytes.first() != Some(&9) {
            self.event_capacity()?;
        }
        if bytes.first() == Some(&9) {
            return Ok(if bytes.len() <= self.receive_limit {
                self.publication(channel, bytes, received_at)
                    .map_or(ReceiveOutcome::Discarded, ReceiveOutcome::Publication)
            } else {
                ReceiveOutcome::Discarded
            });
        }
        if channel == Channel::Unreliable {
            return Ok(
                if bytes.first() == Some(&11)
                    && bytes.len() <= self.receive_limit
                    && self.clock_response(bytes, received_at).is_some()
                {
                    ReceiveOutcome::Clock
                } else {
                    ReceiveOutcome::Discarded
                },
            );
        }
        let result = if bytes.len() > self.receive_limit {
            Err("Reliable control exceeds receive limit".into())
        } else {
            wire::decode_server_with_limit(bytes, self.receive_limit)
                .and_then(|msg| self.control(msg, received_at))
        };
        if let Err(reason) = &result {
            self.retire(ClientEvent::Closed {
                reason: reason.clone(),
            });
        }
        result.map(|()| ReceiveOutcome::Control)
    }

    fn control(&mut self, msg: Message, at: u64) -> Result<(), String> {
        let event = match (self.phase, msg) {
            (Phase::Selection, Message::Selection(1)) => {
                self.phase = Phase::Capabilities;
                self.next_probe_at = Some(at);
                ClientEvent::Negotiated { version: 1 }
            }
            (Phase::Selection, Message::Selection(_)) => {
                return Err("Server did not select offered version 1".into());
            }
            (Phase::Capabilities, Message::Capabilities(caps)) => {
                self.phase = Phase::Ready;
                self.capabilities = Some(caps.clone());
                ClientEvent::Capabilities(caps)
            }
            (Phase::Ready, Message::AtCapacity) => {
                self.retire(ClientEvent::AtCapacity {
                    retry_after_ns: 1_000_000_000,
                });
                return Ok(());
            }
            (Phase::Ready, Message::Accepted { id }) => {
                let request = self
                    .pending
                    .remove(&id)
                    .ok_or("Unexpected subscription acceptance")?;
                self.active.insert(id, Active::new(request));
                ClientEvent::Accepted { id }
            }
            (Phase::Ready, Message::Rejected { id, reason }) => {
                self.pending
                    .remove(&id)
                    .ok_or("Unexpected subscription rejection")?;
                ClientEvent::Rejected { id, reason }
            }
            (Phase::Ready, Message::Ended { id, reason }) => {
                self.active.remove(&id);
                self.stopping.remove(&id);
                self.acks.retain(|(sub, _)| *sub != id);
                ClientEvent::Ended { id, reason }
            }
            _ => return Err("Invalid reliable control for current session phase".into()),
        };
        self.events.push_back(event);
        Ok(())
    }

    fn publication(&mut self, channel: Channel, bytes: &[u8], at: u64) -> Option<u32> {
        let id_bytes = bytes.get(1..5)?;
        let id = u32::from_le_bytes(id_bytes.try_into().unwrap());
        let replacing = self.pending.contains_key(&id);
        if (replacing && channel == Channel::Unreliable) || self.stopping.contains(&id) {
            return None;
        }
        let automatic = self.active.get(&id)?.automatic_lead;
        let observation_clock = automatic
            .then(|| self.clock.estimate(at).zip(self.upper_offset(at)))
            .flatten();
        let (Some(sub), Some(caps)) = (self.active.get_mut(&id), self.capabilities.as_ref()) else {
            return None;
        };
        if sub.request.channel != channel as u8 {
            return None;
        }
        let Ok(packet) = wire::decode_publication(bytes, caps, &sub.request) else {
            return None;
        };
        let position = if let (Some(format), Some(seq)) =
            (sub.request.sequence_number_format, packet.sequence)
        {
            let position = format.position(seq, sub.newest)?;
            if !replacing && packet.bundles.iter().skip(1).any(Option::is_some) {
                let Ok(bytes) = wire::encode_acknowledgment(id, seq, format) else {
                    return None;
                };
                if self.acks.len() == MAX_ACKS {
                    self.acks.pop_front();
                }
                self.acks.push_back((id, bytes));
            }
            position
        } else {
            i128::from(packet.acquired_at)
        };
        if sub.newest.is_none_or(|n| position > n)
            && let Some((clock, upper_offset_ns)) = observation_clock
        {
            sub.lead.get_or_insert_with(DeliveryLead::default).observe(
                sub.request.timing(),
                DeliveryObservation {
                    acquired_at: packet.acquired_at,
                    received_at: at,
                    clock,
                    upper_offset_ns,
                    position: packet.sequence.map(|_| position),
                },
                self.precision_ns,
            );
        }
        let bundles = sub.apply(caps, packet, position, at);
        if self.publication_events && !bundles.is_empty() {
            self.events
                .push_back(ClientEvent::Publication { id, bundles });
        }
        Some(id)
    }

    fn clock_response(&mut self, bytes: &[u8], at: u64) -> Option<()> {
        let t4 = self.clock.capture(at);
        let Ok((id, t2, t3)) = wire::decode_clock_response(bytes) else {
            return None;
        };
        let &(sent, t1) = self.outstanding.get(&id)?;
        if at < sent || at - sent > PROBE_TTL {
            return None;
        }
        let Ok((observation, update)) = self.clock.observe(t1, t2, t3, t4, at) else {
            return None;
        };
        self.outstanding.remove(&id);
        if update != ClockUpdate::Observed {
            self.outstanding.clear();
        }
        if update == ClockUpdate::OriginChanged {
            self.probe_bounds.clear();
            for sub in self.active.values_mut() {
                sub.lead = None;
                for bundle in &mut sub.bundles {
                    bundle.predictions.clear();
                }
            }
        }
        if update != ClockUpdate::OriginChanged {
            if self.probe_bounds.len() >= 128 {
                self.probe_bounds.pop_front();
            }
            self.probe_bounds.push_back(ProbeBound {
                sent_at: sent,
                received_at: at,
                offset: i128::from(t2) - i128::from(sent),
            });
        }
        self.events.push_back(ClientEvent::Clock {
            observation,
            update,
            estimate: self.clock.estimate(at),
        });
        Some(())
    }

    pub(crate) fn retire(&mut self, event: ClientEvent) {
        self.phase = Phase::Closed;
        self.capabilities = None;
        self.pending.clear();
        self.active.clear();
        self.stopping.clear();
        self.outstanding.clear();
        self.controls.clear();
        self.acks.clear();
        self.probe_queued = false;
        self.next_probe_at = None;
        self.flight = None;
        self.clock.reset();
        self.probe_bounds.clear();
        self.events.clear();
        self.events.push_back(event);
    }

    pub fn disconnect(&mut self) {
        if self.phase != Phase::Closed {
            self.retire(ClientEvent::Closed {
                reason: "Connection closed".into(),
            });
        }
    }
}
