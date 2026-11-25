/* Teleoperator v1. Serialize calls on a handle. Inputs are borrowed for one call.
 * All pointer/length pairs must identify initialized, correctly aligned storage.
 * A null pointer is valid for an empty slice. Status 0 means success, -1 means
 * failure. Call tp_last_error on the same thread for its borrowed UTF-8 text.
 * Output handles, prepared sends, and event batches each have a matching free.
 * Views nested in sends or batches are valid until their owner is freed. */

#ifndef TELEOPERATOR_H
#define TELEOPERATOR_H

#include <stdarg.h>
#include <stdbool.h>
#include <stddef.h>
#include <stdint.h>
#include <stdlib.h>

typedef struct TpEvents TpEvents;

typedef struct TpPeer TpPeer;

typedef struct TpSend TpSend;

typedef struct TpBytes {
  const uint8_t *ptr;
  size_t len;
} TpBytes;

/**
 * Descriptor references and revision_of use UINT32_MAX for absence.
 * All three text fields are UTF-8 bytes.
 */
typedef struct TpDescriptor {
  struct TpBytes id;
  struct TpBytes name;
  struct TpBytes description;
  uint8_t kind;
  struct TpBytes formats;
  uint32_t group;
  struct TpBytes spaces;
  uint32_t press_count_sample;
  uint32_t release_count_sample;
  uint32_t touch_count_sample;
  uint32_t untouch_count_sample;
  uint32_t position_valid_sample;
  uint32_t orientation_valid_sample;
  uint32_t position_tracked_sample;
  uint32_t orientation_tracked_sample;
  uint32_t confidence_sample;
  uint32_t revision_of;
} TpDescriptor;

typedef struct TpJoint {
  uint32_t parent;
  uint32_t pose_sample;
  uint32_t rest_pose_sample;
} TpJoint;

typedef struct TpSkeleton {
  const struct TpJoint *joints;
  size_t count;
} TpSkeleton;

typedef struct TpCatalog {
  const float *groups;
  size_t group_count;
  const struct TpDescriptor *descriptors;
  size_t descriptor_count;
  const struct TpSkeleton *skeletons;
  size_t skeleton_count;
} TpCatalog;

typedef struct TpOutgoing {
  uint64_t token;
  uint8_t channel;
  struct TpBytes bytes;
} TpOutgoing;

typedef struct TpOptionalU64 {
  uint8_t present;
  uint64_t value;
} TpOptionalU64;

typedef struct TpTiming {
  uint64_t interval;
  uint64_t phase;
  uint64_t prediction_offset;
} TpTiming;

typedef struct TpBinding {
  uint32_t descriptor;
  uint8_t format;
  uint8_t space;
} TpBinding;

typedef struct TpBindings {
  const struct TpBinding *bindings;
  size_t count;
} TpBindings;

/**
 * sequence_format uses zero for absent and 1, 2, 3 for u16, u32, u64.
 */
typedef struct TpRequest {
  uint32_t id;
  uint32_t group;
  uint8_t channel;
  struct TpTiming timing;
  uint8_t sequence_format;
  const struct TpBindings *bundles;
  size_t bundle_count;
} TpRequest;

/**
 * Signed two's-complement high and low words of a 128-bit integer.
 */
typedef struct TpI128 {
  int64_t high;
  uint64_t low;
} TpI128;

/**
 * tag is 1 for a bit, 2 for unsigned, 3 for signed, 4 for floating components.
 * bit is carried in unsigned_value and must be zero or one.
 */
typedef struct TpValue {
  uint8_t tag;
  uint64_t unsigned_value;
  int64_t signed_value;
  const double *components;
  size_t count;
} TpValue;

/**
 * A retained bundle. A selection may have present=0 for a bundle awaiting its first value.
 */
typedef struct TpObservation {
  uint8_t present;
  size_t index;
  uint64_t acquired_at;
  struct TpOptionalU64 predicted_for;
  uint64_t received_at;
  struct TpOptionalU64 sequence;
  struct TpI128 position;
  const struct TpValue *values;
  const struct TpOptionalU64 *counter_deltas;
  size_t count;
} TpObservation;

typedef struct TpClockEstimate {
  uint8_t present;
  struct TpI128 offset_ns;
  uint64_t delay_ns;
  uint64_t observed_at;
  double rate;
} TpClockEstimate;

/**
 * Event tags 1 through 12 identify negotiated, capabilities, accepted, rejected, ended,
 * schedule updated, publication, selected, clock, delivery lead, closed, and at capacity.
 * At capacity ends the session. Wait delay_ns before reconnecting to the same operator.
 * Reason is UTF-8. A null reason pointer indicates absence. Clock update is
 * 0=observed, 1=aligned, 2=origin changed. All pointers live as long as the batch.
 */
