use super::*;
use teleoperator_client::{
    ReceivedBundle,
    clock::{ClockEstimate, ClockUpdate},
};

#[derive(Clone, Copy, Default)]
#[repr(C)]
pub struct TpClockEstimate {
    pub present: u8,
    pub offset_ns: TpI128,
    pub delay_ns: u64,
    pub observed_at: u64,
    pub rate: f64,
}
impl From<Option<ClockEstimate>> for TpClockEstimate {
    fn from(v: Option<ClockEstimate>) -> Self {
        v.map_or_else(Self::default, |v| Self {
            present: 1,
            offset_ns: v.offset_ns.into(),
            delay_ns: v.delay_ns,
            observed_at: v.observed_at,
            rate: v.rate,
        })
    }
}

/// A retained bundle. A selection may have present=0 for a bundle awaiting its first value.
#[derive(Clone, Copy, Default)]
#[repr(C)]
pub struct TpObservation {
    pub present: u8,
    pub index: usize,
    pub acquired_at: u64,
    pub predicted_for: TpOptionalU64,
    pub received_at: u64,
    pub sequence: TpOptionalU64,
    pub position: TpI128,
    pub values: *const TpValue,
    pub counter_deltas: *const TpOptionalU64,
    pub count: usize,
}
/// Event tags 1 through 12 identify negotiated, capabilities, accepted, rejected, ended,
/// schedule updated, publication, selected, clock, delivery lead, closed, and at capacity.
/// At capacity ends the session. Wait delay_ns before reconnecting to the same operator.
/// Reason is UTF-8. A null reason pointer indicates absence. Clock update is
/// 0=observed, 1=aligned, 2=origin changed. All pointers live as long as the batch.
#[derive(Clone, Copy, Default)]
#[repr(C)]
pub struct TpEvent {
    pub tag: u8,
    pub id: u32,
    pub version: u16,
    pub reason: TpBytes,
    pub catalog: TpCatalog,
    pub request: TpRequest,
    pub observations: *const TpObservation,
    pub observation_count: usize,
    pub clock: TpClockEstimate,
    pub residual_ns: TpI128,
    pub delay_ns: u64,
    pub received_at: u64,
    pub clock_update: u8,
    pub delivery_lead_ns: TpOptionalU64,
}

