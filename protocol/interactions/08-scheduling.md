# Publication timing

The subscription's `interval`, `phase` and `prediction_offset` govern both channels and all bundles.
A change marks a bundle pending without bypassing the interval.

## Scheduled slots

All durations are integer nanoseconds; phase refers to the [server clock origin](../types/Instant.md).
For server time `t`, the next slot at or after `t` is:

```text
next_publication_time(t) = t + ((phase - t) mod interval)
target_time(t) = next_publication_time(t) + prediction_offset
```

Modulo has a nonnegative result, so phase values are equivalent modulo interval.
Compute without unsigned underflow or overflow.
An unrepresentable next slot or target is unavailable; it must not wrap or become the absence sentinel.

The [pending bundle rules](04-publication.md#bundle-state) determine which bundles to include.
Serve each slot at most once; after serving or skipping it, consider only later slots.

`prediction_offset` requests a prediction target; it does not establish the source's actual target.
[Publication.predicted_for](../types/Publication.md) reports that actual target only when available.
No particular device prediction algorithm is prescribed.

## Live schedule changes

[UpdateSchedule](../types/UpdateSchedule.md) atomically replaces the three timing fields in reliable receive order.
It preserves bundle state, acknowledgment history and sequence numbering.
Use the next slot at or after processing the update under the new timing.
Already submitted messages are not withdrawn, and there is no cross-channel delivery boundary or response message.

## Client timing guidance

Using the client's current server-clock estimate, a desired consumption event can guide timing:

```text
prediction_offset = transit_delay + processing_delay + arrival_margin
scheduled_publication_time = consumption_time - prediction_offset + server_minus_client_offset
phase = scheduled_publication_time mod interval
```

These are estimation hints, not guaranteed latency or prediction accuracy.
See [clock estimation](07-clock-estimation.md).

Requirements: [PRO-0024](../../design/requirements/protocol/PRO-0024.md), [PRO-0026](../../design/requirements/protocol/PRO-0026.md), [PRO-0027](../../design/requirements/protocol/PRO-0027.md), [PRO-0028](../../design/requirements/protocol/PRO-0028.md), [PRO-0029](../../design/requirements/protocol/PRO-0029.md).
