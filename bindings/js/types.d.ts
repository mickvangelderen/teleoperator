export type Channel = 1 | 2;
export type SequenceFormat = "U16" | "U32" | "U64";
export interface Timing { interval: bigint; phase: bigint; prediction_offset: bigint; }
export interface Binding { descriptor: number; format: number; space: number; }
export interface Request extends Timing {
  id: number; group: number; channel: Channel; sequence_number_format: SequenceFormat | null;
  bundles: Binding[][];
}
export interface Descriptor {
  id: string; name: string; description: string; kind: number; group: number;
  formats: number[]; spaces: number[];
  press_count_sample?: number | null; release_count_sample?: number | null;
  touch_count_sample?: number | null; untouch_count_sample?: number | null;
  position_valid_sample?: number | null; orientation_valid_sample?: number | null;
  position_tracked_sample?: number | null; orientation_tracked_sample?: number | null;
  confidence_sample?: number | null; revision_of?: number | null;
}
export interface Joint { parent: number; pose_sample: number; rest_pose_sample: number; }
export interface Capabilities { groups: number[]; descriptors: Descriptor[]; skeletons: Joint[][]; }
export type Value = { Bit: boolean } | { Unsigned: bigint } | { Signed: bigint } | { Numbers: number[] };
export interface Acquisition {
  id: number; number: bigint; acquired_at: bigint; predicted_for: bigint | null; bundles: Value[][];
}
export interface ClockEstimate { offset_ns: bigint; delay_ns: bigint; observed_at: bigint; rate: number; }
export interface ClockObservation { residual_ns: bigint; delay_ns: bigint; received_at: bigint; }
export interface DeliveryObservation {
  acquired_at: bigint; received_at: bigint; clock: ClockEstimate; upper_offset_ns: bigint; position: bigint | null;
}
export type ClientCommand = "Start" | "Probe" | "Disconnect"
  | { Subscribe: Request } | { Unsubscribe: { id: number } }
  | { UpdateSchedule: { id: number; timing: Timing } } | { Tick: { now: bigint } }
  | { Select: { id: number; effect_at: bigint | null } }
  | { ObserveDelivery: { id: number; sample: DeliveryObservation } };
export interface ReceivedBundle {
  index: bigint; acquired_at: bigint; predicted_for: bigint | null; received_at: bigint;
  sequence: bigint | null; position: bigint; values: Value[]; counter_deltas: (bigint | null)[];
}
export type ClientEvent =
  { Negotiated: { version: number } } | { Capabilities: Capabilities } | { Accepted: { id: number } }
  | { Rejected: { id: number; reason: string | null } } | { Ended: { id: number; reason: string } }
  | { Publication: { id: number; bundles: ReceivedBundle[] } }
  | { Selected: { id: number; bundles: (ReceivedBundle | null)[] } }
  | { Clock: { observation: ClockObservation; update: "Observed" | "Aligned" | "OriginChanged"; estimate: ClockEstimate | null } }
  | { DeliveryLead: { id: number; nanoseconds: bigint | null } } | { Closed: { reason: string } }
  /** Terminal notice. Wait retry_after_ns before opening a fresh session with this operator. */
  | { AtCapacity: { retry_after_ns: bigint } };
export type ServerEvent = "Negotiated" | "Closed" | { Accepted: Request }
  | { ScheduleUpdated: Request } | { Ended: { id: number; reason: string } };
export interface PreparedSend { token: bigint; channel: Channel; bytes: Uint8Array; }
export type ReceiveOutcome = { publication: number } | "discarded" | "control" | "clock";
export interface SelectionKey { position: bigint; received_at: bigint; predicted_for: bigint | null; }
