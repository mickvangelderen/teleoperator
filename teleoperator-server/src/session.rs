use crate::*;
use std::{collections::BTreeMap, sync::Arc};

pub const MAX_SUBSCRIPTIONS: usize = 16;

#[derive(Clone, Debug)]
pub struct Subscription {
    pub request: Request,
    pub publication: std::sync::Arc<std::sync::Mutex<PublicationState>>,
}
impl Subscription {
    fn new(request: Request, now: u64) -> Self {
        Self {
            publication: std::sync::Arc::new(std::sync::Mutex::new(PublicationState::new(
                &request, now,
            ))),
            request,
        }
    }
}

pub struct Session {
    pub capabilities: Arc<Capabilities>,
    pub negotiated: bool,
    pub packet_limit: usize,
    pub max_source_instant: u64,
    pub max_publication_rate_hz: f64,
    pub active: BTreeMap<u32, Subscription>,
}
impl Session {
    pub fn new(capabilities: impl Into<Arc<Capabilities>>) -> Self {
        Self {
            capabilities: capabilities.into(),
            negotiated: false,
            packet_limit: MAX_SERVER_MESSAGE,
            max_source_instant: u64::MAX - 1,
            max_publication_rate_hz: f64::INFINITY,
            active: BTreeMap::new(),
        }
    }
    pub fn handle(&mut self, message: Message, now: u64) -> Result<Vec<Message>> {
        self.handle_with_source(message, now, |_| Ok(()))
    }
    /// Apply protocol validation and admission once, then check the selected source
    /// before atomically installing a new subscription. A source failure is a rejection.
    pub fn handle_with_source(
        &mut self,
        message: Message,
        now: u64,
        mut source: impl FnMut(&Request) -> Result<()>,
    ) -> Result<Vec<Message>> {
        self.handle_admitted_at(message, now, |request| source(request).map(|()| now))
    }
    pub(crate) fn handle_admitted_at(
        &mut self,
        message: Message,
        now: u64,
        mut admit_source: impl FnMut(&Request) -> Result<u64>,
    ) -> Result<Vec<Message>> {
        if now == u64::MAX {
            return Err("Reserved processing timestamp".into());
        }
        if !self.negotiated {
            if let Message::Offer(v) = message {
                validate_offer(&v)?;
                if !v.contains(&1) {
                    return Ok(vec![Message::Selection(0)]);
                }
                self.capabilities.validate()?;
                if encode(&Message::Capabilities(self.capabilities.clone())).len()
                    > self.packet_limit
                {
                    return Err("Capabilities exceed transport limit".into());
                }
                self.negotiated = true;
                return Ok(vec![
                    Message::Selection(1),
                    Message::Capabilities(self.capabilities.clone()),
                ]);
            }
            return Err("Version offer must be first".into());
        }
        let message = if let Message::SubscribeBody(body) = message {
            Message::Subscribe(decode_subscription(&body, &self.capabilities)?)
        } else {
            message
        };
        match message {
            Message::Subscribe(request) => {
                request.validate_structure(&self.capabilities)?;
                let id = request.id;
                let validation = self
                    .capabilities
                    .validate_request(&request)
                    .and_then(|size| {
                        if request.bundles.len() > 1024 {
                            return Err("Bundle resource limit".into());
                        }
                        if size + 1 > self.packet_limit {
                            return Err("Publication exceeds negotiated transport limit".into());
                        }
                        if self.active.len() >= MAX_SUBSCRIPTIONS && !self.active.contains_key(&id)
                        {
                            return Err("Subscription limit".into());
                        }
                        let accepted_at = admit_source(&request)?;
                        if accepted_at < now || accepted_at == u64::MAX {
                            return Err("Invalid source admission timestamp".into());
                        }
                        self.admit(request.timing(), accepted_at)?;
                        Ok(accepted_at)
                    });
                let accepted_at = match validation {
                    Ok(at) => at,
                    Err(reason) => {
                        return Ok(vec![Message::Rejected {
                            id,
                            reason: Some(reason),
                        }]);
                    }
                };
                self.remove(id);
                self.active
                    .insert(id, Subscription::new(request, accepted_at));
                Ok(vec![Message::Accepted { id }])
            }
            Message::Unsubscribe { id } => {
                self.remove(id);
                Ok(vec![Message::Ended {
                    id,
                    reason: "Unsubscribed".into(),
                }])
            }
            Message::UpdateSchedule { id, timing } => {
                timing.validate()?;
                if !self.active.contains_key(&id) {
                    return Ok(vec![]);
                }
                if let Err(reason) = self.admit(timing, now) {
                    return Ok(self.end(id, &reason));
                }
                let sub = self.active.get_mut(&id).unwrap();
                sub.request.interval = timing.interval;
                sub.request.phase = timing.phase;
                sub.request.prediction_offset = timing.prediction_offset;
                sub.publication.lock().unwrap().update(timing, now);
                Ok(vec![])
            }
            _ => Err("Message in invalid session phase".into()),
        }
    }
    fn admit(&self, timing: Timing, now: u64) -> Result<()> {
        timing
            .next_at(now)
            .and_then(|slot| timing.target_at(slot))
            .filter(|t| *t <= self.max_source_instant)
            .ok_or("Prediction target exceeds source clock range")?;
        if (timing.interval as f64) < (1e9 / self.max_publication_rate_hz).ceil() {
            return Err("Publication rate admission limit".into());
        }
        Ok(())
    }
    pub fn acknowledge(&self, bytes: &[u8]) {
        if !self.negotiated || bytes.len() < 5 {
            return;
        }
        let id = u32::from_le_bytes(bytes[1..5].try_into().unwrap());
        if let Some(sub) = self.active.get(&id)
            && let Some(format) = sub.request.sequence_number_format
            && let Ok((_, sequence)) = decode_acknowledgment(bytes, format)
        {
            sub.publication.lock().unwrap().acknowledge(sequence);
        }
    }
    fn remove(&mut self, id: u32) -> Option<Subscription> {
        let sub = self.active.remove(&id)?;
        sub.publication.lock().unwrap().retired = true;
        Some(sub)
    }
    pub(crate) fn clear(&mut self) {
        for sub in std::mem::take(&mut self.active).into_values() {
            sub.publication.lock().unwrap().retired = true;
        }
    }
    pub fn end(&mut self, id: u32, reason: &str) -> Vec<Message> {
        self.remove(id)
            .map(|_| {
                vec![Message::Ended {
                    id,
                    reason: reason.into(),
                }]
            })
            .unwrap_or_default()
    }
}
