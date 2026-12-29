//! ZFS pools on removable drives (plan §6.7, §11 "USB ZFS pools"): Format can make a one-disk
//! pool on a USB stick, so the sidebar has to take it away safely and bring it back.
//!
//! - An imported pool whose every disk is on a removable drive shows as one Devices row;
//!   Eject exports it (`pkexec zpool export`) and then powers the drive off through udisks2.
//! - A removable drive holding an exported pool (udisks2 `IdType` `zfs_member`, hidden by
//!   udisks2 itself) shows as an unmounted row; opening it imports the pool by GUID and mounts
//!   its datasets under `/run/media/$USER`, `nosuid,nodev`, as udisks2 mounts a stick.
//! - Pools with any disk on an internal drive are never shown, exported or imported here.
//!
//! zpool needs root, so both go through pkexec (polkit asks for the administrator password).
//! Every value reaches the shell as a positional parameter, and names read from a drive are
//! checked against zpool's own rules first.

/// The pool a sidebar row stands for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Pool {
    pub name: String,
    /// The pool GUID (decimal), as blkid reports it in `IdUUID`; empty if unknown.
    pub guid: String,
    /// Imported now (Eject exports it) or exported (opening imports it).
    pub imported: bool,
}

#[cfg(unix)]
mod bus;
#[cfg(unix)]
pub use bus::*;
