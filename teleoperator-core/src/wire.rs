use crate::*;
use std::collections::HashSet;

// The pinned WebRTC callback receiver has a fixed 65,535-byte buffer.
pub const MAX_CLIENT_MESSAGE: usize = 65_535;
pub const MAX_SERVER_MESSAGE: usize = 1_048_576;

pub fn validate_offer(versions: &[u16]) -> Result<()> {
    if versions.is_empty()
        || versions.contains(&0)
        || versions.iter().collect::<HashSet<_>>().len() != versions.len()
    {
        return Err("Invalid version offer".into());
    }
    Ok(())
}

pub(crate) struct Reader<'a> {
    bytes: &'a [u8],
    at: usize,
}
impl<'a> Reader<'a> {
    pub(crate) fn new(bytes: &'a [u8]) -> Self {
        Self { bytes, at: 0 }
    }
    pub(crate) fn done(&self) -> Result<()> {
        if self.at != self.bytes.len() {
            return Err("Trailing bytes".into());
        }
        Ok(())
    }
    fn list<T>(
        &mut self,
        minimum: usize,
        mut read: impl FnMut(&mut Self) -> Result<T>,
    ) -> Result<Vec<T>> {
        let n = self.count(minimum)?;
        (0..n).map(|_| read(self)).collect()
    }
    fn string(&mut self) -> Result<String> {
        let n = self.count(1)?;
        std::str::from_utf8(self.take(n)?)
            .map(str::to_owned)
            .map_err(|_| "Invalid UTF-8".into())
    }
    fn byte_list(&mut self) -> Result<Vec<u8>> {
        let n = self.count(1)?;
        Ok(self.take(n)?.to_vec())
    }
    fn optional_index(&mut self) -> Result<Option<u32>> {
        let n = self.u32()?;
        Ok((n != u32::MAX).then_some(n))
    }
    pub(crate) fn sequence(&mut self, format: SequenceNumberFormat) -> Result<u64> {
        let mut bytes = [0; 8];
        bytes[..format.width()].copy_from_slice(self.take(format.width())?);
        Ok(u64::from_le_bytes(bytes))
    }
    pub(crate) fn take(&mut self, n: usize) -> Result<&'a [u8]> {
        let end = self.at.checked_add(n).ok_or("Length overflow")?;
        let value = self
            .bytes
            .get(self.at..end)
            .ok_or("Truncated control record")?;
        self.at = end;
        Ok(value)
    }
    pub(crate) fn u8(&mut self) -> Result<u8> {
        Ok(self.take(1)?[0])
    }
    pub(crate) fn u16(&mut self) -> Result<u16> {
        Ok(u16::from_le_bytes(self.take(2)?.try_into().unwrap()))
    }
    pub(crate) fn u32(&mut self) -> Result<u32> {
        Ok(u32::from_le_bytes(self.take(4)?.try_into().unwrap()))
    }
    pub(crate) fn u64(&mut self) -> Result<u64> {
        Ok(u64::from_le_bytes(self.take(8)?.try_into().unwrap()))
    }
    fn timing(&mut self) -> Result<Timing> {
        let timing = Timing {
            interval: self.u64()?,
            phase: self.u64()?,
            prediction_offset: self.u64()?,
        };
        timing.validate()?;
        Ok(timing)
    }
    fn count(&mut self, minimum: usize) -> Result<usize> {
        let n = self.u32()? as usize;
        if n > (self.bytes.len() - self.at) / minimum {
            return Err("Impossible list count".into());
        }
        Ok(n)
    }
}
pub fn decode_client(body: &[u8]) -> Result<Message> {
    decode_client_with_limit(body, MAX_CLIENT_MESSAGE)
}
/// Receiver decoding limits are independent of transport send limits.
pub fn decode_client_with_limit(body: &[u8], limit: usize) -> Result<Message> {
    if body.len() > limit {
        return Err("Message size limit".into());
    }
    let mut r = Reader { bytes: body, at: 0 };
    let message = match r.u8()? {
        1 => {
            let n = r.count(2)?;
            let mut versions = Vec::with_capacity(n);
            for _ in 0..n {
                versions.push(r.u16()?);
            }
            validate_offer(&versions)?;
            Message::Offer(versions)
        }
        4 => {
            let body = r.take(body.len() - 1)?.to_vec();
            Message::SubscribeBody(body)
        }
        7 => Message::Unsubscribe { id: r.u32()? },
        12 => Message::UpdateSchedule {
            id: r.u32()?,
            timing: r.timing()?,
        },
        _ => return Err("Invalid client message tag or direction".into()),
    };
    if r.at != body.len() {
        return Err("Trailing control bytes".into());
    }
    Ok(message)
}
pub fn decode_subscription(body: &[u8], capabilities: &Capabilities) -> Result<Request> {
    let mut r = Reader { bytes: body, at: 0 };
    let id = r.u32()?;
    let group = r.u32()?;
    let channel = r.u8()?;
    let timing = r.timing()?;
    let sequence_number_format = SequenceNumberFormat::from_tag(r.u8()?)?;
    let n = r.count(4)?;
    let mut bundles = Vec::with_capacity(n);
    for _ in 0..n {
        let n = r.count(5)?;
        let mut bindings = Vec::with_capacity(n);
        for _ in 0..n {
            let descriptor = r.u32()?;
            let kind = capabilities
                .descriptors
                .get(descriptor as usize)
                .ok_or("Unknown descriptor in binding layout")?
                .kind;
            bindings.push(SampleBinding {
                descriptor,
                format: r.u8()?,
                space: if kind == 10 { r.u8()? } else { 0 },
            });
        }
        bundles.push(bindings);
    }
    if r.at != body.len() {
        return Err("Trailing subscription bytes".into());
    }
    let request = Request {
        id,
        group,
        channel,
        interval: timing.interval,
        phase: timing.phase,
        prediction_offset: timing.prediction_offset,
        sequence_number_format,
        bundles,
    };
    request.validate_structure(capabilities)?;
    Ok(request)
}
pub fn decode_acknowledgment(bytes: &[u8], format: SequenceNumberFormat) -> Result<(u32, u64)> {
    let mut r = Reader { bytes, at: 0 };
    if r.u8()? != 13 {
        return Err("Not a publication acknowledgment".into());
    }
    let id = r.u32()?;
    let sequence = r.sequence(format)?;
    if r.at != bytes.len() {
        return Err("Trailing acknowledgment bytes".into());
    }
    Ok((id, sequence))
}
fn u32_bytes(b: &mut Vec<u8>, n: u32) {
    b.extend(n.to_le_bytes());
}
fn string(b: &mut Vec<u8>, s: &str) {
    u32_bytes(b, s.len() as u32);
    b.extend(s.as_bytes());
}
fn timing_bytes(b: &mut Vec<u8>, timing: Timing) {
    for value in [timing.interval, timing.phase, timing.prediction_offset] {
        b.extend(value.to_le_bytes());
    }
}
pub fn clock_response(id: u32, received: u64, sent: u64) -> Vec<u8> {
    let mut b = vec![11];
    b.extend(id.to_le_bytes());
    b.extend(received.to_le_bytes());
    b.extend(sent.to_le_bytes());
    b
}
/// Frame a trusted message. Use `encode_control` to validate a control record, or
/// `encode_publication` to validate typed values against an accepted subscription.
pub fn encode(message: &Message) -> Vec<u8> {
    let mut b = Vec::new();
    match message {
        Message::Offer(versions) => {
            b.push(1);
            u32_bytes(&mut b, versions.len() as u32);
            for v in versions {
                b.extend(v.to_le_bytes());
            }
        }
        Message::Selection(v) => {
            b.push(2);
            b.extend(v.to_le_bytes());
        }
        Message::Capabilities(c) => {
            b.push(3);
            u32_bytes(&mut b, c.groups.len() as u32);
            for g in &c.groups {
                b.extend(g.to_le_bytes());
            }
            u32_bytes(&mut b, c.descriptors.len() as u32);
            for d in &c.descriptors {
                string(&mut b, &d.id);
                string(&mut b, &d.name);
                string(&mut b, &d.description);
                b.push(d.kind);
                u32_bytes(&mut b, d.formats.len() as u32);
                b.extend(&d.formats);
                u32_bytes(&mut b, d.group);
                if d.kind == 10 {
                    u32_bytes(&mut b, d.spaces.len() as u32);
                    b.extend(&d.spaces);
                }
                let references: &[Option<u32>] = match d.kind {
                    2 => &[d.press_count_sample, d.release_count_sample],
                    5 => &[d.touch_count_sample, d.untouch_count_sample],
                    10 => &[
                        d.position_valid_sample,
                        d.orientation_valid_sample,
                        d.position_tracked_sample,
                        d.orientation_tracked_sample,
                        d.confidence_sample,
                    ],
                    11 => &[d.revision_of],
                    _ => &[],
                };
                for index in references {
                    u32_bytes(&mut b, index.unwrap_or(u32::MAX));
                }
            }
            u32_bytes(&mut b, c.skeletons.len() as u32);
            for skeleton in &c.skeletons {
                u32_bytes(&mut b, skeleton.len() as u32);
                for joint in skeleton {
                    for index in [joint.parent, joint.pose_sample, joint.rest_pose_sample] {
                        u32_bytes(&mut b, index);
                    }
                }
            }
        }
        Message::Subscribe(r) => {
            b.push(4);
            u32_bytes(&mut b, r.id);
            u32_bytes(&mut b, r.group);
            b.push(r.channel);
            timing_bytes(&mut b, r.timing());
            b.push(r.sequence_number_format.map_or(0, |f| f as u8));
            u32_bytes(&mut b, r.bundles.len() as u32);
            for bundle in &r.bundles {
                u32_bytes(&mut b, bundle.len() as u32);
                for binding in bundle {
                    u32_bytes(&mut b, binding.descriptor);
                    b.push(binding.format);
                    if binding.space != 0 {
                        b.push(binding.space);
                    }
                }
            }
        }

        Message::SubscribeBody(body) => {
            b.push(4);
            b.extend(body);
        }
        Message::Accepted { id } | Message::Unsubscribe { id } => {
            b.push(if matches!(message, Message::Accepted { .. }) {
                5
            } else {
                7
            });
            u32_bytes(&mut b, *id);
        }
        Message::Rejected { id, reason } => {
            b.push(6);
            u32_bytes(&mut b, *id);
            b.push(u8::from(reason.is_some()));
            if let Some(reason) = reason {
                string(&mut b, reason);
            }
        }
        Message::UpdateSchedule { id, timing } => {
            b.push(12);
            u32_bytes(&mut b, *id);
            timing_bytes(&mut b, *timing);
        }
        Message::Publication(body) => {
            b.push(9);
            b.extend(body);
        }
        Message::AtCapacity => b.push(14),
        Message::Ended { id, reason } => {
            b.push(8);
            u32_bytes(&mut b, *id);
            string(&mut b, reason);
        }
    }
    b
}

