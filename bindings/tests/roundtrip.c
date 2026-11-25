/* PRO-0020, PRO-0021, PRO-0024 and PRO-0028 through the installed C surface. */
#include "teleoperator.h"
#include <assert.h>
#include <stdio.h>
#include <string.h>

static void ok(int32_t status) {
    if (status) {
        TpBytes error = tp_last_error();
        fprintf(stderr, "%.*s\n", (int)error.len, (const char *)error.ptr);
    }
    assert(status == 0);
}

static void transfer(TpPeer *from, TpPeer *to, uint64_t at) {
    TpSend *send = NULL;
    ok(tp_prepare(from, at, &send));
    assert(send != NULL);
    TpOutgoing packet = tp_send_view(send);
    ok(tp_submitted(from, packet.token, 1));
    ok(tp_receive(to, packet.channel, packet.bytes, at));
    tp_send_free(send);
}

int main(void) {
    const uint64_t at = (UINT64_C(1) << 53) + 11;
    const uint8_t format = 5;
    const float rate = 90;
    TpDescriptor d = {
        .kind = 1, .id = {(const uint8_t *)"counter", 7}, .formats = {&format, 1},
        .press_count_sample = UINT32_MAX, .release_count_sample = UINT32_MAX,
        .touch_count_sample = UINT32_MAX, .untouch_count_sample = UINT32_MAX,
        .position_valid_sample = UINT32_MAX, .orientation_valid_sample = UINT32_MAX,
        .position_tracked_sample = UINT32_MAX, .orientation_tracked_sample = UINT32_MAX,
        .confidence_sample = UINT32_MAX, .revision_of = UINT32_MAX
    };
    TpCatalog catalog = { .groups = &rate, .group_count = 1, .descriptors = &d, .descriptor_count = 1 };
    TpPeer *client = NULL, *server = NULL;
    ok(tp_client_new(1, 1, &client));
    ok(tp_server_new(&catalog, 65536, &server));
    ok(tp_client_start(client));
    TpSend *retry = NULL;
    ok(tp_prepare(client, at, &retry));
    ok(tp_submitted(client, tp_send_view(retry).token, 0));
    tp_send_free(retry);
    transfer(client, server, at);
    transfer(server, client, at);
    transfer(server, client, at);
    TpEvents *caps = NULL;
    ok(tp_poll(client, &caps));
    const TpEvent *catalog_event = tp_events_get(caps, 1);
    assert(catalog_event && catalog_event->tag == 2);
    TpBinding binding = { .descriptor = 0, .format = format };
    TpBindings bundles[] = {{NULL, 0}, {&binding, 1}};
    TpRequest request = {.id = 7, .group = 0, .channel = 1, .timing = {10000000, 0, 0},
                         .sequence_format = 3, .bundles = bundles, .bundle_count = 2};
    ok(tp_client_subscribe(client, &request));
    transfer(client, server, at);
    transfer(server, client, at);
    TpValue value = { .tag = 2, .unsigned_value = UINT64_MAX };
    TpValues values[] = {{NULL,0}, {&value,1}};
    const uint64_t interval = request.timing.interval;
    const uint64_t first_slot = at + (interval - at % interval) % interval;
    assert(tp_next_deadline(server).value == first_slot);
    ok(tp_server_observe(server, 7, 1, first_slot, (TpOptionalU64){0}, values, 2));
    transfer(server, client, first_slot);
    TpEvents *events = NULL;
    ok(tp_poll(client, &events));
    const TpEvent *publication = tp_events_get(events, tp_events_len(events)-1);
    assert(publication && publication->tag == 7 && publication->observation_count == 2);
    const TpObservation *b = &publication->observations[1];
    assert(b->count == 1 && b->acquired_at == first_slot && b->predicted_for.present == 0);
    assert(b->sequence.present == 1 && b->sequence.value == 0 && b->values[0].unsigned_value == UINT64_MAX);
    transfer(client, server, first_slot);
    ok(tp_client_probe(client));
    const uint64_t t1 = at + UINT64_C(25000000), t2 = t1 - 4990, t3 = t2 + 5, t4 = t1 + 25;
    TpSend *clock_send = NULL;
    ok(tp_prepare(client, t1, &clock_send));
    TpOutgoing clock_packet = tp_send_view(clock_send);
    ok(tp_submitted(client, clock_packet.token, 1));
    ok(tp_receive(server, clock_packet.channel, clock_packet.bytes, t2));
    tp_send_free(clock_send);
    ok(tp_prepare(server, t3, &clock_send));
    clock_packet = tp_send_view(clock_send);
    ok(tp_submitted(server, clock_packet.token, 1));
    ok(tp_receive(client, clock_packet.channel, clock_packet.bytes, t4));
    tp_send_free(clock_send);
    TpClockEstimate clock = {0};
    ok(tp_client_clock(client, t4, &clock));
    assert(clock.present && clock.offset_ns.high == -1 && clock.offset_ns.low == (uint64_t)-5000);
    ok(tp_server_at_capacity(server));
    transfer(server, client, t4);
    TpEvents *closed = NULL;
    ok(tp_poll(client, &closed));
    assert(tp_events_len(closed) == 1);
    assert(tp_events_get(closed, 0)->tag == 12 && tp_events_get(closed, 0)->delay_ns > 0);
    tp_events_free(closed);
    tp_peer_free(server);
    tp_peer_free(client);
    /* A batch owns all nested arrays, strings and component pointers after peer release. */
    assert(!memcmp(catalog_event->catalog.descriptors[0].id.ptr, "counter", 7));
    assert(b->values[0].unsigned_value == UINT64_MAX && tp_events_get(events, SIZE_MAX) == NULL);
    tp_events_free(caps);
    tp_events_free(events);
    return 0;
}
