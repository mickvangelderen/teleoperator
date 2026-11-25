"""Generated from teleoperator.h with tools/generate_abi.py."""
import ctypes as C

class TpEvents(C.Structure):
    pass

class TpPeer(C.Structure):
    pass

class TpSend(C.Structure):
    pass

class TpBytes(C.Structure):
    pass

class TpDescriptor(C.Structure):
    pass

class TpJoint(C.Structure):
    pass

class TpSkeleton(C.Structure):
    pass

class TpCatalog(C.Structure):
    pass

class TpOutgoing(C.Structure):
    pass

class TpOptionalU64(C.Structure):
    pass

class TpTiming(C.Structure):
    pass

class TpBinding(C.Structure):
    pass

class TpBindings(C.Structure):
    pass

class TpRequest(C.Structure):
    pass

class TpI128(C.Structure):
    pass

class TpValue(C.Structure):
    pass

class TpObservation(C.Structure):
    pass

class TpClockEstimate(C.Structure):
    pass

class TpEvent(C.Structure):
    pass

class TpValues(C.Structure):
    pass

TpBytes._fields_ = [
    ("ptr", C.POINTER(C.c_uint8)),
    ("len", C.c_size_t),
]

TpDescriptor._fields_ = [
    ("id", TpBytes),
    ("name", TpBytes),
    ("description", TpBytes),
    ("kind", C.c_uint8),
    ("formats", TpBytes),
    ("group", C.c_uint32),
    ("spaces", TpBytes),
    ("press_count_sample", C.c_uint32),
    ("release_count_sample", C.c_uint32),
    ("touch_count_sample", C.c_uint32),
    ("untouch_count_sample", C.c_uint32),
    ("position_valid_sample", C.c_uint32),
    ("orientation_valid_sample", C.c_uint32),
    ("position_tracked_sample", C.c_uint32),
    ("orientation_tracked_sample", C.c_uint32),
    ("confidence_sample", C.c_uint32),
    ("revision_of", C.c_uint32),
]

TpJoint._fields_ = [
    ("parent", C.c_uint32),
    ("pose_sample", C.c_uint32),
    ("rest_pose_sample", C.c_uint32),
]

TpSkeleton._fields_ = [
    ("joints", C.POINTER(TpJoint)),
    ("count", C.c_size_t),
]

TpCatalog._fields_ = [
    ("groups", C.POINTER(C.c_float)),
    ("group_count", C.c_size_t),
    ("descriptors", C.POINTER(TpDescriptor)),
    ("descriptor_count", C.c_size_t),
    ("skeletons", C.POINTER(TpSkeleton)),
    ("skeleton_count", C.c_size_t),
]

TpOutgoing._fields_ = [
    ("token", C.c_uint64),
    ("channel", C.c_uint8),
    ("bytes", TpBytes),
]

TpOptionalU64._fields_ = [
    ("present", C.c_uint8),
    ("value", C.c_uint64),
]

TpTiming._fields_ = [
    ("interval", C.c_uint64),
    ("phase", C.c_uint64),
    ("prediction_offset", C.c_uint64),
]

TpBinding._fields_ = [
    ("descriptor", C.c_uint32),
    ("format", C.c_uint8),
    ("space", C.c_uint8),
]

TpBindings._fields_ = [
    ("bindings", C.POINTER(TpBinding)),
    ("count", C.c_size_t),
]

TpRequest._fields_ = [
    ("id", C.c_uint32),
    ("group", C.c_uint32),
    ("channel", C.c_uint8),
    ("timing", TpTiming),
    ("sequence_format", C.c_uint8),
    ("bundles", C.POINTER(TpBindings)),
    ("bundle_count", C.c_size_t),
]

TpI128._fields_ = [
    ("high", C.c_int64),
    ("low", C.c_uint64),
]

TpValue._fields_ = [
    ("tag", C.c_uint8),
    ("unsigned_value", C.c_uint64),
    ("signed_value", C.c_int64),
    ("components", C.POINTER(C.c_double)),
    ("count", C.c_size_t),
]

TpObservation._fields_ = [
    ("present", C.c_uint8),
    ("index", C.c_size_t),
    ("acquired_at", C.c_uint64),
    ("predicted_for", TpOptionalU64),
    ("received_at", C.c_uint64),
    ("sequence", TpOptionalU64),
    ("position", TpI128),
    ("values", C.POINTER(TpValue)),
    ("counter_deltas", C.POINTER(TpOptionalU64)),
    ("count", C.c_size_t),
]

TpClockEstimate._fields_ = [
    ("present", C.c_uint8),
    ("offset_ns", TpI128),
    ("delay_ns", C.c_uint64),
    ("observed_at", C.c_uint64),
    ("rate", C.c_double),
]

TpEvent._fields_ = [
    ("tag", C.c_uint8),
    ("id", C.c_uint32),
    ("version", C.c_uint16),
    ("reason", TpBytes),
    ("catalog", TpCatalog),
    ("request", TpRequest),
    ("observations", C.POINTER(TpObservation)),
    ("observation_count", C.c_size_t),
    ("clock", TpClockEstimate),
    ("residual_ns", TpI128),
    ("delay_ns", C.c_uint64),
    ("received_at", C.c_uint64),
    ("clock_update", C.c_uint8),
    ("delivery_lead_ns", TpOptionalU64),
]

TpValues._fields_ = [
    ("values", C.POINTER(TpValue)),
    ("count", C.c_size_t),
]

TpAdmission = C.CFUNCTYPE(C.c_int32, C.c_void_p, C.POINTER(TpRequest), C.POINTER(TpBytes))

