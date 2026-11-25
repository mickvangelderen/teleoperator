# Capacity disconnect and recovery

When a [polling loop experiences sustained overload](../bindings/operator.md#polling-overload), consider connections with at least one currently active subscription on that loop.
Select the most recently established of those connections, using connection establishment order even when subscriptions were accepted in a different order.

Deliver one [AtCapacity](../types/AtCapacity.md) as the final reliable protocol message to the selected client, then close its entire connection, including both channels and every subscription on other polling loops.
Use an orderly close that lets the reliable transport deliver the notice.
Closing a transport that discards a locally queued notice does not complete this procedure.
The notice itself identifies the reason.
No per-subscription termination messages or client acknowledgment are needed.
Replan the affected loops.
Another capacity disconnect requires fresh evidence of sustained overload gathered after the preceding disconnect.

A client receiving AtCapacity treats the session as ending.
It backs off before attempting to reconnect to that operator.
The backoff is a positive delay chosen by the client.
Once it reconnects, it negotiates the version, receives fresh capabilities and subscribes again through the [normal subscription flow](03-subscription.md).
No previously accepted subscription or timing, sequence or acknowledgment state carries into the new session.

Requirements: [OP-0004](../../design/requirements/operator/OP-0004.md), [PRO-0002](../../design/requirements/protocol/PRO-0002.md), [PRO-0005](../../design/requirements/protocol/PRO-0005.md), [PRO-0024](../../design/requirements/protocol/PRO-0024.md).
