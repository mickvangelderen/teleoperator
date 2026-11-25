use crate::body::{self, Body, Skeleton};
use crate::inputs::{self, Input};
use crate::protocol::{
    MIN_SLEEP_NS, PollCompletion, PollPlan, PollQuery, PollStep, PollingConnection, PollingDomain,
    PollingLoop,
};
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering},
    mpsc,
};
use std::{collections::BTreeMap, io};
use tokio::sync::watch;

pub const MAX_SAMPLE_RATE_HZ: f32 = 200.0;

// Protocol indices follow the independent device acquisition operations.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
#[repr(u32)]
pub enum Group {
    Poses = 0,
    Inputs = 1,
    Body = 2,
    Rest = 3,
}
impl Group {
    pub fn from_index(index: u32) -> Option<Self> {
        [Self::Poses, Self::Inputs, Self::Body, Self::Rest]
            .get(index as usize)
            .copied()
    }
}

pub const SOURCES: [&str; 5] = ["head", "left/aim", "left/grip", "right/aim", "right/grip"];

struct Demand {
    group: Group,
    request: crate::protocol::Request,
    catalog: Mutex<crate::publication::Catalog>,
    publication: Arc<Mutex<crate::protocol::PublicationState>>,
}
#[derive(Default)]
struct Demands {
    next_id: u64,
    planner: PollingLoop,
    entries: BTreeMap<u64, Arc<Demand>>,
}
pub struct SubscriptionSamples {
    hub: Arc<Hub>,
    id: u64,
}
impl Drop for SubscriptionSamples {
    fn drop(&mut self) {
        let mut demands = self.hub.demands.lock().unwrap();
        demands.entries.remove(&self.id);
        demands.planner.remove(self.id);
        self.hub.reschedule();
    }
}

struct Acquired {
    lease: Arc<Demand>,
    sample: Arc<Sample>,
    completion: PollCompletion,
}

impl Acquired {
    fn encode(self, hub: &Hub) {
        let mut catalog = self.lease.catalog.lock().unwrap();
        catalog.refresh_skeleton(hub, &self.sample);
        let encoded = catalog.encode_acquisition(&self.lease.request, &self.sample);
        drop(catalog);
        if hub.available.load(Ordering::SeqCst)
            && (self.lease.group == Group::Rest
                || self.sample.reference_version == hub.reference_version.load(Ordering::Acquire))
        {
            self.completion.finish(encoded);
        }
        hub.notify();
    }
}

/// One device polling thread and one bounded FIFO encoder. Device queries never
/// wait for the normal encoding and transport preparation of the preceding slot.
pub(crate) struct Poller<'a> {
    hub: &'a Hub,
    encoder: mpsc::SyncSender<Acquired>,
    revision: u64,
    plan: Option<PollPlan>,
}
impl<'a> Poller<'a> {
    pub fn new(scope: &'a std::thread::Scope<'a, '_>, hub: &'a Hub) -> io::Result<Self> {
        // The four acquisition groups can form one due batch. A saturated
        // encoder applies backpressure to the poller, preserving observations.
        let (encoder, work) = mpsc::sync_channel::<Acquired>(4);
        std::thread::Builder::new()
            .name("publication-encoder".into())
            .spawn_scoped(scope, move || {
                for acquired in work {
                    acquired.encode(hub);
                }
            })?;
        Ok(Self {
            hub,
            encoder,
            revision: 0,
            plan: None,
        })
    }

    /// Return to the device loop on a control wake, including during an idle wait.
    pub fn next(&mut self) -> io::Result<Option<(PollQuery, Group)>> {
        let mut expiry = None;
        loop {
            let mut demands = self.hub.demands.lock().unwrap();
            let revision = self.hub.schedule_revision.load(Ordering::Acquire);
            let timer = expiry.take().filter(|_| self.revision == revision);
            let mut sleep = None;
            if self.plan.is_none() || self.revision != revision {
                self.revision = revision;
                let plan = demands.planner.plan();
                match plan.wake() {
                    None => {
                        self.plan = None;
                        drop(demands);
                        self.hub.deadline.wait(None)?;
                        return Ok(None);
                    }
                    Some(wake) if wake.saturating_sub(self.hub.now() as u64) > MIN_SLEEP_NS => {
                        sleep = Some(wake)
                    }
                    _ => {}
                }
                self.plan = Some(plan);
            }
            if sleep.is_none() {
                let now = self.hub.now() as u64;
                if let Some(wake) = timer {
                    // The acquisition thread is now ready to dispatch, including a late skip.
                    demands.planner.woke(wake, now);
                }
                match demands.planner.next(self.plan.as_mut().unwrap(), now) {
                    PollStep::Idle => self.plan = None,
                    PollStep::Skipped => {}
                    PollStep::WaitUntil(wake) => sleep = Some(wake),
                    PollStep::Query(query) => {
                        let group = demands.entries[&query.key].group;
                        return Ok(Some((query, group)));
                    }
                }
            }
            drop(demands);
            let Some(wake) = sleep else { return Ok(None) };
            if !self.hub.deadline.wait(Some(wake))? {
                return Ok(None);
            }
            expiry = Some(wake);
        }
    }

