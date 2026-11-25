"""Copy between host objects and ABI views. ctypes retains nested input arrays."""
import ctypes as C
from . import _abi as abi
from .model import (Binding, Capabilities, Channel, ClockEstimate, Descriptor, Event,
                    Joint, Observation, Request, Signed, Timing)

U32_MAX = (1 << 32) - 1
U64_MAX = (1 << 64) - 1
SIZE_MAX = (1 << (C.sizeof(C.c_size_t) * 8)) - 1


def integer(value, maximum, minimum=0):
    if not isinstance(value, int) or isinstance(value, bool) or not minimum <= value <= maximum:
        raise ValueError(f"Expected an integer in [{minimum}, {maximum}], got {value!r}")
    return value


def instant(value):
    return integer(value, U64_MAX - 1)


def optional_instant(value):
    return abi.TpOptionalU64(0, 0) if value is None else abi.TpOptionalU64(1, instant(value))


def optional(view):
    return view.value if view.present else None


def wide_view(value):
    integer(value, (1 << 127) - 1, -(1 << 127))
    return abi.TpI128(value >> 64, value & U64_MAX)


def wide(view):
    return (view.high << 64) | view.low


def bytes_view(data):
    if not isinstance(data, (bytes, bytearray, memoryview)):
        raise TypeError("Expected a bytes-like value")
    data = bytes(data)
    buf = (C.c_uint8 * len(data)).from_buffer_copy(data)
    return abi.TpBytes(buf, len(buf))


def blob(view):
    return C.string_at(view.ptr, view.len) if view.len else b""


def array(typ, items):
    items = tuple(items)
    return (typ * len(items))(*items)


_REFERENCES = tuple(name for name, _ in abi.TpDescriptor._fields_
                    if name.endswith("_sample") or name == "revision_of")


def descriptor_view(d):
    refs = {name: U32_MAX if getattr(d, name) is None else integer(getattr(d, name), U32_MAX - 1)
            for name in _REFERENCES}
    return abi.TpDescriptor(id=bytes_view(d.id.encode()), name=bytes_view(d.name.encode()),
                            description=bytes_view(d.description.encode()), kind=integer(d.kind, 255),
                            formats=bytes_view(bytes(integer(f, 255) for f in d.formats)),
                            group=integer(d.group, U32_MAX - 1),
                            spaces=bytes_view(bytes(integer(s, 255) for s in d.spaces)), **refs)


def descriptor(view):
    refs = {name: None if getattr(view, name) == U32_MAX else getattr(view, name) for name in _REFERENCES}
    return Descriptor(id=blob(view.id).decode(), name=blob(view.name).decode(),
                      description=blob(view.description).decode(), kind=view.kind, group=view.group,
                      formats=tuple(blob(view.formats)), spaces=tuple(blob(view.spaces)), **refs)


def catalog_view(catalog):
    groups = array(C.c_float, catalog.groups)
    descriptors = array(abi.TpDescriptor, (descriptor_view(d) for d in catalog.descriptors))
    skeletons = []
    for skeleton in catalog.skeletons:
        joints = array(abi.TpJoint, (abi.TpJoint(integer(j.parent, U32_MAX - 1),
            integer(j.pose_sample, U32_MAX - 1), integer(j.rest_pose_sample, U32_MAX - 1)) for j in skeleton))
        skeletons.append(abi.TpSkeleton(joints, len(joints)))
    return abi.TpCatalog(groups, len(groups), descriptors, len(descriptors),
                         array(abi.TpSkeleton, skeletons), len(skeletons))


def catalog(c):
    return Capabilities(tuple(c.groups[:c.group_count]),
                        tuple(descriptor(d) for d in c.descriptors[:c.descriptor_count]),
                        tuple(tuple(Joint(j.parent, j.pose_sample, j.rest_pose_sample)
                                    for j in s.joints[:s.count]) for s in c.skeletons[:c.skeleton_count]))


def timing_view(t):
    return abi.TpTiming(integer(t.interval, U64_MAX - 1, 1), instant(t.phase), instant(t.prediction_offset))


