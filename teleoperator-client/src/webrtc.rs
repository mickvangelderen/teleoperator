//! Native WebRTC client. The host transports the gathered SDP offer and answer,
//! supplies its clock, and owns the command and event channels.
use std::sync::Arc;
use std::time::Duration;

use bytes::{Bytes, BytesMut};
use teleoperator_core::Channel;
use teleoperator_core::transport::{SctpMaxMessageSize, negotiated_limit, webrtc};
use tokio::sync::{Notify, mpsc, watch};
use tokio::task::JoinHandle;
use tokio::time::timeout;
use webrtc::data_channel::{
    DataChannel, DataChannelEvent, RTCDataChannelInit, RTCDataChannelState,
};
pub use webrtc::peer_connection::RTCSessionDescription;
use webrtc::peer_connection::{
    PeerConnection, PeerConnectionBuilder, PeerConnectionEventHandler, RTCIceGatheringState,
    RTCPeerConnectionState, RTCSdpType, SettingEngineBuilder,
};

use crate::{ClientCommand, ClientEvent, ClientSession, Phase};

type Clock = Arc<dyn Fn() -> u64 + Send + Sync>;
type Incoming = (Bytes, u64);

struct Handler {
    gathered: Notify,
    failure: watch::Sender<Option<String>>,
}

#[async_trait::async_trait]
impl PeerConnectionEventHandler for Handler {
    async fn on_ice_gathering_state_change(&self, state: RTCIceGatheringState) {
        if state == RTCIceGatheringState::Complete {
            self.gathered.notify_one();
        }
    }
    async fn on_connection_state_change(&self, state: RTCPeerConnectionState) {
        if matches!(
            state,
            RTCPeerConnectionState::Closed
                | RTCPeerConnectionState::Disconnected
                | RTCPeerConnectionState::Failed
        ) {
            self.failure
                .send_replace(Some(format!("WebRTC peer {state}")));
        }
    }
    async fn on_data_channel(&self, _: Arc<dyn DataChannel>) {
        self.failure
            .send_replace(Some("Server opened an unexpected data channel".into()));
    }
}

async fn receive(
    dc: Arc<dyn DataChannel>,
    channel: Channel,
    now: Clock,
    incoming: mpsc::Sender<Incoming>,
    opened: watch::Sender<u8>,
    failure: watch::Sender<Option<String>>,
    receive_limit: usize,
) {
    let reason = loop {
        match dc.poll().await {
            Some(DataChannelEvent::OnOpen) => {
                opened.send_modify(|mask| *mask |= channel as u8);
            }
            Some(DataChannelEvent::OnMessage(message)) => {
                let at = now();
                let data = message.data.freeze();
                if message.is_string || data.len() > receive_limit {
                    if channel == Channel::Reliable
                        && (message.is_string || data.first() != Some(&9))
                    {
                        break "Invalid reliable message type or size";
                    }
                    continue;
                }
                if channel == Channel::Reliable {
                    if incoming.send((data, at)).await.is_err() {
                        return;
                    }
                } else {
                    // SCTP's unordered channel drops on saturation.
                    let _ = incoming.try_send((data, at));
                }
            }
            Some(DataChannelEvent::OnClose | DataChannelEvent::OnError) | None => {
                break "Data channel closed";
            }
            _ => {}
        }
    };
    failure.send_replace(Some(reason.to_string()));
}

pub struct ClientPeer {
    pc: Arc<dyn PeerConnection>,
    reliable: Arc<dyn DataChannel>,
    unreliable: Arc<dyn DataChannel>,
    controls: mpsc::Receiver<Incoming>,
    datagrams: mpsc::Receiver<Incoming>,
    opened: watch::Receiver<u8>,
    failure: watch::Receiver<Option<String>>,
    readers: Vec<JoinHandle<()>>,
    local_limit: u32,
    send_limit: Option<usize>,
    now: Clock,
}

