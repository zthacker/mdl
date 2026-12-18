//! The C ABI (`include/mdl.h`): the only module with unsafe code. Each
//! function turns its pointers into the slices and references the safe
//! modules take, and nothing else; every one catches a panic, so none
//! unwinds into the caller.
//!
//! What a caller owes each function is in the header. In short: a pointer
//! with a length names that many readable bytes that nothing writes during
//! the call, or the length is 0; a runtime or buffer pointer came from
//! this library and hasn't been freed; a buffer is used by one thread at a
//! time; a runtime by any number.

use std::panic::{AssertUnwindSafe, catch_unwind};
use std::ptr;

use mdl::runtime::{Runtime, Value};

use crate::cbor;
use crate::ops::{self, Outcome};

/// The call did what it was asked; the buffer holds the result.
pub const MDL_OK: u32 = 0;
/// MDL refused it; the buffer holds the error (`spec/api.md` §4).
pub const MDL_ERROR: u32 = 1;
/// The request wasn't one the call takes; the buffer holds why, as text.
pub const MDL_INVALID: u32 = 2;
/// A bug in MDL: the call panicked. The buffer holds what it said, as
/// text, where it could be written.
pub const MDL_PANIC: u32 = 3;

/// An opened store (`spec/api.md` §2.1). Immutable: any number of threads
/// may call with one at once.
pub struct MdlRuntime(Runtime);

// The header lets threads share a runtime, and its pointers hide from the
// compiler whether they can: this stops compiling if a runtime ever can't.
const _: fn() = || {
    fn shared<T: Send + Sync>() {}
    shared::<MdlRuntime>();
};

/// Bytes this library owns, which a call's result is written into. One
/// buffer serves call after call, each replacing what it held.
#[derive(Default)]
pub struct MdlBuffer(Vec<u8>);

/// Some bytes of the caller's: an artifact given to `mdl_open_bytes`.
#[repr(C)]
pub struct MdlBytes {
    pub data: *const u8,
    pub len: usize,
}

/// The bytes a pointer and a length name, or `None` for a null pointer
/// with a length.
///
/// # Safety
///
/// `data` is null, or points to `len` bytes that are readable, and that
/// nothing writes, for `'a`.
unsafe fn bytes<'a>(data: *const u8, len: usize) -> Option<&'a [u8]> {
    if len == 0 {
        // No bytes are read, whatever the pointer is.
        return Some(&[]);
    }
    if data.is_null() {
        return None;
    }
    // SAFETY: `data` isn't null, and the caller gives `len` readable bytes
    // there that don't change for `'a`.
    Some(unsafe { std::slice::from_raw_parts(data, len) })
}

/// As [`bytes`], with no bytes at all (null and 0) as `None`: a bindings
/// file that isn't given.
///
/// # Safety
///
/// As [`bytes`].
unsafe fn optional_bytes<'a>(data: *const u8, len: usize) -> Option<Option<&'a [u8]>> {
    if data.is_null() && len == 0 {
        return Some(None);
    }
    // SAFETY: the caller's promise is `bytes`'s.
    unsafe { bytes(data, len) }.map(Some)
}

/// An outcome written into `buffer`, as its status.
fn finish(outcome: Outcome, buffer: &mut Vec<u8>) -> u32 {
    buffer.clear();
    let (status, value) = match outcome {
        Outcome::Done(value) => (MDL_OK, value),
        Outcome::Refused(error) => (MDL_ERROR, error),
        Outcome::Invalid(why) => (MDL_INVALID, Value::Text(why)),
    };
    if cbor::write(&value, buffer).is_some() {
        return status;
    }
    // No result holds an integer CBOR has no type for; one that did would
    // be a bug in MDL, said as one.
    buffer.clear();
    let why = Value::Text("a result holds an integer outside 64 bits".to_string());
    let _ = cbor::write(&why, buffer);
    MDL_PANIC
}

/// `work`'s status, with a panic caught and written into `buffer` when
/// there is one.
fn guarded(buffer: Option<&mut MdlBuffer>, work: impl FnOnce(&mut Vec<u8>) -> u32) -> u32 {
    let mut scratch = Vec::new();
    let out = match buffer {
        Some(buffer) => &mut buffer.0,
        None => &mut scratch,
    };
    match catch_unwind(AssertUnwindSafe(|| work(out))) {
        Ok(status) => status,
        Err(panic) => {
            let said = panic
                .downcast_ref::<&str>()
                .map(|text| text.to_string())
                .or_else(|| panic.downcast_ref::<String>().cloned())
                .unwrap_or_else(|| "a panic with no message".to_string());
            out.clear();
            let _ = cbor::write(&Value::Text(said), out);
            MDL_PANIC
        }
    }
}