    pub fn complete(&self, query: PollQuery, sample: crate::protocol::Result<Arc<Sample>>) {
        if let Some(work) = self.hub.acquired(query, sample, self.hub.now() as u64) {
            // Blocking only when the single encoder has fallen a full batch behind
            // bounds memory and preserves every observation, including A→B→A.
            self.encoder
                .send(work)
                .expect("Publication encoder stopped");
        }
    }
}

// Both clocks count nanoseconds, but their origins differ. Keep conversions signed
// and checked: XR may return a different time from the requested prediction target.
#[cfg(any(target_os = "android", test))]
pub(crate) struct ClockMapping {
    pub server_at: i64,
    pub runtime_at: i64,
}
#[cfg(any(target_os = "android", test))]
impl ClockMapping {
    pub fn to_runtime(&self, server: i64) -> Option<i64> {
        i64::try_from(self.runtime_at as i128 + server as i128 - self.server_at as i128)
            .ok()
            .filter(|t| *t > 0)
    }
    pub fn to_server(&self, runtime: i64) -> Option<i64> {
        i64::try_from(self.server_at as i128 + runtime as i128 - self.runtime_at as i128)
            .ok()
            .filter(|t| *t >= 0)
    }
}

#[derive(Clone, Debug, Default)]
pub struct Pose {
    pub position: [f32; 3],
    pub orientation: [f32; 4],
    pub flags: u16,
    pub active: Option<bool>,
}

#[derive(Clone, Debug)]
pub struct Sample {
    pub number: u64,
    pub acquired_at: i64,
    pub target_at: Option<i64>,
    pub reference_version: u32,
    pub poses: Vec<Pose>,
    pub inputs: Vec<Input>,
    pub body: Option<Body>,
}

pub struct Hub {
    clock_origin: u64,
    pub(crate) deadline: crate::deadline::Deadline,
    schedule_revision: AtomicU64,
    pub(crate) polling_domain: PollingDomain,
    pub source: &'static str,
    pub available: AtomicBool,
    pub initialized: AtomicBool,
    pub body_supported: AtomicBool,
    pub skeleton: Mutex<Option<Arc<Skeleton>>>,
    pub body_fidelity: AtomicBool,
    pub body_calibration: AtomicBool,
    // Selected before tracking becomes available; immutable for this server session.
    pub local_floor: AtomicBool,
    next_skeleton: AtomicU64,
    pub reference_version: AtomicU32,
    latest: Mutex<BTreeMap<Group, Arc<Sample>>>,
    next_sample: AtomicU64,
    #[cfg(any(target_os = "android", test))]
    observed_inputs: Mutex<Vec<Input>>,
    pub updates: watch::Sender<()>,
    demands: Mutex<Demands>,
}

