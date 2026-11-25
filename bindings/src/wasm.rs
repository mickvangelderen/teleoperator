//! The host supplies complete messages, transport readiness and monotonic time.
//! JS inputs arrive as JsValues, before any WebAssembly fixed-width coercions.
use super::*;
use serde::de::DeserializeOwned;
use wasm_bindgen::{JsCast, prelude::*};

#[wasm_bindgen(typescript_custom_section)]
const TYPES: &str = include_str!("../js/types.d.ts");

#[wasm_bindgen]
extern "C" {
    #[wasm_bindgen(typescript_type = "bigint")]
    pub type Int;
    #[wasm_bindgen(typescript_type = "number")]
    pub type Num;
    #[wasm_bindgen(typescript_type = "Channel")]
    pub type ChannelArg;
    #[wasm_bindgen(typescript_type = "Capabilities")]
    pub type Catalog;
    #[wasm_bindgen(typescript_type = "Acquisition")]
    pub type AcquisitionArg;
    #[wasm_bindgen(typescript_type = "ClientCommand")]
    pub type Command;
    #[wasm_bindgen(typescript_type = "ClientEvent[]")]
    pub type ClientEvents;
    #[wasm_bindgen(typescript_type = "ServerEvent[]")]
    pub type ServerEvents;
    #[wasm_bindgen(typescript_type = "PreparedSend | null")]
    pub type SendResult;
    #[wasm_bindgen(typescript_type = "bigint | null")]
    pub type Deadline;
    #[wasm_bindgen(typescript_type = "ClockEstimate | null")]
    pub type Estimate;
}
type JsResult<T> = std::result::Result<T, JsError>;
fn decode<T: DeserializeOwned>(value: JsValue) -> JsResult<T> {
    serde_wasm_bindgen::from_value(value).map_err(|e| JsError::new(&e.to_string()))
}
fn bigint(v: Int) -> JsResult<u64> {
    let v: JsValue = v.into();
    if !v.is_bigint() {
        return Err(JsError::new("Expected a bigint"));
    }
    u64::try_from(v).map_err(|_| JsError::new("Integer outside u64 range"))
}
fn encode<T: JsCast>(v: &impl Serialize) -> JsResult<T> {
    v.serialize(
        &serde_wasm_bindgen::Serializer::new()
            .serialize_large_number_types_as_bigints(true)
            .serialize_missing_as_null(true),
    )
    .map(JsCast::unchecked_into)
    .map_err(|e| JsError::new(&e.to_string()))
}
fn check<T>(r: Result<T>) -> JsResult<T> {
    r.map_err(|m| JsError::new(&m))
}

#[wasm_bindgen]
pub struct Client(Peer);

#[wasm_bindgen]
impl Client {
    #[wasm_bindgen(constructor)]
    pub fn new(precision_ns: Int, startup_count: Num) -> JsResult<Client> {
        Ok(Client(check(Peer::client(
            bigint(precision_ns)?,
            decode(startup_count.into())?,
        ))?))
    }
    pub fn command(&mut self, command: Command) -> JsResult<()> {
        check(self.0.command(decode(command.into())?))
    }
    pub fn poll(&mut self) -> JsResult<ClientEvents> {
        encode(&self.0.events())
    }
    #[wasm_bindgen(js_name=clockEstimate)]
    pub fn clock_estimate(&mut self, now: Int) -> JsResult<Estimate> {
        let now = bigint(now)?;
        if now == u64::MAX {
            return Err(JsError::new("Reserved instant"));
        }
        encode(&check(self.0.client_mut())?.clock_estimate(now))
    }
}

#[wasm_bindgen]
pub struct Server(Peer);

