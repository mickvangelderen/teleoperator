"""Typed host data. All absolute instants and durations are integer nanoseconds."""
from dataclasses import dataclass
from enum import IntEnum


class Channel(IntEnum):
    UNRELIABLE = 1
    RELIABLE = 2


@dataclass(frozen=True)
class Timing:
    interval: int
    phase: int = 0
    prediction_offset: int = 0


@dataclass(frozen=True)
class Descriptor:
    id: str
    kind: int
    formats: tuple[int, ...]
    group: int = 0
    name: str = ""
    description: str = ""
    spaces: tuple[int, ...] = ()
    press_count_sample: int | None = None
    release_count_sample: int | None = None
    touch_count_sample: int | None = None
    untouch_count_sample: int | None = None
    position_valid_sample: int | None = None
    orientation_valid_sample: int | None = None
    position_tracked_sample: int | None = None
    orientation_tracked_sample: int | None = None
    confidence_sample: int | None = None
    revision_of: int | None = None


@dataclass(frozen=True)
class Joint:
    parent: int
    pose_sample: int
    rest_pose_sample: int


@dataclass(frozen=True)
class Capabilities:
    groups: tuple[float, ...]
    descriptors: tuple[Descriptor, ...]
    skeletons: tuple[tuple[Joint, ...], ...] = ()


@dataclass(frozen=True)
class Binding:
    descriptor: int
    format: int
    space: int = 0


@dataclass(frozen=True)
class Request:
    id: int
    group: int
    channel: Channel
    timing: Timing
    bundles: tuple[tuple[Binding, ...], ...]
    sequence_format: int | None = None


class Signed(int):
    """Explicit signed representation, including positive signed integers."""


Sample = bool | int | float | tuple[float, ...]


@dataclass(frozen=True)
class Observation:
    index: int
    acquired_at: int
    predicted_for: int | None
    received_at: int
    sequence: int | None
    position: int
    values: tuple[Sample, ...]
    counter_deltas: tuple[int | None, ...]

    def sample_lag(self, effect_at: int) -> int | None:
        """Signed nanoseconds by which represented time trails the expected display time.

        For motor control, effect_at is when the commanded output is expected to
        take effect. Both instants use the server clock.
        """
        return None if self.predicted_for is None else effect_at - self.predicted_for


@dataclass(frozen=True)
class Outgoing:
    token: int
    channel: Channel
    data: bytes


@dataclass(frozen=True)
class ClockEstimate:
    offset_ns: int
    delay_ns: int
    observed_at: int
    rate: float


@dataclass(frozen=True)
class Event:
    kind: str
    id: int | None = None
    version: int | None = None
    reason: str | None = None
    capabilities: Capabilities | None = None
    request: Request | None = None
    bundles: tuple[Observation | None, ...] = ()
    estimate: ClockEstimate | None = None
    residual_ns: int | None = None
    delay_ns: int | None = None
    received_at: int | None = None
    clock_update: str | None = None
    lead_ns: int | None = None
    retry_after_ns: int | None = None
