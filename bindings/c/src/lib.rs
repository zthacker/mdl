//! The runtime API (`spec/api.md`) behind a C ABI (`include/mdl.h`): a
//! few calls that take and give bytes. A request and a result are one
//! value of `spec/api.md` §1 each, in CBOR ([`cbor`]); [`input`] reads a
//! request into the runtime's inputs, and a result is the runtime's own
//! value written out, so no MDL semantics live here.
//!
//! [`abi`] is the only module with unsafe code. The others forbid it.

pub mod abi;
pub mod cbor;
pub mod input;
pub mod ops;