#[wasm_bindgen]
impl Server {
    #[wasm_bindgen(constructor)]
    pub fn new(catalog: Catalog, message_limit: Num) -> JsResult<Server> {
        Ok(Server(check(Peer::server(
            decode(catalog.into())?,
            decode(message_limit.into())?,
        ))?))
    }
    pub fn observe(&mut self, acquisition: AcquisitionArg) -> JsResult<()> {
        check(self.0.observe(decode(acquisition.into())?))
    }
    pub fn retire(&mut self, id: Num, reason: &str) -> JsResult<()> {
        check(check(self.0.server_mut())?.retire(decode(id.into())?, reason))
    }
    pub fn invalidate(&mut self, id: Num) -> JsResult<()> {
        check(check(self.0.server_mut())?.invalidate(decode(id.into())?))
    }
    /// Queue the final reliable notice. On Closed, drain the transport before closing it.
    #[wasm_bindgen(js_name=atCapacity)]
    pub fn at_capacity(&mut self) -> JsResult<()> {
        check(check(self.0.server_mut())?.at_capacity())
    }
    pub fn close(&mut self) {
        if let Peer::Server(s) = &mut self.0 {
            s.close()
        }
    }
    pub fn poll(&mut self) -> JsResult<ServerEvents> {
        encode(&self.0.events())
    }
}

// wasm-bindgen requires inherent methods for every exported class.
macro_rules! transport_methods {
    ($role:ident) => {
        #[wasm_bindgen]
        impl $role {
            /// Capture at immediately on complete message receipt.
            pub fn receive(&mut self, channel: ChannelArg, bytes: &[u8], at: Int) -> JsResult<()> {
                check(self.0.receive(decode(channel.into())?, bytes, bigint(at)?))
            }
            /// Call at actual transport readiness. Complete the returned token after send.
            pub fn prepare(&mut self, at: Int) -> JsResult<SendResult> {
                encode(&check(self.0.prepare(bigint(at)?))?)
            }
            pub fn submitted(&mut self, token: Int, success: bool) -> JsResult<()> {
                check(self.0.submitted(bigint(token)?, success))
            }
            #[wasm_bindgen(js_name=nextDeadline)]
            pub fn next_deadline(&self) -> JsResult<Deadline> {
                encode(&self.0.deadline())
            }
        }
    };
}
transport_methods!(Client);
transport_methods!(Server);

#[wasm_bindgen]
extern "C" {
    #[wasm_bindgen(extends=js_sys::Function,typescript_type="(request: Request) => string | null")]
    pub type Admission;
    #[wasm_bindgen(typescript_type = "[Channel, number] | null")]
    pub type Capacity;
}
#[wasm_bindgen]
impl Client {
    #[wasm_bindgen(js_name=nextSendSize)]
    pub fn next_send_size(&mut self) -> JsResult<Capacity> {
        let next = check(self.0.client_mut())?
            .next_send_size()
            .map(|(channel, bytes)| (channel as u8, bytes as u32));
        encode(&next)
    }
}
#[wasm_bindgen]
impl Server {
    /// Return null to accept a subscription, or a string explaining its rejection.
    #[wasm_bindgen(js_name=receiveWithAdmission)]
    pub fn receive_with_admission(
        &mut self,
        channel: ChannelArg,
        bytes: &[u8],
        at: Int,
        admit: Admission,
    ) -> JsResult<()> {
        let channel = check(Channel::try_from(decode::<u8>(channel.into())?))?;
        check(
            check(self.0.server_mut())?.receive_with_source(channel, bytes, bigint(at)?, |r| {
                let request = encode::<JsValue>(r).map_err(|e| format!("{e:?}"))?;
                match admit.call1(&JsValue::UNDEFINED, &request) {
                    Ok(value) if value.is_null() => Ok(()),
                    Ok(value) => Err(value
                        .as_string()
                        .unwrap_or_else(|| "Invalid admission callback result".into())),
                    Err(error) => Err(error
                        .as_string()
                        .unwrap_or_else(|| "Admission callback failed".into())),
                }
            }),
        )
    }
    #[wasm_bindgen(js_name=requestedTarget)]
    pub fn requested_target(&mut self, id: Num, now: Int) -> JsResult<Deadline> {
        encode(&check(
            self.0.requested_target(decode(id.into())?, bigint(now)?),
        )?)
    }
    #[wasm_bindgen(js_name=setRateLimit)]
    pub fn set_rate_limit(&mut self, hz: f64) -> JsResult<()> {
        check(check(self.0.server_mut())?.set_rate_limit(hz))
    }
}