fn descriptor(r: &mut Reader<'_>) -> Result<Descriptor> {
    let mut d = Descriptor {
        id: r.string()?,
        name: r.string()?,
        description: r.string()?,
        kind: r.u8()?,
        formats: r.byte_list()?,
        group: r.u32()?,
        ..Default::default()
    };
    match d.kind {
        2 => {
            d.press_count_sample = r.optional_index()?;
            d.release_count_sample = r.optional_index()?;
        }
        5 => {
            d.touch_count_sample = r.optional_index()?;
            d.untouch_count_sample = r.optional_index()?;
        }
        10 => {
            d.spaces = r.byte_list()?;
            d.position_valid_sample = r.optional_index()?;
            d.orientation_valid_sample = r.optional_index()?;
            d.position_tracked_sample = r.optional_index()?;
            d.orientation_tracked_sample = r.optional_index()?;
            d.confidence_sample = r.optional_index()?;
        }
        11 => d.revision_of = r.optional_index()?,
        1 | 3 | 4 | 6..=9 | 12..=16 => {}
        _ => return Err("Unknown descriptor kind".into()),
    }
    Ok(d)
}

/// Decode a reliable server record, using the reference binding's default message limit.
pub fn decode_server(bytes: &[u8]) -> Result<Message> {
    decode_server_with_limit(bytes, MAX_SERVER_MESSAGE)
}