/// What `open` gives, handed to the caller through `out`: the runtime
/// and `MDL_OK`, or null and why not in `problem`. `*out` is null before
/// `open` runs, so it's null however `open` ends, a panic included; with
/// no place for a runtime, nothing is opened.
///
/// # Safety
///
/// `out` is null or valid for writes of a pointer.
unsafe fn opening(
    out: *mut *mut MdlRuntime,
    problem: Option<&mut MdlBuffer>,
    open: impl FnOnce() -> Result<Runtime, Outcome>,
) -> u32 {
    if out.is_null() {
        let why = Outcome::Invalid("the place for the runtime is null".to_string());
        return guarded(problem, |buffer| finish(why, buffer));
    }
    // SAFETY: `out` isn't null, and the caller gives it as valid for a
    // write.
    unsafe { out.write(ptr::null_mut()) };
    guarded(problem, |buffer| match open() {
        Ok(runtime) => {
            buffer.clear();
            let handle = Box::into_raw(Box::new(MdlRuntime(runtime)));
            // SAFETY: as above. Nothing between the box and this write
            // can panic, so the handle always reaches the caller.
            unsafe { out.write(handle) };
            MDL_OK
        }
        Err(outcome) => finish(outcome, buffer),
    })
}

/// The version of the runtime this library holds, as NUL-terminated text.
#[unsafe(no_mangle)]
pub extern "C" fn mdl_version() -> *const std::ffi::c_char {
    concat!(env!("CARGO_PKG_VERSION"), "\0").as_ptr().cast()
}

/// A new, empty buffer, to give to calls and free with `mdl_buffer_free`.
/// Never null: with no memory for one the process aborts, as it does
/// wherever MDL runs out.
#[unsafe(no_mangle)]
pub extern "C" fn mdl_buffer_new() -> *mut MdlBuffer {
    Box::into_raw(Box::<MdlBuffer>::default())
}

/// Frees a buffer; null is ignored.
///
/// # Safety
///
/// `buffer` is null, or came from `mdl_buffer_new` and hasn't been freed;
/// nothing uses it or its bytes afterwards.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn mdl_buffer_free(buffer: *mut MdlBuffer) {
    if buffer.is_null() {
        return;
    }
    // SAFETY: `buffer` came from `Box::into_raw` in `mdl_buffer_new` and
    // is freed once, by the caller's promise.
    let owned = unsafe { Box::from_raw(buffer) };
    let _ = catch_unwind(AssertUnwindSafe(|| drop(owned)));
}

/// A buffer's bytes: where they are, and through `len` how many; null
/// when it holds none. They stay there until the buffer is next given to
/// a call, or freed.
///
/// # Safety
///
/// `buffer` came from `mdl_buffer_new` and hasn't been freed; `len` is
/// null or valid for one write.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn mdl_buffer_data(buffer: *const MdlBuffer, len: *mut usize) -> *const u8 {
    // SAFETY: `buffer` is null or a live buffer of this library's, by the
    // caller's promise, and nothing writes it during this call.
    let held: &[u8] = match unsafe { buffer.as_ref() } {
        Some(buffer) => &buffer.0,
        None => &[],
    };
    if !len.is_null() {
        // SAFETY: `len` isn't null, and the caller gives it as valid for
        // a write.
        unsafe { len.write(held.len()) };
    }
    if held.is_empty() {
        return ptr::null();
    }
    held.as_ptr()
}

/// Opens the store in the directory `dir` names (`spec/api.md` §2.1),
/// with a bindings file's text, or without one (`bindings` null and
/// `bindings_len` 0). On `MDL_OK`, `*out` is the runtime, to free with
/// `mdl_runtime_free`; otherwise it's null and `problem` says why.
///
/// # Safety
///
/// `dir` and `bindings` each point to their length's readable bytes, or
/// the length is 0; `out` is null or valid for writes; `problem` is
/// null, or a live buffer no other thread is using.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn mdl_open(
    dir: *const u8,
    dir_len: usize,
    bindings: *const u8,
    bindings_len: usize,
    out: *mut *mut MdlRuntime,
    problem: *mut MdlBuffer,
) -> u32 {
    // SAFETY: `problem` is null or a live buffer this thread alone uses.
    let problem = unsafe { problem.as_mut() };
    let open = || {
        // SAFETY: the caller gives each pointer with its length, and the
        // bytes aren't `problem`'s, which is written only after this.
        let given = unsafe { (bytes(dir, dir_len), optional_bytes(bindings, bindings_len)) };
        match given {
            (Some(dir), Some(bindings)) => ops::open(dir, bindings),
            _ => Err(null_bytes()),
        }
    };
    // SAFETY: `out` is null or valid for writes.
    unsafe { opening(out, problem, open) }
}

