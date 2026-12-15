use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};
use std::{path::Path, sync::Mutex};

use crate::{Error, Result};

const SCHEMA_VERSION: i32 = 1;

/// Persistent local database. A single connection is protected by a mutex
/// so callers can safely share the store between application components.
pub struct Store {
    connection: Mutex<Connection>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Application {
    pub id: String,
    pub name: String,
    pub executable: String,
    pub arguments_json: String,
    pub enabled: bool,
    pub created_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Workflow {
    pub id: String,
    pub name: String,
    pub description: String,
    pub enabled: bool,
    pub created_at: String,
    pub updated_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct WorkflowStep {
    pub id: String,
    pub workflow_id: String,
    pub position: i64,
    pub action_type: String,
    pub parameters_json: String,
    pub created_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct MonitoringTarget {
    pub id: String,
    pub name: String,
    pub url: String,
    pub check_interval_seconds: i64,
    pub enabled: bool,
    pub expected_state_json: String,
    pub created_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Schedule {
    pub id: String,
    pub workflow_id: String,
    pub interval_seconds: i64,
    pub enabled: bool,
    pub next_run_at: Option<String>,
    pub created_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Permission {
    pub id: String,
    pub resource_type: String,
    pub resource_id: String,
    pub capability: String,
    pub granted: bool,
    pub updated_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ExecutionRecord {
    pub id: String,
    pub workflow_id: Option<String>,
    pub status: String,
    pub started_at: String,
    pub finished_at: Option<String>,
    pub result_json: String,
}

impl Store {
    /// Open or create a persistent database at the supplied path.
    pub fn open(path: impl AsRef<Path>) -> Result<Self> {
        let connection = Connection::open(path)?;
        Self::from_connection(connection)
    }

    /// Open the application's canonical persistent database.
    /// Creates the configuration directory if it does not already exist.
    pub fn open_default() -> Result<Self> {
        let path = crate::paths::database_path();

        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }

        Self::open(path)
    }

    /// Create an in-memory database. Useful for isolated tests.
    pub fn in_memory() -> Result<Self> {
        let connection = Connection::open_in_memory()?;
        Self::from_connection(connection)
    }

    fn from_connection(connection: Connection) -> Result<Self> {
        connection.execute_batch(
            "PRAGMA foreign_keys = ON;
             PRAGMA journal_mode = WAL;
             PRAGMA busy_timeout = 5000;",
        )?;

        let store = Self {
            connection: Mutex::new(connection),
        };

        store.migrate()?;
        Ok(store)
    }

    fn migrate(&self) -> Result<()> {
        let mut connection = self
            .connection
            .lock()
            .map_err(|_| Error::Storage("database lock poisoned".into()))?;

        let current: i32 = connection.query_row("PRAGMA user_version", [], |row| row.get(0))?;

        if current > SCHEMA_VERSION {
            return Err(Error::Storage(format!(
                "database schema version {current} is newer than supported version {SCHEMA_VERSION}"
            )));
        }

        if current < 1 {
            let tx = connection.transaction()?;

            tx.execute_batch(
                "
                CREATE TABLE applications (
                    id TEXT PRIMARY KEY NOT NULL,
                    name TEXT NOT NULL,
                    executable TEXT NOT NULL,
                    arguments_json TEXT NOT NULL DEFAULT '[]',
                    enabled INTEGER NOT NULL DEFAULT 1,
                    created_at TEXT NOT NULL
                );

                CREATE TABLE workflows (
                    id TEXT PRIMARY KEY NOT NULL,
                    name TEXT NOT NULL,
                    description TEXT NOT NULL DEFAULT '',
                    enabled INTEGER NOT NULL DEFAULT 1,
                    created_at TEXT NOT NULL,
                    updated_at TEXT NOT NULL
                );

                CREATE TABLE workflow_steps (
                    id TEXT PRIMARY KEY NOT NULL,
                    workflow_id TEXT NOT NULL,
                    position INTEGER NOT NULL,
                    action_type TEXT NOT NULL,
                    parameters_json TEXT NOT NULL DEFAULT '{}',
                    created_at TEXT NOT NULL,
                    FOREIGN KEY(workflow_id) REFERENCES workflows(id)
                        ON DELETE CASCADE,
                    UNIQUE(workflow_id, position)
                );

                CREATE TABLE monitoring_targets (
                    id TEXT PRIMARY KEY NOT NULL,
                    name TEXT NOT NULL,
                    url TEXT NOT NULL,
                    check_interval_seconds INTEGER NOT NULL DEFAULT 300,
                    enabled INTEGER NOT NULL DEFAULT 1,
                    expected_state_json TEXT NOT NULL DEFAULT '{}',
                    created_at TEXT NOT NULL
                );

                CREATE TABLE schedules (
                    id TEXT PRIMARY KEY NOT NULL,
                    workflow_id TEXT NOT NULL,
                    interval_seconds INTEGER NOT NULL,
                    enabled INTEGER NOT NULL DEFAULT 1,
                    next_run_at TEXT,
                    created_at TEXT NOT NULL,
                    FOREIGN KEY(workflow_id) REFERENCES workflows(id)
                        ON DELETE CASCADE
                );

                CREATE TABLE permissions (
                    id TEXT PRIMARY KEY NOT NULL,
                    resource_type TEXT NOT NULL,
                    resource_id TEXT NOT NULL,
                    capability TEXT NOT NULL,
                    granted INTEGER NOT NULL DEFAULT 0,
                    updated_at TEXT NOT NULL,
                    UNIQUE(resource_type, resource_id, capability)
                );

                CREATE TABLE execution_history (
                    id TEXT PRIMARY KEY NOT NULL,
                    workflow_id TEXT,
                    status TEXT NOT NULL,
                    started_at TEXT NOT NULL,
                    finished_at TEXT,
                    result_json TEXT NOT NULL DEFAULT '{}',
                    FOREIGN KEY(workflow_id) REFERENCES workflows(id)
                        ON DELETE SET NULL
                );

                CREATE INDEX idx_steps_workflow
                    ON workflow_steps(workflow_id, position);

                CREATE INDEX idx_schedules_enabled
                    ON schedules(enabled);

                CREATE INDEX idx_history_started
                    ON execution_history(started_at);

                PRAGMA user_version = 1;
                ",
            )?;

            tx.commit()?;
        }

        Ok(())
    }

    pub fn schema_version(&self) -> Result<i32> {
        let connection = self
            .connection
            .lock()
            .map_err(|_| Error::Storage("database lock poisoned".into()))?;

        Ok(connection.query_row("PRAGMA user_version", [], |row| row.get(0))?)
    }

    pub fn create_application(&self, app: &Application) -> Result<()> {
        let connection = self
            .connection
            .lock()
            .map_err(|_| Error::Storage("database lock poisoned".into()))?;

        connection.execute(
            "INSERT INTO applications
             (id, name, executable, arguments_json, enabled, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            params![
                app.id,
                app.name,
                app.executable,
                app.arguments_json,
                app.enabled,
                app.created_at
            ],
        )?;

        Ok(())
    }

    pub fn get_application(&self, id: &str) -> Result<Option<Application>> {
        let connection = self
            .connection
            .lock()
            .map_err(|_| Error::Storage("database lock poisoned".into()))?;

        Ok(connection
            .query_row(
                "SELECT id, name, executable, arguments_json, enabled, created_at
             FROM applications WHERE id = ?1",
                [id],
                |row| {
                    Ok(Application {
                        id: row.get(0)?,
                        name: row.get(1)?,
                        executable: row.get(2)?,
                        arguments_json: row.get(3)?,
                        enabled: row.get(4)?,
                        created_at: row.get(5)?,
                    })
                },
            )
            .optional()?)
    }

    pub fn create_workflow(&self, workflow: &Workflow) -> Result<()> {
        let connection = self
            .connection
            .lock()
            .map_err(|_| Error::Storage("database lock poisoned".into()))?;

        connection.execute(
            "INSERT INTO workflows
             (id, name, description, enabled, created_at, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            params![
                workflow.id,
                workflow.name,
                workflow.description,
                workflow.enabled,
                workflow.created_at,
                workflow.updated_at
            ],
        )?;

        Ok(())
    }

    pub fn get_workflow(&self, id: &str) -> Result<Option<Workflow>> {
        let connection = self
            .connection
            .lock()
            .map_err(|_| Error::Storage("database lock poisoned".into()))?;

        Ok(connection
            .query_row(
                "SELECT id, name, description, enabled, created_at, updated_at
             FROM workflows WHERE id = ?1",
                [id],
                |row| {
                    Ok(Workflow {
                        id: row.get(0)?,
                        name: row.get(1)?,
                        description: row.get(2)?,
                        enabled: row.get(3)?,
                        created_at: row.get(4)?,
                        updated_at: row.get(5)?,
                    })
                },
            )
            .optional()?)
    }

    pub fn workflow_count(&self) -> Result<u64> {
        let connection = self
            .connection
            .lock()
            .map_err(|_| Error::Storage("database lock poisoned".into()))?;

        let count: i64 =
            connection.query_row("SELECT COUNT(*) FROM workflows", [], |row| row.get(0))?;

        Ok(count as u64)
    }
}
