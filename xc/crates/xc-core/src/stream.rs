//! Parts of archives, for programs that make and read their own.
//!
//! The [`job`](crate::job) API works on whole archives. This works on what they consist of:
//!
//! - [`frame`] compresses in independent frames, and reads from the middle of the result.
//! - [`tap`] hashes what passes through.

pub mod frame;
pub mod tap;