impl Hub {
    pub fn new(source: &'static str) -> Arc<Self> {
        let clock_origin = crate::deadline::now();
        Arc::new(Self {
            clock_origin,
            deadline: crate::deadline::Deadline::new(clock_origin).expect("Acquisition timer"),
            schedule_revision: AtomicU64::new(0),
            polling_domain: PollingDomain::default(),
            source,
            available: AtomicBool::new(false),
            initialized: AtomicBool::new(source == "none"),
            body_supported: AtomicBool::new(false),
            skeleton: Mutex::new(None),
            body_fidelity: AtomicBool::new(false),
            body_calibration: AtomicBool::new(false),
            local_floor: AtomicBool::new(false),
            next_skeleton: AtomicU64::new(1),
            reference_version: AtomicU32::new(1),
            latest: Mutex::new(BTreeMap::new()),
            next_sample: AtomicU64::new(1),
            #[cfg(any(target_os = "android", test))]
            observed_inputs: Mutex::new(Vec::new()),
            updates: watch::channel(()).0,
            demands: Mutex::new(Demands {
                // The Android acquisition thread sees infrequent scheduler jitter.
                // Retain recent actual timer lateness across several seconds of polling.
                planner: PollingLoop::with_wakeup_history(
                    std::num::NonZeroUsize::new(256).unwrap(),
                ),
                ..Default::default()
            }),
        })
    }
    pub fn subscribe(
        self: &Arc<Self>,
        subscription: &crate::protocol::Subscription,
        catalog: &crate::publication::Catalog,
        connection: &PollingConnection,
    ) -> SubscriptionSamples {
        let group = Group::from_index(subscription.request.group).expect("Advertised group");
        let mut demands = self.demands.lock().unwrap();
        let id = demands.next_id;
        demands.next_id = id
            .checked_add(1)
            .expect("Acquisition subscription ids exhausted");
        let demand = Demand {
            group,
            request: subscription.request.clone(),
            catalog: Mutex::new(catalog.clone()),
            publication: subscription.publication.clone(),
        };
        if group == Group::Rest && demand.request.bundles[0].is_empty() {
            demand
                .publication
                .lock()
                .unwrap()
                .poll_on_source_change(self.now() as u64);
        }
        demands.entries.insert(id, Arc::new(demand));
        demands.planner.insert(id, subscription, connection);
        self.reschedule();
        SubscriptionSamples {
            hub: self.clone(),
            id,
        }
    }
    pub(crate) fn reschedule(&self) {
        self.schedule_revision.fetch_add(1, Ordering::Release);
        self.deadline.notify().expect("Wake acquisition loop");
    }
    fn acquired(
        &self,
        query: PollQuery,
        sample: crate::protocol::Result<Arc<Sample>>,
        now: u64,
    ) -> Option<Acquired> {
        let mut demands = self.demands.lock().unwrap();
        let lease = demands.entries.get(&query.key)?.clone();
        match sample {
            Ok(sample) => {
                let completion = demands
                    .planner
                    .acquired(query, sample.acquired_at as u64, now)?;
                Some(Acquired {
                    lease,
                    sample,
                    completion,
                })
            }
            Err(reason) => {
                demands.planner.complete(query, Err(reason), now);
                drop(demands);
                self.notify();
                None
            }
        }
    }
    /// The OpenXR change counter requests a reread. Publish a new protocol
    /// revision only when the reference, topology or advertised rest values change.
    #[cfg(any(target_os = "android", test))]
    pub(crate) fn retain_skeleton(
        &self,
        acquired_at: i64,
        reference_version: u32,
        joints: Vec<body::Joint>,
    ) -> Option<Arc<Skeleton>> {
        let mut definition = Skeleton {
            acquired_at,
            reference_version,
            joints,
            version: 0,
        };
        if !definition.valid() {
            return None;
        }
        let mut current = self.skeleton.lock().unwrap();
        if let Some(previous) = current.as_ref().filter(|s| s.same_definition(&definition)) {
            return Some(previous.clone());
        }
        definition.version = self.next_skeleton_version();
        let definition = Arc::new(definition);
        *current = Some(definition.clone());
        drop(current);
        let demands = self.demands.lock().unwrap();
        let now = self.now() as u64;
        for demand in demands
            .entries
            .values()
            .filter(|d| d.group == Group::Rest && d.request.bundles[0].is_empty())
        {
            demand
                .publication
                .lock()
                .unwrap()
                .poll_on_source_change(now);
        }
        drop(demands);
        self.reschedule();
        Some(definition)
    }

