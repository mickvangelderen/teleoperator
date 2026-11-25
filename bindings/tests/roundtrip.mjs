// PRO-0020/21/24/28 using a generated Node package and complete host messages.
import assert from "node:assert/strict";
import {readFileSync} from "node:fs";
import { Client, Server, consumptionSchedule } from "../js/pkg/teleoperator_bindings.js";

const at = 2n ** 53n + 11n;
const max = 2n ** 64n - 1n;
const client = new Client(1n, 1);
const catalog = { groups: [90], skeletons: [], descriptors: [
  { id: "counter", name: "", description: "", kind: 1, formats: [1, 5], group: 0, spaces: [] }
] };
const server = new Server(catalog, 65536);
const transfer = (from, to, time = at, admission) => {
  const p = from.prepare(time);
  assert(p && p.bytes instanceof Uint8Array && typeof p.token === "bigint");
  from.submitted(p.token, true);
  if (admission) to.receiveWithAdmission(p.channel, p.bytes, time, admission);
  else to.receive(p.channel, p.bytes, time);
  return p.bytes;
};
client.command("Start");
assert.deepEqual(client.nextSendSize(), [2, 7]);
assert.throws(() => client.prepare(Number(at)));
const old = client.prepare(at);
client.submitted(old.token, false);
assert.deepEqual(transfer(client, server), old.bytes);
transfer(server, client);
transfer(server, client);
assert.equal(client.poll().at(-1).Capabilities.descriptors[0].id, "counter");
const request = { id: 7, group: 0, channel: 1, interval: 10_000_000n, phase: 0n,
  prediction_offset: 0n, sequence_number_format: "U64", bundles: [[], [{ descriptor: 0, format: 5, space: 0 }]] };
for (const interval of [-1n, max, max+1n, Number(at)]) {
  assert.throws(() => client.command({Subscribe: {...request, interval}}));
}
client.command({Subscribe: request});
transfer(client, server, at, req => { assert.equal(req.id, 7); return "unavailable"; });
transfer(server, client);
assert.equal(client.poll().at(-1).Rejected.reason, "unavailable");
client.command({Subscribe: request});
transfer(client, server);
transfer(server, client);
const firstSlot = at + (request.interval - at % request.interval) % request.interval;
assert.equal(server.requestedTarget(7, at), firstSlot);
assert.equal(server.nextDeadline(), firstSlot);
assert.equal(server.prepare(firstSlot - 1n), null);
client.enableDeliveryLead(7);
assert.equal(client.deliveryLead(7),null);
assert.equal(client.missedDeliveryBudget(7,1n,0n),false);
assert.equal(client.receiveMessage(1,Uint8Array.of(9),at),"discarded");
assert.deepEqual(consumptionSchedule(100n,4n,-20n,10n,2n,1n),
  { interval:100n, phase:71n, prediction_offset:13n });
for (const [index, target, unsigned] of [[0n, null, max], [1n, 0n, max-1n]]) {
  const now = firstSlot + index * request.interval;
  const acquisition = {id: 7, number: index+1n, acquired_at: now, predicted_for: target, bundles: [[], [{Unsigned: unsigned}]]};
  assert.throws(() => server.observe({...acquisition, acquired_at: max+1n}));
  assert.throws(() => server.observe({...acquisition, bundles: [[], [{Unsigned: max+1n}]]}));
  server.observe(acquisition);
  const wire=transfer(server, client, now);
  const packet=client.poll().at(-1).Publication;
  const b=packet.bundles.find(b=>b.index === 1n);
  assert.equal(b.sequence, index);
  assert.equal(b.acquired_at, now);
  assert.equal(b.predicted_for, target);
  assert.equal(b.values[0].Unsigned, unsigned);
  const key=client.selectedKeys(7,now)[1];
  assert.deepEqual(key,{position:index,received_at:now,predicted_for:target});
  transfer(client,server,now);
  assert.deepEqual(client.receiveMessage(1,wire,now),{publication:7});
  assert.deepEqual(client.poll(),[]);
  transfer(client,server,now);
}
// Clock capture through the foreign calls at receipt and submission. The server
// is five microseconds behind the client with ten nanoseconds of transit each way.
client.command("Probe");
const t1=at+25_000_000n, t2=t1-4_990n, t3=t2+5n, t4=t1+25n;
const probe=client.prepare(t1);
client.submitted(probe.token,true);
server.receive(probe.channel,probe.bytes,t2);
const response=server.prepare(t3);
server.submitted(response.token,true);
assert.equal(client.receiveMessage(response.channel,response.bytes,t4),"clock");
assert.equal(client.upperOffset(t4),-4988n);
assert.equal(client.clockEstimate(t4).offset_ns,-5_000n);
assert.equal(client.poll().at(-1).Clock.observation.residual_ns,-5_000n);

// An independent v1 sender can start our observations anywhere in its wrapping sequence.
const fixture=JSON.parse(readFileSync(new URL("../../protocol/testdata/specification-v1.json",import.meta.url)));
client.command({Subscribe:{...request,id:14,bundles:[[{descriptor:0,format:1,space:0}]]}});
transfer(client,server,t4);
transfer(server,client,t4);
for(const name of ["sequence_u64_max","sequence_u64_wrap"]){
  const record=fixture.publications.find(p=>p.name===name);
  client.receive(1,Buffer.from(record.hex,"hex"),t4);
  const bundle=client.poll().at(-1).Publication.bundles[0];
  assert.equal(bundle.sequence,BigInt(record.value.sequence_number));
  assert.equal(bundle.position,name==="sequence_u64_max"?max:max+1n);
}
server.atCapacity();
assert.deepEqual(transfer(server, client, t4), Uint8Array.of(14));
assert.ok(client.poll()[0].AtCapacity.retry_after_ns > 0n);
assert.equal(client.nextSendSize(), null);
assert.deepEqual(server.poll(), ["Closed"]);
client.free();
server.free();