def request_view(req):
    bundles = []
    for bundle in req.bundles:
        bindings = array(abi.TpBinding, (abi.TpBinding(integer(b.descriptor, U32_MAX - 1),
                         integer(b.format, 255), integer(b.space, 255)) for b in bundle))
        bundles.append(abi.TpBindings(bindings, len(bindings)))
    sequence = 0 if req.sequence_format is None else integer(req.sequence_format, 3, 1)
    return abi.TpRequest(integer(req.id, U32_MAX), integer(req.group, U32_MAX - 1),
                         integer(req.channel, 2, 1), timing_view(req.timing), sequence,
                         array(abi.TpBindings, bundles), len(bundles))


def request(r):
    timing = Timing(r.timing.interval, r.timing.phase, r.timing.prediction_offset)
    bundles = tuple(tuple(Binding(b.descriptor, b.format, b.space) for b in row.bindings[:row.count])
                    for row in r.bundles[:r.bundle_count])
    return Request(r.id, r.group, Channel(r.channel), timing, bundles, r.sequence_format or None)


def value_view(v):
    if isinstance(v, bool):
        return abi.TpValue(tag=1, unsigned_value=int(v))
    if isinstance(v, Signed) or (isinstance(v, int) and v < 0):
        return abi.TpValue(tag=3, signed_value=integer(v, (1 << 63) - 1, -(1 << 63)))
    if isinstance(v, int):
        return abi.TpValue(tag=2, unsigned_value=integer(v, U64_MAX))
    components = array(C.c_double, (v,) if isinstance(v, float) else v)
    return abi.TpValue(tag=4, components=components, count=len(components))


def values_view(bundles):
    rows = []
    for bundle in bundles:
        values = array(abi.TpValue, (value_view(v) for v in bundle))
        rows.append(abi.TpValues(values, len(values)))
    return array(abi.TpValues, rows)


def value(v):
    if v.tag == 1:
        return bool(v.unsigned_value)
    if v.tag == 2:
        return v.unsigned_value
    if v.tag == 3:
        return Signed(v.signed_value)
    if v.tag == 4:
        ns = tuple(v.components[:v.count])
        return ns[0] if len(ns) == 1 else ns
    raise ValueError("Unknown native value tag")


def clock(c):
    return ClockEstimate(wide(c.offset_ns), c.delay_ns, c.observed_at, c.rate) if c.present else None


def observation(o):
    if not o.present:
        return None
    return Observation(o.index, o.acquired_at, optional(o.predicted_for), o.received_at,
                       optional(o.sequence), wide(o.position), tuple(value(v) for v in o.values[:o.count]),
                       tuple(optional(d) for d in o.counter_deltas[:o.count]))


def event(e):
    if e.tag == 1:
        return Event("negotiated", version=e.version)
    if e.tag == 2:
        return Event("capabilities", capabilities=catalog(e.catalog))
    if e.tag in (3, 6):
        return Event("accepted" if e.tag == 3 else "schedule_updated", id=e.id,
                     request=request(e.request) if e.request.bundle_count else None)
    if e.tag in (4, 5, 11):
        return Event({4: "rejected", 5: "ended", 11: "closed"}[e.tag], id=e.id if e.tag != 11 else None,
                     reason=blob(e.reason).decode() if e.reason.ptr else None)
    if e.tag in (7, 8):
        return Event("publication" if e.tag == 7 else "selected", id=e.id,
                     bundles=tuple(observation(o) for o in e.observations[:e.observation_count]))
    if e.tag == 9:
        return Event("clock", residual_ns=wide(e.residual_ns), delay_ns=e.delay_ns,
                     received_at=e.received_at, estimate=clock(e.clock),
                     clock_update=("observed", "aligned", "origin_changed")[e.clock_update])
    if e.tag == 10:
        return Event("delivery_lead", id=e.id, lead_ns=optional(e.delivery_lead_ns))
    if e.tag == 12:
        return Event("at_capacity", retry_after_ns=e.delay_ns)
    raise ValueError("Unknown native event tag")