/// Decode a reliable server record within the host's complete message limit.
/// A publication is returned as a body until the caller resolves the accepted layout.
pub fn decode_server_with_limit(bytes: &[u8], limit: usize) -> Result<Message> {
    if bytes.len() > limit {
        return Err("Message size limit".into());
    }
    let mut r = Reader::new(bytes);
    let message = match r.u8()? {
        2 => Message::Selection(r.u16()?),
        3 => {
            let caps = Capabilities {
                groups: r.list(4, |r| Ok(f32::from_bits(r.u32()?)))?,
                descriptors: r.list(21, descriptor)?,
                skeletons: r.list(4, |r| {
                    r.list(12, |r| {
                        Ok(Joint {
                            parent: r.u32()?,
                            pose_sample: r.u32()?,
                            rest_pose_sample: r.u32()?,
                        })
                    })
                })?,
            };
            caps.validate()?;
            Message::Capabilities(caps.into())
        }
        5 => Message::Accepted { id: r.u32()? },
        6 => Message::Rejected {
            id: r.u32()?,
            reason: match r.u8()? {
                0 => None,
                1 => Some(r.string()?),
                _ => return Err("Invalid optional reason".into()),
            },
        },
        8 => Message::Ended {
            id: r.u32()?,
            reason: r.string()?,
        },
        9 => Message::Publication(r.take(bytes.len() - 1)?.to_vec()),
        14 => Message::AtCapacity,
        _ => return Err("Invalid server message tag or direction".into()),
    };
    r.done()?;
    Ok(message)
}

