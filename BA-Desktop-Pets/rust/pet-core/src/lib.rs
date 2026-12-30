mod animation;
mod crowd;
mod desktop_route;
#[cfg(windows)]
mod gpu;
mod model;
mod motion;
mod paint;
mod playback;
pub mod upgrade;

#[cfg(windows)]
pub use gpu::{FrameRegion, GpuRenderer, SharedFrame};
pub use model::{Bounds, Model, Pose, PoseSampler};
pub use motion::{Environment, Look, Motion, Obstacle, Preferences, WorkArea};
pub use paint::{DesktopView, Outline, Projection, Sampling, View};
pub use playback::{Action, Event, Mode, Playback, PresentationPose, Sample, Stance, Transition};

#[derive(serde::Deserialize)]
pub struct BundledModel {
    pub file: &'static str,
    pub sha256: &'static str,
}

pub fn default_model() -> &'static BundledModel {
    static MODEL: std::sync::OnceLock<BundledModel> = std::sync::OnceLock::new();
    MODEL.get_or_init(|| {
        serde_json::from_str(include_str!("../../../assets/default-model.json"))
            .expect("the repository defines a default model")
    })
}