impl ClientPeer {
    /// Gather ICE candidates and return a complete offer. local_limit applies
    /// to one complete binary message and is clamped to the RTC stack's limit.
    pub async fn offer(
        local_limit: u32,
        now: Clock,
    ) -> Result<(Self, RTCSessionDescription), String> {
        if local_limit == 0 {
            return Err("Local message limit must be positive".into());
        }
        let local_limit = SctpMaxMessageSize::Bounded(local_limit)
            .as_usize()
            .min(local_limit as usize) as u32;
        let settings = SettingEngineBuilder::new()
            .with_sctp_max_message_size(SctpMaxMessageSize::Bounded(local_limit))
            .build();
        let (failure_tx, failure) = watch::channel(None);
        let handler = Arc::new(Handler {
            gathered: Notify::new(),
            failure: failure_tx.clone(),
        });
        let pc: Arc<dyn PeerConnection> = Arc::new(
            PeerConnectionBuilder::new()
                .with_setting_engine(settings)
                .with_udp_addrs(vec!["0.0.0.0:0"])
                .with_handler(handler.clone())
                .build()
                .await
                .map_err(|e| e.to_string())?,
        );
        let create = async {
            let mut channels = Vec::new();
            for (name, ordered) in [("reliable", true), ("unreliable", false)] {
                let init = RTCDataChannelInit {
                    protocol: "xrop".into(),
                    ordered,
                    max_retransmits: (!ordered).then_some(0),
                    ..Default::default()
                };
                channels.push(
                    pc.create_data_channel(name, Some(init))
                        .await
                        .map_err(|e| e.to_string())?,
                );
            }
            let offer = pc.create_offer(None).await.map_err(|e| e.to_string())?;
            pc.set_local_description(offer)
                .await
                .map_err(|e| e.to_string())?;
            handler.gathered.notified().await;
            let sdp = pc.local_description().await.ok_or("Missing local SDP")?;
            Ok::<_, String>((channels, sdp))
        };
        let result = timeout(Duration::from_secs(10), create)
            .await
            .map_err(|_| "ICE gathering timed out".to_owned())
            .and_then(|v| v);
        let (mut channels, offer) = match result {
            Ok(v) => v,
            Err(e) => {
                let _ = pc.close().await;
                return Err(e);
            }
        };
        let unreliable = channels.pop().unwrap();
        let reliable = channels.pop().unwrap();
        let (open_tx, opened) = watch::channel(0);
        let (control_tx, controls) = mpsc::channel(32);
        let (data_tx, datagrams) = mpsc::channel(32);
        let readers = [
            (reliable.clone(), Channel::Reliable, control_tx),
            (unreliable.clone(), Channel::Unreliable, data_tx),
        ]
        .into_iter()
        .map(|(dc, ch, tx)| {
            tokio::spawn(receive(
                dc,
                ch,
                now.clone(),
                tx,
                open_tx.clone(),
                failure_tx.clone(),
                local_limit as usize,
            ))
        })
        .collect();
        Ok((
            Self {
                pc,
                reliable,
                unreliable,
                controls,
                datagrams,
                opened,
                failure,
                readers,
                local_limit,
                send_limit: None,
                now,
            },
            offer,
        ))
    }

    pub async fn accept_answer(&mut self, answer: RTCSessionDescription) -> Result<(), String> {
        if self.send_limit.is_some() || answer.sdp_type != RTCSdpType::Answer {
            return Err("Expected one SDP answer".into());
        }
        let limit = negotiated_limit(&answer, self.local_limit)?;
        self.pc
            .set_remote_description(answer)
            .await
            .map_err(|e| e.to_string())?;
        tokio::select! {
            result = timeout(Duration::from_secs(12), self.opened.wait_for(|mask| *mask == 3)) => {
                result.map_err(|_| "Data channel setup timed out")?.map_err(|_|"Data channel setup failed")?;
            }
            failure = self.failure.wait_for(Option::is_some) => {
                return Err(failure.ok().and_then(|s| s.clone()).unwrap_or_else(|| "Peer closed".into()));
            }
        }
        self.send_limit = Some(limit);
        Ok(())
    }

    pub fn message_limit(&self) -> Option<usize> {
        self.send_limit
    }

