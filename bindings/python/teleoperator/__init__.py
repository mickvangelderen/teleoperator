"""Host-driven Teleoperator v1 sessions for binary, message-oriented transports."""
import ctypes as C
from functools import lru_cache
from pathlib import Path
import sys
import threading
import weakref

from . import _abi as abi, _convert as conv
from .model import (Binding, Capabilities, Channel, ClockEstimate, Descriptor, Event, Joint,
                    Observation, Outgoing, Request, Sample, Signed, Timing)

__all__ = ["Binding", "Capabilities", "Channel", "Client", "ClockEstimate", "Descriptor",
           "Event", "Joint", "Observation", "Outgoing", "ProtocolError", "Request", "Sample",
           "Server", "Signed", "Timing"]


@lru_cache(maxsize=1)
def _library():
    filename = ("teleoperator_bindings.dll" if sys.platform == "win32" else
                "libteleoperator_bindings.dylib" if sys.platform == "darwin" else
                "libteleoperator_bindings.so")
    lib = C.CDLL(str(Path(__file__).resolve().with_name(filename)))
    abi.configure(lib)
    return lib


class ProtocolError(RuntimeError):
    """A native role operation failed."""


def _check(lib, status):
    if status:
        raise ProtocolError(conv.blob(lib.tp_last_error()).decode())


class _Peer:
    def _create(self, api, *args):
        self._lib = _library()
        self._lock = threading.RLock()
        self._in_callback = False
        self._peer = C.POINTER(abi.TpPeer)()
        _check(self._lib, getattr(self._lib, api)(*args, C.byref(self._peer)))
        self._release = weakref.finalize(self, self._lib.tp_peer_free, self._peer)

    def __enter__(self):
        if not self._release.alive:
            raise ProtocolError("Peer has been released")
        return self

    def __exit__(self, kind, value, traceback):
        self.close()

    def __copy__(self):
        raise TypeError("A session has exclusive ownership of its peer")

    def close(self):
        """Release all native state. Safe to call more than once."""
        with self._lock:
            if self._in_callback:
                raise ProtocolError("Admission callbacks cannot reenter the same peer")
            self._release()

    def _call(self, api, *args):
        with self._lock:
            if self._in_callback:
                raise ProtocolError("Admission callbacks cannot reenter the same peer")
            if not self._release.alive:
                raise ProtocolError("Peer has been released")
            _check(self._lib, getattr(self._lib, api)(self._peer, *args))

    def receive(self, channel: Channel, data: bytes, received_at: int):
        """Pass the monotonic timestamp captured on complete message receipt."""
        self._call("tp_receive", conv.integer(channel, 2, 1), conv.bytes_view(data), conv.instant(received_at))

    def prepare(self, sent_at: int) -> Outgoing | None:
        """Finalize one send at the transport-ready boundary, then call submitted."""
        send = C.POINTER(abi.TpSend)()
        self._call("tp_prepare", conv.instant(sent_at), C.byref(send))
        if not send:
            return None
        try:
            view = self._lib.tp_send_view(send)
            return Outgoing(view.token, Channel(view.channel), conv.blob(view.bytes))
        finally:
            self._lib.tp_send_free(send)

    def submitted(self, token: int, success: bool):
        if not isinstance(success, bool):
            raise TypeError("success must be a bool")
        self._call("tp_submitted", conv.integer(token, conv.U64_MAX), success)

    def next_deadline(self) -> int | None:
        with self._lock:
            if self._in_callback:
                raise ProtocolError("Admission callbacks cannot reenter the same peer")
            if not self._release.alive:
                raise ProtocolError("Peer has been released")
            return conv.optional(self._lib.tp_next_deadline(self._peer))

    def poll(self) -> list[Event]:
        """Drain one batch. All returned Python objects own their data."""
        batch = C.POINTER(abi.TpEvents)()
        self._call("tp_poll", C.byref(batch))
        try:
            return [conv.event(self._lib.tp_events_get(batch, i).contents)
                    for i in range(self._lib.tp_events_len(batch))]
        finally:
            self._lib.tp_events_free(batch)


