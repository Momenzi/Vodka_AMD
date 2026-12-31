//! The forms of six ray tracing replacements that read a triangle's corners
//! from NVIDIA's own structures (`larp_gpu::rt::nvapi`), which `build.rs`
//! compiled. They are in the program and not in `shader-replace`: launchers up
//! to 1.1.3 refuse an update whose shader folder has files they do not know.

macro_rules! program {
    ($name:literal) => {
        include_bytes!(concat!(env!("VODKA_OP98_DIR"), "/", $name, ".compute.dxil"))
    };
}

/// Before the replacements' folder is opened. The order is that of
/// `NVAPI_OP98_SHADERS` in `build.rs`.
pub fn register() {
    larp_hle::modules::d3d12x::shader_replace::set_op98([
        program!("08e50a381bf0a55d"),
        program!("0fa0a1fcb90a8d21"),
        program!("381ef16494cc782d"),
        program!("41d9434155880e8a"),
        program!("6d7fe7745ab9c6d8"),
        program!("8e5d070d8d4793ea"),
    ]);
}