    pub fn next_skeleton_version(&self) -> u64 {
        self.next_skeleton.fetch_add(1, Ordering::SeqCst)
    }
    pub fn now(&self) -> i64 {
        (crate::deadline::now() - self.clock_origin)
            .try_into()
            .expect("Clock exhausted")
    }
    pub fn set_available(&self, value: bool) {
        self.available.store(value, Ordering::SeqCst);
        if !value {
            self.latest
                .lock()
                .unwrap()
                .retain(|group, _| *group == Group::Rest);
            for demand in self.demands.lock().unwrap().entries.values() {
                demand.publication.lock().unwrap().invalidate_acquisition();
            }
        }
        self.notify();
    }
    pub fn reset_reference(&self) {
        // A delayed encoder cannot publish an observation in the previous origin
        // once the new version is visible. The demands lock excludes new queries
        // until all prior completion tokens have been invalidated.
        let demands = self.demands.lock().unwrap();
        for demand in demands.entries.values() {
            demand.publication.lock().unwrap().invalidate_acquisition();
        }
        self.reference_version
            .fetch_update(Ordering::AcqRel, Ordering::Acquire, |v| v.checked_add(1))
            .expect("Reference version exhausted");
        drop(demands);
        self.notify();
    }
    pub(crate) fn notify(&self) {
        self.updates.send_replace(());
    }
    #[cfg(any(target_os = "android", test))]
    pub(crate) fn observe_inputs(&self, inputs: &[Input]) -> Vec<Input> {
        let mut previous = self.observed_inputs.lock().unwrap();
        let mut inputs = inputs.to_vec();
        for (input, old) in inputs.iter_mut().zip(previous.iter()) {
            input.count_from(old);
        }
        *previous = inputs.clone();
        inputs
    }
    pub fn latest(&self, group: Group) -> Option<Sample> {
        self.latest
            .lock()
            .unwrap()
            .get(&group)
            .map(|sample| (**sample).clone())
    }
    /// Cached structure can prove an encoding error during admission. Scheduled
    /// publications always use the acquisition made for that subscription's slot.
    pub fn admission_sample(&self, group: Group) -> Option<Sample> {
        let sample = self.latest(group)?;
        (group == Group::Rest
            || self.available.load(Ordering::SeqCst)
                && sample.reference_version == self.reference_version.load(Ordering::Acquire))
        .then_some(sample)
    }
    pub fn acquire(
        &self,
        group: Group,
        poses: &[Pose; 5],
        inputs: &[Input],
        body: Option<&Body>,
        acquired_at: i64,
        target_at: Option<i64>,
    ) -> Arc<Sample> {
        // Keep the advertised topology through temporary sample unavailability.
        // Publication values still come from this acquisition's body below.
        if let Some(body) = body {
            *self.skeleton.lock().unwrap() = Some(body.skeleton.clone());
        }
        let target_at = match group {
            Group::Poses | Group::Inputs => target_at,
            Group::Body => body.filter(|b| b.active).and_then(|b| b.returned_at),
            Group::Rest => None,
        };
        let version = self.reference_version.load(Ordering::Acquire);
        let number = self
            .next_sample
            .fetch_update(Ordering::SeqCst, Ordering::SeqCst, |n| n.checked_add(1))
            .expect("Sample counter exhausted");
        let sample = Arc::new(Sample {
            number,
            acquired_at,
            target_at,
            reference_version: version,
            poses: poses.to_vec(),
            inputs: inputs.to_vec(),
            body: body.cloned(),
        });
        self.latest.lock().unwrap().insert(group, sample.clone());
        sample
    }
}

fn synthetic_inputs(at: i64) -> Vec<Input> {
    let phase = (at as f64 / 1e9) as f32;
    // The synthetic source switches every half-second, even during gaps between queries.
    let transitions = at as u64 / 500_000_000;
    inputs::definitions()
        .iter()
        .map(|d| Input {
            state_available: true,
            active: true,
            changed_at: None,
            value: match d.kind {
                inputs::InputType::Boolean => inputs::Value::Boolean {
                    value: transitions.is_multiple_of(2),
                    presses: transitions / 2,
                    releases: transitions.div_ceil(2),
                },
                inputs::InputType::Scalar => inputs::Value::Scalar((phase.sin() + 1.) / 2.),
                inputs::InputType::Vector2 => {
                    inputs::Value::Vector2([phase.sin() * 0.5, phase.cos() * 0.5])
                }
            },
        })
        .collect()
}