#[wasm_bindgen]
extern "C" {
    #[wasm_bindgen(typescript_type = "ReceiveOutcome")]
    pub type Outcome;
    #[wasm_bindgen(typescript_type = "(SelectionKey | null)[]")]
    pub type Selection;
    #[wasm_bindgen(typescript_type = "Timing | null")]
    pub type Schedule;
}

fn instant(value: Int) -> JsResult<u64> {
    let ns = bigint(value)?;
    if ns == u64::MAX {
        Err(JsError::new("Reserved instant"))
    } else {
        Ok(ns)
    }
}

#[wasm_bindgen]
impl Client {
    /// A valid duplicate counts as a received publication even if its retained
    /// observations were unchanged. Discarded traffic never produces new state.
    #[wasm_bindgen(js_name = receiveMessage)]
    pub fn receive_message(
        &mut self,
        channel: ChannelArg,
        bytes: &[u8],
        at: Int,
    ) -> JsResult<Outcome> {
        let channel = check(Channel::try_from(decode::<u8>(channel.into())?))?;
        encode(&check(check(self.0.client_mut())?.receive_message(
            channel,
            bytes,
            instant(at)?,
        ))?)
    }

    /// Identify the accepted observations selected for a consumption instant.
    /// Values are already owned by the host from earlier publication events.
    #[wasm_bindgen(js_name = selectedKeys)]
    pub fn selected_keys(&mut self, id: Num, effect_at: Deadline) -> JsResult<Selection> {
        let effect_at: JsValue = effect_at.into();
        let target = if effect_at.is_null() {
            None
        } else {
            Some(instant(effect_at.unchecked_into())?)
        };
        let selected = check(self.0.client_mut())?
            .selected_keys(decode(id.into())?, target)
            .ok_or_else(|| JsError::new("Unknown active subscription"))?;
        encode(&selected)
    }

    #[wasm_bindgen(js_name = upperOffset)]
    pub fn upper_offset(&mut self, now: Int) -> JsResult<Deadline> {
        encode(&check(self.0.client_mut())?.upper_offset(instant(now)?))
    }

    #[wasm_bindgen(js_name = enableDeliveryLead)]
    pub fn enable_delivery_lead(&mut self, id: Num) -> JsResult<()> {
        check(check(self.0.client_mut())?.enable_delivery_lead(decode(id.into())?))
    }

    #[wasm_bindgen(js_name = deliveryLead)]
    pub fn delivery_lead(&mut self, id: Num) -> JsResult<Deadline> {
        encode(&check(self.0.client_mut())?.delivery_lead(decode(id.into())?))
    }

    #[wasm_bindgen(js_name = missedDeliveryBudget)]
    pub fn missed_delivery_budget(&mut self, id: Num, budget: Int, since: Int) -> JsResult<bool> {
        Ok(check(self.0.client_mut())?.missed_delivery_budget(
            decode(id.into())?,
            instant(budget)?,
            instant(since)?,
        ))
    }
}

#[wasm_bindgen(js_name = consumptionSchedule)]
pub fn consumption_schedule(
    interval: Int,
    local_consumption: Int,
    offset_ns: Int,
    transit: Int,
    processing: Int,
    margin: Int,
) -> JsResult<Schedule> {
    let offset: JsValue = offset_ns.into();
    if !offset.is_bigint() {
        return Err(JsError::new("Expected a signed bigint offset"));
    }
    encode(&teleoperator_client::schedule::consumption_schedule(
        bigint(interval)?,
        instant(local_consumption)?,
        decode(offset)?,
        bigint(transit)?,
        bigint(processing)?,
        bigint(margin)?,
    ))
}
