//! Native C ABI. Inputs are borrowed for a call. Caller-provided pointers must
//! be valid, initialized, aligned, and large enough for their declared length.
//! Serialize calls to each peer, and release each returned allocation exactly once.
#![allow(clippy::missing_safety_doc)]
use super::*;
use std::{
    cell::RefCell,
    panic::{AssertUnwindSafe, catch_unwind},
    ptr,
};
mod events;
mod model;
pub use events::*;
pub use model::*;

pub struct TpPeer(Peer);
pub struct TpSend(Outgoing);
pub struct TpEvents(Vec<OwnedEvent>);

#[derive(Clone, Copy, Default)]
#[repr(C)]
pub struct TpOutgoing {
    pub token: u64,
    pub channel: u8,
    pub bytes: TpBytes,
}

thread_local! { static ERROR: RefCell<String> = const { RefCell::new(String::new()) }; }
fn status(op: impl FnOnce() -> Result<()>) -> i32 {
    let result = catch_unwind(AssertUnwindSafe(op))
        .unwrap_or_else(|_| Err("Panic in Teleoperator library".into()));
    match result {
        Ok(()) => 0,
        Err(e) => {
            ERROR.with(|s| *s.borrow_mut() = e);
            -1
        }
    }
}
unsafe fn peer<'a>(p: *mut TpPeer) -> Result<&'a mut Peer> {
    if p.is_null() || !p.is_aligned() {
        return Err("Invalid peer pointer".into());
    }
    Ok(unsafe { &mut (*p).0 })
}
unsafe fn set<T>(out: *mut T, value: T) -> Result<()> {
    if out.is_null() || !out.is_aligned() {
        return Err("Invalid output pointer".into());
    }
    unsafe { out.write(value) };
    Ok(())
}
fn flag(b: u8) -> Result<bool> {
    match b {
        0 => Ok(false),
        1 => Ok(true),
        _ => Err("Invalid boolean flag".into()),
    }
}

