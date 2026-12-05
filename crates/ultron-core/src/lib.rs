//! Ultron çekirdek kütüphanesi.

pub mod client;
pub mod config;
pub mod db;
pub mod engine;
pub mod eventlog;
pub mod events;
pub mod external;
pub mod handoff;
pub mod import;
pub mod ipc;
pub mod memory;
pub mod paths;
pub mod policy;
pub mod projects;
pub mod prompts;
pub mod quota;
pub mod routing;
pub mod session;
pub mod shadow_report;
pub mod summarizer;
pub mod text_guard;
pub mod trash;
pub mod turn_grant;
pub mod workstate;

pub use config::{Config, EngineConfig, EngineId};
pub use db::{Db, SearchHit, SessionRow, SessionStatus, StoredEvent};
pub use eventlog::EventLog;
pub use events::{EngineEvent, SwitchReason};
pub use paths::Paths;
pub use session::{SessionManager, TurnReservation};

/// Uygulama adı; tek kaynak.
pub const APP_NAME: &str = "ultron";

/// Paket sürümü (workspace'ten).
pub const VERSION: &str = env!("CARGO_PKG_VERSION");
