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

At acceptance, set `t` to the server time of acceptance.
The formula gives the first scheduled slot even when no timing history exists.
An acceptance exactly on phase makes that instant eligible.
An acceptance between slots uses the next phase-aligned slot.
For example, with interval 20 ms, phase 5 ms and prediction offset 30 ms, acceptance at 100 ms schedules the first slot at 105 ms with a requested target of 135 ms. Each acquisition for a slot uses that slot's target, including when the query starts early.

The [pending bundle rules](04-publication.md#bundle-state) determine whether there is anything to submit.
Serve each slot at most once.
After serving or skipping slot `P`, take the first slot strictly after `P` and at or after the current time.
This passes over elapsed slots without catch-up bursts.
The operator plans acquisition to meet the scheduled submission time and submits each resulting publication as soon as the values are acquired and encoded.
Actual submission can therefore be early or late.
It does not change the phase or the slot used for the requested prediction target.
See the [operator polling policy](../bindings/operator.md#polling-and-scheduling).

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

Requirements: [OP-0004](../../design/requirements/operator/OP-0004.md), [PRO-0024](../../design/requirements/protocol/PRO-0024.md), [PRO-0026](../../design/requirements/protocol/PRO-0026.md), [PRO-0027](../../design/requirements/protocol/PRO-0027.md), [PRO-0028](../../design/requirements/protocol/PRO-0028.md), [PRO-0029](../../design/requirements/protocol/PRO-0029.md).