    /// Start the supplied session, send commands from the host, and deliver
    /// typed events. Closing the command receiver's last sender ends the peer.
    /// The inbound channel tasks timestamp complete messages before queueing.
    /// After AtCapacity, the peer closes and reports the event, then waits out
    /// the backoff before returning to the host's signaling loop.
    pub async fn run(
        mut self,
        session: &mut ClientSession,
        mut commands: mpsc::Receiver<ClientCommand>,
        events: mpsc::Sender<ClientEvent>,
    ) -> Result<(), String> {
        let mut result = self.drive(session, &mut commands, &events).await;
        if result.is_err()
            && matches!(
                session.phase(),
                Phase::Selection | Phase::Capabilities | Phase::Ready
            )
            && (self.failure.borrow().is_some()
                || !matches!(
                    self.reliable.ready_state().await,
                    Ok(RTCDataChannelState::Open)
                ))
        {
            // A peer or unreliable-channel close can race the reliable reader.
            // Consume through its ordered end before deciding the terminal reason.
            let _ = timeout(Duration::from_secs(2), async {
                while let Some((bytes, at)) = self.controls.recv().await {
                    if session.receive(Channel::Reliable, &bytes, at).is_err()
                        || session.phase() == Phase::Closed
                    {
                        break;
                    }
                }
            })
            .await;
        }
        if session.phase() != Phase::Closed {
            session.retire(ClientEvent::Closed {
                reason: result
                    .as_ref()
                    .err()
                    .cloned()
                    .unwrap_or_else(|| "Connection closed".into()),
            });
        }
        let _ = self.pc.close().await;
        // The caller always retains the closed session and can read its final
        // event if the host event queue is already full or disconnected.
        if let Some(event) = session.pop_event() {
            let backoff = match event {
                ClientEvent::AtCapacity { retry_after_ns } => {
                    Some(Duration::from_nanos(retry_after_ns))
                }
                _ => None,
            };
            if let Err(err) = events.try_send(event) {
                session.restore_event(err.into_inner());
            }
            if let Some(delay) = backoff {
                tokio::time::sleep(delay).await;
                result = Ok(());
            }
        }
        result
    }

    async fn drive(
        &mut self,
        s: &mut ClientSession,
        commands: &mut mpsc::Receiver<ClientCommand>,
        events: &mpsc::Sender<ClientEvent>,
    ) -> Result<(), String> {
        let limit = self
            .send_limit
            .ok_or("Apply the remote answer before starting a session")?;
        s.receive_limit = s.receive_limit.min(self.local_limit as usize);
        s.start()?;
        loop {
            if s.phase() == Phase::Closed {
                return Ok(());
            }
            if let Some(reason) = self.failure.borrow().clone() {
                return Err(reason);
            }
            // Report events to an actively draining host without accumulating
            // unbounded reliable messages in the data-channel polling task.
            while let Some(event) = s.pop_event() {
                if let Err(err) = events.try_send(event) {
                    s.restore_event(err.into_inner());
                    return Err("Host event queue is full or closed".into());
                }
            }
            s.tick((self.now)())?;
            let mut retry = false;
            while let Some((ch, size)) = s.next_send_size() {
                let dc = if ch == Channel::Reliable {
                    &self.reliable
                } else {
                    &self.unreliable
                };
                if size > limit {
                    return Err("Outbound message exceeds negotiated limit".into());
                }
                let buffered = dc.outstanding_bytes().await.map_err(|e| e.to_string())?;
                let bound = if ch == Channel::Reliable {
                    limit.max(1_048_576)
                } else {
                    16_384
                };
                if buffered != 0 && buffered.saturating_add(size) > bound {
                    retry = true;
                    break;
                }
                let outgoing = s.prepare_send((self.now)())?.unwrap();
                let result = timeout(
                    Duration::from_secs(2),
                    dc.send(BytesMut::from(outgoing.bytes.as_slice())),
                )
                .await
                .map_err(|_| "WebRTC send timeout".to_owned())
                .and_then(|sent| sent.map_err(|e| e.to_string()));
                s.complete_send(outgoing.token, result.is_ok())?;
                result?;
            }
            let now = (self.now)();
            let mut sleep = s.next_deadline().map_or(Duration::from_secs(60), |d| {
                Duration::from_nanos(d.saturating_sub(now))
            });
            if retry {
                sleep = sleep.min(Duration::from_millis(2));
            }
            tokio::select! {
                data = self.controls.recv() => {
                    let (bytes,at) = data.ok_or("Reliable channel closed")?;
                    s.receive(Channel::Reliable,&bytes,at)?;
                }
                data = self.datagrams.recv() => {
                    let (bytes,at) = data.ok_or("Unreliable channel closed")?;
                    s.receive(Channel::Unreliable,&bytes,at)?;
                }
                cmd = commands.recv() => match cmd { Some(cmd) => s.command(cmd)?, None => return Ok(()) },
                _ = self.failure.changed() => {},
                _ = tokio::time::sleep(sleep) => {},
            }
        }
    }

    pub async fn close(self) -> Result<(), String> {
        self.pc.close().await.map_err(|e| e.to_string())
    }
}

impl Drop for ClientPeer {
    fn drop(&mut self) {
        for reader in &self.readers {
            reader.abort();
        }
        let pc = self.pc.clone();
        if let Ok(runtime) = tokio::runtime::Handle::try_current() {
            runtime.spawn(async move {
                let _ = pc.close().await;
            });
        }
    }
}
