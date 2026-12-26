#include <assert.h>
#include <stdint.h>
#include <stdio.h>
#include <string.h>

#include "pilsner_mobile.h"

static const char *const add =
    "{\"kind\":\"search\",\"id\":3,\"removed\":[],"
    "\"changed\":[{\"key\":0,\"title\":\"garden\",\"subtitle\":\"plants\","
    "\"activity\":5,\"agents\":[\"seed care\"]}],\"tokens\":[\"seed\"]}";
static const char *const query =
    "{\"kind\":\"search\",\"id\":3,\"removed\":[],"
    "\"changed\":[],\"tokens\":[\"seed\"]}";
static const char *const release = "{\"kind\":\"release\",\"id\":3}";
static const char *const timeline =
    "[{\"seqStart\":4,\"seqEnd\":4,\"provider\":\"codex\","
    "\"item\":{\"type\":\"assistant_message\",\"text\":\"split \"},"
    "\"sourceSeqRanges\":[{\"startSeq\":4,\"endSeq\":4}]},"
    "{\"seqStart\":5,\"seqEnd\":5,\"provider\":\"codex\","
    "\"item\":{\"type\":\"assistant_message\",\"text\":\"chunks\"}}]";

static size_t send(uint32_t handle, uint32_t op, const char *body) {
  return pilsner_mobile_process(handle, op, (const uint8_t *)body, strlen(body));
}

static void expect(uint32_t handle, uint32_t op, const char *body, const char *expected) {
  uint8_t reply[128];
  size_t size = send(handle, op, body);
  assert(size == strlen(expected));
  assert(pilsner_mobile_take_result(handle, reply, size - 1) == 0);
  assert(pilsner_mobile_take_result(handle, reply, sizeof reply) == size);
  assert(memcmp(reply, expected, size) == 0);
  assert(pilsner_mobile_take_result(handle, reply, sizeof reply) == 0);
}

int main(void) {
  assert(pilsner_mobile_abi_version() == 1);
  uint32_t handles[4];
  for (size_t i = 0; i < 4; i++) {
    handles[i] = pilsner_mobile_create();
    assert(handles[i] != 0);
  }
  assert(pilsner_mobile_create() == 0);
  uint32_t a = handles[0], b = handles[1];
  expect(a, PILSNER_MOBILE_WORKSPACE, add, "[{\"key\":0,\"agent\":0}]");
  expect(a, PILSNER_MOBILE_WORKSPACE, query, "[{\"key\":0,\"agent\":0}]");
  expect(b, PILSNER_MOBILE_WORKSPACE, query, "[]");
  expect(a, PILSNER_MOBILE_WORKSPACE, release, "true");
  expect(a, PILSNER_MOBILE_WORKSPACE, query, "[]");

  char response[256] = {0};
  size_t size = send(a, PILSNER_MOBILE_TIMELINE, timeline);
  assert(size > 0 && size < sizeof response);
  assert(pilsner_mobile_take_result(a, (uint8_t *)response, sizeof response - 1) == size);
  assert(strstr(response, "split chunks") != NULL);
  assert(strstr(response, "\"seqEnd\":5") != NULL);
  assert(strstr(response, "\"startSeq\":4") != NULL);
  assert(strstr(response, "\"endSeq\":5") != NULL);
  assert(send(a, PILSNER_MOBILE_TIMELINE, "[]") == 2);
  assert(send(a, PILSNER_MOBILE_TIMELINE, "{") == 0);
  assert(pilsner_mobile_take_result(a, (uint8_t *)response, sizeof response) == 0);

  assert(pilsner_mobile_process(a, PILSNER_MOBILE_TIMELINE, NULL, 2) == 0);
  assert(pilsner_mobile_process(a, PILSNER_MOBILE_TIMELINE, (const uint8_t *)"[]",
                                PILSNER_MOBILE_MAX_BYTES + 1) == 0);
  assert(send(a, 0, "[]") == 0);
  pilsner_mobile_destroy(a);
  uint32_t replacement = pilsner_mobile_create();
  assert(replacement != 0 && replacement != a);
  assert(send(a, PILSNER_MOBILE_TIMELINE, "[]") == 0);
  assert(pilsner_mobile_take_result(a, (uint8_t *)response, sizeof response) == 0);
  for (size_t i = 0; i < 4; i++) pilsner_mobile_destroy(handles[i]);
  pilsner_mobile_destroy(replacement);
  puts("PASS: C ABI projection, per-handle state, lifecycle, buffer limits");
}
