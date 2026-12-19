/*
 * MDL's runtime API (spec/api.md) as a C ABI.
 *
 * A few calls that take and give bytes. A request and a result are one
 * value of spec/api.md section 1 each, in CBOR (RFC 8949), as
 * bindings/c/README.md lays out; bindings/cpp's mdl.hpp wraps them in
 * typed C++, so a C++ program needs neither CBOR nor this header's
 * details.
 *
 * This header and the library it's used with come from one release of
 * MDL: mdl_version() is MDL_VERSION.
 *
 * Rules for every function:
 *   - A pointer given with a length names that many readable bytes, or the
 *     length is 0 (the pointer may then be null). Nothing writes those
 *     bytes during the call, and they aren't the bytes of a buffer given
 *     to the same call.
 *   - A runtime or a buffer came from this library and hasn't been freed.
 *   - A runtime is immutable: any number of threads may call with one at
 *     once. A buffer is used by one thread at a time.
 *   - No function unwinds or throws. Each returns a status, and the buffer
 *     it was given then holds what the status says.
 *   - MDL allocates as it works. When memory runs out the process aborts,
 *     as a Rust program does; no call reports it.
 */
#ifndef MDL_H
#define MDL_H

#include <stddef.h>
#include <stdint.h>

#ifdef __cplusplus
extern "C" {
#endif

/* The release this header is from. */
#define MDL_VERSION "0.7.0"

/* An opened store (spec/api.md section 2.1). */
typedef struct mdl_runtime mdl_runtime;

/* Bytes the library owns, which a call's result is written into. One
 * buffer serves call after call, each replacing what it held. */
typedef struct mdl_buffer mdl_buffer;

/* Some bytes of the caller's: an artifact given to mdl_open_bytes. */
typedef struct mdl_bytes {
    const uint8_t *data;
    size_t len;
} mdl_bytes;

/* What a call did, and so what its buffer holds. */
typedef uint32_t mdl_status;
/* The result, one CBOR value (spec/api.md section 3); nothing for an
 * open. */
#define MDL_OK UINT32_C(0)
/* MDL's error (spec/api.md section 4): an object of code, message and
 * problems. */
#define MDL_ERROR UINT32_C(1)
/* The request wasn't one the call takes: why, as CBOR text. */
#define MDL_INVALID UINT32_C(2)
/* A bug in MDL: the call panicked. What it said, as CBOR text; Rust's
 * panic hook also prints it to stderr. */
#define MDL_PANIC UINT32_C(3)

/* The operations mdl_call runs (spec/api.md section 2, and a runtime's
 * warnings). The numbers are this ABI's own. */
typedef uint32_t mdl_op;
#define MDL_OP_DECODE UINT32_C(1)
#define MDL_OP_DECODE_MANY UINT32_C(2)
#define MDL_OP_ENCODE UINT32_C(3)
#define MDL_OP_DECODE_COMMAND UINT32_C(4)
#define MDL_OP_ENCODE_TELEMETRY UINT32_C(5)
#define MDL_OP_DESCRIBE UINT32_C(6)
#define MDL_OP_BINDING UINT32_C(7)
#define MDL_OP_ASSET UINT32_C(8)
#define MDL_OP_INSTANT UINT32_C(9)
#define MDL_OP_WARNINGS UINT32_C(10)

/* The version of the runtime this library holds, as NUL-terminated text
 * that lives as long as the program: MDL_VERSION, when the header and
 * the library are one release's. */
const char *mdl_version(void);

/* A new, empty buffer, never null. Free it with mdl_buffer_free. */
mdl_buffer *mdl_buffer_new(void);

/* Frees a buffer; null is ignored. Nothing uses it or its bytes
 * afterwards. */
void mdl_buffer_free(mdl_buffer *buffer);

/* A buffer's bytes: where they are, and through len (unless it's null)
 * how many. They stay there until the buffer is next given to a call, or
 * freed. A buffer that holds none, and a null buffer, give null and 0. */
const uint8_t *mdl_buffer_data(const mdl_buffer *buffer, size_t *len);

/* Opens the store in the directory dir names (a path's bytes, with no
 * NUL needed; UTF-8 where paths aren't bytes), with a bindings file's
 * text, UTF-8, or without one (bindings null and bindings_len 0). On
 * MDL_OK, *out is the runtime, to free with mdl_runtime_free; on any
 * other status *out is null and problem, if it isn't null, says why. A
 * null out is MDL_INVALID, and nothing is opened. */
mdl_status mdl_open(const uint8_t *dir, size_t dir_len,
                    const uint8_t *bindings, size_t bindings_len,
                    mdl_runtime **out, mdl_buffer *problem);

/* Opens a store from its files' bytes: the manifest's, and each of count
 * artifacts', in any order. The rest is mdl_open's. */
mdl_status mdl_open_bytes(const uint8_t *manifest, size_t manifest_len,
                          const mdl_bytes *artifacts, size_t count,
                          const uint8_t *bindings, size_t bindings_len,
                          mdl_runtime **out, mdl_buffer *problem);

/* A runtime of runtime's build with other bindings, or with none
 * (bindings null and bindings_len 0), sharing the build. The rest is
 * mdl_open's; runtime is left as it was, and each is freed on its own. */
mdl_status mdl_with_bindings(const mdl_runtime *runtime,
                             const uint8_t *bindings, size_t bindings_len,
                             mdl_runtime **out, mdl_buffer *problem);

/* Frees a runtime; null is ignored. No call is using it, and none does
 * afterwards. */
void mdl_runtime_free(mdl_runtime *runtime);

/* One operation on a runtime, with its request, one CBOR value: an
 * object, which for MDL_OP_DESCRIBE and MDL_OP_WARNINGS is empty, or no
 * bytes at all. The status says what result, if it isn't null, then
 * holds. MDL_OP_INSTANT reads no build and takes a null runtime. */
mdl_status mdl_call(const mdl_runtime *runtime, mdl_op op,
                    const uint8_t *request, size_t request_len,
                    mdl_buffer *result);

#ifdef __cplusplus
}
#endif

#endif /* MDL_H */