fn synthetic_sample(hub: &Hub, group: Group, target: i64, skeleton: &Arc<Skeleton>) -> Arc<Sample> {
    let phase = (target as f64 / 1e9) as f32;
    let mut poses = std::array::from_fn(|_| Pose::default());
    let mut inputs = Vec::new();
    let body = match group {
        Group::Poses => {
            poses = std::array::from_fn(|i| Pose {
                position: [
                    if i == 0 {
                        0.0
                    } else if i < 3 {
                        -0.3
                    } else {
                        0.3
                    },
                    if i == 0 { 1.6 } else { 1.1 + phase.sin() * 0.1 },
                    if i == 0 { 0.0 } else { -0.4 },
                ],
                orientation: [0.0, 0.0, 0.0, 1.0],
                flags: 15,
                active: (i > 0).then_some(true),
            });
            None
        }
        Group::Inputs => {
            inputs = synthetic_inputs(hub.now());
            None
        }
        Group::Body => Some(Body {
            skeleton: skeleton.clone(),
            active: true,
            confidence: Some(1.),
            returned_at: Some(target),
            fidelity: Some(body::Fidelity::High),
            calibration: Some(body::CalibrationStatus::Valid),
            joints: skeleton
                .joints
                .iter()
                .map(|j| {
                    let mut pose = j.rest.clone();
                    pose.position[2] += phase.sin() * 0.1;
                    pose
                })
                .collect(),
        }),
        Group::Rest => Some(Body::inactive(skeleton.clone())),
    };
    hub.acquire(
        group,
        &poses,
        &inputs,
        body.as_ref(),
        hub.now(),
        (group == Group::Poses).then_some(target),
    )
}