pub fn clock_request(id: u32) -> Vec<u8> {
    let mut bytes = vec![10];
    bytes.extend(id.to_le_bytes());
    bytes
}

pub fn decode_clock_request(bytes: &[u8]) -> Result<u32> {
    let mut r = Reader::new(bytes);
    if r.u8()? != 10 {
        return Err("Not a clock request".into());
    }
    let id = r.u32()?;
    r.done()?;
    Ok(id)
}

fn validate_clock_response(received: u64, sent: u64) -> Result<()> {
    if received == u64::MAX || sent == u64::MAX || sent < received {
        return Err("Invalid server clock timestamps".into());
    }
    Ok(())
}

pub fn try_clock_response(id: u32, received: u64, sent: u64) -> Result<Vec<u8>> {
    validate_clock_response(received, sent)?;
    Ok(clock_response(id, received, sent))
}

pub fn decode_clock_response(bytes: &[u8]) -> Result<(u32, u64, u64)> {
    let mut r = Reader::new(bytes);
    if r.u8()? != 11 {
        return Err("Not a clock response".into());
    }
    let id = r.u32()?;
    let received = r.u64()?;
    let sent = r.u64()?;
    r.done()?;
    validate_clock_response(received, sent)?;
    Ok((id, received, sent))
}

pub fn encode_acknowledgment(
    id: u32,
    sequence: u64,
    format: SequenceNumberFormat,
) -> Result<Vec<u8>> {
    if sequence > format.mask() {
        return Err("Sequence exceeds selected width".into());
    }
    let mut bytes = vec![13];
    bytes.extend(id.to_le_bytes());
    bytes.extend(&sequence.to_le_bytes()[..format.width()]);
    Ok(bytes)
}

/// Encode a validated reliable control record. Subscriptions require the advertising
/// catalog because the descriptor kind determines the binding's wire length.
pub fn encode_control(message: &Message, catalog: Option<&Capabilities>) -> Result<Vec<u8>> {
    match message {
        Message::Offer(versions) => validate_offer(versions)?,
        Message::Capabilities(caps) => caps.validate()?,
        Message::Subscribe(request) => {
            request.validate_structure(catalog.ok_or("Subscribe requires capabilities")?)?;
        }
        Message::UpdateSchedule { timing, .. } => timing.validate()?,
        Message::Rejected {
            reason: Some(text), ..
        }
        | Message::Ended { reason: text, .. } => {
            u32::try_from(text.len()).map_err(|_| "Reason exceeds wire length")?;
        }
        Message::SubscribeBody(_) | Message::Publication(_) => {
            return Err("Expected a typed control record".into());
        }
        _ => {}
    }
    Ok(encode(message))
}
