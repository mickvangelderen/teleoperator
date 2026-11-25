//! A bounded native WebRTC answerer. Signaling, source lifetime and the clock belong to the host.
use crate::{
    Capabilities, Channel, MAX_CLIENT_MESSAGE, PollingConnection, PollingDomain, Request, Result,
    ServerEvent, ServerPeer, Subscription,
};
use bytes::{Bytes, BytesMut};
pub use rtc_api::peer_connection::RTCSessionDescription;
use rtc_api::{
    data_channel::{DataChannel, DataChannelEvent},
    peer_connection::{
        PeerConnection, PeerConnectionBuilder, PeerConnectionEventHandler, RTCIceGatheringState,
        RTCPeerConnectionState, RTCSdpType, SettingEngineBuilder,
    },
};
use std::{
    collections::BTreeMap,
    sync::{
        Arc, OnceLock,
        atomic::{AtomicU8, Ordering},
    },
    time::Duration,
};
use teleoperator_core::transport::{SctpMaxMessageSize, negotiated_limit, webrtc as rtc_api};
use tokio::sync::{Notify, OwnedSemaphorePermit, mpsc, watch};
use tokio::time::timeout;

/// Device callbacks for one peer. A per-subscription guard releases its demand on
/// replacement or termination. The established guard releases first/last-client resources.
pub trait Source: Send + Sync + 'static {
    type Catalog: Send;
    type Update: Clone + Send + Sync;
    fn now(&self) -> u64;
    fn updates(&self) -> watch::Receiver<Self::Update>;
    fn catalog(&self) -> Option<(Self::Catalog, Arc<Capabilities>)>;
    fn polling_domain(&self) -> &PollingDomain;
    fn subscribe(
        &self,
        catalog: &mut Self::Catalog,
        sub: &Subscription,
        connection: &PollingConnection,
    ) -> Result<Box<dyn Send>>;
    fn admit(&self, _catalog: &mut Self::Catalog, _request: &Request) -> Result<()> {
        Ok(())
    }
    fn changed(&self, _catalog: &mut Self::Catalog) -> bool {
        false
    }
    fn available(&self) -> bool {
        true
    }
    fn retired(&self) -> Option<watch::Receiver<bool>> {
        None
    }
    fn established(&self) -> Box<dyn Send + '_> {
        Box::new(())
    }
    fn reschedule(&self) {}
    fn max_rate_hz(&self) -> f64 {
        f64::INFINITY
    }
    fn max_source_instant(&self) -> u64 {
        u64::MAX - 1
    }
}

type Incoming = (Bytes, u64);

#[derive(Clone, Default)]
struct Channels {
    connections: [Option<Arc<dyn DataChannel>>; 2],
    open: [bool; 2],
}
impl Channels {
    fn ready(&self) -> [bool; 2] {
        std::array::from_fn(|i| self.open[i] && self.connections[i].is_some())
    }
}

struct PeerInbox {
    controls: mpsc::Receiver<Incoming>,
    unreliable: mpsc::Receiver<Incoming>,
    channels: watch::Receiver<Channels>,
}

struct Peer<S> {
    source: Arc<S>,
    claimed: AtomicU8,
    close: Notify,
    capacity: Arc<Notify>,
    connection: OnceLock<PollingConnection>,
    controls: mpsc::Sender<Incoming>,
    unreliable: mpsc::Sender<Incoming>,
    channels: watch::Sender<Channels>,
    limit: usize,
}

impl<S: Source> Peer<S> {
    fn new(source: Arc<S>, limit: usize) -> (Arc<Self>, PeerInbox) {
        let (controls, control_rx) = mpsc::channel(32);
        let (unreliable, unreliable_rx) = mpsc::channel(32);
        let (channels, channel_rx) = watch::channel(Channels::default());
        (
            Arc::new(Self {
                source,
                claimed: AtomicU8::new(0),
                close: Notify::new(),
                capacity: Default::default(),
                connection: OnceLock::new(),
                controls,
                unreliable,
                channels,
                limit,
            }),
            PeerInbox {
                controls: control_rx,
                unreliable: unreliable_rx,
                channels: channel_rx,
            },
        )
    }

    fn polling_connection(&self) -> &PollingConnection {
        self.connection.get_or_init(|| {
            let wake = self.capacity.clone();
            self.source
                .polling_domain()
                .establish(move || wake.notify_one())
        })
    }

    async fn enqueue_control(&self, incoming: Incoming) -> Result<()> {
        self.controls
            .send(incoming)
            .await
            .map_err(|_| "Peer input closed".into())
    }

