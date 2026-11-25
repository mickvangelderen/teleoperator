//! Host-driven v1 connection. One host serializes calls on each peer.
use crate::*;
use std::{
    collections::VecDeque,
    sync::{Arc, Mutex},
};

const QUEUE_LIMIT: usize = 64;

#[derive(Debug, Clone)]
pub enum ServerEvent {
    Negotiated,
    Accepted(Request),
    Ended { id: u32, reason: String },
    ScheduleUpdated(Request),
    Closed,
}

#[derive(Debug)]
pub struct PreparedSend {
    pub token: u64,
    pub channel: Channel,
    pub bytes: Vec<u8>,
}

enum Submission {
    Control,
    Clock,
    Publication(
        Arc<Mutex<PublicationState>>,
        Candidate,
        Option<PollDelivery>,
    ),
}

/// A fresh instance is required after connection loss or a capability epoch change.
/// A same-id replacement starts a new local generation, but v1 carries no generation
/// field on the wire. An old in-flight ACK can match the new sequence. Clients that
/// require isolation can use a fresh subscription ID.
pub struct ServerPeer {
    session: Session,
    controls: VecDeque<Vec<u8>>,
    clocks: VecDeque<(u32, u64)>,
    events: VecDeque<ServerEvent>,
    pending: Option<(u64, Submission)>,
    next_token: u64,
    publication_cursor: u32,
    selected: bool,
    advertised: bool,
    closing: bool,
    closed: bool,
    pub receive_limit: usize,
}

impl ServerPeer {
    pub fn new(capabilities: Capabilities, packet_limit: usize) -> Result<Self> {
        Self::from_catalog(Arc::new(capabilities), packet_limit)
    }

    pub fn from_catalog(capabilities: Arc<Capabilities>, packet_limit: usize) -> Result<Self> {
        capabilities.validate()?;
        if packet_limit < 3 {
            return Err("Transport limit cannot fit a version selection".into());
        }
        let mut session = Session::new(capabilities);
        session.packet_limit = packet_limit;
        Ok(Self {
            session,
            controls: VecDeque::new(),
            clocks: VecDeque::new(),
            events: VecDeque::new(),
            pending: None,
            next_token: 1,
            publication_cursor: 0,
            selected: false,
            advertised: false,
            closing: false,
            closed: false,
            receive_limit: MAX_CLIENT_MESSAGE,
        })
    }

    pub fn session(&self) -> &Session {
        &self.session
    }

    /// Optional host policy, independent of the acquisition rate in the catalog.
    /// A positive infinity disables the limit (the default).
    pub fn set_rate_limit(&mut self, hz: f64) -> Result<()> {
        if hz.is_nan() || hz <= 0.0 {
            return Err("Invalid maximum publication rate".into());
        }
        self.session.max_publication_rate_hz = hz;
        Ok(())
    }

    pub fn set_source_clock_limit(&mut self, last_instant: u64) {
        self.session.max_source_instant = last_instant.min(u64::MAX - 1);
    }

    pub fn poll_event(&mut self) -> Option<ServerEvent> {
        self.events.pop_front()
    }

    pub fn receive(&mut self, channel: Channel, bytes: &[u8], received_at: u64) -> Result<()> {
        self.receive_with_source(channel, bytes, received_at, |_| Ok(()))
    }

    /// The host captures received_at immediately on complete-message receipt. Admission
    /// runs after wire validation and before installing a same-id replacement.
    pub fn receive_with_source(
        &mut self,
        channel: Channel,
        bytes: &[u8],
        received_at: u64,
        admit: impl FnMut(&Request) -> Result<()>,
    ) -> Result<()> {
        self.receive_at(channel, bytes, received_at, received_at, admit)
    }

    /// Queued hosts can supply the actual processing time separately. Clock requests
    /// retain the receipt time, while schedule changes take effect when processed.
    pub fn receive_at(
        &mut self,
        channel: Channel,
        bytes: &[u8],
        received_at: u64,
        processed_at: u64,
        mut admit: impl FnMut(&Request) -> Result<()>,
    ) -> Result<()> {
        self.receive_admitted_at(channel, bytes, received_at, processed_at, |request| {
            admit(request).map(|()| processed_at)
        })
    }

