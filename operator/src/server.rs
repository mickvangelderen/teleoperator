use crate::{
    protocol::{self, Capabilities, Request, Subscription},
    publication::Catalog,
    tracking::{Group, Hub},
};
use axum::{
    Json, Router,
    extract::{DefaultBodyLimit, State},
    http::{HeaderMap, StatusCode},
    routing::{get, post},
};
use std::{
    sync::{Arc, atomic::Ordering},
    time::Duration,
};
use teleoperator_server::webrtc::{OfferError, RTCSessionDescription, Source, answer};
use tokio::{
    net::TcpListener,
    sync::{Semaphore, watch},
    time::timeout,
};

struct QuestSource(Arc<Hub>);
impl Source for QuestSource {
    type Catalog = Catalog;
    type Update = ();
    fn now(&self) -> u64 {
        self.0.now() as u64
    }
    fn updates(&self) -> watch::Receiver<()> {
        self.0.updates.subscribe()
    }
    fn catalog(&self) -> Option<(Catalog, Arc<Capabilities>)> {
        self.0.initialized.load(Ordering::SeqCst).then(|| {
            let catalog = Catalog::snapshot(&self.0);
            let caps = catalog.capabilities.clone();
            (catalog, caps)
        })
    }
    fn changed(&self, catalog: &mut Catalog) -> bool {
        catalog.changed(&self.0)
    }
    fn available(&self) -> bool {
        self.0.available.load(Ordering::SeqCst)
    }
    fn polling_domain(&self) -> &protocol::PollingDomain {
        &self.0.polling_domain
    }
    fn reschedule(&self) {
        self.0.reschedule();
    }
    fn max_source_instant(&self) -> u64 {
        i64::MAX as u64
    }
    fn admit(&self, catalog: &mut Catalog, request: &Request) -> protocol::Result<()> {
        if let Some(sample) =
            Group::from_index(request.group).and_then(|group| self.0.admission_sample(group))
        {
            catalog.refresh_skeleton(&self.0, &sample);
            catalog.encode_acquisition(request, &sample)?;
        }
        Ok(())
    }
    fn subscribe(
        &self,
        catalog: &mut Catalog,
        sub: &Subscription,
        connection: &protocol::PollingConnection,
    ) -> protocol::Result<Box<dyn Send>> {
        Ok(Box::new(self.0.subscribe(sub, catalog, connection)))
    }
}
struct Server {
    slots: Arc<Semaphore>,
    shutdown: watch::Receiver<bool>,
    hub: Arc<Hub>,
}

type HttpError = (StatusCode, String);

async fn offer(
    State(server): State<Arc<Server>>,
    headers: HeaderMap,
    Json(offer): Json<RTCSessionDescription>,
) -> Result<Json<RTCSessionDescription>, HttpError> {
    // Browser access goes through the Viewer proxy; reject direct cross-origin requests.
    if headers.contains_key("origin") {
        return Err((
            StatusCode::FORBIDDEN,
            "Use the Viewer signaling proxy".into(),
        ));
    }
    if offer.sdp_type != teleoperator_server::transport::webrtc::peer_connection::RTCSdpType::Offer
    {
        return Err((StatusCode::BAD_REQUEST, "Expected an SDP offer".into()));
    }
    let permit = server.slots.clone().try_acquire_owned().map_err(|_| {
        (
            StatusCode::SERVICE_UNAVAILABLE,
            "All four peer slots are in use".into(),
        )
    })?;
    answer(
        Arc::new(QuestSource(server.hub.clone())),
        offer,
        server.shutdown.clone(),
        permit,
        protocol::MAX_SERVER_MESSAGE as u32,
    )
    .await
    .map(Json)
    .map_err(|error| match error {
        OfferError::Invalid(e) => (StatusCode::BAD_REQUEST, e),
        OfferError::Transport(e) => (StatusCode::INTERNAL_SERVER_ERROR, e),
        OfferError::Unavailable(e) => (StatusCode::SERVICE_UNAVAILABLE, e),
    })
}