    async fn attach(&self, dc: Arc<dyn DataChannel>) -> Result<()> {
        let label = dc.label().await.map_err(|e| e.to_string())?;
        let control = label == "reliable";
        let index = usize::from(control);
        let bit = 1 << index;
        let valid = matches!(label.as_str(), "reliable" | "unreliable")
            && dc.protocol().await.map_err(|e| e.to_string())? == "xrop"
            && dc.ordered().await.map_err(|e| e.to_string())? == control
            && dc.max_retransmits().await.map_err(|e| e.to_string())?
                == if control { None } else { Some(0) }
            && dc
                .max_packet_life_time()
                .await
                .map_err(|e| e.to_string())?
                .is_none();
        if !valid || self.claimed.fetch_or(bit, Ordering::SeqCst) & bit != 0 {
            return Err(format!("Invalid or duplicate channel: {label}"));
        }
        self.channels
            .send_modify(|channels| channels.connections[index] = Some(dc.clone()));
        while let Some(event) = dc.poll().await {
            match event {
                DataChannelEvent::OnOpen => {
                    self.polling_connection();
                    self.channels
                        .send_modify(|channels| channels.open[index] = true);
                }
                DataChannelEvent::OnClose => break,
                DataChannelEvent::OnError => return Err(format!("Channel error: {label}")),
                DataChannelEvent::OnMessage(message) => {
                    let received_at = self.source.now();
                    let bytes = message.data.freeze();
                    if control {
                        if message.is_string {
                            return Err("Expected binary reliable message".into());
                        }
                        if bytes.first() == Some(&9) {
                            continue;
                        }
                        if bytes.len() > MAX_CLIENT_MESSAGE {
                            return Err("Control decoding size limit".into());
                        }
                        self.enqueue_control((bytes, received_at)).await?;
                    } else if !message.is_string
                        && bytes.len() <= 13
                        && matches!(bytes.first(), Some(10 | 13))
                    {
                        let _ = self.unreliable.try_send((bytes, received_at));
                    }
                }
                _ => {}
            }
        }
        Ok(())
    }

