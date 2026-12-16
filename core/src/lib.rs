//! Poltergeist core: config, storage paths, backend traits, shared state and the
//! action engine. No OS-specific code lives here, and nothing here touches the network.

pub mod actions;
pub mod artifacts;
pub mod backend;
pub mod config;
pub mod engine;
pub mod paths;
pub mod pause;
pub mod state;
pub mod storage;
pub mod workflow;

pub use actions::ActionExecutor;
pub use artifacts::{ArtifactInfo, ArtifactStore, StorageUsage};
pub use backend::{Button, InputBackend, Key, PowerBackend};
pub use config::{
    ClickConfig, Config, Mode, MovementStyle, ScrollConfig, ScrollMode, SharedConfig,
};
pub use engine::Engine;
pub use paths::Paths;
pub use pause::PauseControl;
pub use state::{ClickEvent, Shared, SharedState};
pub use storage::{
    Application, ApplicationActivity, ExecutionRecord, MonitoringTarget, Permission, Schedule,
    StorageBudgetStatus, StorageCleanupReport, StorageSettings, Store, WebsiteAutomationTarget,
    Workflow, WorkflowStep,
};

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("io error: {0}")]
    Io(#[from] std::io::Error),
    #[error("config error: {0}")]
    Config(#[from] serde_json::Error),
    #[error("backend error: {0}")]
    Backend(String),
    #[error("storage error: {0}")]
    Storage(String),
    #[error("database error: {0}")]
    Database(#[from] rusqlite::Error),
}

pub type Result<T> = std::result::Result<T, Error>;

pub use workflow::{StepResult, WorkflowEngine, WorkflowProgress, WorkflowResult};