pub async fn synthetic(hub: Arc<Hub>, mut shutdown: watch::Receiver<bool>) {
    let mut skeleton = body::synthetic_skeleton();
    Arc::make_mut(&mut skeleton).acquired_at = hub.now();
    *hub.skeleton.lock().unwrap() = Some(skeleton.clone());
    hub.body_fidelity.store(true, Ordering::SeqCst);
    hub.body_calibration.store(true, Ordering::SeqCst);
    hub.body_supported.store(true, Ordering::SeqCst);
    hub.initialized.store(true, Ordering::SeqCst);
    hub.set_available(true);

    // Use the same high-resolution interruptible waits as the device. A blocking
    // source query never holds up the async transport or its shutdown handler.
    let source = hub.clone();
    let stop = shutdown.clone();
    let mut task = tokio::task::spawn_blocking(move || {
        std::thread::scope(|scope| -> io::Result<()> {
            let mut poller = Poller::new(scope, &source)?;
            while !*stop.borrow() && stop.has_changed().is_ok() {
                if let Some((query, group)) = poller.next()? {
                    let sample = i64::try_from(query.target)
                        .map(|target| synthetic_sample(&source, group, target, &skeleton))
                        .map_err(|_| "Prediction target exceeds source clock range".to_string());
                    poller.complete(query, sample);
                }
            }
            Ok(())
        })
    });
    let result = tokio::select! {
        result = &mut task => result,
        _ = async { let _ = shutdown.wait_for(|stopped| *stopped).await; } => {
            hub.deadline.notify().expect("Wake synthetic source for shutdown");
            task.await
        }
    };
    hub.set_available(false);
    if let Err(error) = result.expect("Synthetic source thread panicked") {
        log::error!("Synthetic source stopped: {error}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn repeated_native_skeleton_refreshes_only_revise_changed_definitions() {
        let hub = Hub::new("test");
        let mut joints = body::synthetic_skeleton().joints.clone();
        // Use exactly representable positions so a change of skeleton coordinates
        // preserves every advertised parent-relative transform.
        for j in &mut joints {
            j.rest.position = [0.; 3];
        }
        let first = hub.retain_skeleton(100, 1, joints.clone()).unwrap();
        for j in &mut joints {
            j.rest.position[1] += 16.;
        }
        for time in 101..149 {
            let same = hub.retain_skeleton(time, 1, joints.clone()).unwrap();
            assert!(Arc::ptr_eq(&first, &same));
        }

        joints[1].rest.position[0] += 0.0001;
        let changed = hub.retain_skeleton(149, 1, joints.clone()).unwrap();
        assert_eq!(changed.version, first.version.wrapping_add(1));
        assert_eq!(changed.acquired_at, 149);
        // The old and new parents have identical poses. Only the topology changes.
        joints[3].parent = 0;
        let reparented = hub.retain_skeleton(150, 1, joints.clone()).unwrap();
        assert_eq!(reparented.version, changed.version.wrapping_add(1));
        let recentered = hub.retain_skeleton(151, 2, joints.clone()).unwrap();
        assert_eq!(recentered.version, reparented.version.wrapping_add(1));

        joints[2].parent = 2;
        assert!(hub.retain_skeleton(152, 2, joints).is_none());
        assert!(Arc::ptr_eq(
            hub.skeleton.lock().unwrap().as_ref().unwrap(),
            &recentered
        ));
    }
    #[test]
    fn clock_conversion_preserves_actual_returned_time_and_checks_signed_limits() {
        let clock = ClockMapping {
            server_at: 50_000_000,
            runtime_at: 9_000_000_000,
        };
        let requested = 80_000_000;
        assert_eq!(clock.to_runtime(requested), Some(9_030_000_000));
        assert_eq!(clock.to_server(9_030_000_000), Some(requested));
        assert_eq!(
            clock.to_server(8_990_000_000),
            Some(40_000_000),
            "A runtime shortfall is not relabelled as the requested target"
        );
        assert_eq!(clock.to_server(8_949_999_999), None);
        assert_eq!(clock.to_runtime(i64::MAX), None);
        assert_eq!(
            ClockMapping {
                server_at: 20,
                runtime_at: 10
            }
            .to_runtime(0),
            None
        );
    }
    #[test]
    fn skeleton_revision_wraps_independently_of_subscriptions() {
        let hub = Hub::new("test");
        hub.next_skeleton.store(u64::MAX, Ordering::SeqCst);
        assert_eq!(hub.next_skeleton_version(), u64::MAX);
        assert_eq!(hub.next_skeleton_version(), 0);
        assert_eq!(hub.next_skeleton_version(), 1);
    }
    #[test]
    fn hub_accumulates_observed_edges_without_any_subscribers() {
        let hub = Hub::new("test");
        let poses = std::array::from_fn(|_| Pose::default());
        for i in 0..12 {
            let input = Input {
                state_available: true,
                active: true,
                changed_at: None,
                value: inputs::Value::Boolean {
                    value: i % 2 == 1,
                    presses: 0,
                    releases: 0,
                },
            };
            let inputs = hub.observe_inputs(&[input]);
            if i == 11 {
                hub.acquire(Group::Inputs, &poses, &inputs, None, i, None);
            }
        }
        let latest = hub.latest(Group::Inputs);
        assert!(matches!(
            latest.as_ref().unwrap().inputs[0].value,
            inputs::Value::Boolean {
                presses: 6,
                releases: 5,
                ..
            }
        ));
    }
    #[test]
    fn acquisition_retains_the_latest_sample_without_subscribers() {
        let hub = Hub::new("test");
        let poses = std::array::from_fn(|_| Pose::default());
        for i in 0..12 {
            hub.acquire(Group::Poses, &poses, &[], None, i, Some(0));
        }
        let latest = hub.latest(Group::Poses);
        let sample = latest.as_ref().unwrap();
        assert_eq!(sample.number, 12);
        assert_eq!(sample.acquired_at, 11);
        assert_eq!(sample.poses.len(), 5);
    }
    fn subscription_fixture() -> (
        Arc<Hub>,
        crate::publication::Catalog,
        crate::protocol::Session,
    ) {
        use crate::protocol::*;
        let hub = Hub::new("test");
        hub.initialized.store(true, Ordering::SeqCst);
        hub.set_available(true);
        let catalog = crate::publication::Catalog::snapshot(&hub);
        let mut session = Session::new(catalog.capabilities.clone());
        session.handle(Message::Offer(vec![1]), 0).unwrap();
        session
            .handle(
                Message::Subscribe(Request {
                    id: 7,
                    group: 0,
                    channel: 1,
                    interval: 20_000_000,
                    phase: 5_000_000,
                    prediction_offset: 0,
                    sequence_number_format: Some(SequenceNumberFormat::U16),
                    bundles: vec![
                        vec![],
                        vec![SampleBinding {
                            descriptor: 1,
                            format: 1,
                            space: 0,
                        }],
                    ],
                }),
                0,
            )
            .unwrap();
        (hub, catalog, session)
    }
    // Drive a scheduled query with an explicit clock. The device and wire clock
    // still report the actual reading, independently of the requested target.
    fn query_at(hub: &Hub, at: u64) -> PollQuery {
        let mut demands = hub.demands.lock().unwrap();
        let mut plan = demands.planner.plan();
        match demands.planner.next(&mut plan, at) {
            PollStep::Query(work) => work,
            _ => panic!("Expected a planned query"),
        }
    }
    #[test]
    fn each_subscription_observes_its_slots_and_old_ack_cannot_clear_an_aba_change() {
        let (hub, catalog, session) = subscription_fixture();
        let connection = hub.polling_domain.establish(|| {});
        let lease = hub.subscribe(&session.active[&7], &catalog, &connection);
        let state = session.active[&7].publication.clone();
        let capture = |slot, valid| {
            let work = query_at(&hub, slot);
            assert_eq!((work.slot, work.target), (slot, slot));
            let sample = hub.acquire(
                Group::Poses,
                &std::array::from_fn(|_| Pose {
                    flags: if valid { 2 } else { 0 },
                    ..Default::default()
                }),
                &[],
                None,
                slot as i64,
                Some(work.target as i64),
            );
            hub.acquired(work, Ok(sample), slot).unwrap().encode(&hub);
        };
        assert!(state.lock().unwrap().candidate().is_none());
        capture(5_000_000, false);
        let first = state.lock().unwrap().candidate().unwrap();
        assert_eq!(first.sequence, Some(0));
        state.lock().unwrap().submitted(first);
        capture(25_000_000, true);
        capture(45_000_000, false);
        session.acknowledge(&[13, 7, 0, 0, 0, 0, 0]);
        let retry = state.lock().unwrap().candidate().unwrap();
        assert_eq!(retry.sequence, Some(1));
        state.lock().unwrap().submitted(retry);
        session.acknowledge(&[13, 7, 0, 0, 0, 1, 0]);
        capture(65_000_000, false);
        assert!(state.lock().unwrap().candidate().is_none());
        drop(lease);
        assert!(hub.demands.lock().unwrap().planner.plan().wake().is_none());
    }
    #[test]
    fn reschedule_and_replacement_discard_queries_for_old_targets() {
        use crate::protocol::*;
        let (hub, catalog, mut session) = subscription_fixture();
        let connection = hub.polling_domain.establish(|| {});
        let lease = hub.subscribe(&session.active[&7], &catalog, &connection);
        let capture = |work: PollQuery| {
            let slot = work.slot;
            let sample = hub.acquire(
                Group::Poses,
                &std::array::from_fn(|_| Pose::default()),
                &[],
                None,
                slot as i64,
                Some(work.target as i64),
            );
            hub.acquired(work, Ok(sample), slot).unwrap()
        };
        let work = capture(query_at(&hub, 5_000_000));
        session
            .handle(
                Message::UpdateSchedule {
                    id: 7,
                    timing: Timing {
                        interval: 30_000_000,
                        phase: 3_000_000,
                        prediction_offset: 9_000_000,
                    },
                },
                6_000_000,
            )
            .unwrap();
        hub.reschedule();
        work.encode(&hub);
        assert!(
            session.active[&7]
                .publication
                .lock()
                .unwrap()
                .candidate()
                .is_none()
        );
        let work = query_at(&hub, 33_000_000);
        assert_eq!(work.target, 42_000_000);
        let work = capture(work);
        let request = session.active[&7].request.clone();
        session
            .handle(Message::Subscribe(request), 32_000_000)
            .unwrap();
        drop(lease);
        let _replacement = hub.subscribe(&session.active[&7], &catalog, &connection);
        work.encode(&hub);
        assert!(
            session.active[&7]
                .publication
                .lock()
                .unwrap()
                .candidate()
                .is_none()
        );
    }
    #[test]
    fn reference_change_invalidates_an_acquisition_waiting_for_encoding() {
        let (hub, catalog, session) = subscription_fixture();
        let connection = hub.polling_domain.establish(|| {});
        let sub = &session.active[&7];
        let _lease = hub.subscribe(sub, &catalog, &connection);
        let query = query_at(&hub, 5_000_000);
        let slot = query.slot;
        let sample = hub.acquire(
            Group::Poses,
            &std::array::from_fn(|_| Pose::default()),
            &[],
            None,
            slot as i64,
            Some(query.target as i64),
        );
        let work = hub.acquired(query, Ok(sample), slot).unwrap();
        hub.reset_reference();
        work.encode(&hub);
        assert!(sub.publication.lock().unwrap().candidate().is_none());
    }
    #[test]
    fn synthetic_boolean_counts_span_idle_periods() {
        let inputs = synthetic_inputs(5_500_000_000);
        assert!(inputs.iter().any(|input| matches!(
            input.value,
            inputs::Value::Boolean {
                value: false,
                presses: 5,
                releases: 6,
            }
        )));
    }
    #[test]
    fn acknowledged_rest_sleeps_until_the_native_definition_changes() {
        use crate::protocol::*;
        let hub = Hub::new("test");
        hub.initialized.store(true, Ordering::SeqCst);
        hub.body_supported.store(true, Ordering::SeqCst);
        hub.set_available(true);
        let mut joints = body::synthetic_skeleton().joints.clone();
        let first = hub.retain_skeleton(100, 1, joints.clone()).unwrap();
        let catalog = crate::publication::Catalog::snapshot(&hub);
        let descriptor = catalog
            .capabilities
            .descriptors
            .iter()
            .position(|d| d.id == "/body/FB/rest/revision")
            .unwrap();
        let mut session = Session::new(catalog.capabilities.clone());
        session.handle(Message::Offer(vec![1]), 0).unwrap();
        session
            .handle(
                Message::Subscribe(Request {
                    id: 1,
                    group: Group::Rest as u32,
                    channel: 1,
                    interval: 20_000_000,
                    phase: 5_000_000,
                    prediction_offset: 0,
                    sequence_number_format: Some(SequenceNumberFormat::U32),
                    bundles: vec![
                        vec![],
                        vec![SampleBinding {
                            descriptor: descriptor as u32,
                            format: 4,
                            space: 0,
                        }],
                    ],
                }),
                0,
            )
            .unwrap();
        let sub = &session.active[&1];
        let _lease = hub.subscribe(sub, &catalog, &hub.polling_domain.establish(|| {}));
        let publish = |skeleton: &Arc<Skeleton>| {
            let slot = sub.publication.lock().unwrap().next_wake().unwrap();
            assert_eq!(slot % 20_000_000, 5_000_000);
            let query = query_at(&hub, slot);
            let mut sample = synthetic_sample(&hub, Group::Rest, slot as i64, skeleton);
            Arc::make_mut(&mut sample).acquired_at = slot as i64;
            hub.acquired(query, Ok(sample), slot).unwrap().encode(&hub);
            let mut state = sub.publication.lock().unwrap();
            let candidate = state.candidate().unwrap();
            let sequence = candidate.sequence.unwrap();
            state.submitted(candidate);
            sequence
        };
        assert_eq!(publish(&first), 0);
        assert_eq!(
            publish(&first),
            1,
            "retry on the next slot until acknowledged"
        );
        sub.publication.lock().unwrap().acknowledge(1);
        let wake = || hub.demands.lock().unwrap().planner.plan().wake();
        assert!(wake().is_none());
        hub.retain_skeleton(101, 1, joints.clone()).unwrap();
        assert!(wake().is_none(), "equivalent native refresh stays idle");
        joints[1].rest.position[0] += 0.01;
        let changed = hub.retain_skeleton(102, 1, joints).unwrap();
        assert!(wake().is_some());
        assert_eq!(publish(&changed), 2);
        sub.publication.lock().unwrap().acknowledge(0);
        assert!(
            wake().is_some(),
            "old ACK cannot suppress the changed definition"
        );
        sub.publication.lock().unwrap().acknowledge(2);
        assert!(wake().is_none());
    }
    #[test]
    fn reads_retained_skeleton_and_revision_at_the_current_acquisition() {
        let hub = Hub::new("synthetic");
        let mut skeleton = body::synthetic_skeleton();
        Arc::make_mut(&mut skeleton).acquired_at = 0;
        let sample = synthetic_sample(&hub, Group::Rest, 10_000_000, &skeleton);
        assert!(sample.acquired_at > skeleton.acquired_at);
        assert!(Arc::ptr_eq(
            &sample.body.as_ref().unwrap().skeleton,
            &skeleton
        ));
        assert_eq!(sample.target_at, None);
        hub.reset_reference();
        assert!(hub.admission_sample(Group::Rest).is_some());
    }
    #[test]
    fn leases_share_immutable_catalog_tables() {
        let (hub, catalog, session) = subscription_fixture();
        let a = hub.subscribe(
            &session.active[&7],
            &catalog,
            &hub.polling_domain.establish(|| {}),
        );
        let b = hub.subscribe(
            &session.active[&7],
            &catalog,
            &hub.polling_domain.establish(|| {}),
        );
        let demands = hub.demands.lock().unwrap();
        let first = demands.entries[&a.id].catalog.lock().unwrap();
        let second = demands.entries[&b.id].catalog.lock().unwrap();
        assert!(Arc::ptr_eq(&first.capabilities, &second.capabilities));
        assert!(Arc::ptr_eq(&first.sources, &second.sources));
        assert!(Arc::ptr_eq(&first.capabilities, &session.capabilities));
    }
}