typedef struct TpEvent {
  uint8_t tag;
  uint32_t id;
  uint16_t version;
  struct TpBytes reason;
  struct TpCatalog catalog;
  struct TpRequest request;
  const struct TpObservation *observations;
  size_t observation_count;
  struct TpClockEstimate clock;
  struct TpI128 residual_ns;
  uint64_t delay_ns;
  uint64_t received_at;
  uint8_t clock_update;
  struct TpOptionalU64 delivery_lead_ns;
} TpEvent;

typedef struct TpValues {
  const struct TpValue *values;
  size_t count;
} TpValues;

/**
 * Return zero to admit this request, or nonzero to reject it. An optional
 * rejection reason must remain valid until tp_server_receive_with_admission
 * returns. The request view is borrowed for the callback. Do not reenter the peer.
 */
typedef int32_t (*TpAdmission)(void *context,
                               const struct TpRequest *request,
                               struct TpBytes *reason);

#ifdef __cplusplus
extern "C" {
#endif // __cplusplus

/**
 * Error text from the most recent failed operation on this OS thread.
 */
struct TpBytes tp_last_error(void);

int32_t tp_client_new(uint64_t precision, size_t startup, struct TpPeer **out);

int32_t tp_server_new(const struct TpCatalog *catalog, size_t message_limit, struct TpPeer **out);

void tp_peer_free(struct TpPeer *p);

/**
 * Supply the instant when the complete transport message arrived.
 */
int32_t tp_receive(struct TpPeer *p, uint8_t channel, struct TpBytes bytes, uint64_t at);

/**
 * Call immediately before transport submission. A null output denotes no send.
 */
int32_t tp_prepare(struct TpPeer *p, uint64_t at, struct TpSend **out);

struct TpOutgoing tp_send_view(const struct TpSend *s);

void tp_send_free(struct TpSend *s);

int32_t tp_submitted(struct TpPeer *p, uint64_t token, uint8_t success);

struct TpOptionalU64 tp_next_deadline(const struct TpPeer *p);

/**
 * The caller owns the batch and its complete set of nested views until tp_events_free.
 */
int32_t tp_poll(struct TpPeer *p, struct TpEvents **out);

size_t tp_events_len(const struct TpEvents *p);

const struct TpEvent *tp_events_get(const struct TpEvents *p, size_t index);

void tp_events_free(struct TpEvents *p);

int32_t tp_client_start(struct TpPeer *p);

int32_t tp_client_subscribe(struct TpPeer *p, const struct TpRequest *r);

int32_t tp_client_unsubscribe(struct TpPeer *p, uint32_t id);

int32_t tp_client_update_schedule(struct TpPeer *p, uint32_t id, struct TpTiming timing);

int32_t tp_client_tick(struct TpPeer *p, uint64_t now);

int32_t tp_client_probe(struct TpPeer *p);

int32_t tp_client_disconnect(struct TpPeer *p);

int32_t tp_client_select(struct TpPeer *p, uint32_t id, struct TpOptionalU64 effect_at);

int32_t tp_client_clock(struct TpPeer *p, uint64_t now, struct TpClockEstimate *out);

int32_t tp_server_observe(struct TpPeer *p,
                          uint32_t id,
                          uint64_t number,
                          uint64_t acquired_at,
                          struct TpOptionalU64 predicted_for,
                          const struct TpValues *bundles,
                          size_t bundle_count);

int32_t tp_server_retire(struct TpPeer *p, uint32_t id, struct TpBytes reason);

int32_t tp_server_invalidate(struct TpPeer *p, uint32_t id);

/**
 * Queue the final reliable AtCapacity message. When closed is reported,
 * drain the reliable transport before closing the connection.
 */
int32_t tp_server_at_capacity(struct TpPeer *p);

int32_t tp_server_close(struct TpPeer *p);

/**
 * Return the client send's required transport capacity before capturing T1.
 * A zero channel and zero length indicate an empty send queue.
 */
int32_t tp_client_next_send_size(struct TpPeer *p, uint8_t *channel, size_t *bytes);

int32_t tp_client_observe_delivery(struct TpPeer *p,
                                   uint32_t id,
                                   uint64_t acquired_at,
                                   uint64_t received_at,
                                   struct TpClockEstimate clock,
                                   struct TpI128 upper_offset_ns,
                                   const struct TpI128 *position);

int32_t tp_server_receive_with_admission(struct TpPeer *p,
                                         uint8_t channel,
                                         struct TpBytes bytes,
                                         uint64_t at,
                                         TpAdmission admit,
                                         void *context);

int32_t tp_server_requested_target(struct TpPeer *p,
                                   uint32_t id,
                                   uint64_t now,
                                   struct TpOptionalU64 *out);

int32_t tp_server_set_rate_limit(struct TpPeer *p, double hz);

#ifdef __cplusplus
}  // extern "C"
#endif  // __cplusplus

#endif  /* TELEOPERATOR_H */
