//! Core of `nx2`: random-access sources (local, HTTP, RAR5)
//! and the NUP package container used by Nintendo Switch 2 dumps.

pub mod error;
pub mod extract;
pub mod filter;
#[cfg(feature = "net")]
pub mod http;
pub mod nup;
#[cfg(feature = "net")]
pub mod open;
pub mod pairing;
pub mod rar;
pub mod source;
#[doc(hidden)]
pub mod synth;

pub use error::{Error, Result};
pub use nup::Nup;
pub use source::ReadAt;
