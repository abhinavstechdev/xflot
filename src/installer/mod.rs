pub mod ai_clients;
pub mod doctor;
pub mod hash;
pub mod manifest;
pub mod migrations;
pub mod ops;
pub mod updater;
pub mod windows_env;

include!(concat!(env!("OUT_DIR"), "/embedded_payload.rs"));

pub use ops::{
    detect_installation_state, install_or_update, repair_installation, rollback_to_previous,
    uninstall_installation, DetectedInstallState, InstallOptions, InstallOutcome, ProgressEvent,
    RecommendedAction,
};
