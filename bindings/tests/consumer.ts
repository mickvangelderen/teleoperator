import { Client, Server, type ClientEvent, type Request, type Value } from "../js/pkg/teleoperator_bindings.js";
export function relay(client: Client, server: Server, now: bigint, request: Request): Value[] {
    client.command({ Subscribe: request });
    const send = client.prepare(now);
    if (send) {
        const bytes: Uint8Array = send.bytes;
        client.submitted(send.token, true);
        server.receive(send.channel, bytes, now);
    }
    return client.poll().flatMap((event: ClientEvent) => "Publication" in event
        ? event.Publication.bundles.flatMap(bundle => bundle.values) : []);
}
