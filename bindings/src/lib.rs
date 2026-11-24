//! Thin language adapters for the host-driven client and server sessions.
#[cfg(all(feature = "c", not(target_arch = "wasm32")))]
mod c;
#[cfg(feature = "wasm")]
mod wasm;

use serde::{Deserialize, Serialize};
use teleoperator_client::{ClientCommand, ClientEvent, ClientSession};
use teleoperator_core::{Capabilities, Channel, Request, Result, Value};
use teleoperator_server::{ServerEvent, ServerPeer};

enum Peer {
    Client(Box<ClientSession>),
    Server(Box<ServerPeer>),
}

#[derive(Serialize)]
struct Outgoing {
    token: u64,
    channel: u8,
    #[serde(serialize_with = "serialize_bytes")]
    bytes: Vec<u8>,
}

fn serialize_bytes<S: serde::Serializer>(
    data: &[u8],
    serializer: S,
) -> std::result::Result<S::Ok, S::Error> {
    serializer.serialize_bytes(data)
}

#[derive(Deserialize)]
struct Acquisition {
    id: u32,
    number: u64,
    acquired_at: u64,
    predicted_for: Option<u64>,
    bundles: Vec<Vec<Value>>,
}

/// Host-facing events preserve the complete native role payload.
#[derive(Serialize)]
enum ServerNotification {
    Negotiated,
    Accepted(Request),
    ScheduleUpdated(Request),
    Ended { id: u32, reason: String },
    Closed,
}

impl From<ServerEvent> for ServerNotification {
    fn from(event: ServerEvent) -> Self {
        match event {
            ServerEvent::Negotiated => Self::Negotiated,
            ServerEvent::Accepted(r) => Self::Accepted(r),
            ServerEvent::ScheduleUpdated(r) => Self::ScheduleUpdated(r),
            ServerEvent::Ended { id, reason } => Self::Ended { id, reason },
            ServerEvent::Closed => Self::Closed,
        }
    }
}

#[derive(Serialize)]
#[serde(untagged)]
enum Event {
    Client(ClientEvent),
    Server(ServerNotification),
}

impl Peer {
    fn client(precision: u64, startup: usize) -> Result<Self> {
        Ok(Self::Client(Box::new(ClientSession::new(
            precision, startup,
        )?)))
    }
    fn server(caps: Capabilities, limit: usize) -> Result<Self> {
        Ok(Self::Server(Box::new(ServerPeer::new(caps, limit)?)))
    }
    fn command(&mut self, command: ClientCommand) -> Result<()> {
        self.client_mut()?.command(command)
    }
    fn client_mut(&mut self) -> Result<&mut ClientSession> {
        if let Self::Client(c) = self {
            Ok(c)
        } else {
            Err("Expected a client handle".into())
        }
    }
    fn server_mut(&mut self) -> Result<&mut ServerPeer> {
        if let Self::Server(s) = self {
            Ok(s)
        } else {
            Err("Expected a server handle".into())
        }
    }
    fn requested_target(&mut self, id: u32, now: u64) -> Result<Option<u64>> {
        if now == u64::MAX {
            return Err("Reserved instant".into());
        }
        let sub = self
            .server_mut()?
            .session()
            .active
            .get(&id)
            .ok_or("Unknown subscription")?;
        Ok(sub
            .publication
            .lock()
            .map_err(|_| "Publication state unavailable")?
            .requested_target(now))
    }
    fn receive(&mut self, channel: u8, bytes: &[u8], at: u64) -> Result<()> {
        let channel = Channel::try_from(channel)?;
        match self {
            Self::Client(c) => c.receive(channel, bytes, at),
            Self::Server(s) => s.receive(channel, bytes, at),
        }
    }
    fn prepare(&mut self, at: u64) -> Result<Option<Outgoing>> {
        match self {
            Self::Client(c) => Ok(c.prepare_send(at)?.map(|s| Outgoing {
                token: s.token,
                channel: s.channel as u8,
                bytes: s.bytes,
            })),
            Self::Server(s) => Ok(s.prepare(at)?.map(|s| Outgoing {
                token: s.token,
                channel: s.channel as u8,
                bytes: s.bytes,
            })),
        }
    }
    fn submitted(&mut self, token: u64, success: bool) -> Result<()> {
        match self {
            Self::Client(c) => c.complete_send(token, success),
            Self::Server(s) => s.submitted(token, success),
        }
    }
    fn deadline(&self) -> Option<u64> {
        match self {
            Self::Client(c) => c.next_deadline(),
            Self::Server(s) => s.next_deadline(),
        }
    }
    fn events(&mut self) -> Vec<Event> {
        match self {
            Self::Client(c) => std::iter::from_fn(|| c.pop_event())
                .map(Event::Client)
                .collect(),
            Self::Server(s) => std::iter::from_fn(|| s.poll_event())
                .map(|e| Event::Server(e.into()))
                .collect(),
        }
    }
    fn observe(&mut self, a: Acquisition) -> Result<()> {
        if a.acquired_at == u64::MAX || a.predicted_for == Some(u64::MAX) {
            return Err("Reserved acquisition instant".into());
        }
        self.server_mut()?
            .observe(a.id, a.number, a.acquired_at, a.predicted_for, &a.bundles)
    }
}
