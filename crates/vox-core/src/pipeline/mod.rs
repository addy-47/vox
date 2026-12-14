pub mod assistant;
pub mod atomics;
pub mod dictation;
pub mod lifecycle;
pub mod router;

use std::time::Duration;

pub const ROUTER_THREAD_NAME: &str = "vox-router";
pub const INACTIVITY_READY_TIMEOUT: Duration = Duration::from_secs(420);
pub const INACTIVITY_PAUSED_TIMEOUT: Duration = Duration::from_secs(300);

pub use atomics::PipelineAtomics;
pub use lifecycle::{spawn_dictation_idle_monitor, spawn_idle_monitor};
pub use router::{
    spawn_router, target_window, transition, transition_harness_phase, RoutingContext,
};