    async fn run(&self, mut incoming: PeerInbox) -> Result<()> {
        let mut updates = self.source.updates();
        let mut retired = self.source.retired();
        let mut state: Option<(S::Catalog, ServerPeer)> = None;
        let mut first: Option<Incoming> = None;
        let mut sampling = BTreeMap::new();
        let mut established = None;
        let setup = tokio::time::sleep(Duration::from_secs(12));
        tokio::pin!(setup);
        loop {
            if retired.as_ref().is_some_and(|r| *r.borrow()) {
                return Err("Device epoch changed; reconnect".into());
            }
            let channels = incoming.channels.borrow_and_update().clone();
            let open = channels.ready();
            if open[1]
                && first.is_some()
                && state.is_none()
                && let Some((catalog, capabilities)) = self.source.catalog()
            {
                let mut peer = ServerPeer::from_catalog(capabilities, self.limit)?;
                peer.set_rate_limit(self.source.max_rate_hz())?;
                peer.set_source_clock_limit(self.source.max_source_instant());
                let (offer, at) = first.take().unwrap();
                peer.receive(Channel::Reliable, &offer, at)?;
                state = Some((catalog, peer));
            }
            let mut due = None;
            if let Some((catalog, peer)) = &mut state {
                if self.connection.get().is_some_and(PollingConnection::ending) {
                    peer.at_capacity()?;
                    sampling.clear();
                    self.source.reschedule();
                    let reliable = channels.connections[1]
                        .as_ref()
                        .ok_or("Missing reliable transport")?;
                    while let Some(send) = peer.prepare(self.source.now())? {
                        reliable
                            .send(BytesMut::from(send.bytes.as_slice()))
                            .await
                            .map_err(|e| e.to_string())?;
                        peer.submitted(send.token, true)?;
                    }
                    // The pinned transport counts bytes through SCTP acknowledgment.
                    // Its send() only queues bytes and immediate PC close drops them.
                    while reliable
                        .outstanding_bytes()
                        .await
                        .map_err(|e| e.to_string())?
                        != 0
                    {
                        tokio::time::sleep(Duration::from_millis(2)).await;
                    }
                    return Ok(());
                }
                if self.source.changed(catalog) {
                    return Err("Device capabilities changed; reconnect".into());
                }
                if !self.source.available() {
                    for id in peer.session().active.keys().copied().collect::<Vec<_>>() {
                        peer.retire(id, "Device acquisition stopped")?;
                    }
                }
                while let Some(event) = peer.poll_event() {
                    match event {
                        ServerEvent::Accepted(request) => {
                            let id = request.id;
                            let Some(sub) = peer.session().active.get(&id) else {
                                continue;
                            };
                            match self
                                .source
                                .subscribe(catalog, sub, self.polling_connection())
                            {
                                Ok(guard) => {
                                    sampling.insert(id, guard);
                                }
                                Err(reason) => {
                                    peer.retire(id, &reason)?;
                                }
                            }
                        }
                        ServerEvent::Ended { id, .. } => {
                            sampling.remove(&id);
                            self.source.reschedule();
                        }
                        ServerEvent::ScheduleUpdated(_) => self.source.reschedule(),
                        ServerEvent::Closed => return Ok(()),
                        ServerEvent::Negotiated => {}
                    }
                }
                if established.is_none() && peer.version_selected() && open == [true, true] {
                    established = Some(self.source.established());
                }
                due = peer.deadline_on(open);
                if due.is_some_and(|slot| slot <= self.source.now()) {
                    // Query transport state before sampling T3. Never await an outstanding-byte
                    // query, the source, or a control queue between timestamping and send().
                    let mut buffered = [0; 2];
                    for (i, dc) in channels.connections.iter().enumerate() {
                        if open[i] {
                            buffered[i] = dc
                                .as_ref()
                                .unwrap()
                                .outstanding_bytes()
                                .await
                                .map_err(|e| e.to_string())?;
                        }
                    }
                    let now = self.source.now();
                    if let Some(send) = peer.prepare_on(now, open)? {
                        let i = send.channel as usize - 1;
                        let is_control =
                            send.channel == Channel::Reliable && send.bytes.first() != Some(&9);
                        let fits = if send.channel == Channel::Reliable {
                            buffered[i].saturating_add(send.bytes.len()) <= 1_048_576
                        } else {
                            tracking_fits(buffered[i], send.bytes.len(), self.limit)
                        };
                        if !fits && is_control {
                            return Err("Control backpressure limit".into());
                        }
                        if fits {
                            let dc = channels.connections[i].as_ref().unwrap();
                            let data = BytesMut::from(send.bytes.as_slice());
                            timeout(Duration::from_secs(2), dc.send(data))
                                .await
                                .map_err(|_| "Data channel send timed out")?
                                .map_err(|e| e.to_string())?;
                        }
                        peer.submitted_at(send.token, fits, self.source.now())?;
                        // Service reliable input between publications even under sustained load.
                    }
                    if peer.is_closed() {
                        return Ok(());
                    }
                    due = peer.deadline_on(open);
                }
            }
            let wait =
                Duration::from_nanos(due.unwrap_or(u64::MAX).saturating_sub(self.source.now()));
            tokio::select! {
                biased;
                _ = self.capacity.notified() => {}
                _ = &mut setup, if established.is_none() => return Err("Protocol setup timed out".into()),
                _ = async {
                    match &mut retired {
                        Some(receiver) => { let _ = receiver.changed().await; }
                        None => std::future::pending::<()>().await,
                    }
                } => return Err("Device epoch changed; reconnect".into()),
                changed = incoming.channels.changed() => { changed.map_err(|_| "Channels closed")?; }
                event = incoming.controls.recv() => {
                    let (bytes, at) = event.ok_or("Control input closed")?;
                    if let Some((catalog, peer)) = &mut state {
                        peer.receive_admitted_at(Channel::Reliable, &bytes, at, self.source.now(), |r| {
                            if !self.source.available() { return Err("Device acquisition stopped".into()); }
                            self.source.admit(catalog, r)?;
                            Ok(self.source.now())
                        })?;
                    } else {
                        if first.is_some() || bytes.first() != Some(&1) { return Err("Version offer must be first".into()); }
                        first = Some((bytes, at));
                    }
                }
                event = incoming.unreliable.recv() => {
                    let (bytes, at) = event.ok_or("Unreliable input closed")?;
                    if let Some((_, peer)) = &mut state { peer.receive(Channel::Unreliable, &bytes, at)?; }
                }
                changed = updates.changed() => { changed.map_err(|_| "Source closed")?; }
                _ = wait_for_due(wait), if due.is_some() => {}
            }
        }
    }
}

