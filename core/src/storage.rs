use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    collections::HashSet,
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicU64, Ordering},
        Mutex,
    },
};

use crate::artifacts::ArtifactStore;

use crate::{Error, Result};

const SCHEMA_VERSION: i32 = 6;
const MAX_ENABLED_APPLICATIONS: i64 = 5;
const COMPRESSED_RESULT_THRESHOLD: usize = 4 * 1024;
static MEMORY_STORE_COUNTER: AtomicU64 = AtomicU64::new(0);

/// Persistent local database. A single connection is protected by a mutex
/// so callers can safely share the store between application components.
pub struct Store {
    connection: Mutex<Connection>,
    artifacts: ArtifactStore,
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

/// A durable record of an application or website launch attempt.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ApplicationActivity {
    pub id: String,
    pub application_id: String,
    pub application_name: String,
    pub url: Option<String>,
    /// "application_launch" or "website_open".
    pub action: String,
    /// "success" or "failure".
    pub outcome: String,
    pub details: String,
    pub occurred_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct WebsiteAutomationTarget {
    pub id: String,
    pub application_id: Option<String>,
    pub name: String,
    pub url: String,
    pub enabled: bool,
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

/// Persistent artifact-retention and storage-budget preferences.
///
/// A retention period of zero disables age-based cleanup.
/// A maximum size of zero means unlimited storage.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct StorageSettings {
    pub retention_days: u32,
    pub max_storage_bytes: u64,
}

impl Default for StorageSettings {
    fn default() -> Self {
        Self {
            retention_days: 30,
            max_storage_bytes: 1024 * 1024 * 1024,
        }
    }
}

/// Current artifact usage compared with the configured storage budget.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct StorageBudgetStatus {
    pub used_bytes: u64,
    /// Zero means unlimited.
    pub max_storage_bytes: u64,
    pub over_budget_bytes: u64,
}

/// Results from a storage cleanup preview or execution.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct StorageCleanupReport {
    /// Number of expired artifacts still attached to completed executions.
    pub expired_artifacts: u64,
    /// Number of artifact files that have no database reference.
    pub orphaned_artifacts: u64,
    /// Estimated physical bytes that can be reclaimed.
    pub reclaimable_bytes: u64,
    /// Number of artifact files actually removed.
    pub removed_artifacts: u64,
    /// True when this report was generated without changing data.
    pub dry_run: bool,
}

impl Store {
    /// Open or create a persistent database at the supplied path.
    pub fn open(path: impl AsRef<Path>) -> Result<Self> {
        let database_path = path.as_ref();
        let connection = Connection::open(database_path)?;
        let artifact_root = database_path.with_extension("artifacts");
        Self::from_connection(connection, artifact_root)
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
        let counter = MEMORY_STORE_COUNTER.fetch_add(1, Ordering::Relaxed);
        let artifact_root = std::env::temp_dir().join(format!(
            "poltergeist-memory-artifacts-{}-{counter}",
            std::process::id()
        ));
        Self::from_connection(connection, artifact_root)
    }