/// Error text from the most recent failed operation on this OS thread.
#[unsafe(no_mangle)]
pub extern "C" fn tp_last_error() -> TpBytes {
    ERROR.with(|e| TpBytes::view(e.borrow().as_bytes()))
}
#[unsafe(no_mangle)]
pub unsafe extern "C" fn tp_client_new(
    precision: u64,
    startup: usize,
    out: *mut *mut TpPeer,
) -> i32 {
    status(|| unsafe {
        set(out, ptr::null_mut())?;
        set(
            out,
            Box::into_raw(Box::new(TpPeer(Peer::client(precision, startup)?))),
        )
    })
}
#[unsafe(no_mangle)]
pub unsafe extern "C" fn tp_server_new(
    catalog: *const TpCatalog,
    message_limit: usize,
    out: *mut *mut TpPeer,
) -> i32 {
    status(|| unsafe {
        set(out, ptr::null_mut())?;
        let caps = required(catalog)?.read()?;
        set(
            out,
            Box::into_raw(Box::new(TpPeer(Peer::server(caps, message_limit)?))),
        )
    })
}
#[unsafe(no_mangle)]
pub unsafe extern "C" fn tp_peer_free(p: *mut TpPeer) {
    if !p.is_null() {
        unsafe {
            drop(Box::from_raw(p));
        }
    }
}
/// Supply the instant when the complete transport message arrived.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn tp_receive(p: *mut TpPeer, channel: u8, bytes: TpBytes, at: u64) -> i32 {
    status(|| unsafe { peer(p)?.receive(channel, bytes.read()?, at) })
}
/// Call immediately before transport submission. A null output denotes no send.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn tp_prepare(p: *mut TpPeer, at: u64, out: *mut *mut TpSend) -> i32 {
    status(|| unsafe {
        set(out, ptr::null_mut())?;
        if let Some(s) = peer(p)?.prepare(at)? {
            set(out, Box::into_raw(Box::new(TpSend(s))))?;
        }
        Ok(())
    })
}
#[unsafe(no_mangle)]
pub unsafe extern "C" fn tp_send_view(s: *const TpSend) -> TpOutgoing {
    unsafe { required(s) }.map_or_else(
        |_| TpOutgoing::default(),
        |s| TpOutgoing {
            token: s.0.token,
            channel: s.0.channel,
            bytes: TpBytes::view(&s.0.bytes),
        },
    )
}
#[unsafe(no_mangle)]
pub unsafe extern "C" fn tp_send_free(s: *mut TpSend) {
    if !s.is_null() {
        unsafe {
            drop(Box::from_raw(s));
        }
    }
}
#[unsafe(no_mangle)]
pub unsafe extern "C" fn tp_submitted(p: *mut TpPeer, token: u64, success: u8) -> i32 {
    status(|| unsafe { peer(p)?.submitted(token, flag(success)?) })
}
#[unsafe(no_mangle)]
pub unsafe extern "C" fn tp_next_deadline(p: *const TpPeer) -> TpOptionalU64 {
    unsafe { required(p) }
        .ok()
        .and_then(|p| p.0.deadline())
        .into()
}
/// The caller owns the batch and its complete set of nested views until tp_events_free.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn tp_poll(p: *mut TpPeer, out: *mut *mut TpEvents) -> i32 {
    status(|| unsafe {
        set(out, ptr::null_mut())?;
        let events = peer(p)?.events().into_iter().map(OwnedEvent::new).collect();
        set(out, Box::into_raw(Box::new(TpEvents(events))))
    })
}
#[unsafe(no_mangle)]
pub unsafe extern "C" fn tp_events_len(p: *const TpEvents) -> usize {
    unsafe { required(p) }.map_or(0, |p| p.0.len())
}
#[unsafe(no_mangle)]
pub unsafe extern "C" fn tp_events_get(p: *const TpEvents, index: usize) -> *const TpEvent {
    unsafe { required(p) }
        .ok()
        .and_then(|p| p.0.get(index))
        .map_or(ptr::null(), |e| &e.view)
}
#[unsafe(no_mangle)]
pub unsafe extern "C" fn tp_events_free(p: *mut TpEvents) {
    if !p.is_null() {
        unsafe {
            drop(Box::from_raw(p));
        }
    }
}
#[unsafe(no_mangle)]
pub unsafe extern "C" fn tp_client_start(p: *mut TpPeer) -> i32 {
    status(|| unsafe { peer(p)?.command(ClientCommand::Start) })
}
#[unsafe(no_mangle)]
pub unsafe extern "C" fn tp_client_subscribe(p: *mut TpPeer, r: *const TpRequest) -> i32 {
    status(|| unsafe { peer(p)?.command(ClientCommand::Subscribe(required(r)?.read()?)) })
}
#[unsafe(no_mangle)]
pub unsafe extern "C" fn tp_client_unsubscribe(p: *mut TpPeer, id: u32) -> i32 {
    status(|| unsafe { peer(p)?.command(ClientCommand::Unsubscribe { id }) })
}
#[unsafe(no_mangle)]
pub unsafe extern "C" fn tp_client_update_schedule(
    p: *mut TpPeer,
    id: u32,
    timing: TpTiming,
) -> i32 {
    status(|| unsafe {
        peer(p)?.command(ClientCommand::UpdateSchedule {
            id,
            timing: timing.into(),
        })
    })
}
#[unsafe(no_mangle)]
pub unsafe extern "C" fn tp_client_tick(p: *mut TpPeer, now: u64) -> i32 {
    status(|| unsafe { peer(p)?.command(ClientCommand::Tick { now }) })
}
#[unsafe(no_mangle)]
pub unsafe extern "C" fn tp_client_probe(p: *mut TpPeer) -> i32 {
    status(|| unsafe { peer(p)?.command(ClientCommand::Probe) })
}
#[unsafe(no_mangle)]
pub unsafe extern "C" fn tp_client_disconnect(p: *mut TpPeer) -> i32 {
    status(|| unsafe { peer(p)?.command(ClientCommand::Disconnect) })
}
#[unsafe(no_mangle)]
pub unsafe extern "C" fn tp_client_select(
    p: *mut TpPeer,
    id: u32,
    effect_at: TpOptionalU64,
) -> i32 {
    status(|| unsafe {
        peer(p)?.command(ClientCommand::Select {
            id,
            effect_at: effect_at.get()?,
        })
    })
}
#[unsafe(no_mangle)]
pub unsafe extern "C" fn tp_client_clock(
    p: *mut TpPeer,
    now: u64,
    out: *mut TpClockEstimate,
) -> i32 {
    status(|| unsafe {
        if now == u64::MAX {
            return Err("Reserved instant".into());
        }
        set(out, peer(p)?.client_mut()?.clock_estimate(now).into())
    })
}
#[unsafe(no_mangle)]
pub unsafe extern "C" fn tp_server_observe(
    p: *mut TpPeer,
    id: u32,
    number: u64,
    acquired_at: u64,
    predicted_for: TpOptionalU64,
    bundles: *const TpValues,
    bundle_count: usize,
) -> i32 {
    status(|| unsafe {
        let mut values = Vec::new();
        for b in slice(bundles, bundle_count)? {
            values.push(
                slice(b.values, b.count)?
                    .iter()
                    .map(|v| v.read())
                    .collect::<Result<_>>()?,
            );
        }
        peer(p)?.observe(Acquisition {
            id,
            number,
            acquired_at,
            predicted_for: predicted_for.get()?,
            bundles: values,
        })
    })
}
#[unsafe(no_mangle)]
pub unsafe extern "C" fn tp_server_retire(p: *mut TpPeer, id: u32, reason: TpBytes) -> i32 {
    status(|| unsafe { peer(p)?.server_mut()?.retire(id, reason.text()?) })
}
#[unsafe(no_mangle)]
pub unsafe extern "C" fn tp_server_invalidate(p: *mut TpPeer, id: u32) -> i32 {
    status(|| unsafe { peer(p)?.server_mut()?.invalidate(id) })
}
/// Queue the final reliable AtCapacity message. When closed is reported,
/// drain the reliable transport before closing the connection.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn tp_server_at_capacity(p: *mut TpPeer) -> i32 {
    status(|| unsafe { peer(p)?.server_mut()?.at_capacity() })
}
#[unsafe(no_mangle)]
pub unsafe extern "C" fn tp_server_close(p: *mut TpPeer) -> i32 {
    status(|| unsafe {
        peer(p)?.server_mut()?.close();
        Ok(())
    })
}

