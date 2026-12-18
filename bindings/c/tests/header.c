/*
 * The header (include/mdl.h) against the library, from C: built with every
 * warning an error by tests/header.rs, which gives it a store's directory.
 * It opens the store, encodes a command and asks for an instant, and
 * fails at the first thing that isn't as the header says.
 */
#include <stdio.h>
#include <string.h>

#include "mdl.h"

#define CHECK(what)                                              \
    do {                                                         \
        if (!(what)) {                                           \
            fprintf(stderr, "line %d: %s\n", __LINE__, #what);   \
            return 1;                                            \
        }                                                        \
    } while (0)

/* A CBOR text string of under 24 bytes, appended at *at. */
static void text(uint8_t **at, const char *value) {
    size_t len = strlen(value);
    *(*at)++ = (uint8_t)(0x60 | len);
    memcpy(*at, value, len);
    *at += len;
}

/* Where needle is in the bytes, or null. */
static const uint8_t *find(const uint8_t *bytes, size_t len, const uint8_t *needle, size_t count) {
    for (size_t at = 0; at + count <= len; at++) {
        if (memcmp(bytes + at, needle, count) == 0) {
            return bytes + at;
        }
    }
    return NULL;
}

int main(int argc, char **argv) {
    CHECK(argc == 2);
    const char *dir = argv[1];
    /* The header and the library are one release's. */
    CHECK(strcmp(mdl_version(), MDL_VERSION) == 0);

    mdl_buffer *buffer = mdl_buffer_new();
    CHECK(buffer != NULL);
    size_t len = 1;
    CHECK(mdl_buffer_data(buffer, &len) == NULL);
    CHECK(len == 0);

    /* A store that isn't there: an error, and no runtime. */
    mdl_runtime *runtime = (mdl_runtime *)buffer;
    const char *nowhere = "no/such/store";
    mdl_status status =
        mdl_open((const uint8_t *)nowhere, strlen(nowhere), NULL, 0, &runtime, buffer);
    CHECK(status == MDL_ERROR);
    CHECK(runtime == NULL);
    const uint8_t *data = mdl_buffer_data(buffer, &len);
    CHECK(len > 0 && (data[0] >> 5) == 5);

    status = mdl_open((const uint8_t *)dir, strlen(dir), NULL, 0, &runtime, buffer);
    CHECK(status == MDL_OK);
    CHECK(runtime != NULL);

    status = mdl_call(runtime, MDL_OP_DESCRIBE, NULL, 0, buffer);
    CHECK(status == MDL_OK);
    data = mdl_buffer_data(buffer, &len);
    CHECK(len > 0 && (data[0] >> 5) == 5);

    /* {"family": "lab", "set": "lab_v1", "command": "lab.go",
     *  "arguments": {"level": 7}} */
    uint8_t request[96];
    uint8_t *at = request;
    *at++ = 0xa4;
    text(&at, "family");
    text(&at, "lab");
    text(&at, "set");
    text(&at, "lab_v1");
    text(&at, "command");
    text(&at, "lab.go");
    text(&at, "arguments");
    *at++ = 0xa1;
    text(&at, "level");
    *at++ = 0x07;
    status = mdl_call(runtime, MDL_OP_ENCODE, request, (size_t)(at - request), buffer);
    CHECK(status == MDL_OK);
    data = mdl_buffer_data(buffer, &len);
    /* "payload": h'07' */
    const uint8_t payload[] = {0x67, 'p', 'a', 'y', 'l', 'o', 'a', 'd', 0x41, 0x07};
    CHECK(find(data, len, payload, sizeof payload) != NULL);

    /* The level is a byte: 256 is MDL's to refuse, with its code. */
    at[-1] = 0x19;
    *at++ = 0x01;
    *at++ = 0x00;
    status = mdl_call(runtime, MDL_OP_ENCODE, request, (size_t)(at - request), buffer);
    CHECK(status == MDL_ERROR);
    data = mdl_buffer_data(buffer, &len);
    const uint8_t code[] = {0x64, 'c', 'o', 'd', 'e', 0x6c, 'o', 'u', 't', '_', 'o', 'f',
                            '_', 'r', 'a', 'n', 'g', 'e'};
    CHECK(find(data, len, code, sizeof code) != NULL);

    /* Half a request is the caller's mistake. */
    status = mdl_call(runtime, MDL_OP_ENCODE, request, 5, buffer);
    CHECK(status == MDL_INVALID);
    data = mdl_buffer_data(buffer, &len);
    CHECK(len > 0 && (data[0] >> 5) == 3);

    /* {"event_time": {"kind": "ground"}}: a ground time is no instant. */
    at = request;
    *at++ = 0xa1;
    text(&at, "event_time");
    *at++ = 0xa1;
    text(&at, "kind");
    text(&at, "ground");
    status = mdl_call(NULL, MDL_OP_INSTANT, request, (size_t)(at - request), buffer);
    CHECK(status == MDL_OK);
    data = mdl_buffer_data(buffer, &len);
    CHECK(len == 1 && data[0] == 0xf6);

    mdl_runtime_free(runtime);
    mdl_runtime_free(NULL);
    mdl_buffer_free(buffer);
    mdl_buffer_free(NULL);
    return 0;
}