    fn from_connection(connection: Connection, artifact_root: PathBuf) -> Result<Self> {
        connection.execute_batch(
            "PRAGMA foreign_keys = ON;
             PRAGMA journal_mode = WAL;
             PRAGMA busy_timeout = 5000;",
        )?;

        let artifacts = ArtifactStore::new(artifact_root)?;
        let store = Self {
            connection: Mutex::new(connection),
            artifacts,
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

        if current < 2 {
            let tx = connection.transaction()?;

            tx.execute_batch(
                "
                CREATE TABLE execution_artifacts (
                    execution_id TEXT PRIMARY KEY NOT NULL,
                    artifact_id TEXT NOT NULL UNIQUE,
                    original_size INTEGER NOT NULL,
                    compressed_size INTEGER NOT NULL,
                    created_at TEXT NOT NULL,
                    FOREIGN KEY(execution_id) REFERENCES execution_history(id)
                        ON DELETE CASCADE
                );

                PRAGMA user_version = 2;
                ",
            )?;

            tx.commit()?;
        }

        if current < 3 {
            let tx = connection.transaction()?;

            tx.execute_batch(
                "
                CREATE TABLE storage_settings (
                    id INTEGER PRIMARY KEY CHECK (id = 1),
                    retention_days INTEGER NOT NULL DEFAULT 30
                        CHECK (retention_days >= 0),
                    max_storage_bytes INTEGER NOT NULL DEFAULT 1073741824
                        CHECK (max_storage_bytes >= 0)
                );

                INSERT INTO storage_settings
                    (id, retention_days, max_storage_bytes)
                VALUES (1, 30, 1073741824);

                PRAGMA user_version = 3;
                ",
            )?;

            tx.commit()?;
        }

        if current < 4 {
            let tx = connection.transaction()?;
            tx.execute_batch(
                "
                CREATE TABLE website_targets (
                    id TEXT PRIMARY KEY NOT NULL,
                    name TEXT NOT NULL,
                    url TEXT NOT NULL,
                    enabled INTEGER NOT NULL DEFAULT 0,
                    created_at TEXT NOT NULL
                );

                CREATE INDEX idx_website_targets_enabled
                    ON website_targets(enabled);

                PRAGMA user_version = 4;
                ",
            )?;
            tx.commit()?;
        }

        if current < 5 {
            let tx = connection.transaction()?;
            tx.execute_batch(
                "
                ALTER TABLE website_targets
                    ADD COLUMN application_id TEXT
                    REFERENCES applications(id) ON DELETE CASCADE;

                CREATE INDEX idx_website_targets_application
                    ON website_targets(application_id);

                PRAGMA user_version = 5;
                ",
            )?;
            tx.commit()?;
        }

        if current < 6 {
            let tx = connection.transaction()?;
            tx.execute_batch(
                "
                CREATE TABLE application_activity_history (
                    id TEXT PRIMARY KEY NOT NULL,
                    application_id TEXT NOT NULL,
                    application_name TEXT NOT NULL,
                    url TEXT,
                    action TEXT NOT NULL,
                    outcome TEXT NOT NULL,
                    details TEXT NOT NULL DEFAULT '',
                    occurred_at TEXT NOT NULL
                );

                CREATE INDEX idx_application_activity_time
                    ON application_activity_history(occurred_at DESC);

                CREATE INDEX idx_application_activity_app
                    ON application_activity_history(
                        application_id,
                        occurred_at DESC
                    );

                PRAGMA user_version = 6;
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

        if app.enabled {
            let enabled_count: i64 = connection.query_row(
                "SELECT COUNT(*) FROM applications WHERE enabled = 1",
                [],
                |row| row.get(0),
            )?;
            if enabled_count >= MAX_ENABLED_APPLICATIONS {
                return Err(Error::Storage(
                    "A maximum of five applications can be enabled at once.".into(),
                ));
            }
        }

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

    /// Return all registered applications, ordered by name and ID.
    pub fn list_applications(&self) -> Result<Vec<Application>> {
        let connection = self
            .connection
            .lock()
            .map_err(|_| Error::Storage("database lock poisoned".into()))?;

        let mut statement = connection.prepare(
            "SELECT id, name, executable, arguments_json, enabled, created_at
             FROM applications
             ORDER BY name COLLATE NOCASE, id",
        )?;

        let rows = statement.query_map([], |row| {
            Ok(Application {
                id: row.get(0)?,
                name: row.get(1)?,
                executable: row.get(2)?,
                arguments_json: row.get(3)?,
                enabled: row.get(4)?,
                created_at: row.get(5)?,
            })
        })?;

        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
    }

    /// Update mutable application fields. Returns false when the ID is absent.
    pub fn update_application(&self, app: &Application) -> Result<bool> {
        let connection = self
            .connection
            .lock()
            .map_err(|_| Error::Storage("database lock poisoned".into()))?;

        if app.enabled {
            let was_enabled: Option<bool> = connection
                .query_row(
                    "SELECT enabled FROM applications WHERE id = ?1",
                    [&app.id],
                    |row| row.get(0),
                )
                .optional()?;

            if was_enabled == Some(false) {
                let enabled_count: i64 = connection.query_row(
                    "SELECT COUNT(*) FROM applications WHERE enabled = 1",
                    [],
                    |row| row.get(0),
                )?;
                if enabled_count >= MAX_ENABLED_APPLICATIONS {
                    return Err(Error::Storage(
                        "A maximum of five applications can be enabled at once.".into(),
                    ));
                }
            }
        }

        let changed = connection.execute(
            "UPDATE applications
             SET name = ?2, executable = ?3, arguments_json = ?4, enabled = ?5
             WHERE id = ?1",
            params![
                app.id,
                app.name,
                app.executable,
                app.arguments_json,
                app.enabled
            ],
        )?;

        Ok(changed > 0)
    }

    /// Delete an application. Returns false when the ID is absent.
    pub fn delete_application(&self, id: &str) -> Result<bool> {
        let connection = self
            .connection
            .lock()
            .map_err(|_| Error::Storage("database lock poisoned".into()))?;

        Ok(connection.execute("DELETE FROM applications WHERE id = ?1", [id])? > 0)
    }

    /// Return all workflows, newest first.
    pub fn list_workflows(&self) -> Result<Vec<Workflow>> {
        let connection = self
            .connection
            .lock()
            .map_err(|_| Error::Storage("database lock poisoned".into()))?;

        let mut statement = connection.prepare(
            "SELECT id, name, description, enabled, created_at, updated_at
             FROM workflows
             ORDER BY created_at DESC, id",
        )?;

        let rows = statement.query_map([], |row| {
            Ok(Workflow {
                id: row.get(0)?,
                name: row.get(1)?,
                description: row.get(2)?,
                enabled: row.get(3)?,
                created_at: row.get(4)?,
                updated_at: row.get(5)?,
            })
        })?;

        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
    }

    /// Update mutable workflow fields. Returns false when the ID is absent.
    pub fn update_workflow(&self, workflow: &Workflow) -> Result<bool> {
        let connection = self
            .connection
            .lock()
            .map_err(|_| Error::Storage("database lock poisoned".into()))?;

        let changed = connection.execute(
            "UPDATE workflows
             SET name = ?2, description = ?3, enabled = ?4, updated_at = ?5
             WHERE id = ?1",
            params![
                workflow.id,
                workflow.name,
                workflow.description,
                workflow.enabled,
                workflow.updated_at
            ],
        )?;

        Ok(changed > 0)
    }

    /// Delete a workflow. Its steps and schedules cascade; execution history
    /// retains its record with workflow_id set to NULL.
    pub fn delete_workflow(&self, id: &str) -> Result<bool> {
        let connection = self
            .connection
            .lock()
            .map_err(|_| Error::Storage("database lock poisoned".into()))?;

        Ok(connection.execute("DELETE FROM workflows WHERE id = ?1", [id])? > 0)
    }

    /// Save a step belonging to an existing workflow.
    pub fn create_workflow_step(&self, step: &WorkflowStep) -> Result<()> {
        let connection = self
            .connection
            .lock()
            .map_err(|_| Error::Storage("database lock poisoned".into()))?;

        connection.execute(
            "INSERT INTO workflow_steps
             (id, workflow_id, position, action_type, parameters_json, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            params![
                step.id,
                step.workflow_id,
                step.position,
                step.action_type,
                step.parameters_json,
                step.created_at
            ],
        )?;

        Ok(())
    }

    /// Return a workflow's steps in execution order.
    pub fn list_workflow_steps(&self, workflow_id: &str) -> Result<Vec<WorkflowStep>> {
        let connection = self
            .connection
            .lock()
            .map_err(|_| Error::Storage("database lock poisoned".into()))?;

        let mut statement = connection.prepare(
            "SELECT id, workflow_id, position, action_type, parameters_json, created_at
             FROM workflow_steps
             WHERE workflow_id = ?1
             ORDER BY position, id",
        )?;

        let rows = statement.query_map([workflow_id], |row| {
            Ok(WorkflowStep {
                id: row.get(0)?,
                workflow_id: row.get(1)?,
                position: row.get(2)?,
                action_type: row.get(3)?,
                parameters_json: row.get(4)?,
                created_at: row.get(5)?,
            })
        })?;

        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
    }

    /// Delete a workflow step. Returns false when the ID is absent.
    pub fn delete_workflow_step(&self, id: &str) -> Result<bool> {
        let connection = self
            .connection
            .lock()
            .map_err(|_| Error::Storage("database lock poisoned".into()))?;

        Ok(connection.execute("DELETE FROM workflow_steps WHERE id = ?1", [id])? > 0)
    }

    /// Delete a step belonging to a workflow and normalize remaining positions.
    pub fn delete_workflow_step_and_reindex(
        &self,
        workflow_id: &str,
        step_id: &str,
    ) -> Result<bool> {
        let mut connection = self
            .connection
            .lock()
            .map_err(|_| Error::Storage("database lock poisoned".into()))?;

        let transaction = connection.transaction()?;

        let deleted = transaction.execute(
            "DELETE FROM workflow_steps WHERE id = ?1 AND workflow_id = ?2",
            params![step_id, workflow_id],
        )?;

        if deleted == 0 {
            transaction.commit()?;
            return Ok(false);
        }

        let mut statement = transaction.prepare(
            "SELECT id FROM workflow_steps
             WHERE workflow_id = ?1
             ORDER BY position, id",
        )?;

        let ids = statement
            .query_map([workflow_id], |row| row.get::<_, String>(0))?
            .collect::<rusqlite::Result<Vec<_>>>()?;

        drop(statement);

        for (position, id) in ids.iter().enumerate() {
            transaction.execute(
                "UPDATE workflow_steps SET position = ?1 WHERE id = ?2",
                params![position as i64, id],
            )?;
        }

        transaction.commit()?;
        Ok(true)
    }

    /// Replace a workflow's step order after validating the complete ID list.
    pub fn reorder_workflow_steps(
        &self,
        workflow_id: &str,
        ordered_step_ids: &[String],
    ) -> Result<()> {
        let mut connection = self
            .connection
            .lock()
            .map_err(|_| Error::Storage("database lock poisoned".into()))?;

        let transaction = connection.transaction()?;

        let mut statement =
            transaction.prepare("SELECT id FROM workflow_steps WHERE workflow_id = ?1")?;

        let mut existing = statement
            .query_map([workflow_id], |row| row.get::<_, String>(0))?
            .collect::<rusqlite::Result<Vec<_>>>()?;

        drop(statement);

        let mut requested = ordered_step_ids.to_vec();
        existing.sort();
        requested.sort();

        if existing != requested {
            return Err(Error::Storage(
                "Step order must contain every workflow step exactly once.".into(),
            ));
        }

        for (position, id) in ordered_step_ids.iter().enumerate() {
            transaction.execute(
                "UPDATE workflow_steps SET position = ?1 WHERE id = ?2 AND workflow_id = ?3",
                params![position as i64, id, workflow_id],
            )?;
        }

        transaction.commit()?;
        Ok(())
    }

    /// Save a schedule for an existing workflow.
    pub fn create_schedule(&self, schedule: &Schedule) -> Result<()> {
        let connection = self
            .connection
            .lock()
            .map_err(|_| Error::Storage("database lock poisoned".into()))?;

        connection.execute(
            "INSERT INTO schedules
             (id, workflow_id, interval_seconds, enabled, next_run_at, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            params![
                schedule.id,
                schedule.workflow_id,
                schedule.interval_seconds,
                schedule.enabled,
                schedule.next_run_at,
                schedule.created_at
            ],
        )?;

        Ok(())
    }

    /// Retrieve a schedule by ID.
    pub fn get_schedule(&self, id: &str) -> Result<Option<Schedule>> {
        let connection = self
            .connection
            .lock()
            .map_err(|_| Error::Storage("database lock poisoned".into()))?;

        Ok(connection
            .query_row(
                "SELECT id, workflow_id, interval_seconds, enabled, next_run_at, created_at
                 FROM schedules WHERE id = ?1",
                [id],
                |row| {
                    Ok(Schedule {
                        id: row.get(0)?,
                        workflow_id: row.get(1)?,
                        interval_seconds: row.get(2)?,
                        enabled: row.get(3)?,
                        next_run_at: row.get(4)?,
                        created_at: row.get(5)?,
                    })
                },
            )
            .optional()?)
    }

    /// List schedules, optionally including disabled schedules.
    pub fn list_schedules(&self, enabled_only: bool) -> Result<Vec<Schedule>> {
        let connection = self
            .connection
            .lock()
            .map_err(|_| Error::Storage("database lock poisoned".into()))?;

        let mut statement = connection.prepare(
            "SELECT id, workflow_id, interval_seconds, enabled, next_run_at, created_at
             FROM schedules
             WHERE (?1 = 0 OR enabled = 1)
             ORDER BY created_at, id",
        )?;

        let rows = statement.query_map([enabled_only], |row| {
            Ok(Schedule {
                id: row.get(0)?,
                workflow_id: row.get(1)?,
                interval_seconds: row.get(2)?,
                enabled: row.get(3)?,
                next_run_at: row.get(4)?,
                created_at: row.get(5)?,
            })
        })?;

        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
    }

    /// Update mutable schedule fields. Returns false when the ID is absent.
    pub fn update_schedule(&self, schedule: &Schedule) -> Result<bool> {
        let connection = self
            .connection
            .lock()
            .map_err(|_| Error::Storage("database lock poisoned".into()))?;

        let changed = connection.execute(
            "UPDATE schedules
             SET workflow_id = ?2, interval_seconds = ?3, enabled = ?4, next_run_at = ?5
             WHERE id = ?1",
            params![
                schedule.id,
                schedule.workflow_id,
                schedule.interval_seconds,
                schedule.enabled,
                schedule.next_run_at
            ],
        )?;

        Ok(changed > 0)
    }

    /// Delete a schedule. Returns false when the ID is absent.
    pub fn delete_schedule(&self, id: &str) -> Result<bool> {
        let connection = self
            .connection
            .lock()
            .map_err(|_| Error::Storage("database lock poisoned".into()))?;

        Ok(connection.execute("DELETE FROM schedules WHERE id = ?1", [id])? > 0)
    }

    /// Save a website or service monitoring target.
    pub fn create_monitoring_target(&self, target: &MonitoringTarget) -> Result<()> {
        let connection = self
            .connection
            .lock()
            .map_err(|_| Error::Storage("database lock poisoned".into()))?;

        connection.execute(
            "INSERT INTO monitoring_targets
             (id, name, url, check_interval_seconds, enabled, expected_state_json, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
            params![
                target.id,
                target.name,
                target.url,
                target.check_interval_seconds,
                target.enabled,
                target.expected_state_json,
                target.created_at
            ],
        )?;

        Ok(())
    }

    /// Retrieve a monitoring target by ID.
    pub fn get_monitoring_target(&self, id: &str) -> Result<Option<MonitoringTarget>> {
        let connection = self
            .connection
            .lock()
            .map_err(|_| Error::Storage("database lock poisoned".into()))?;

        Ok(connection
            .query_row(
                "SELECT id, name, url, check_interval_seconds, enabled,
                        expected_state_json, created_at
                 FROM monitoring_targets WHERE id = ?1",
                [id],
                |row| {
                    Ok(MonitoringTarget {
                        id: row.get(0)?,
                        name: row.get(1)?,
                        url: row.get(2)?,
                        check_interval_seconds: row.get(3)?,
                        enabled: row.get(4)?,
                        expected_state_json: row.get(5)?,
                        created_at: row.get(6)?,
                    })
                },
            )
            .optional()?)
    }

    /// List monitoring targets, optionally including disabled targets.
    pub fn list_monitoring_targets(&self, enabled_only: bool) -> Result<Vec<MonitoringTarget>> {
        let connection = self
            .connection
            .lock()
            .map_err(|_| Error::Storage("database lock poisoned".into()))?;

        let mut statement = connection.prepare(
            "SELECT id, name, url, check_interval_seconds, enabled,
                    expected_state_json, created_at
             FROM monitoring_targets
             WHERE (?1 = 0 OR enabled = 1)
             ORDER BY name COLLATE NOCASE, id",
        )?;

        let rows = statement.query_map([enabled_only], |row| {
            Ok(MonitoringTarget {
                id: row.get(0)?,
                name: row.get(1)?,
                url: row.get(2)?,
                check_interval_seconds: row.get(3)?,
                enabled: row.get(4)?,
                expected_state_json: row.get(5)?,
                created_at: row.get(6)?,
            })
        })?;

        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
    }

    /// Update mutable monitoring target fields. Returns false when absent.
    pub fn update_monitoring_target(&self, target: &MonitoringTarget) -> Result<bool> {
        let connection = self
            .connection
            .lock()
            .map_err(|_| Error::Storage("database lock poisoned".into()))?;

        let changed = connection.execute(
            "UPDATE monitoring_targets
             SET name = ?2, url = ?3, check_interval_seconds = ?4,
                 enabled = ?5, expected_state_json = ?6
             WHERE id = ?1",
            params![
                target.id,
                target.name,
                target.url,
                target.check_interval_seconds,
                target.enabled,
                target.expected_state_json
            ],
        )?;

        Ok(changed > 0)
    }

    /// Delete a monitoring target. Returns false when absent.
    pub fn delete_monitoring_target(&self, id: &str) -> Result<bool> {
        let connection = self
            .connection
            .lock()
            .map_err(|_| Error::Storage("database lock poisoned".into()))?;

        Ok(connection.execute("DELETE FROM monitoring_targets WHERE id = ?1", [id])? > 0)
    }

    /// Create a website automation target.
    pub fn create_website_target(&self, target: &WebsiteAutomationTarget) -> Result<()> {
        let connection = self
            .connection
            .lock()
            .map_err(|_| Error::Storage("database lock poisoned".into()))?;
        connection.execute(
            "INSERT INTO website_targets
             (id, application_id, name, url, enabled, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            params![
                target.id,
                target.application_id,
                target.name,
                target.url,
                target.enabled,
                target.created_at
            ],
        )?;
        Ok(())
    }

    /// Retrieve a website automation target by ID.
    pub fn get_website_target(&self, id: &str) -> Result<Option<WebsiteAutomationTarget>> {
        let connection = self
            .connection
            .lock()
            .map_err(|_| Error::Storage("database lock poisoned".into()))?;
        Ok(connection
            .query_row(
                "SELECT id, application_id, name, url, enabled, created_at FROM website_targets WHERE id = ?1",
                [id],
                |row| {
                    Ok(WebsiteAutomationTarget {
                        id: row.get(0)?,
                        application_id: row.get(1)?,
                        name: row.get(2)?,
                        url: row.get(3)?,
                        enabled: row.get(4)?,
                        created_at: row.get(5)?,
                    })
                },
            )
            .optional()?)
    }

    /// List website automation targets, optionally including disabled targets.
    pub fn list_website_targets(&self, enabled_only: bool) -> Result<Vec<WebsiteAutomationTarget>> {
        let connection = self
            .connection
            .lock()
            .map_err(|_| Error::Storage("database lock poisoned".into()))?;
        let mut statement = connection.prepare(
            "SELECT id, application_id, name, url, enabled, created_at FROM website_targets WHERE (?1 = 0 OR enabled = 1) ORDER BY name COLLATE NOCASE, id"
        )?;
        let rows = statement.query_map([enabled_only], |row| {
            Ok(WebsiteAutomationTarget {
                id: row.get(0)?,
                application_id: row.get(1)?,
                name: row.get(2)?,
                url: row.get(3)?,
                enabled: row.get(4)?,
                created_at: row.get(5)?,
            })
        })?;
        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
    }

    /// Update a website automation target. Returns false when absent.
    pub fn update_website_target(&self, target: &WebsiteAutomationTarget) -> Result<bool> {
        let connection = self
            .connection
            .lock()
            .map_err(|_| Error::Storage("database lock poisoned".into()))?;
        let changed = connection.execute(
            "UPDATE website_targets SET application_id = ?2, name = ?3, url = ?4, enabled = ?5 WHERE id = ?1",
            params![target.id, target.application_id, target.name, target.url, target.enabled],
        )?;
        Ok(changed > 0)
    }

    /// Delete a website automation target. Returns false when absent.
    pub fn delete_website_target(&self, id: &str) -> Result<bool> {
        let connection = self
            .connection
            .lock()
            .map_err(|_| Error::Storage("database lock poisoned".into()))?;
        Ok(connection.execute("DELETE FROM website_targets WHERE id = ?1", [id])? > 0)
    }

    /// Record an actual application or website launch attempt.
    pub fn create_application_activity(&self, activity: &ApplicationActivity) -> Result<()> {
        let connection = self
            .connection
            .lock()
            .map_err(|_| Error::Storage("database lock poisoned".into()))?;

        connection.execute(
            "INSERT INTO application_activity_history
             (id, application_id, application_name, url, action, outcome, details, occurred_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
            params![
                activity.id,
                activity.application_id,
                activity.application_name,
                activity.url,
                activity.action,
                activity.outcome,
                activity.details,
                activity.occurred_at
            ],
        )?;
        Ok(())
    }

    /// List recent application and website activity, newest first.
    pub fn list_application_activity(&self, limit: u32) -> Result<Vec<ApplicationActivity>> {
        let connection = self
            .connection
            .lock()
            .map_err(|_| Error::Storage("database lock poisoned".into()))?;

        let mut statement = connection.prepare(
            "SELECT id, application_id, application_name, url, action, outcome, details, occurred_at
             FROM application_activity_history
             ORDER BY occurred_at DESC, rowid DESC
             LIMIT ?1"
        )?;

        let rows = statement.query_map([limit], |row| {
            Ok(ApplicationActivity {
                id: row.get(0)?,
                application_id: row.get(1)?,
                application_name: row.get(2)?,
                url: row.get(3)?,
                action: row.get(4)?,
                outcome: row.get(5)?,
                details: row.get(6)?,
                occurred_at: row.get(7)?,
            })
        })?;

        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
    }

    /// Remove all application and website launch history.
    pub fn clear_application_activity(&self) -> Result<u64> {
        let connection = self
            .connection
            .lock()
            .map_err(|_| Error::Storage("database lock poisoned".into()))?;

        Ok(connection.execute("DELETE FROM application_activity_history", [])? as u64)
    }

    /// Insert a permission or update the existing resource/capability grant.
    ///
    /// The unique resource_type/resource_id/capability key prevents duplicate
    /// permission entries. When that key already exists, its ID is preserved.
    pub fn set_permission(&self, permission: &Permission) -> Result<()> {
        let connection = self
            .connection
            .lock()
            .map_err(|_| Error::Storage("database lock poisoned".into()))?;

        connection.execute(
            "INSERT INTO permissions
             (id, resource_type, resource_id, capability, granted, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)
             ON CONFLICT(resource_type, resource_id, capability)
             DO UPDATE SET granted = excluded.granted,
                           updated_at = excluded.updated_at",
            params![
                permission.id,
                permission.resource_type,
                permission.resource_id,
                permission.capability,
                permission.granted,
                permission.updated_at
            ],
        )?;

        Ok(())
    }

    /// Retrieve a permission by its resource and capability key.
    pub fn get_permission(
        &self,
        resource_type: &str,
        resource_id: &str,
        capability: &str,
    ) -> Result<Option<Permission>> {
        let connection = self
            .connection
            .lock()
            .map_err(|_| Error::Storage("database lock poisoned".into()))?;

        Ok(connection
            .query_row(
                "SELECT id, resource_type, resource_id, capability, granted, updated_at
                 FROM permissions
                 WHERE resource_type = ?1 AND resource_id = ?2 AND capability = ?3",
                params![resource_type, resource_id, capability],
                |row| {
                    Ok(Permission {
                        id: row.get(0)?,
                        resource_type: row.get(1)?,
                        resource_id: row.get(2)?,
                        capability: row.get(3)?,
                        granted: row.get(4)?,
                        updated_at: row.get(5)?,
                    })
                },
            )
            .optional()?)
    }

    /// List all stored permissions in a stable order.
    pub fn list_permissions(&self) -> Result<Vec<Permission>> {
        let connection = self
            .connection
            .lock()
            .map_err(|_| Error::Storage("database lock poisoned".into()))?;

        let mut statement = connection.prepare(
            "SELECT id, resource_type, resource_id, capability, granted, updated_at
             FROM permissions
             ORDER BY resource_type, resource_id, capability",
        )?;

        let rows = statement.query_map([], |row| {
            Ok(Permission {
                id: row.get(0)?,
                resource_type: row.get(1)?,
                resource_id: row.get(2)?,
                capability: row.get(3)?,
                granted: row.get(4)?,
                updated_at: row.get(5)?,
            })
        })?;

        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
    }

    /// Delete a permission by ID. Returns false when it does not exist.
    pub fn delete_permission(&self, id: &str) -> Result<bool> {
        let connection = self
            .connection
            .lock()
            .map_err(|_| Error::Storage("database lock poisoned".into()))?;

        Ok(connection.execute("DELETE FROM permissions WHERE id = ?1", [id])? > 0)
    }

    /// Record the beginning of a workflow execution.
    pub fn create_execution_record(&self, record: &ExecutionRecord) -> Result<()> {
        let connection = self
            .connection
            .lock()
            .map_err(|_| Error::Storage("database lock poisoned".into()))?;

        connection.execute(
            "INSERT INTO execution_history
             (id, workflow_id, status, started_at, finished_at, result_json)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            params![
                record.id,
                record.workflow_id,
                record.status,
                record.started_at,
                record.finished_at,
                record.result_json
            ],
        )?;

        Ok(())
    }

    /// Retrieve an execution record by ID, transparently loading a
    /// compressed result when one is attached to the execution.
    pub fn get_execution_record(&self, id: &str) -> Result<Option<ExecutionRecord>> {
        let connection = self
            .connection
            .lock()
            .map_err(|_| Error::Storage("database lock poisoned".into()))?;

        let saved: Option<(ExecutionRecord, Option<String>)> = connection
            .query_row(
                "SELECT e.id, e.workflow_id, e.status, e.started_at,
                        e.finished_at, e.result_json, a.artifact_id
                 FROM execution_history e
                 LEFT JOIN execution_artifacts a ON a.execution_id = e.id
                 WHERE e.id = ?1",
                [id],
                |row| {
                    Ok((
                        ExecutionRecord {
                            id: row.get(0)?,
                            workflow_id: row.get(1)?,
                            status: row.get(2)?,
                            started_at: row.get(3)?,
                            finished_at: row.get(4)?,
                            result_json: row.get(5)?,
                        },
                        row.get(6)?,
                    ))
                },
            )
            .optional()?;

        match saved {
            Some((mut record, Some(artifact_id))) => {
                record.result_json = String::from_utf8(self.artifacts.read(&artifact_id)?)
                    .map_err(|error| {
                        Error::Storage(format!("execution result is not valid UTF-8: {error}"))
                    })?;
                Ok(Some(record))
            }
            Some((record, None)) => Ok(Some(record)),
            None => Ok(None),
        }
    }

    /// List recent execution records, newest first, up to the supplied limit.
    /// Compressed result payloads are transparently loaded.
    pub fn list_execution_records(&self, limit: u32) -> Result<Vec<ExecutionRecord>> {
        let connection = self
            .connection
            .lock()
            .map_err(|_| Error::Storage("database lock poisoned".into()))?;

        let mut statement = connection.prepare(
            "SELECT e.id, e.workflow_id, e.status, e.started_at,
                    e.finished_at, e.result_json, a.artifact_id
             FROM execution_history e
             LEFT JOIN execution_artifacts a ON a.execution_id = e.id
             ORDER BY e.started_at DESC, e.id
             LIMIT ?1",
        )?;

        let rows = statement.query_map([i64::from(limit)], |row| {
            Ok((
                ExecutionRecord {
                    id: row.get(0)?,
                    workflow_id: row.get(1)?,
                    status: row.get(2)?,
                    started_at: row.get(3)?,
                    finished_at: row.get(4)?,
                    result_json: row.get(5)?,
                },
                row.get::<_, Option<String>>(6)?,
            ))
        })?;

        let saved = rows.collect::<rusqlite::Result<Vec<_>>>()?;
        drop(statement);

        let mut records = Vec::with_capacity(saved.len());

        for (mut record, artifact_id) in saved {
            if let Some(artifact_id) = artifact_id {
                record.result_json = String::from_utf8(self.artifacts.read(&artifact_id)?)
                    .map_err(|error| {
                        Error::Storage(format!("execution result is not valid UTF-8: {error}"))
                    })?;
            }
            records.push(record);
        }

        Ok(records)
    }

    /// Finish an execution that has not already been completed.
    ///
    /// Large result payloads are stored as compressed artifacts. The database
    /// reference is committed only after the artifact has been written and
    /// verified. Returns false if the execution is missing or already finished.
    pub fn finish_execution(
        &self,
        id: &str,
        status: &str,
        finished_at: &str,
        result_json: &str,
    ) -> Result<bool> {
        if status.trim().is_empty() {
            return Err(Error::Storage("execution status cannot be empty".into()));
        }

        if finished_at.trim().is_empty() {
            return Err(Error::Storage(
                "execution completion timestamp cannot be empty".into(),
            ));
        }

        let mut connection = self
            .connection
            .lock()
            .map_err(|_| Error::Storage("database lock poisoned".into()))?;

        let mut created_artifact_id: Option<String> = None;

        let outcome = (|| -> Result<bool> {
            let tx = connection.transaction()?;

            let unfinished: Option<Option<String>> = tx
                .query_row(
                    "SELECT finished_at FROM execution_history WHERE id = ?1",
                    [id],
                    |row| row.get(0),
                )
                .optional()?;

            if !matches!(unfinished, Some(None)) {
                return Ok(false);
            }

            if result_json.len() >= COMPRESSED_RESULT_THRESHOLD {
                let artifact_id = execution_artifact_id(id);
                let info = self.artifacts.write(&artifact_id, result_json.as_bytes())?;
                created_artifact_id = Some(artifact_id.clone());

                // Verify the stored bytes before creating a database reference.
                let verified = self.artifacts.read(&artifact_id)?;
                if verified != result_json.as_bytes() {
                    return Err(Error::Storage(
                        "compressed execution result failed verification".into(),
                    ));
                }

                tx.execute(
                    "UPDATE execution_history
                     SET status = ?2, finished_at = ?3, result_json = '{}'
                     WHERE id = ?1 AND finished_at IS NULL",
                    params![id, status, finished_at],
                )?;

                tx.execute(
                    "INSERT INTO execution_artifacts
                     (execution_id, artifact_id, original_size, compressed_size, created_at)
                     VALUES (?1, ?2, ?3, ?4, ?5)",
                    params![
                        id,
                        artifact_id,
                        info.original_size as i64,
                        info.compressed_size as i64,
                        finished_at
                    ],
                )?;
            } else {
                tx.execute(
                    "UPDATE execution_history
                     SET status = ?2, finished_at = ?3, result_json = ?4
                     WHERE id = ?1 AND finished_at IS NULL",
                    params![id, status, finished_at, result_json],
                )?;
            }

            tx.commit()?;
            Ok(true)
        })();

        if outcome.is_err() {
            if let Some(artifact_id) = created_artifact_id {
                let _ = self.artifacts.delete(&artifact_id);
            }
        }

        outcome
    }

    /// Read the persistent artifact-retention and storage-budget settings.
    pub fn get_storage_settings(&self) -> Result<StorageSettings> {
        let connection = self
            .connection
            .lock()
            .map_err(|_| Error::Storage("database lock poisoned".into()))?;

        connection
            .query_row(
                "SELECT retention_days, max_storage_bytes
             FROM storage_settings WHERE id = 1",
                [],
                |row| {
                    Ok(StorageSettings {
                        retention_days: row.get::<_, u32>(0)?,
                        max_storage_bytes: row.get::<_, u64>(1)?,
                    })
                },
            )
            .map_err(Error::from)
    }

    /// Persist storage settings. Zero retention disables age-based cleanup;
    /// a zero storage budget means unlimited storage.
    pub fn update_storage_settings(&self, settings: &StorageSettings) -> Result<()> {
        let connection = self
            .connection
            .lock()
            .map_err(|_| Error::Storage("database lock poisoned".into()))?;

        connection.execute(
            "UPDATE storage_settings
             SET retention_days = ?1, max_storage_bytes = ?2
             WHERE id = 1",
            params![
                i64::from(settings.retention_days),
                i64::try_from(settings.max_storage_bytes).map_err(|_| Error::Storage(
                    "storage budget exceeds SQLite integer range".into()
                ))?
            ],
        )?;

        Ok(())
    }

    /// Return compressed artifact storage usage.
    ///
    /// This includes all .pga files in the artifact directory, including
    /// orphaned files that can be discovered by cleanup.
    pub fn storage_usage(&self) -> Result<crate::StorageUsage> {
        self.artifacts.usage()
    }

    /// Compare current compressed artifact usage with the configured budget.
    pub fn storage_budget_status(&self) -> Result<StorageBudgetStatus> {
        let settings = self.get_storage_settings()?;
        let usage = self.storage_usage()?;
        let used_bytes = usage.total_compressed_bytes;

        let over_budget_bytes = if settings.max_storage_bytes == 0 {
            0
        } else {
            used_bytes.saturating_sub(settings.max_storage_bytes)
        };

        Ok(StorageBudgetStatus {
            used_bytes,
            max_storage_bytes: settings.max_storage_bytes,
            over_budget_bytes,
        })
    }

    /// Preview or perform explicit artifact cleanup.
    ///
    /// A retention period of zero disables age-based cleanup but still
    /// identifies orphaned files. Expired payloads are detached from their
    /// execution records, while the execution-history rows are preserved.
    /// Dry-run performs no writes or deletions.
    pub fn cleanup_artifacts(
        &self,
        retention_days: u32,
        dry_run: bool,
    ) -> Result<StorageCleanupReport> {
        let connection = self
            .connection
            .lock()
            .map_err(|_| Error::Storage("database lock poisoned".into()))?;

        let expired: Vec<(String, String, u64)> = if retention_days == 0 {
            Vec::new()
        } else {
            let mut statement = connection.prepare(
                "SELECT a.execution_id, a.artifact_id, a.compressed_size
                 FROM execution_artifacts a
                 INNER JOIN execution_history e ON e.id = a.execution_id
                 WHERE e.finished_at IS NOT NULL
                   AND julianday(a.created_at) <
                       julianday('now', '-' || ?1 || ' days')
                 ORDER BY a.created_at, a.execution_id",
            )?;

            let rows = statement.query_map([i64::from(retention_days)], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, u64>(2)?,
                ))
            })?;
            rows.collect::<rusqlite::Result<Vec<_>>>()?
        };

        let referenced: HashSet<String> = {
            let mut statement =
                connection.prepare("SELECT artifact_id FROM execution_artifacts")?;
            let rows = statement.query_map([], |row| row.get::<_, String>(0))?;
            rows.collect::<rusqlite::Result<HashSet<_>>>()?
        };

        let mut report = StorageCleanupReport {
            expired_artifacts: expired.len() as u64,
            dry_run,
            ..StorageCleanupReport::default()
        };

        let mut expired_ids = HashSet::new();
        for (_, artifact_id, compressed_size) in &expired {
            expired_ids.insert(artifact_id.clone());
            report.reclaimable_bytes = report.reclaimable_bytes.saturating_add(*compressed_size);
        }

        let mut orphan_ids = Vec::new();
        for artifact_id in self.artifacts.list_ids()? {
            if !referenced.contains(&artifact_id) {
                if let Some(size) = self.artifacts.file_size(&artifact_id)? {
                    orphan_ids.push(artifact_id);
                    report.reclaimable_bytes = report.reclaimable_bytes.saturating_add(size);
                }
            }
        }

        report.orphaned_artifacts = orphan_ids.len() as u64;

        if dry_run {
            return Ok(report);
        }

        // First detach expired payloads transactionally. If the process
        // stops after commit, leftover files are harmless orphans.
        if !expired.is_empty() {
            let mut connection = connection;
            let tx = connection.transaction()?;

            for (execution_id, artifact_id, _) in &expired {
                tx.execute(
                    "UPDATE execution_history
                     SET result_json = '{\"_artifact_expired\":true}'
                     WHERE id = ?1",
                    [execution_id],
                )?;

                tx.execute(
                    "DELETE FROM execution_artifacts
                     WHERE execution_id = ?1 AND artifact_id = ?2",
                    params![execution_id, artifact_id],
                )?;
            }

            tx.commit()?;
        }

        // Delete files only after database references have been removed.
        for artifact_id in expired_ids.into_iter().chain(orphan_ids.into_iter()) {
            if self.artifacts.delete(&artifact_id)? {
                report.removed_artifacts += 1;
            }
        }

        Ok(report)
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

fn execution_artifact_id(execution_id: &str) -> String {
    let digest = Sha256::digest(execution_id.as_bytes());
    let mut encoded = String::with_capacity(64);

    for byte in digest {
        use std::fmt::Write as _;
        let _ = write!(&mut encoded, "{byte:02x}");
    }

    format!("execution-{encoded}")
}
