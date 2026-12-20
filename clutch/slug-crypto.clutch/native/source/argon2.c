/* The C side of slug.crypto.argon2: the Argon2id work and its thread pool are
 * in native/argon2-rs, a static library that stage-prerequisites.sh builds.
 * This file hands each reply to the VM through a producer. */

#include "slug_crypto_argon2.h"

typedef void (*slug_argon2_done)(void *context, int32_t status, const uint8_t *data, size_t length);

extern int32_t slug_argon2_hash(const uint8_t *password, size_t password_length,
                                const uint8_t *salt, size_t salt_length,
                                const uint8_t *secret, size_t secret_length,
                                uint32_t memory_kib, uint32_t passes, uint32_t lanes,
                                slug_argon2_done done, void *context);
extern int32_t slug_argon2_verify(const uint8_t *password, size_t password_length,
                                  const uint8_t *encoded, size_t encoded_length,
                                  const uint8_t *secret, size_t secret_length,
                                  slug_argon2_done done, void *context);

/* Called on a worker thread. */
static void reply(void *context, int32_t status, const uint8_t *data, size_t length) {
  slug_producer *producer = context;
  slug_producer_item items[2];
  size_t count = 1;
  items[0] = slug_producer_item_i64(status);
  if (status == 0 && length > 0) {
    items[1] = slug_producer_item_text((const char *)data, length);
    count = 2;
  }
  slug_producer_send_list(producer, items, count);
  slug_producer_release(producer);
}

/* A value the Rust side's bounds refuse, whatever its size. */
static uint32_t narrow(int64_t value) {
  if (value < 0 || value > (int64_t)UINT32_MAX) {
    return UINT32_MAX;
  }
  return (uint32_t)value;
}

int32_t slug_argon2_hash_start(const uint8_t *password, size_t password_length,
                               const uint8_t *salt, size_t salt_length,
                               const uint8_t *secret, size_t secret_length,
                               int64_t memory_kib, int64_t passes, int64_t lanes,
                               slug_producer *reply_to) {
  int32_t queued = slug_argon2_hash(password, password_length, salt, salt_length, secret,
                                    secret_length, narrow(memory_kib), narrow(passes),
                                    narrow(lanes), reply, reply_to);
  if (queued != 0) {
    slug_producer_release(reply_to);
    return SLUG_ARGON2_NOT_QUEUED;
  }
  return 0;
}

int32_t slug_argon2_verify_start(const uint8_t *password, size_t password_length,
                                 const uint8_t *encoded, size_t encoded_length,
                                 const uint8_t *secret, size_t secret_length,
                                 slug_producer *reply_to) {
  int32_t queued = slug_argon2_verify(password, password_length, encoded, encoded_length,
                                      secret, secret_length, reply, reply_to);
  if (queued != 0) {
    slug_producer_release(reply_to);
    return SLUG_ARGON2_NOT_QUEUED;
  }
  return 0;
}
