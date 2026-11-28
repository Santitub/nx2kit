//! NDVE: the neural video upscaler that Switch 2 games ship next to their
//! cutscenes (`Movie/Ndve/*.dat`). The console runs it on the GPU while
//! playing a 1920x1080 video to show it at 2560x1440; this crate runs the
//! same network offline with compute shaders.
//!
//! Arithmetic follows the reference implementation: f16 tensors, f32
//! accumulation per tap, one f16 rounding in each layer epilogue.

pub mod error;
pub mod gpu;
pub mod model;
mod shaders;
pub mod video;

pub use error::{Error, Result};
pub use gpu::Upscaler;
pub use model::Model;
