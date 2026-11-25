//! Downstream black-box test for PRO-0002 channels and PRO-0024 admission limits.
#![cfg(all(feature = "webrtc", not(target_arch = "wasm32")))]
use rtc::{
    data_channel::{DataChannel, DataChannelEvent, RTCDataChannelInit},
    peer_connection::{
        PeerConnection, PeerConnectionBuilder, PeerConnectionEventHandler, RTCIceGatheringState,
        SettingEngineBuilder,
    },
};
use std::{
    sync::{
        Arc, Mutex,
        atomic::{AtomicU64, Ordering},
    },
    time::Duration,
};
use teleoperator_server::{
    self as protocol, Capabilities, Descriptor, Message, Request, SampleBinding, Subscription,
    transport::{SctpMaxMessageSize, webrtc as rtc},
    webrtc::{Source, answer},
};
use tokio::sync::{Notify, Semaphore, watch};

struct Sensor {
    now: AtomicU64,
    polling: Arc<Mutex<protocol::PollingLoop>>,
    domain: protocol::PollingDomain,
    wake: watch::Sender<()>,
}
impl Source for Sensor {
    type Catalog = ();
    type Update = ();
    fn now(&self) -> u64 {
        self.now.load(Ordering::SeqCst)
    }
    fn updates(&self) -> watch::Receiver<()> {
        self.wake.subscribe()
    }
    fn catalog(&self) -> Option<((), Arc<Capabilities>)> {
        Some((
            (),
            Arc::new(Capabilities {
                groups: vec![60.0],
                skeletons: vec![],
                descriptors: vec![Descriptor {
                    id: "pose".into(),
                    kind: 10,
                    formats: vec![10],
                    spaces: vec![2],
                    ..Default::default()
                }],
            }),
        ))
    }
    fn polling_domain(&self) -> &protocol::PollingDomain {
        &self.domain
    }
    fn subscribe(
        &self,
        _: &mut (),
        sub: &Subscription,
        connection: &protocol::PollingConnection,
    ) -> protocol::Result<Box<dyn Send>> {
        let key = sub.request.id as u64;
        self.polling.lock().unwrap().insert(key, sub, connection);
        Ok(Box::new(Lease {
            key,
            polling: self.polling.clone(),
        }))
    }
}

struct Lease {
    key: u64,
    polling: Arc<Mutex<protocol::PollingLoop>>,
}
impl Drop for Lease {
    fn drop(&mut self) {
        self.polling.lock().unwrap().remove(self.key);
    }
}

struct Gather(Arc<Notify>);
#[async_trait::async_trait]
impl PeerConnectionEventHandler for Gather {
    async fn on_ice_gathering_state_change(&self, state: RTCIceGatheringState) {
        if state == RTCIceGatheringState::Complete {
            self.0.notify_one();
        }
    }
}

async fn message(dc: &Arc<dyn DataChannel>) -> Vec<u8> {
    loop {
        match dc.poll().await.expect("channel closed") {
            DataChannelEvent::OnMessage(msg) => return msg.data.to_vec(),
            DataChannelEvent::OnClose | DataChannelEvent::OnError => panic!("channel closed"),
            _ => {}
        }
    }
}

