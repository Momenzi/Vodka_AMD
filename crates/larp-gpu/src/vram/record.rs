// VODKA Continued, 2026-12-29. Share skuzadev's Normal VRAM observations (15449c1f) with Native.
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Settings {
    pub console: String,
    pub resolution: String,
    pub dlss_preset: String,
    // Observations made before the RR selector used the automatic hint.
    #[serde(default = "auto_rr")]
    pub rr_preset: String,
    pub dlss_int8: String,
    pub stream_budget: u64,
    pub card_budget: u64,
    pub kept_mips_mb: u64,
    pub upscaler: String,
    pub upscaler_mode: String,
    pub scaling_mode: String,
    pub ray_reconstruction: String,
    pub frame_generation: String,
    pub frame_generator: String,
    pub texture_detail: String,
    pub frame_warp: String,
    pub neural_rendering: String,
    pub neural_rendering_scale: String,
    // Schema 1 observations written before pass stacking always used one pass.
    #[serde(default = "single_pass")]
    pub neural_rendering_passes: String,
    pub bvh_quality: String,
    pub vehicle_max_texture_quality: String,
    pub pro_detail: bool,
}

fn auto_rr() -> String {
    "auto".into()
}

fn single_pass() -> String {
    "1x".into()
}

impl Settings {
    pub fn from_choices(console: &str, output: &str, mut get: impl FnMut(&str) -> String) -> Self {
        let bvh = get("bvh_quality");
        let vehicles = get("vehicle_max_texture_quality");
        Self {
            console: console.into(),
            resolution: output.into(),
            rr_preset: auto_rr(),
            upscaler: get("upscaler"),
            upscaler_mode: get("upscaler_mode"),
            scaling_mode: get("scaling_mode"),
            ray_reconstruction: get("ray_reconstruction"),
            frame_generation: get("frame_generation"),
            frame_generator: get("frame_generator"),
            texture_detail: get("texture_detail"),
            frame_warp: get("frame_warp"),
            neural_rendering: get("neural_rendering"),
            neural_rendering_scale: get("neural_rendering_scale"),
            neural_rendering_passes: match get("neural_rendering_passes").as_str() {
                "2x" => "2x".into(),
                "3x" => "3x".into(),
                _ => single_pass(),
            },
            pro_detail: console == "series-x" && bvh == "ultra" && vehicles == "ultra",
            bvh_quality: bvh,
            vehicle_max_texture_quality: vehicles,
            ..Self::default()
        }
    }
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct VramObserved {
    pub schema: u32,
    #[serde(default, skip_serializing_if = "is_normal")]
    pub native: bool,
    pub gpu: String,
    pub driver_version: String,
    #[serde(flatten)]
    pub settings: Settings,
    pub windows: u64,
    pub peak_used_mb: u32,
    pub median_used_mb: u32,
    pub median_budget_mb: u32,
    pub max_pressure_level: u32,
    pub over_target_samples: u64,
    pub total_samples: u64,
}

fn is_normal(native: &bool) -> bool {
    !native
}