/// Opens a store from its files' bytes (`spec/api.md` §2.1): the
/// manifest's, and each of `count` artifacts', in any order. The rest is
/// `mdl_open`'s.
///
/// # Safety
///
/// As `mdl_open`; `artifacts` points to `count` readable `mdl_bytes`, or
/// `count` is 0, and each names its length's readable bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn mdl_open_bytes(
    manifest: *const u8,
    manifest_len: usize,
    artifacts: *const MdlBytes,
    count: usize,
    bindings: *const u8,
    bindings_len: usize,
    out: *mut *mut MdlRuntime,
    problem: *mut MdlBuffer,
) -> u32 {
    // SAFETY: `problem` is null or a live buffer this thread alone uses.
    let problem = unsafe { problem.as_mut() };
    let open = || {
        let listed: &[MdlBytes] = if count == 0 {
            &[]
        } else if artifacts.is_null() {
            return Err(null_bytes());
        } else {
            // SAFETY: `artifacts` isn't null, and the caller gives `count`
            // readable items there.
            unsafe { std::slice::from_raw_parts(artifacts, count) }
        };
        // SAFETY: each artifact names its length's readable bytes.
        let artifacts: Option<Vec<&[u8]>> = listed
            .iter()
            .map(|artifact| unsafe { bytes(artifact.data, artifact.len) })
            .collect();
        // SAFETY: the caller gives each pointer with its length.
        let given = unsafe {
            (
                bytes(manifest, manifest_len),
                optional_bytes(bindings, bindings_len),
            )
        };
        match (given, artifacts) {
            ((Some(manifest), Some(bindings)), Some(artifacts)) => {
                ops::open_bytes(manifest, &artifacts, bindings)
            }
            _ => Err(null_bytes()),
        }
    };
    // SAFETY: `out` is null or valid for writes.
    unsafe { opening(out, problem, open) }
}

/// A runtime of `runtime`'s build with other bindings, or with none
/// (`bindings` null and `bindings_len` 0), sharing the build. The rest is
/// `mdl_open`'s; `runtime` is left as it was, and each is freed on its
/// own.
///
/// # Safety
///
/// As `mdl_open`; `runtime` came from this library and hasn't been freed.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn mdl_with_bindings(
    runtime: *const MdlRuntime,
    bindings: *const u8,
    bindings_len: usize,
    out: *mut *mut MdlRuntime,
    problem: *mut MdlBuffer,
) -> u32 {
    // SAFETY: `problem` is null or a live buffer this thread alone uses.
    let problem = unsafe { problem.as_mut() };
    let open = || {
        // SAFETY: `runtime` is null or a live runtime of this library's,
        // which is never written once made.
        let runtime = unsafe { runtime.as_ref() };
        // SAFETY: the caller gives the pointer with its length.
        let bindings = unsafe { optional_bytes(bindings, bindings_len) };
        match (runtime, bindings) {
            (Some(runtime), Some(bindings)) => ops::with_bindings(&runtime.0, bindings),
            (None, _) => Err(Outcome::Invalid("the runtime is null".to_string())),
            (_, None) => Err(null_bytes()),
        }
    };
    // SAFETY: `out` is null or valid for writes.
    unsafe { opening(out, problem, open) }
}

/// Frees a runtime; null is ignored.
///
/// # Safety
///
/// `runtime` is null, or came from this library and hasn't been freed; no
/// call is using it, and none does afterwards.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn mdl_runtime_free(runtime: *mut MdlRuntime) {
    if runtime.is_null() {
        return;
    }
    // SAFETY: `runtime` came from `Box::into_raw` in `opening` and is
    // freed once, by the caller's promise.
    let owned = unsafe { Box::from_raw(runtime) };
    let _ = catch_unwind(AssertUnwindSafe(|| drop(owned)));
}

