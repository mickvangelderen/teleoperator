// Drive the viewer's real Rust session with in-memory wire messages.
import { Session as ViewerSession } from "../src/session";
import { offer } from "./protocol-wire";
import type { Request, ServerMessage, Timing } from "./protocol-wire";
import { Server } from "../src/wasm-client";

export { selectedBundle } from "../src/session";

function submitted(session: ViewerSession, now: number) {
  const outgoing = session.prepare(now);
  if (!outgoing) throw new Error("Expected a queued protocol message");
  session.submitted(outgoing.token, true);
  return outgoing.bytes;
}

function encoded(message: ServerMessage): Uint8Array {
  if (message.tag === 2) return Uint8Array.of(2, message.version & 255, message.version >> 8);
  if (message.tag === 3) {
    const { skeletons, ...catalog } = message.capabilities;
    const server = new Server({ ...catalog, skeletons: skeletons.map(s => s.joints) }, 1 << 20);
    try {
      server.receive(2, offer(), 0n);
      const selection = server.prepare(0n)!;
      server.submitted(selection.token, true);
      return server.prepare(0n)!.bytes;
    } finally { server.free(); }
  }
  if (message.tag === 9) return taggedPublication(message.body);
  if (message.tag === 14) return Uint8Array.of(14);
  const reason = "reason" in message ? message.reason : undefined;
  const text = reason === undefined ? undefined : new TextEncoder().encode(reason);
  const start = message.tag === 6 ? 6 : 5;
  const result = new Uint8Array(start + (text ? 4 + text.length : 0));
  result[0] = message.tag;
  const view = new DataView(result.buffer);
  view.setUint32(1, message.id, true);
  if (message.tag === 6) result[5] = text ? 1 : 0;
  if (text) { view.setUint32(start, text.length, true); result.set(text, start + 4); }
  return result;
}

function taggedPublication(body: Uint8Array) {
  const bytes = new Uint8Array(1 + body.length);
  bytes[0] = 9;
  bytes.set(body, 1);
  return bytes;
}

export function receive(session: ViewerSession, message: ServerMessage, now = 0) {
  if (message.tag === 2) session.start();
  // A test which supplies an immediate response simulates successful submission.
  while (session.nextSendSize()?.[0] === 2) submitted(session, now);
  return session.control(encoded(message), now);
}

export function tracking(session: ViewerSession, body: Uint8Array, arrived: number, delivery = 1, consumerClock?: () => number) {
  const bytes = taggedPublication(body);
  return delivery === 1 ? session.unreliable(bytes, arrived, consumerClock) : session.control(bytes, arrived, consumerClock);
}

export function acknowledgments(session: ViewerSession) {
  const result: Uint8Array[] = [];
  while (session.nextSendSize()?.[0] === 1) {
    const bytes = submitted(session, 0);
    if (bytes[0] !== 13) throw new Error(`Expected an acknowledgment, got ${bytes[0]}`);
    result.push(bytes);
  }
  return result;
}

export class Session extends ViewerSession {
  receive(message: ServerMessage) { return receive(this, message); }
  tracking(body: Uint8Array, arrived: number, delivery = 1, consumerClock?: () => number) {
    return tracking(this, body, arrived, delivery, consumerClock);
  }
  takeAcknowledgments() { return acknowledgments(this); }
  override start() { super.start(); return submitted(this, 0); }
  override request(request: Request, computeLeadNs?: bigint) { super.request(request, computeLeadNs); return submitted(this, 0); }
  override stop(id: number) { super.stop(id); return submitted(this, 0); }
  override changeSchedule(id: number, timing: Timing, now?: number, computeLeadNs?: bigint) { super.changeSchedule(id, timing, now, computeLeadNs); return submitted(this, 0); }
  requestClock(now: number) {
    if (this.phase !== "ready") return;
    this.requestProbe();
    return submitted(this, now);
  }
}

// Intercept complete publication messages on either channel while forwarding control and probes.
export function interceptPublications(session: ViewerSession,
  hook: (session: ViewerSession, bytes: Uint8Array, at: number, deliver: (bytes?: Uint8Array) => ReturnType<ViewerSession["control"]>) => ReturnType<ViewerSession["control"]>,
) {
  const restores = (["control", "unreliable"] as const).map(channel => {
    const own = Object.getOwnPropertyDescriptor(session, channel);
    const original = session[channel];
    session[channel] = function (bytes, at = 0, clock) {
      const deliver = (replacement = bytes) => original.call(this, replacement, at, clock);
      return bytes[0] === 9 ? hook(this, bytes, at, deliver) : deliver();
    };
    return () => own ? Object.defineProperty(session, channel, own) : Reflect.deleteProperty(session, channel);
  });
  return () => restores.forEach(restore => restore());
}