    /// A host that spends time checking source data can timestamp acceptance after
    /// admission completes. Live timing updates still use the processing timestamp.
    pub fn receive_admitted_at(
        &mut self,
        channel: Channel,
        bytes: &[u8],
        received_at: u64,
        processed_at: u64,
        admit: impl FnMut(&Request) -> Result<u64>,
    ) -> Result<()> {
        if self.closed || self.closing {
            return Err("Peer has ended".into());
        }
        if processed_at == u64::MAX || processed_at < received_at {
            return Err("Invalid receive or processing timestamp".into());
        }
        if bytes.first() == Some(&9) {
            return Ok(());
        }
        if channel == Channel::Unreliable {
            if self.selected && bytes.len() <= self.receive_limit {
                match bytes.first() {
                    Some(10)
                        if self.clocks.len() < QUEUE_LIMIT && self.session.packet_limit >= 21 =>
                    {
                        if let Ok(id) = decode_clock_request(bytes) {
                            self.clocks.push_back((id, received_at));
                        }
                    }
                    Some(13) => self.session.acknowledge(bytes),
                    _ => {}
                }
            }
            return Ok(());
        }
        // Reserve room for both version selection and capability advertising.
        // On a reliable input error the connection terminates (v1 invalid messages).
        let result = self.queue_capacity().and_then(|()| {
            let message = decode_client_with_limit(bytes, self.receive_limit)?;
            if self.session.negotiated && !self.advertised {
                return Err("Control before capability advertisement".into());
            }
            let updated = match &message {
                Message::UpdateSchedule { id, .. } => Some(*id),
                _ => None,
            };
            let replies = self
                .session
                .handle_admitted_at(message, processed_at, admit)?;
            self.enqueue(replies)?;
            if let Some(request) = updated.and_then(|id| self.session.active.get(&id)) {
                self.events
                    .push_back(ServerEvent::ScheduleUpdated(request.request.clone()));
            }
            Ok(())
        });
        if result.is_err() {
            self.close();
        }
        result
    }

    fn queue_capacity(&self) -> Result<()> {
        if self.controls.len() > QUEUE_LIMIT - 2 || self.events.len() > QUEUE_LIMIT - 2 {
            return Err("Peer output queue exhausted".into());
        }
        Ok(())
    }

    fn enqueue(&mut self, replies: Vec<Message>) -> Result<()> {
        for mut reply in replies {
            // A diagnostic string must not turn a recoverable rejection or termination
            // into loss of every subscription on a small negotiated channel.
            match &mut reply {
                Message::Rejected { reason, .. } => {
                    if reason.as_ref().is_some_and(|text| {
                        text.len().saturating_add(10) > self.session.packet_limit
                    }) {
                        *reason = None;
                    }
                }
                Message::Ended { reason, .. } => {
                    let available = self.session.packet_limit.saturating_sub(9);
                    reason.truncate(reason.floor_char_boundary(available));
                }
                _ => {}
            }
            let bytes = encode(&reply);
            if bytes.len() > self.session.packet_limit {
                return Err("Control response exceeds transport limit".into());
            }
            match reply {
                Message::Selection(0) => self.closing = true,
                Message::Accepted { id } => self.events.push_back(ServerEvent::Accepted(
                    self.session.active[&id].request.clone(),
                )),
                Message::Ended { id, reason } => {
                    self.events.push_back(ServerEvent::Ended { id, reason });
                }
                _ => {}
            }
            self.controls.push_back(bytes);
        }
        Ok(())
    }

    /// Each bundle is in accepted binding order. A bad source observation ends only the
    /// affected subscription. Acquisitions can arrive while transport submission is pending.
    pub fn observe(
        &mut self,
        id: u32,
        number: u64,
        acquired_at: u64,
        predicted_for: Option<u64>,
        bundles: &[Vec<Value>],
    ) -> Result<()> {
        let sub = self.session.active.get(&id).ok_or("Unknown subscription")?;
        let encoded = (|| {
            if acquired_at == u64::MAX || predicted_for == Some(u64::MAX) {
                return Err("Reserved acquisition timestamp".to_owned());
            }
            if bundles.len() != sub.request.bundles.len() {
                return Err("Incomplete acquisition".to_owned());
            }
            sub.request
                .bundles
                .iter()
                .zip(bundles)
                .map(|(layout, values)| encode_bundle(&self.session.capabilities, layout, values))
                .collect::<Result<Vec<_>>>()
        })();
        match encoded {
            Ok(bundles) => {
                sub.publication.lock().unwrap().observe(EncodedAcquisition {
                    number,
                    acquired_at,
                    predicted_for,
                    bundles,
                });
                Ok(())
            }
            Err(reason) => {
                self.retire(id, &reason)?;
                Err(reason)
            }
        }
    }