def configure(lib):
    """Set every argument and result width before using the library."""
    lib.tp_last_error.argtypes = []
    lib.tp_last_error.restype = TpBytes
    lib.tp_client_new.argtypes = [C.c_uint64, C.c_size_t, C.POINTER(C.POINTER(TpPeer))]
    lib.tp_client_new.restype = C.c_int32
    lib.tp_server_new.argtypes = [C.POINTER(TpCatalog), C.c_size_t, C.POINTER(C.POINTER(TpPeer))]
    lib.tp_server_new.restype = C.c_int32
    lib.tp_peer_free.argtypes = [C.POINTER(TpPeer)]
    lib.tp_peer_free.restype = None
    lib.tp_receive.argtypes = [C.POINTER(TpPeer), C.c_uint8, TpBytes, C.c_uint64]
    lib.tp_receive.restype = C.c_int32
    lib.tp_prepare.argtypes = [C.POINTER(TpPeer), C.c_uint64, C.POINTER(C.POINTER(TpSend))]
    lib.tp_prepare.restype = C.c_int32
    lib.tp_send_view.argtypes = [C.POINTER(TpSend)]
    lib.tp_send_view.restype = TpOutgoing
    lib.tp_send_free.argtypes = [C.POINTER(TpSend)]
    lib.tp_send_free.restype = None
    lib.tp_submitted.argtypes = [C.POINTER(TpPeer), C.c_uint64, C.c_uint8]
    lib.tp_submitted.restype = C.c_int32
    lib.tp_next_deadline.argtypes = [C.POINTER(TpPeer)]
    lib.tp_next_deadline.restype = TpOptionalU64
    lib.tp_poll.argtypes = [C.POINTER(TpPeer), C.POINTER(C.POINTER(TpEvents))]
    lib.tp_poll.restype = C.c_int32
    lib.tp_events_len.argtypes = [C.POINTER(TpEvents)]
    lib.tp_events_len.restype = C.c_size_t
    lib.tp_events_get.argtypes = [C.POINTER(TpEvents), C.c_size_t]
    lib.tp_events_get.restype = C.POINTER(TpEvent)
    lib.tp_events_free.argtypes = [C.POINTER(TpEvents)]
    lib.tp_events_free.restype = None
    lib.tp_client_start.argtypes = [C.POINTER(TpPeer)]
    lib.tp_client_start.restype = C.c_int32
    lib.tp_client_subscribe.argtypes = [C.POINTER(TpPeer), C.POINTER(TpRequest)]
    lib.tp_client_subscribe.restype = C.c_int32
    lib.tp_client_unsubscribe.argtypes = [C.POINTER(TpPeer), C.c_uint32]
    lib.tp_client_unsubscribe.restype = C.c_int32
    lib.tp_client_update_schedule.argtypes = [C.POINTER(TpPeer), C.c_uint32, TpTiming]
    lib.tp_client_update_schedule.restype = C.c_int32
    lib.tp_client_tick.argtypes = [C.POINTER(TpPeer), C.c_uint64]
    lib.tp_client_tick.restype = C.c_int32
    lib.tp_client_probe.argtypes = [C.POINTER(TpPeer)]
    lib.tp_client_probe.restype = C.c_int32
    lib.tp_client_disconnect.argtypes = [C.POINTER(TpPeer)]
    lib.tp_client_disconnect.restype = C.c_int32
    lib.tp_client_select.argtypes = [C.POINTER(TpPeer), C.c_uint32, TpOptionalU64]
    lib.tp_client_select.restype = C.c_int32
    lib.tp_client_clock.argtypes = [C.POINTER(TpPeer), C.c_uint64, C.POINTER(TpClockEstimate)]
    lib.tp_client_clock.restype = C.c_int32
    lib.tp_server_observe.argtypes = [C.POINTER(TpPeer), C.c_uint32, C.c_uint64, C.c_uint64, TpOptionalU64, C.POINTER(TpValues), C.c_size_t]
    lib.tp_server_observe.restype = C.c_int32
    lib.tp_server_retire.argtypes = [C.POINTER(TpPeer), C.c_uint32, TpBytes]
    lib.tp_server_retire.restype = C.c_int32
    lib.tp_server_invalidate.argtypes = [C.POINTER(TpPeer), C.c_uint32]
    lib.tp_server_invalidate.restype = C.c_int32
    lib.tp_server_at_capacity.argtypes = [C.POINTER(TpPeer)]
    lib.tp_server_at_capacity.restype = C.c_int32
    lib.tp_server_close.argtypes = [C.POINTER(TpPeer)]
    lib.tp_server_close.restype = C.c_int32
    lib.tp_client_next_send_size.argtypes = [C.POINTER(TpPeer), C.POINTER(C.c_uint8), C.POINTER(C.c_size_t)]
    lib.tp_client_next_send_size.restype = C.c_int32
    lib.tp_client_observe_delivery.argtypes = [C.POINTER(TpPeer), C.c_uint32, C.c_uint64, C.c_uint64, TpClockEstimate, TpI128, C.POINTER(TpI128)]
    lib.tp_client_observe_delivery.restype = C.c_int32
    lib.tp_server_receive_with_admission.argtypes = [C.POINTER(TpPeer), C.c_uint8, TpBytes, C.c_uint64, TpAdmission, C.c_void_p]
    lib.tp_server_receive_with_admission.restype = C.c_int32
    lib.tp_server_requested_target.argtypes = [C.POINTER(TpPeer), C.c_uint32, C.c_uint64, C.POINTER(TpOptionalU64)]
    lib.tp_server_requested_target.restype = C.c_int32
    lib.tp_server_set_rate_limit.argtypes = [C.POINTER(TpPeer), C.c_double]
    lib.tp_server_set_rate_limit.restype = C.c_int32
