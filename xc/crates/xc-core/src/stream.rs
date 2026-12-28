//! Parts of archives, for programs that make and read their own.
//!
//! The [`job`](crate::job) API works on whole archives. This works on what they consist of:
//!
//! - [`frame`] compresses in independent frames, and reads from the middle of the result.
//! - [`meta`] describes a member, or a file that can become one.
//! - [`tar`] writes a tar member by member, and reads single members.
//! - [`part`] divides an archive into parts.
//! - [`verify`] checks a part and names what is damaged.
//! - [`walk`] finds files.
//! - [`tap`] hashes what passes through.
//! - [`tape`] reads and writes Linux tape drives.

pub mod frame;
pub mod meta;
pub mod part;
pub mod tap;
pub mod tape;
pub mod tar;
pub mod verify;
pub mod walk;