    pub fn invalidate(&mut self, id: u32) -> Result<()> {
        self.session
            .active
            .get(&id)
            .ok_or("Unknown subscription")?
            .publication
            .lock()
            .unwrap()
            .invalidate_acquisition();
        Ok(())
    }

    pub fn retire(&mut self, id: u32, reason: &str) -> Result<()> {
        self.queue_capacity()?;
        let replies = self.session.end(id, reason);
        let result = self.enqueue(replies);
        if result.is_err() {
            self.close();
        }
        result
    }

    /// End the entire session with one final reliable notice. Complete any
    /// outstanding token before calling. After submitting the notice, drain the
    /// reliable transport before closing the connection.
    pub fn at_capacity(&mut self) -> Result<()> {
        if self.closed || self.closing || !self.advertised || self.pending.is_some() {
            return Err(
                "Capacity termination requires an active peer with no outstanding send".into(),
            );
        }
        self.closing = true;
        self.session.clear();
        self.clocks.clear();
        self.events.clear();
        self.controls.push_back(encode(&Message::AtCapacity));
        Ok(())
    }

    pub fn close(&mut self) {
        self.closed = true;
        self.selected = false;
        self.advertised = false;
        self.session.negotiated = false;
        self.session.clear();
        self.controls.clear();
        self.clocks.clear();
        self.pending.take();
        self.events.clear();
        self.events.push_back(ServerEvent::Closed);
    }

    pub fn version_selected(&self) -> bool {
        self.selected
    }

    pub fn is_closed(&self) -> bool {
        self.closed
    }

    /// Zero means the host can send now. An outstanding submission must be completed first.
    pub fn next_deadline(&self) -> Option<u64> {
        self.deadline_on([true, true])
    }

    pub(crate) fn deadline_on(&self, open: [bool; 2]) -> Option<u64> {
        if self.pending.is_some() || self.closed {
            return None;
        }
        if (open[1] && !self.controls.is_empty()) || (open[0] && !self.clocks.is_empty()) {
            return Some(0);
        }
        self.session
            .active
            .values()
            .filter(|s| open[s.request.channel as usize - 1])
            .filter_map(|s| {
                let p = s.publication.lock().unwrap();
                if p.error.is_some() {
                    Some(0)
                } else if p.polled {
                    p.ready.as_ref().map(|_| 0)
                } else {
                    p.next_wake()
                }
            })
            .min()
    }

    /// Call at transport readiness. now becomes T3 for a clock response. Only one send
    /// may be outstanding. Complete it with submitted before preparing another message.
    pub fn prepare(&mut self, now: u64) -> Result<Option<PreparedSend>> {
        self.prepare_on(now, [true, true])
    }

    pub(crate) fn prepare_on(&mut self, now: u64, open: [bool; 2]) -> Result<Option<PreparedSend>> {
        if now == u64::MAX {
            return Err("Reserved send timestamp".into());
        }
        if self.pending.is_some() {
            return Err("A transport submission is outstanding".into());
        }
        if self.closed {
            return Ok(None);
        }

        if let Some((id, reason)) = self.session.active.iter().find_map(|(id, sub)| {
            sub.publication
                .lock()
                .unwrap()
                .error
                .clone()
                .map(|reason| (*id, reason))
        }) {
            self.retire(id, &reason)?;
        }

        let record = if let Some(bytes) = self.controls.front().filter(|_| open[1]) {
            Some((Channel::Reliable, bytes.clone(), Submission::Control))
        } else if let Some((id, t2)) = open[0].then(|| self.clocks.pop_front()).flatten() {
            Some((
                Channel::Unreliable,
                try_clock_response(id, t2, now)?,
                Submission::Clock,
            ))
        } else if self.controls.is_empty() {
            // Rotate across IDs when a host can submit only one due stream per tick.
            let active = &self.session.active;
            let cursor = self.publication_cursor;
            use std::ops::Bound::{Excluded, Unbounded};
            active
                .range((Excluded(cursor), Unbounded))
                .chain(active.range(..=cursor))
                .find_map(|(&id, sub)| {
                    let channel = if sub.request.channel == 2 {
                        Channel::Reliable
                    } else {
                        Channel::Unreliable
                    };
                    if !open[sub.request.channel as usize - 1] {
                        return None;
                    }
                    let mut state = sub.publication.lock().unwrap();
                    let delivery = if state.polled {
                        Some(state.ready.take()?)
                    } else {
                        if !state.opportunity(now) {
                            return None;
                        }
                        None
                    };
                    let mut candidate = state.candidate()?;
                    self.publication_cursor = id;
                    let body = std::mem::take(&mut candidate.body);
                    let bytes = encode(&Message::Publication(body));
                    Some((
                        channel,
                        bytes,
                        Submission::Publication(sub.publication.clone(), candidate, delivery),
                    ))
                })
        } else {
            None
        };
        if let Some((channel, bytes, completion)) = record {
            let token = self.next_token;
            self.next_token = token.checked_add(1).ok_or("Send token counter exhausted")?;
            self.pending = Some((token, completion));
            return Ok(Some(PreparedSend {
                token,
                channel,
                bytes,
            }));
        }
        Ok(None)
    }

