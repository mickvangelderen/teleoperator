//! Transport-independent Teleoperator v1 wire types and codec.
//!
//! Each byte slice passed to a message decoder contains one complete transport
//! message, including its tag. A subscription body and a publication body are
//! explicitly named where they exclude that tag.
mod publication;
mod types;
mod wire;

pub use publication::*;
pub use types::*;
pub use wire::*;
pub type Result<T> = std::result::Result<T, String>;

#[cfg(all(feature = "webrtc", not(target_arch = "wasm32")))]
pub mod transport;

#[cfg(test)]
mod tests;