/// Return the client send's required transport capacity before capturing T1.
/// A zero channel and zero length indicate an empty send queue.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn tp_client_next_send_size(
    p: *mut TpPeer,
    channel: *mut u8,
    bytes: *mut usize,
) -> i32 {
    status(|| unsafe {
        let (ch, n) = peer(p)?
            .client_mut()?
            .next_send_size()
            .map_or((0, 0), |(ch, n)| (ch as u8, n));
        set(channel, ch)?;
        set(bytes, n)
    })
}
#[unsafe(no_mangle)]
pub unsafe extern "C" fn tp_client_observe_delivery(
    p: *mut TpPeer,
    id: u32,
    acquired_at: u64,
    received_at: u64,
    clock: TpClockEstimate,
    upper_offset_ns: TpI128,
    position: *const TpI128,
) -> i32 {
    status(|| unsafe {
        if clock.present != 1
            || [acquired_at, received_at, clock.observed_at].contains(&u64::MAX)
            || !clock.rate.is_finite()
        {
            return Err("Invalid delivery observation".into());
        }
        let position = if position.is_null() {
            None
        } else {
            Some((*required(position)?).into())
        };
        let clock = teleoperator_client::clock::ClockEstimate {
            offset_ns: clock.offset_ns.into(),
            delay_ns: clock.delay_ns,
            observed_at: clock.observed_at,
            rate: clock.rate,
        };
        let sample = teleoperator_client::schedule::DeliveryObservation {
            acquired_at,
            received_at,
            clock,
            upper_offset_ns: upper_offset_ns.into(),
            position,
        };
        peer(p)?.command(ClientCommand::ObserveDelivery { id, sample })
    })
}

/// Return zero to admit this request, or nonzero to reject it. An optional
/// rejection reason must remain valid until tp_server_receive_with_admission
/// returns. The request view is borrowed for the callback. Do not reenter the peer.
pub type TpAdmission = Option<
    unsafe extern "C" fn(
        context: *mut std::ffi::c_void,
        request: *const TpRequest,
        reason: *mut TpBytes,
    ) -> i32,
>;
#[unsafe(no_mangle)]
pub unsafe extern "C" fn tp_server_receive_with_admission(
    p: *mut TpPeer,
    channel: u8,
    bytes: TpBytes,
    at: u64,
    admit: TpAdmission,
    context: *mut std::ffi::c_void,
) -> i32 {
    status(|| unsafe {
        let admit = admit.ok_or("Missing admission callback")?;
        peer(p)?
            .server_mut()?
            .receive_with_source(channel.try_into()?, bytes.read()?, at, |r| {
                let mut storage = ViewStorage::default();
                let view = storage.request(r);
                let mut reason = TpBytes::default();
                if admit(context, &view, &mut reason) == 0 {
                    Ok(())
                } else if reason.ptr.is_null() {
                    Err("Source unavailable".into())
                } else {
                    Err(reason.text()?.into())
                }
            })
    })
}
#[unsafe(no_mangle)]
pub unsafe extern "C" fn tp_server_requested_target(
    p: *mut TpPeer,
    id: u32,
    now: u64,
    out: *mut TpOptionalU64,
) -> i32 {
    status(|| unsafe { set(out, peer(p)?.requested_target(id, now)?.into()) })
}
#[unsafe(no_mangle)]
pub unsafe extern "C" fn tp_server_set_rate_limit(p: *mut TpPeer, hz: f64) -> i32 {
    status(|| unsafe { peer(p)?.server_mut()?.set_rate_limit(hz) })
}
