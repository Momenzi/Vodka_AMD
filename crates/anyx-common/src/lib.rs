//! Shared primitives for AnyX: AMD RDNA 2 translation policy, two-layer AOT
//! keying (driver-independent Layer A DXIL + driver/device/mode Layer B PSO),
//! `shader-replace/` manifest verification, read-only VODKA cache parsers, and
//! checksummed AOT storage with silent miss/corruption fallback.

pub mod host_shader_codec;
pub mod keys;
pub mod policy;
pub mod pso_blobs;
pub mod replace;
pub mod store;
pub mod vodka_cache;
