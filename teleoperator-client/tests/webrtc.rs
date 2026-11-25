//! PRO-0005 capacity recovery over the native client's complete RTC transport.
#![cfg(all(feature = "webrtc", not(target_arch = "wasm32")))]

use rtc::{
    data_channel::{DataChannel, DataChannelEvent},
    peer_connection::{
        PeerConnection, PeerConnectionBuilder, PeerConnectionEventHandler, RTCIceGatheringState,
    },
};
use std::{sync::Arc, time::Duration};
use teleoperator_client::{
    ClientEvent, ClientSession, Phase,
    core::{Capabilities, Message, encode, transport::webrtc as rtc},
    webrtc::ClientPeer,
};
use tokio::{
    sync::{Notify, mpsc},
    time::{Instant, timeout},
};

struct Answerer {
    gathered: Notify,
    channels: mpsc::Sender<Arc<dyn DataChannel>>,
}

#[async_trait::async_trait]
impl PeerConnectionEventHandler for Answerer {
    async fn on_ice_gathering_state_change(&self, state: RTCIceGatheringState) {
        if state == RTCIceGatheringState::Complete {
            self.gathered.notify_one();
        }
    }

    async fn on_data_channel(&self, channel: Arc<dyn DataChannel>) {
        self.channels.send(channel).await.unwrap();
    }
}

#[tokio::test]
async fn capacity_notice_wins_over_unordered_channel_close_and_backs_off() {
    timeout(Duration::from_secs(15), async {
        let origin = Instant::now();
        let (mut client, offer) =
            ClientPeer::offer(65_536, Arc::new(move || origin.elapsed().as_nanos() as u64))
                .await
                .unwrap();
        let (channels, mut accepted) = mpsc::channel(2);
        let handler = Arc::new(Answerer {
            gathered: Notify::new(),
            channels,
        });
        let server = PeerConnectionBuilder::new()
            .with_udp_addrs(vec!["0.0.0.0:0"])
            .with_handler(handler.clone())
            .build()
            .await
            .unwrap();
        server.set_remote_description(offer).await.unwrap();
        server
            .set_local_description(server.create_answer(None).await.unwrap())
            .await
            .unwrap();
        handler.gathered.notified().await;
        client
            .accept_answer(server.local_description().await.unwrap())
            .await
            .unwrap();

        let (keep_open, commands) = mpsc::channel(1);
        let (events, mut received) = mpsc::channel(8);
        let driver = tokio::spawn(async move {
            let mut session = ClientSession::default();
            let result = client.run(&mut session, commands, events).await;
            (result, session)
        });
        let sent = {
            let first = accepted.recv().await.unwrap();
            let second = accepted.recv().await.unwrap();
            let (control, tracking) = if first.label().await.unwrap() == "reliable" {
                (first, second)
            } else {
                (second, first)
            };
            loop {
                match control.poll().await.unwrap() {
                    DataChannelEvent::OnMessage(message) => {
                        assert_eq!(message.data.as_ref(), encode(&Message::Offer(vec![1])));
                        break;
                    }
                    DataChannelEvent::OnOpen => {}
                    event => panic!("Unexpected control channel event {event:?}"),
                }
            }
            for msg in [
                Message::Selection(1),
                Message::Capabilities(Arc::new(Capabilities::default())),
            ] {
                control.send(encode(&msg).as_slice().into()).await.unwrap();
            }
            tracking.close().await.unwrap();
            let sent = Instant::now();
            control
                .send(encode(&Message::AtCapacity).as_slice().into())
                .await
                .unwrap();
            sent
        };
        let (result, session) = driver.await.unwrap();
        result.unwrap();
        assert_eq!(session.phase(), Phase::Closed);
        let mut backoff = None;
        while let Some(event) = received.recv().await {
            if let ClientEvent::AtCapacity { retry_after_ns } = event {
                assert!(backoff.replace(retry_after_ns).is_none());
            }
        }
        let backoff = backoff.expect("missing final capacity notice");
        assert!(backoff > 0 && sent.elapsed() >= Duration::from_nanos(backoff));
        drop(keep_open);
        server.close().await.unwrap();
    })
    .await
    .unwrap();
}