// A zero-duration Tokio timer still waits for its wheel tick. Already-due streams
// must compete in the current select poll so one peer can drain several ready groups.
async fn wait_for_due(wait: Duration) {
    if !wait.is_zero() {
        tokio::time::sleep(wait).await;
    }
}

fn tracking_fits(buffered: usize, packet: usize, limit: usize) -> bool {
    packet <= limit && (buffered == 0 || buffered.saturating_add(packet) <= 16_384)
}

struct Handler<S> {
    peer: Arc<Peer<S>>,
    gathered: Arc<Notify>,
}

#[async_trait::async_trait]
impl<S: Source> PeerConnectionEventHandler for Handler<S> {
    async fn on_ice_gathering_state_change(&self, state: RTCIceGatheringState) {
        if state == RTCIceGatheringState::Complete {
            self.gathered.notify_one();
        }
    }
    async fn on_connection_state_change(&self, state: RTCPeerConnectionState) {
        if state == RTCPeerConnectionState::Connected {
            self.peer.polling_connection();
        }
        if matches!(
            state,
            RTCPeerConnectionState::Failed
                | RTCPeerConnectionState::Closed
                | RTCPeerConnectionState::Disconnected
        ) {
            self.peer.close.notify_one();
        }
    }
    async fn on_data_channel(&self, dc: Arc<dyn DataChannel>) {
        let peer = self.peer.clone();
        tokio::spawn(async move {
            if let Err(error) = peer.attach(dc).await {
                log::warn!("Data channel failed: {error}");
            }
            peer.close.notify_one();
        });
    }
}

#[derive(Debug)]
pub enum OfferError {
    Invalid(String),
    Unavailable(String),
    Transport(String),
}

