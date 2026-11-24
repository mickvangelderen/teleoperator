// Viewer labels, editing and rendering helpers for the Rust client’s v1 data model.
// Operator binding bounds, including the tag; WebRTC handles fragmentation.
export const MAX_CLIENT_MESSAGE = 65_535;
export const kindNames = ["invalid", "generic", "pressed", "press_count", "release_count", "touched", "touch_count", "untouch_count", "trigger", "thumbstick", "pose", "revision", "position_valid", "orientation_valid", "position_tracked", "orientation_tracked", "confidence"];
export const formatNames = ["invalid", "bit", "u8", "u16", "u32", "u64", "i8", "i16", "i32", "i64", "f32", "f64", "unorm8", "unorm16", "snorm8", "snorm16"];
export const spaceNames = ["absent", "view", "local", "stage", "local_floor", "parent", "model"];
export const referenceKinds = { press_count_sample: 3, release_count_sample: 4, touch_count_sample: 6, untouch_count_sample: 7, position_valid_sample: 12, orientation_valid_sample: 13, position_tracked_sample: 14, orientation_tracked_sample: 15, confidence_sample: 16 } as const;
export type ReferenceField = keyof typeof referenceKinds;
export type Descriptor = { id: string; name: string; description: string; kind: number; formats: number[]; group: number; spaces: number[]; revision_of?: number } & Partial<Record<ReferenceField, number | null>>;
export const referenceFields = (kind: number): ReferenceField[] => kind === 2 ? ["press_count_sample", "release_count_sample"] : kind === 5 ? ["touch_count_sample", "untouch_count_sample"] : kind === 10 ? ["position_valid_sample", "orientation_valid_sample", "position_tracked_sample", "orientation_tracked_sample", "confidence_sample"] : [];
export const preferredFormat = (d: Descriptor) => d.kind === 10 && d.formats.includes(10) ? 10 : d.formats.includes(3) ? 3 : d.formats[0];
export type Joint = { parent: number; pose_sample: number; rest_pose_sample: number };
export type Capabilities = { groups: number[]; descriptors: Descriptor[]; skeletons: { joints: Joint[] }[] };
export function restGroup(c: Capabilities, group: number) {
  const live = new Set(c.skeletons.flatMap(s => s.joints.map(j => j.pose_sample)));
  const rest = new Set(c.skeletons.flatMap(s => s.joints.map(j => j.rest_pose_sample)).filter(i => !live.has(i)));
  return c.descriptors.some((d, i) => d.group === group && rest.has(i))
    && c.descriptors.every((d, i) => d.group !== group || rest.has(i) || d.kind === 11);
}
export type Selection = { descriptor: number; format: number; space: number };
export const NON_MAX = 0xffffffffffffffffn;
export type Timing = { interval: bigint; phase: bigint; predictionOffset: bigint };
export const timing = (rate: number, phase = 0n, predictionOffset = 0n): Timing => {
  if (!Number.isFinite(rate) || rate <= 0) throw new Error("Invalid publication rate");
  const result = { interval: BigInt(Math.ceil(1e9 / rate)), phase, predictionOffset };
  validateTiming(result); return result;
};
export const publicationRate = (r: Timing) => 1e9 / Number(r.interval);
export function validateTiming(t: Timing) {
  if (!([t.interval, t.phase, t.predictionOffset].every(v => typeof v === "bigint" && v >= 0n && v < NON_MAX)
    && t.interval > 0n)) throw new Error("Invalid publication timing");
}
export type SequenceNumberFormat = 1 | 2 | 3;
export const sequenceWidth = (format: SequenceNumberFormat | null) => format === null ? 0 : 2 ** format;
export type Request = Timing & { id: number; group: number; delivery: number; sequenceNumberFormat: SequenceNumberFormat | null; bundles: Selection[][] };
export const bindings = (r: Request) => r.bundles.flat();
export const changedOnly = (r: Request) => r.bundles[0].length === 0;
export type Value = boolean | number | bigint | number[];
export type Packet = { id: number; timestamp: bigint; predictedFor: bigint | null; sequenceNumber: bigint | null; bundles: (Value[] | null)[] };
export const components = (kind: number) => kind === 9 ? 2 : kind === 10 ? 7 : 1;
export const width = (format: number) => [0, 0, 1, 2, 4, 8, 1, 2, 4, 8, 4, 8, 1, 2, 1, 2][format] ?? 0;
export const counterKind = (kind: number) => [3, 4, 6, 7, 11].includes(kind);
