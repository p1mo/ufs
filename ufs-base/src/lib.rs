//! Shared, I/O-free core of `ufs`: compression and the archive reader.
//!
//! This crate is an implementation detail of [`ufs`](https://docs.rs/ufs) and
//! `ufs-macros`. Use `ufs` directly; everything useful here is re-exported there.

#![forbid(unsafe_code)]
#![warn(missing_docs)]

pub mod archive;
pub mod compress;
pub mod glob;