/// One operation of `spec/api.md` §2 (`MDL_OP_*`) on a runtime, with its
/// request, one CBOR value. The status says what `result` then holds:
/// the operation's result, MDL's error, or why the request isn't one.
/// `MDL_OP_INSTANT` reads no build and takes a null runtime.
///
/// # Safety
///
/// `runtime` is null, or came from this library and hasn't been freed;
/// `request` points to `request_len` readable bytes, or `request_len` is
/// 0; `result` is null, or a live buffer no other thread is using, and
/// `request` isn't its bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn mdl_call(
    runtime: *const MdlRuntime,
    op: u32,
    request: *const u8,
    request_len: usize,
    result: *mut MdlBuffer,
) -> u32 {
    // SAFETY: `result` is null or a live buffer this thread alone uses.
    let result = unsafe { result.as_mut() };
    guarded(result, |buffer| {
        // SAFETY: `runtime` is null or a live runtime of this library's,
        // which is never written once made.
        let runtime = unsafe { runtime.as_ref() };
        // SAFETY: the caller gives the pointer with its length, and the
        // bytes aren't `buffer`'s, which this call writes.
        let outcome = match unsafe { bytes(request, request_len) } {
            Some(request) => ops::call(runtime.map(|runtime| &runtime.0), op, request),
            None => null_bytes(),
        };
        finish(outcome, buffer)
    })
}

fn null_bytes() -> Outcome {
    Outcome::Invalid("a null pointer was given with a length".to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A panic inside a call is caught: its status says so, the buffer
    /// holds what it said, and the buffer serves the next call.
    #[test]
    fn a_panic_is_a_status_and_never_unwinds() {
        let mut buffer = MdlBuffer(vec![1, 2, 3]);
        let said = |buffer: &MdlBuffer| cbor::read(&buffer.0);
        let status = guarded(Some(&mut buffer), |_| panic!("lost {}", 7));
        assert_eq!(status, MDL_PANIC);
        assert_eq!(said(&buffer), Ok(Value::Text("lost 7".to_string())));
        let status = guarded(Some(&mut buffer), |_| panic!("plain"));
        assert_eq!(status, MDL_PANIC);
        assert_eq!(said(&buffer), Ok(Value::Text("plain".to_string())));
        let status = guarded(Some(&mut buffer), |_| std::panic::panic_any(7u8));
        assert_eq!(status, MDL_PANIC);
        assert_eq!(
            said(&buffer),
            Ok(Value::Text("a panic with no message".to_string()))
        );
        // Without a buffer there's nowhere to say it, and the status stands.
        assert_eq!(guarded(None, |_| panic!("unheard")), MDL_PANIC);
        let status = guarded(Some(&mut buffer), |out| {
            finish(Outcome::Done(Value::Bool(true)), out)
        });
        assert_eq!((status, said(&buffer)), (MDL_OK, Ok(Value::Bool(true))));
    }

    /// An open that panics leaves the caller's place for the runtime null,
    /// as the header says of every status but `MDL_OK`, and with no place
    /// for one nothing is opened.
    #[test]
    fn an_open_that_panics_leaves_no_runtime() {
        let mut buffer = MdlBuffer::default();
        let mut out = ptr::NonNull::<MdlRuntime>::dangling().as_ptr();
        // SAFETY: `out` is a local's address, valid for writes.
        let status = unsafe { opening(&mut out, Some(&mut buffer), || panic!("lost")) };
        assert_eq!(status, MDL_PANIC);
        assert!(out.is_null());
        assert_eq!(cbor::read(&buffer.0), Ok(Value::Text("lost".to_string())));
        let mut out = ptr::NonNull::<MdlRuntime>::dangling().as_ptr();
        let refused = || Err(Outcome::Invalid("no".to_string()));
        // SAFETY: as above.
        let status = unsafe { opening(&mut out, None, refused) };
        assert_eq!((status, out.is_null()), (MDL_INVALID, true));
        // SAFETY: a null place is allowed, and isn't written.
        let status = unsafe {
            opening(ptr::null_mut(), Some(&mut buffer), || {
                panic!("opened with nowhere to put it")
            })
        };
        assert_eq!(status, MDL_INVALID);
    }

    /// A result with an integer CBOR has no type for is MDL's bug, said as
    /// one, and never half a value.
    #[test]
    fn a_result_cbor_cant_hold_is_said() {
        let mut buffer = vec![9];
        let wide = Value::List(vec![Value::Integer(1), Value::Integer(i128::MAX)]);
        assert_eq!(finish(Outcome::Done(wide), &mut buffer), MDL_PANIC);
        assert_eq!(
            cbor::read(&buffer),
            Ok(Value::Text(
                "a result holds an integer outside 64 bits".to_string()
            ))
        );
    }
}
