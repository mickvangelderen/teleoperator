# AtCapacity

Server-to-client notification on the reliable channel after capability advertisement.
The complete message consists of the single byte `0x0E`.
Its payload is empty.
The notice applies to the receiving connection as a whole and identifies sustained polling overload as the reason for the impending disconnect.
Receiving it triggers the [capacity recovery procedure](../interactions/09-capacity.md).

Requirements: [OP-0004](../../design/requirements/operator/OP-0004.md), [PRO-0002](../../design/requirements/protocol/PRO-0002.md), [PRO-0005](../../design/requirements/protocol/PRO-0005.md).