class Client(_Peer):
    """One connection. precision_ns is the host clock's resolution or read cost.

    An at_capacity event ends this session. Wait its retry_after_ns before
    opening a new connection to the same operator and starting a fresh Client.
    """
    def __init__(self, precision_ns: int = 1, startup_count: int = 4):
        self._create("tp_client_new", conv.integer(precision_ns, conv.U64_MAX, 1),
                     conv.integer(startup_count, 8, 1))

    def start(self):
        self._call("tp_client_start")

    def subscribe(self, request: Request):
        self._call("tp_client_subscribe", C.byref(conv.request_view(request)))

    def unsubscribe(self, id: int):
        self._call("tp_client_unsubscribe", conv.integer(id, conv.U32_MAX))

    def update_schedule(self, id: int, timing: Timing):
        self._call("tp_client_update_schedule", conv.integer(id, conv.U32_MAX), conv.timing_view(timing))

    def tick(self, now: int):
        self._call("tp_client_tick", conv.instant(now))

    def next_send_size(self) -> tuple[Channel, int] | None:
        channel, size = C.c_uint8(), C.c_size_t()
        self._call("tp_client_next_send_size", C.byref(channel), C.byref(size))
        return (Channel(channel.value), size.value) if channel.value else None

    def observe_delivery(self, id: int, acquired_at: int, received_at: int, clock: ClockEstimate,
                         upper_offset_ns: int, position: int | None = None):
        """Queue an opt-in delivery-lead event from this publication's timing bounds."""
        estimate = abi.TpClockEstimate(1, conv.wide_view(clock.offset_ns), conv.integer(clock.delay_ns, conv.U64_MAX),
                                       conv.instant(clock.observed_at), clock.rate)
        pos = None if position is None else C.byref(conv.wide_view(position))
        self._call("tp_client_observe_delivery", conv.integer(id, conv.U32_MAX), conv.instant(acquired_at),
                   conv.instant(received_at), estimate, conv.wide_view(upper_offset_ns), pos)

    def probe(self):
        self._call("tp_client_probe")

    def clock(self, now: int) -> ClockEstimate | None:
        estimate = abi.TpClockEstimate()
        self._call("tp_client_clock", conv.instant(now), C.byref(estimate))
        return conv.clock(estimate)

    def select(self, id: int, effect_at: int | None = None):
        """Queue a selected event for the effect instant in server clock time."""
        self._call("tp_client_select", conv.integer(id, conv.U32_MAX), conv.optional_instant(effect_at))

    def disconnect(self):
        self._call("tp_client_disconnect")


class Server(_Peer):
    def __init__(self, capabilities: Capabilities, message_limit: int = 1_048_576):
        self._create("tp_server_new", C.byref(conv.catalog_view(capabilities)),
                     conv.integer(message_limit, conv.SIZE_MAX, 1))

    def receive(self, channel: Channel, data: bytes, received_at: int, admit=None):
        """Optionally admit(Request) at receipt, returning None or a rejection reason."""
        if admit is None:
            return super().receive(channel, data, received_at)
        errors = []
        reasons = []

        @abi.TpAdmission
        def validate(_context, req, reason):
            self._in_callback = True
            try:
                message = admit(conv.request(req.contents))
                if message is None:
                    return 0
                if not isinstance(message, str):
                    raise TypeError("Admission must return a rejection reason or None")
                reasons.append(conv.bytes_view(message.encode()))
            except BaseException as exc:
                errors.append(exc)
                reasons.append(conv.bytes_view(b"Host admission failed"))
            finally:
                self._in_callback = False
            reason[0] = reasons[-1]
            return 1

        self._call("tp_server_receive_with_admission", conv.integer(channel, 2, 1),
                   conv.bytes_view(data), conv.instant(received_at), validate, None)
        if errors:
            raise errors[0]

    def requested_target(self, id: int, now: int) -> int | None:
        target = abi.TpOptionalU64()
        self._call("tp_server_requested_target", conv.integer(id, conv.U32_MAX),
                   conv.instant(now), C.byref(target))
        return conv.optional(target)

    def set_rate_limit(self, hz: float):
        self._call("tp_server_set_rate_limit", hz)

    def observe(self, id: int, number: int, acquired_at: int, predicted_for: int | None, bundles):
        """Publish typed acquisition values in accepted layout order.

        Use bool for bit values, int for unsigned counters, Signed for signed
        integers, and float or a tuple of floats for numerical components.
        """
        views = conv.values_view(bundles)
        self._call("tp_server_observe", conv.integer(id, conv.U32_MAX), conv.integer(number, conv.U64_MAX),
                   conv.instant(acquired_at), conv.optional_instant(predicted_for), views, len(views))

    def retire(self, id: int, reason: str):
        self._call("tp_server_retire", conv.integer(id, conv.U32_MAX), conv.bytes_view(reason.encode()))

    def invalidate(self, id: int):
        self._call("tp_server_invalidate", conv.integer(id, conv.U32_MAX))

    def at_capacity(self):
        """Queue the final reliable notice. On closed, drain the transport before closing it."""
        self._call("tp_server_at_capacity")

    def disconnect(self):
        self._call("tp_server_close")