    /// Failed reliable control submissions remain at the front of the queue. A skipped
    /// publication consumes its opportunity, but consumes no sequence or ACK history.
    pub fn submitted(&mut self, token: u64, success: bool) -> Result<()> {
        self.finish_submission(token, success, None)
    }

    /// Timestamp successful transport handoff to learn this outgoing queue's delay.
    pub fn submitted_at(&mut self, token: u64, success: bool, now: u64) -> Result<()> {
        if now == u64::MAX {
            return Err("Reserved submission timestamp".into());
        }
        self.finish_submission(token, success, Some(now))
    }

    fn finish_submission(&mut self, token: u64, success: bool, now: Option<u64>) -> Result<()> {
        if !self
            .pending
            .as_ref()
            .is_some_and(|(expected, _)| *expected == token)
        {
            return Err("Unknown submission token".into());
        }
        let (_, completion) = self.pending.take().unwrap();
        if success {
            match completion {
                Submission::Control => {
                    let sent = self.controls.pop_front().expect("queued control");
                    match sent[0] {
                        2 if !self.closing => {
                            self.selected = true;
                            self.events.push_back(ServerEvent::Negotiated);
                        }
                        3 => self.advertised = true,
                        _ => {}
                    }
                    if self.closing && self.controls.is_empty() {
                        self.close();
                    }
                }
                Submission::Clock => {}
                Submission::Publication(state, candidate, delivery) => {
                    state.lock().unwrap().submitted(candidate);
                    if let (Some(delivery), Some(now)) = (delivery, now) {
                        delivery.submitted(now);
                    }
                }
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn start() -> ServerPeer {
        let mut peer = ServerPeer::new(
            Capabilities {
                groups: vec![60.0],
                descriptors: vec![Descriptor {
                    id: "press".into(),
                    kind: 2,
                    formats: vec![1],
                    ..Default::default()
                }],
                skeletons: vec![],
            },
            65_535,
        )
        .unwrap();
        peer.receive(Channel::Reliable, &encode(&Message::Offer(vec![1])), 0)
            .unwrap();
        for tag in [2, 3] {
            let send = peer.prepare(0).unwrap().unwrap();
            assert_eq!(send.bytes[0], tag);
            peer.submitted(send.token, true).unwrap();
        }
        peer
    }

    fn subscribe(peer: &mut ServerPeer, id: u32, changed: bool) -> Request {
        let binding = SampleBinding {
            descriptor: 0,
            format: 1,
            space: 0,
        };
        let request = Request {
            id,
            group: 0,
            channel: 1,
            interval: 5_000_000,
            phase: 0,
            prediction_offset: 0,
            sequence_number_format: Some(SequenceNumberFormat::U16),
            bundles: if changed {
                vec![vec![], vec![binding]]
            } else {
                vec![vec![binding]]
            },
        };
        peer.receive(
            Channel::Reliable,
            &encode(&Message::Subscribe(request.clone())),
            0,
        )
        .unwrap();
        let send = peer.prepare(0).unwrap().unwrap();
        assert_eq!(send.bytes[0], 5);
        peer.submitted(send.token, true).unwrap();
        request
    }

    #[test]
    fn capped_transport_opportunities_rotate_between_due_subscriptions() {
        let mut peer = start();
        for id in [1, 2] {
            subscribe(&mut peer, id, false);
            peer.observe(id, 0, 0, None, &[vec![Value::Bit(true)]])
                .unwrap();
        }
        for tick in 0..8 {
            let send = peer.prepare(tick * 5_000_000).unwrap().unwrap();
            assert_eq!(
                u32::from_le_bytes(send.bytes[1..5].try_into().unwrap()),
                (tick % 2 + 1) as u32
            );
            peer.submitted(send.token, true).unwrap();
        }
    }

    #[test]
    fn host_clock_at_submission_and_failed_send_policy() {
        let mut peer = start();
        let at = (1u64 << 63) + 11;
        peer.receive(Channel::Unreliable, &[10, 7, 0, 0, 0], at)
            .unwrap();
        let send = peer.prepare(at + 99).unwrap().unwrap();
        assert_eq!(send.bytes, clock_response(7, at, at + 99));
        assert!(peer.submitted(send.token + 1, true).is_err());
        peer.submitted(send.token, false).unwrap();
        assert!(peer.prepare(at + 100).unwrap().is_none());
        peer.receive(
            Channel::Reliable,
            &encode(&Message::Unsubscribe { id: 7 }),
            at,
        )
        .unwrap();
        let ending = peer.prepare(at).unwrap().unwrap();
        peer.submitted(ending.token, false).unwrap();
        let retry = peer.prepare(at + 10).unwrap().unwrap();
        assert_eq!(ending.bytes, retry.bytes);
        assert_ne!(ending.token, retry.token);
    }

    #[test]
    fn ack_cannot_clear_an_observed_aba_change_during_submission() {
        let mut peer = start();
        let r = subscribe(&mut peer, 1, true);
        let at = (1u64 << 63) + 11;
        let observe = |p: &mut ServerPeer, serial, v| {
            p.observe(1, serial, at, Some(at + 10), &[vec![], vec![Value::Bit(v)]])
                .unwrap()
        };
        observe(&mut peer, 1, true);
        let first = peer.prepare(at).unwrap().unwrap();
        observe(&mut peer, 2, false);
        observe(&mut peer, 3, true);
        peer.submitted(first.token, true).unwrap();
        peer.receive(Channel::Unreliable, &[13, 1, 0, 0, 0, 0, 0], at + 1)
            .unwrap();
        let repeat = peer.prepare(at + r.interval).unwrap().unwrap();
        let publication =
            decode_publication(&repeat.bytes, &peer.session().capabilities, &r).unwrap();
        assert_eq!(publication.sequence, Some(1));
        assert_eq!(publication.acquired_at, at);
        assert_eq!(publication.predicted_for, Some(at + 10));
        assert_eq!(publication.bundles[1], Some(vec![Value::Bit(true)]));
        peer.submitted(repeat.token, true).unwrap();
        peer.receive(
            Channel::Unreliable,
            &[13, 1, 0, 0, 0, 1, 0],
            at + r.interval + 1,
        )
        .unwrap();
        assert!(peer.prepare(at + 2 * r.interval).unwrap().is_none());
    }

    #[test]
    fn selection_and_advertisement_take_effect_at_successful_submission() {
        let mut peer = ServerPeer::new(Capabilities::default(), 64).unwrap();
        peer.receive(Channel::Reliable, &encode(&Message::Offer(vec![1])), 0)
            .unwrap();
        peer.receive(Channel::Unreliable, &[10, 7, 0, 0, 0], 1)
            .unwrap();
        assert!(peer.poll_event().is_none());
        let selection = peer.prepare(2).unwrap().unwrap();
        peer.submitted(selection.token, false).unwrap();
        assert!(!peer.version_selected());
        let retry = peer.prepare(3).unwrap().unwrap();
        peer.submitted(retry.token, true).unwrap();
        assert!(matches!(peer.poll_event(), Some(ServerEvent::Negotiated)));
        assert!(
            peer.receive(
                Channel::Reliable,
                &encode(&Message::Unsubscribe { id: 1 }),
                4
            )
            .is_err()
        );
        assert!(peer.is_closed());
    }

    #[test]
    fn source_errors_end_only_affected_subscription_and_failed_replacement_keeps_it() {
        let mut peer = start();
        let r = subscribe(&mut peer, 1, false);
        subscribe(&mut peer, 2, false);
        let original = peer.session().active[&1].publication.clone();
        peer.receive_with_source(
            Channel::Reliable,
            &encode(&Message::Subscribe(r)),
            0,
            |_| Err("unavailable".into()),
        )
        .unwrap();
        assert!(Arc::ptr_eq(
            &original,
            &peer.session().active[&1].publication
        ));
        let rejected = peer.prepare(0).unwrap().unwrap();
        assert_eq!(rejected.bytes[0], 6);
        peer.submitted(rejected.token, true).unwrap();
        assert!(
            peer.observe(1, 1, 0, None, &[vec![Value::Unsigned(1)]])
                .is_err()
        );
        assert!(!peer.session().active.contains_key(&1));
        assert!(peer.session().active.contains_key(&2));
        let ended = peer.prepare(0).unwrap().unwrap();
        assert_eq!(ended.bytes[0], 8);
    }
}