// All pointer-bearing views reference immutable heap buffers. Moving the owner
// leaves their addresses intact. Dropping the batch releases the backing data.
pub(super) struct OwnedEvent {
    _source: Event,
    _storage: ViewStorage,
    pub view: TpEvent,
}
#[derive(Default)]
pub(super) struct ViewStorage {
    descriptors: Vec<TpDescriptor>,
    joints: Vec<Vec<TpJoint>>,
    skeletons: Vec<TpSkeleton>,
    bindings: Vec<Vec<TpBinding>>,
    bundles: Vec<TpBindings>,
    values: Vec<Vec<TpValue>>,
    deltas: Vec<Vec<TpOptionalU64>>,
    observed: Vec<TpObservation>,
}
impl ViewStorage {
    fn catalog(&mut self, c: &Capabilities) -> TpCatalog {
        self.descriptors
            .extend(c.descriptors.iter().map(TpDescriptor::from));
        for skeleton in &c.skeletons {
            let joints: Vec<_> = skeleton
                .iter()
                .map(|j| TpJoint {
                    parent: j.parent,
                    pose_sample: j.pose_sample,
                    rest_pose_sample: j.rest_pose_sample,
                })
                .collect();
            self.skeletons.push(TpSkeleton {
                joints: joints.as_ptr(),
                count: joints.len(),
            });
            self.joints.push(joints);
        }
        TpCatalog {
            groups: c.groups.as_ptr(),
            group_count: c.groups.len(),
            descriptors: self.descriptors.as_ptr(),
            descriptor_count: self.descriptors.len(),
            skeletons: self.skeletons.as_ptr(),
            skeleton_count: self.skeletons.len(),
        }
    }
    pub(super) fn request(&mut self, r: &Request) -> TpRequest {
        for bundle in &r.bundles {
            let bindings: Vec<_> = bundle
                .iter()
                .map(|s| TpBinding {
                    descriptor: s.descriptor,
                    format: s.format,
                    space: s.space,
                })
                .collect();
            self.bundles.push(TpBindings {
                bindings: bindings.as_ptr(),
                count: bindings.len(),
            });
            self.bindings.push(bindings);
        }
        TpRequest {
            id: r.id,
            group: r.group,
            channel: r.channel,
            timing: TpTiming {
                interval: r.interval,
                phase: r.phase,
                prediction_offset: r.prediction_offset,
            },
            sequence_format: r.sequence_number_format.map_or(0, |f| f as u8),
            bundles: self.bundles.as_ptr(),
            bundle_count: self.bundles.len(),
        }
    }
    fn observation(&mut self, index: usize, bundle: Option<&ReceivedBundle>) {
        let Some(b) = bundle else {
            self.observed.push(TpObservation {
                index,
                ..Default::default()
            });
            return;
        };
        let values: Vec<_> = b.values.iter().map(TpValue::from).collect();
        let deltas: Vec<_> = b.counter_deltas.iter().copied().map(Into::into).collect();
        self.observed.push(TpObservation {
            present: 1,
            index: b.index,
            acquired_at: b.acquired_at,
            predicted_for: b.predicted_for.into(),
            received_at: b.received_at,
            sequence: b.sequence.into(),
            position: b.position.into(),
            values: values.as_ptr(),
            counter_deltas: deltas.as_ptr(),
            count: values.len(),
        });
        self.values.push(values);
        self.deltas.push(deltas);
    }
}
impl OwnedEvent {
    pub(super) fn new(source: Event) -> Self {
        use ClientEvent as C;
        use ServerNotification as S;
        let mut s = ViewStorage::default();
        let mut v = TpEvent::default();
        match &source {
            Event::Client(C::Negotiated { version }) => {
                v.tag = 1;
                v.version = *version;
            }
            Event::Server(S::Negotiated) => {
                v.tag = 1;
                v.version = 1;
            }
            Event::Client(C::Capabilities(c)) => {
                v.tag = 2;
                v.catalog = s.catalog(c);
            }
            Event::Client(C::Accepted { id }) => {
                v.tag = 3;
                v.id = *id;
            }
            Event::Client(C::Rejected { id, reason }) => {
                v.tag = 4;
                v.id = *id;
                v.reason = reason
                    .as_ref()
                    .map(|s| TpBytes::view(s.as_bytes()))
                    .unwrap_or_default();
            }
            Event::Client(C::Ended { id, reason }) | Event::Server(S::Ended { id, reason }) => {
                v.tag = 5;
                v.id = *id;
                v.reason = TpBytes::view(reason.as_bytes());
            }
            Event::Server(S::Accepted(r)) | Event::Server(S::ScheduleUpdated(r)) => {
                v.tag = if matches!(source, Event::Server(S::Accepted(_))) {
                    3
                } else {
                    6
                };
                v.id = r.id;
                v.request = s.request(r);
            }
            Event::Client(C::Publication { id, bundles }) => {
                v.tag = 7;
                v.id = *id;
                for b in bundles {
                    s.observation(b.index, Some(b));
                }
            }
            Event::Client(C::Selected { id, bundles }) => {
                v.tag = 8;
                v.id = *id;
                for (i, b) in bundles.iter().enumerate() {
                    s.observation(i, b.as_deref());
                }
            }
            Event::Client(C::Clock {
                observation,
                update,
                estimate,
            }) => {
                v.tag = 9;
                v.clock = (*estimate).into();
                v.residual_ns = observation.residual_ns.into();
                v.delay_ns = observation.delay_ns;
                v.received_at = observation.received_at;
                v.clock_update = match update {
                    ClockUpdate::Observed => 0,
                    ClockUpdate::Aligned => 1,
                    ClockUpdate::OriginChanged => 2,
                };
            }
            Event::Client(C::DeliveryLead { id, nanoseconds }) => {
                v.tag = 10;
                v.id = *id;
                v.delivery_lead_ns = (*nanoseconds).into();
            }
            Event::Client(C::AtCapacity { retry_after_ns }) => {
                v.tag = 12;
                v.delay_ns = *retry_after_ns;
            }
            Event::Client(C::Closed { reason }) => {
                v.tag = 11;
                v.reason = TpBytes::view(reason.as_bytes());
            }
            Event::Server(S::Closed) => {
                v.tag = 11;
            }
        }
        v.observations = s.observed.as_ptr();
        v.observation_count = s.observed.len();
        Self {
            _source: source,
            _storage: s,
            view: v,
        }
    }
}