#[tokio::test]
async fn negotiated_limit_scheduled_handoff_and_reliable_capacity_close() {
    let exchange = async {
        let gather = Arc::new(Notify::new());
        let settings = SettingEngineBuilder::new()
            .with_sctp_max_message_size(SctpMaxMessageSize::Bounded(8192))
            .build();
        let client = PeerConnectionBuilder::new()
            .with_setting_engine(settings)
            .with_udp_addrs(vec!["0.0.0.0:0"])
            .with_handler(Arc::new(Gather(gather.clone())))
            .build()
            .await
            .unwrap();
        let control = client
            .create_data_channel(
                "reliable",
                Some(RTCDataChannelInit {
                    ordered: true,
                    protocol: "xrop".into(),
                    ..Default::default()
                }),
            )
            .await
            .unwrap();
        let data = client
            .create_data_channel(
                "unreliable",
                Some(RTCDataChannelInit {
                    ordered: false,
                    max_retransmits: Some(0),
                    protocol: "xrop".into(),
                    ..Default::default()
                }),
            )
            .await
            .unwrap();
        client
            .set_local_description(client.create_offer(None).await.unwrap())
            .await
            .unwrap();
        gather.notified().await;
        let offer = client.local_description().await.unwrap();
        let slots = Arc::new(Semaphore::new(1));
        let (_stop, shutdown) = watch::channel(false);
        let source = Arc::new(Sensor {
            now: AtomicU64::new(100_000_000),
            polling: Default::default(),
            domain: Default::default(),
            wake: watch::channel(()).0,
        });
        let response = answer(
            source.clone(),
            offer,
            shutdown,
            slots.clone().acquire_owned().await.unwrap(),
            1_048_576,
        )
        .await
        .unwrap();
        client.set_remote_description(response).await.unwrap();
        for dc in [&control, &data] {
            assert!(matches!(dc.poll().await, Some(DataChannelEvent::OnOpen)));
        }
        control
            .send(protocol::encode(&Message::Offer(vec![1])).as_slice().into())
            .await
            .unwrap();
        assert_eq!(message(&control).await, [2, 1, 0]);
        let Message::Capabilities(caps) =
            protocol::decode_server(&message(&control).await).unwrap()
        else {
            panic!("missing catalog")
        };
        let binding = SampleBinding {
            descriptor: 0,
            format: 10,
            space: 2,
        };
        let mut request = Request {
            id: 19,
            group: 0,
            channel: 1,
            interval: 20_000_000,
            phase: 5_000_000,
            prediction_offset: 30_000_000,
            sequence_number_format: None,
            bundles: vec![vec![binding.clone(); 300]],
        };
        // The request itself fits the remote cap; its worst-case publication does not.
        control
            .send(
                protocol::encode(&Message::Subscribe(request.clone()))
                    .as_slice()
                    .into(),
            )
            .await
            .unwrap();
        let result = protocol::decode_server(&message(&control).await).unwrap();
        assert!(
            matches!(result, Message::Rejected { id: 19, reason: Some(reason) } if reason.contains("transport limit"))
        );
        request.bundles = vec![vec![binding]];
        control
            .send(
                protocol::encode(&Message::Subscribe(request.clone()))
                    .as_slice()
                    .into(),
            )
            .await
            .unwrap();
        assert_eq!(
            protocol::decode_server(&message(&control).await).unwrap(),
            Message::Accepted { id: 19 }
        );
        {
            let mut polling = source.polling.lock().unwrap();
            let mut plan = polling.plan();
            assert_eq!(plan.wake(), Some(104_000_000));
            let protocol::PollStep::Query(query) = polling.next(&mut plan, 104_500_000) else {
                panic!("query missing")
            };
            assert_eq!((query.slot, query.target), (105_000_000, 135_000_000));
            let pose = protocol::Value::Numbers(vec![1., 2., 3., 0., 0., 0., 1.]);
            let bundles =
                vec![protocol::encode_bundle(&caps, &request.bundles[0], &[pose]).unwrap()];
            source.now.store(104_700_000, Ordering::SeqCst);
            polling.complete(
                query,
                Ok(protocol::EncodedAcquisition {
                    number: 1,
                    acquired_at: 104_600_000,
                    predicted_for: None,
                    bundles,
                }),
                source.now(),
            );
            source.wake.send_replace(());
        }
        let p = protocol::decode_publication(&message(&data).await, &caps, &request).unwrap();
        assert_eq!((p.acquired_at, p.predicted_for), (104_600_000, None));
        assert_eq!(
            p.bundles[0].as_ref().unwrap()[0],
            protocol::Value::Numbers(vec![1., 2., 3., 0., 0., 0., 1.])
        );
        // The clock is still before the first slot: the completed query was
        // submitted as soon as it was ready. Force a sustained sequence of late wakes.
        for n in 1..=8 {
            let mut polling = source.polling.lock().unwrap();
            let mut plan = polling.plan();
            let late = 105_000_000 + n * request.interval + 1;
            source.now.store(late, Ordering::SeqCst);
            assert!(matches!(
                polling.next(&mut plan, late),
                protocol::PollStep::Skipped
            ));
        }
        assert_eq!(
            protocol::decode_server(&message(&control).await).unwrap(),
            Message::AtCapacity
        );
        let _released = slots.acquire().await.unwrap();
        assert!(source.polling.lock().unwrap().plan().wake().is_none());
        client.close().await.unwrap();
    };
    tokio::time::timeout(Duration::from_secs(15), exchange)
        .await
        .unwrap();
}
