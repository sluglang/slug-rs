#ifndef SLUG_CRYPTO_ARGON2_H
#define SLUG_CRYPTO_ARGON2_H

#include <stddef.h>
#include <stdint.h>

#include "slug_producer.h"

/* The reply is one list, sent through the producer, which the call owns and
 * releases:
 *
 *   [0, encoded]   a hash was made: its PHC string
 *   [0]            a password matches its PHC string
 *   [1]            it does not match
 *   [2]            the string is not an Argon2id PHC string
 *   [3]            the parameters are outside the allowed bounds
 *   [4]            memory ran out, or the work failed
 */

/* The result when the call cannot be queued: the reply was released unsent. */
#define SLUG_ARGON2_NOT_QUEUED 1

/* Queues a hash of `password` with `salt` and an optional `secret` (a pepper)
 * and returns at once; a worker thread replies. The inputs are copied. */
int32_t slug_argon2_hash_start(const uint8_t *password, size_t password_length,
                               const uint8_t *salt, size_t salt_length,
                               const uint8_t *secret, size_t secret_length,
                               int64_t memory_kib, int64_t passes, int64_t lanes,
                               slug_producer *reply);

/* Queues a check of `password` against the PHC string `encoded`. */
int32_t slug_argon2_verify_start(const uint8_t *password, size_t password_length,
                                 const uint8_t *encoded, size_t encoded_length,
                                 const uint8_t *secret, size_t secret_length,
                                 slug_producer *reply);

#endif