pub async fn serve(
    listener: TcpListener,
    shutdown: watch::Receiver<bool>,
    hub: Arc<Hub>,
) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    let server = Arc::new(Server {
        hub,
        slots: Arc::new(Semaphore::new(4)),
        shutdown: shutdown.clone(),
    });
    let router = Router::new().route("/health", get(|State(server): State<Arc<Server>>| async move { Json(serde_json::json!({"application": "XR Operator", "tracking": server.hub.available.load(Ordering::SeqCst), "source": server.hub.source, "prediction": "subscription_schedule"})) }))
        .route("/offer", post(offer)).layer(DefaultBodyLimit::max(65_536))
        .layer(tower_http::timeout::TimeoutLayer::with_status_code(StatusCode::REQUEST_TIMEOUT, Duration::from_secs(10)))
        .with_state(server.clone());
    log::info!("WebRTC signaling listening on {}", listener.local_addr()?);
    let mut shutdown = shutdown;
    axum::serve(listener, router)
        .with_graceful_shutdown(async move {
            let _ = shutdown.wait_for(|stopped| *stopped).await;
        })
        .await?;
    // Wait for peer close tasks before Android tears down the runtime.
    let _ = timeout(Duration::from_secs(3), server.slots.acquire_many(4)).await;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::protocol::{Message, Session};
    use teleoperator_server::transport::{SctpMaxMessageSize, webrtc};
    use tokio::sync::Notify;
    use webrtc::data_channel::{DataChannel, DataChannelEvent};
    use webrtc::peer_connection::{
        PeerConnection, PeerConnectionBuilder, PeerConnectionEventHandler, RTCIceGatheringState,
        SettingEngineBuilder,
    };
    struct GatherHandler(Arc<Notify>);

    #[async_trait::async_trait]
    impl PeerConnectionEventHandler for GatherHandler {
        async fn on_ice_gathering_state_change(&self, state: RTCIceGatheringState) {
            if state == RTCIceGatheringState::Complete {
                self.0.notify_one();
            }
        }
    }

    async fn receive(dc: &Arc<dyn DataChannel>) -> bytes::Bytes {
        loop {
            match dc.poll().await.expect("Data channel closed") {
                DataChannelEvent::OnMessage(message) => {
                    assert!(!message.is_string);
                    return message.data.freeze();
                }
                DataChannelEvent::OnClose | DataChannelEvent::OnError => {
                    panic!("Data channel failed before receiving a message");
                }
                _ => {}
            }
        }
    }

    async fn connect(server: Arc<Server>) -> (impl PeerConnection, Vec<Arc<dyn DataChannel>>) {
        use webrtc::data_channel::RTCDataChannelInit;
        // This test peer accepts larger messages, like the browser.
        let settings = SettingEngineBuilder::new()
            .with_sctp_max_message_size(SctpMaxMessageSize::Bounded(262_144))
            .build();
        let gathered = Arc::new(Notify::new());
        let client = PeerConnectionBuilder::new()
            .with_setting_engine(settings)
            .with_handler(Arc::new(GatherHandler(gathered.clone())))
            .with_udp_addrs(vec!["0.0.0.0:0"])
            .build()
            .await
            .unwrap();
        let mut channels = Vec::new();
        for control in [true, false] {
            let dc = client
                .create_data_channel(
                    if control { "reliable" } else { "unreliable" },
                    Some(RTCDataChannelInit {
                        protocol: "xrop".into(),
                        ordered: control,
                        max_retransmits: if control { None } else { Some(0) },
                        ..Default::default()
                    }),
                )
                .await
                .unwrap();
            channels.push(dc);
        }
        client
            .set_local_description(client.create_offer(None).await.unwrap())
            .await
            .unwrap();
        gathered.notified().await;
        let description = client.local_description().await.unwrap();
        let Json(answer) = offer(State(server), HeaderMap::new(), Json(description))
            .await
            .unwrap();
        client.set_remote_description(answer).await.unwrap();
        for dc in &channels {
            assert!(matches!(dc.poll().await, Some(DataChannelEvent::OnOpen)));
        }
        (client, channels)
    }

    #[tokio::test]
    async fn capabilities_above_64k_arrive_as_one_webrtc_message() {
        let hub = Hub::new("test");
        hub.initialized.store(true, Ordering::SeqCst);
        hub.body_supported.store(true, Ordering::SeqCst);
        let mut skeleton = (*crate::body::synthetic_skeleton()).clone();
        for joint in &mut skeleton.joints {
            joint.name = "joint".repeat(32);
        }
        *hub.skeleton.lock().unwrap() = Some(Arc::new(skeleton));
        let expected =
            protocol::encode(&Message::Capabilities(Catalog::snapshot(&hub).capabilities));
        assert!(expected.len() > 65_536 && expected.len() < 262_144);
        let (stop, shutdown) = watch::channel(false);
        let server = Arc::new(Server {
            slots: Arc::new(Semaphore::new(4)),
            shutdown,
            hub,
        });
        let exchange = async {
            let (client, channels) = connect(server.clone()).await;
            let reliable = &channels[0];
            let unreliable = &channels[1];
            reliable
                .send(protocol::encode(&Message::Offer(vec![1])).as_slice().into())
                .await
                .unwrap();
            assert_eq!(receive(reliable).await.as_ref(), &[2, 1, 0]);
            assert_eq!(receive(reliable).await.as_ref(), expected);
            unreliable
                .send(bytes::BytesMut::from(&[10, 1, 0, 0, 0][..]))
                .await
                .unwrap();
            let response = receive(unreliable).await;
            assert_eq!(response.len(), 21);
            assert_eq!(&response[..5], &[11, 1, 0, 0, 0]);
            client.close().await.unwrap();
        };
        let result = timeout(Duration::from_secs(15), exchange).await;
        let _ = stop.send(true);
        result.unwrap();
    }

    // PRO-0005 and PRO-0028 require independent connection histories and complete
    // snapshots. Each peer uses the same subscription id and a different channel.
    #[tokio::test]
    async fn two_peers_receive_all_70_synthetic_joints() {
        let hub = Hub::new("synthetic");
        let (stop, shutdown) = watch::channel(false);
        let acquisition = tokio::spawn(crate::tracking::synthetic(hub.clone(), shutdown.clone()));
        let server = Arc::new(Server {
            hub,
            slots: Arc::new(Semaphore::new(4)),
            shutdown,
        });
        let sample = |delivery: u8| {
            let server = server.clone();
            async move {
                let (client, channels) = connect(server).await;
                let reliable = &channels[0];
                reliable
                    .send(protocol::encode(&Message::Offer(vec![1])).as_slice().into())
                    .await
                    .unwrap();
                assert_eq!(receive(reliable).await.as_ref(), &[2, 1, 0]);
                let Message::Capabilities(caps) =
                    protocol::decode_server(&receive(reliable).await).unwrap()
                else {
                    panic!("Missing catalog");
                };
                let joints = &caps.skeletons[0];
                assert_eq!(joints.len(), 70);
                let request = Request {
                    id: 7,
                    group: caps.descriptors[joints[0].pose_sample as usize].group,
                    channel: delivery,
                    interval: 16_666_667,
                    phase: 0,
                    prediction_offset: 3_000_001,
                    sequence_number_format: Some(protocol::SequenceNumberFormat::U32),
                    bundles: vec![
                        joints
                            .iter()
                            .map(|j| protocol::SampleBinding {
                                descriptor: j.pose_sample,
                                format: 10,
                                space: caps.descriptors[j.pose_sample as usize].spaces[0],
                            })
                            .collect(),
                    ],
                };
                reliable
                    .send(
                        protocol::encode(&Message::Subscribe(request.clone()))
                            .as_slice()
                            .into(),
                    )
                    .await
                    .unwrap();
                assert_eq!(
                    protocol::decode_server(&receive(reliable).await).unwrap(),
                    Message::Accepted { id: 7 }
                );
                let dc = &channels[usize::from(delivery == 1)];
                for sequence in 0..3 {
                    let p =
                        protocol::decode_publication(&receive(dc).await, &caps, &request).unwrap();
                    assert_eq!(p.sequence, Some(sequence));
                    let target = p.predicted_for.unwrap();
                    assert_eq!(
                        (target - request.prediction_offset) % request.interval,
                        request.phase
                    );
                    let poses = p.bundles[0].as_ref().unwrap();
                    assert_eq!(poses.len(), 70);
                    assert!(
                        poses
                            .iter()
                            .all(|v| matches!(v, protocol::Value::Numbers(p) if p.len() == 7))
                    );
                }
                client.close().await.unwrap();
            }
        };
        let result = timeout(Duration::from_secs(15), async {
            tokio::join!(sample(1), sample(2));
        })
        .await;
        stop.send(true).unwrap();
        acquisition.await.unwrap();
        result.unwrap();
    }

    #[test]
    fn source_admission_waits_initially_and_rejects_malformed_replacement_atomically() {
        use crate::{
            inputs,
            protocol::{Request, SampleBinding},
            tracking::Pose,
        };
        let hub = Hub::new("test");
        hub.initialized.store(true, Ordering::SeqCst);
        hub.set_available(true);
        let peer = QuestSource(hub.clone());
        let mut catalog = Catalog::snapshot(&hub);
        let mut session = Session::new(catalog.capabilities.clone());
        session.handle(Message::Offer(vec![1]), 0).unwrap();
        let head = Request {
            id: 1,
            group: 0,
            channel: 1,
            interval: 5_000_000,
            phase: 0,
            prediction_offset: 0,
            sequence_number_format: None,
            bundles: vec![vec![SampleBinding {
                descriptor: 0,
                format: 10,
                space: 2,
            }]],
        };
        let submit = |peer: &QuestSource, c: &mut Catalog, s: &mut Session, r: Request| {
            s.handle_with_source(
                protocol::decode_client(&protocol::encode(&Message::Subscribe(r))).unwrap(),
                peer.now(),
                |request| peer.admit(c, request),
            )
            .unwrap()
        };
        assert!(
            matches!(
                submit(&peer, &mut catalog, &mut session, head.clone())[0],
                Message::Accepted { .. }
            ),
            "No acquisition yet waits for actual data"
        );
        let poses = std::array::from_fn(|_| Pose::default());
        let mut inputs: Vec<_> = inputs::definitions()
            .iter()
            .map(|d| inputs::Input::inactive(d.kind))
            .collect();
        hub.acquire(Group::Poses, &poses, &inputs, None, 100, None);
        hub.acquire(Group::Inputs, &poses, &inputs, None, 100, None);
        let active = catalog
            .capabilities
            .descriptors
            .iter()
            .position(|d| d.id == "/user/hand/left/input/x/click/active")
            .unwrap() as u32;
        let status = Request {
            id: 2,
            group: Group::Inputs as u32,
            bundles: vec![vec![SampleBinding {
                descriptor: active,
                format: 1,
                space: 0,
            }]],
            ..head.clone()
        };
        assert!(matches!(
            submit(&peer, &mut catalog, &mut session, status.clone())[0],
            Message::Accepted { .. }
        ));
        // A malformed action variant invalidates its status as well as the original value.
        let action = inputs::definitions()
            .iter()
            .position(|d| d.source == "left" && d.id == "primary/click")
            .unwrap();
        inputs[action].value = inputs::Value::Scalar(0.5);
        inputs[action].active = true;
        hub.acquire(Group::Inputs, &poses, &inputs, None, 101, None);
        let replacement = Request {
            id: 1,
            ..status.clone()
        };
        assert!(matches!(
            submit(&peer, &mut catalog, &mut session, replacement)[0],
            Message::Rejected { .. }
        ));
        assert_eq!(session.active[&1].request, head);
        let sample = hub.latest(Group::Inputs).unwrap();
        assert!(
            catalog
                .publication(&session.active[&1].request, &sample, 101)
                .is_ok()
        );
        let failed: Vec<_> = session
            .active
            .values()
            .filter(|s| catalog.publication(&s.request, &sample, 101).is_err())
            .map(|s| s.request.id)
            .collect();
        assert_eq!(failed, [2]);
        for id in failed {
            session.end(id, "Selected source contract failed");
        }
        assert!(session.active.contains_key(&1));
        assert!(!session.active.contains_key(&2));
        // Missing action slots reject without losing an existing useful head selection.
        hub.acquire(Group::Inputs, &poses, &[], None, 102, None);
        assert!(matches!(
            submit(
                &peer,
                &mut catalog,
                &mut session,
                Request { id: 1, ..status }
            )[0],
            Message::Rejected { .. }
        ));
        assert_eq!(session.active[&1].request, head);
    }
}
