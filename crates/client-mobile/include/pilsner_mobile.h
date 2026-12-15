#ifndef PILSNER_MOBILE_H
#define PILSNER_MOBILE_H

#include <stddef.h>
#include <stdint.h>

#ifdef __cplusplus
extern "C" {
#endif

enum {
  PILSNER_MOBILE_TIMELINE = 1,
  PILSNER_MOBILE_WORKSPACE = 2,
  PILSNER_MOBILE_MAX_BYTES = 16 * 1024 * 1024,
};

uint32_t pilsner_mobile_abi_version(void);
uint32_t pilsner_mobile_create(void); /* Zero means unavailable. */
void pilsner_mobile_destroy(uint32_t handle);

/* Serialize process/take pairs per handle. Input and output remain caller-owned.
 * Non-null buffers must be valid for their declared lengths.
 * Each call to process discards the previous response, even when it fails.
 * Returns the response length (process) or bytes copied (take), zero on failure.
 * take_result leaves the response pending if the destination is too small.
 */
size_t pilsner_mobile_process(uint32_t handle, uint32_t operation,
                              const uint8_t *input, size_t length);
size_t pilsner_mobile_take_result(uint32_t handle, uint8_t *output, size_t capacity);

#ifdef __cplusplus
}
#endif
#endif