/// Negotiate ICE, then serve one peer until disconnect, source retirement or shutdown.
/// Dropping the peer task releases the permit and each source guard.
pub async fn answer<S: Source>(
    source: Arc<S>,
    offer: RTCSessionDescription,
    mut shutdown: watch::Receiver<bool>,
    permit: OwnedSemaphorePermit,
    packet_limit: u32,
) -> std::result::Result<RTCSessionDescription, OfferError> {
    if offer.sdp_type != RTCSdpType::Offer {
        return Err(OfferError::Invalid("Expected an SDP offer".into()));
    }
    if *shutdown.borrow() {
        return Err(OfferError::Unavailable("Server shutting down".into()));
    }
    let limit = negotiated_limit(&offer, packet_limit).map_err(OfferError::Invalid)?;
    let (peer, incoming) = Peer::new(source, limit);
    let gathered = Arc::new(Notify::new());
    let settings = SettingEngineBuilder::new()
        .with_sctp_max_message_size(SctpMaxMessageSize::Bounded(packet_limit))
        .build();
    let pc = Arc::new(
        PeerConnectionBuilder::new()
            .with_setting_engine(settings)
            .with_handler(Arc::new(Handler {
                peer: peer.clone(),
                gathered: gathered.clone(),
            }))
            .with_udp_addrs(vec!["0.0.0.0:0"])
            .build()
            .await
            .map_err(|e| OfferError::Transport(e.to_string()))?,
    );
    let live_pc = pc.clone();
    let live_peer = peer.clone();
    let mut stopping = shutdown.clone();
    tokio::spawn(async move {
        let _permit = permit;
        tokio::select! {
            _ = live_peer.close.notified() => {}
            result = live_peer.run(incoming) => { if let Err(error) = result { log::warn!("Peer ended: {error}"); } }
            _ = stopping.wait_for(|v| *v) => {}
        }
        let _ = live_pc.close().await;
        if let Some(connection) = live_peer.connection.get() {
            connection.closed();
        }
    });
    let negotiation = async {
        pc.set_remote_description(offer).await?;
        let answer = pc.create_answer(None).await?;
        pc.set_local_description(answer).await?;
        gathered.notified().await;
        pc.local_description()
            .await
            .ok_or(rtc_api::error::Error::ErrConnectionClosed)
    };
    let result = tokio::select! {
        outcome = timeout(Duration::from_secs(8), negotiation) => match outcome {
            Ok(result) => result.map_err(|e| OfferError::Invalid(e.to_string())),
            Err(_) => Err(OfferError::Invalid("ICE gathering timed out".into())),
        },
        _ = shutdown.wait_for(|v| *v) => Err(OfferError::Unavailable("Server shutting down".into())),
    };
    if result.is_err() {
        peer.close.notify_one();
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    struct WaitingSource(watch::Sender<()>, PollingDomain);
    impl Source for WaitingSource {
        type Catalog = ();
        type Update = ();
        fn now(&self) -> u64 {
            0
        }
        fn updates(&self) -> watch::Receiver<()> {
            self.0.subscribe()
        }
        fn catalog(&self) -> Option<((), Arc<Capabilities>)> {
            None
        }
        fn polling_domain(&self) -> &PollingDomain {
            &self.1
        }
        fn subscribe(
            &self,
            _: &mut (),
            _: &Subscription,
            _: &PollingConnection,
        ) -> Result<Box<dyn Send>> {
            unreachable!()
        }
    }

    #[tokio::test(start_paused = true)]
    async fn due_work_is_ready_in_the_same_poll_as_control() {
        let start = tokio::time::Instant::now();
        tokio::select! {
            biased;
            _ = wait_for_due(Duration::ZERO) => {}
            _ = std::future::ready(()) => panic!("Scheduled a timer for already-due work"),
        }
        assert_eq!(tokio::time::Instant::now(), start);
    }

    #[test]
    fn backpressure_counts_the_new_packet_without_overflow() {
        let limit = 262_144;
        assert!(tracking_fits(16_384 - 20, 20, limit));
        assert!(!tracking_fits(16_384 - 19, 20, limit));
        assert!(!tracking_fits(usize::MAX, 20, limit));
        assert!(tracking_fits(0, limit, limit));
        assert!(!tracking_fits(1, limit, limit));
        assert!(!tracking_fits(0, limit + 1, limit));
        assert_eq!(Channels::default().ready(), [false, false]);
    }

    #[tokio::test]
    async fn reliable_ingress_preserves_order_and_waits_independently_of_clock_floods() {
        use std::{
            future::Future,
            task::{Context, Poll, Waker},
        };
        let (peer, mut inbox) = Peer::new(
            Arc::new(WaitingSource(watch::channel(()).0, Default::default())),
            65_535,
        );
        for _ in 0..1024 {
            let _ = peer
                .unreliable
                .try_send((Bytes::from_static(&[10, 1, 0, 0, 0]), 0));
        }
        assert_eq!(inbox.unreliable.len(), 32);
        for n in 0..32 {
            peer.enqueue_control((Bytes::from(vec![n]), 0))
                .await
                .unwrap();
        }
        let mut full = std::pin::pin!(peer.enqueue_control((Bytes::from_static(&[32]), 0)));
        assert!(matches!(
            full.as_mut().poll(&mut Context::from_waker(Waker::noop())),
            Poll::Pending
        ));
        assert_eq!(inbox.controls.recv().await.unwrap().0.as_ref(), &[0]);
        full.await.unwrap();
        for n in 1..=32 {
            assert_eq!(inbox.controls.recv().await.unwrap().0.as_ref(), &[n]);
        }
        assert_eq!(inbox.unreliable.len(), 32);
        peer.enqueue_control((Bytes::from_static(&[255]), 0))
            .await
            .unwrap();
        assert_eq!(
            peer.run(inbox).await.unwrap_err(),
            "Version offer must be first"
        );
    }

    #[tokio::test(start_paused = true)]
    async fn setup_deadline_and_cancellation_release_ingress() {
        use std::{
            future::Future,
            task::{Context, Poll, Waker},
        };
        let (peer, inbox) = Peer::new(
            Arc::new(WaitingSource(watch::channel(()).0, Default::default())),
            65_535,
        );
        for _ in 0..1024 {
            let _ = peer
                .unreliable
                .try_send((Bytes::from_static(&[10, 1, 0, 0, 0]), 0));
        }
        let mut run = std::pin::pin!(peer.run(inbox));
        assert!(matches!(
            run.as_mut().poll(&mut Context::from_waker(Waker::noop())),
            Poll::Pending
        ));
        tokio::time::advance(Duration::from_secs(12)).await;
        assert_eq!(run.await.unwrap_err(), "Protocol setup timed out");
        let (peer, inbox) = Peer::new(
            Arc::new(WaitingSource(watch::channel(()).0, Default::default())),
            65_535,
        );
        for _ in 0..32 {
            peer.enqueue_control((Bytes::new(), 0)).await.unwrap();
        }
        let mut full = std::pin::pin!(peer.enqueue_control((Bytes::new(), 0)));
        assert!(matches!(
            full.as_mut().poll(&mut Context::from_waker(Waker::noop())),
            Poll::Pending
        ));
        drop(inbox);
        assert_eq!(full.await.unwrap_err(), "Peer input closed");
    }
}
