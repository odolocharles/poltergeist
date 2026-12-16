//! Sequential desktop workflow execution with persistent execution history.

use crate::{
    actions::ActionExecutor,
    backend::{Button, Key},
    pause::PauseControl,
    storage::{ExecutionRecord, Store},
    Error, Result,
};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Mutex,
    },
    thread,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StepResult {
    pub step_id: String,
    pub action: String,
    pub status: String,
    pub error: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WorkflowResult {
    pub execution_id: String,
    pub workflow_id: String,
    pub status: String,
    pub steps_completed: usize,
    pub steps: Vec<StepResult>,
    pub error: Option<String>,
    pub elapsed_ms: u64,
    pub repetitions_completed: u32,
    pub total_repetitions: u32,
    pub failed_action: Option<String>,
}

#[derive(Debug, Clone, Default)]
pub struct WorkflowProgress {
    pub status: String,
    pub current_repetition: u32,
    pub total_repetitions: u32,
    pub current_step: usize,
    pub total_steps: usize,
    pub steps_completed: usize,
    pub current_action: String,
    pub elapsed_ms: u64,
    pub repetitions_completed: u32,
    pub failed_action: Option<String>,
    pub error: Option<String>,
}

pub struct WorkflowEngine {
    store: Arc<Store>,
    progress: Arc<Mutex<WorkflowProgress>>,
    actions: ActionExecutor,
    pause: Arc<PauseControl>,
    stop: Arc<AtomicBool>,
    accessible_action: Option<
        Arc<dyn Fn(&str, &str, &str, &str) -> std::result::Result<(), String> + Send + Sync>,
    >,
}

impl WorkflowEngine {
    pub fn new(
        store: Arc<Store>,
        actions: ActionExecutor,
        pause: Arc<PauseControl>,
        stop: Arc<AtomicBool>,
    ) -> Self {
        Self::new_with_accessibility(store, actions, pause, stop, None)
    }

    pub fn new_with_accessibility(
        store: Arc<Store>,
        actions: ActionExecutor,
        pause: Arc<PauseControl>,
        stop: Arc<AtomicBool>,
        accessible_action: Option<
            Arc<dyn Fn(&str, &str, &str, &str) -> std::result::Result<(), String> + Send + Sync>,
        >,
    ) -> Self {
        Self::new_with_accessibility_and_progress(
            store,
            actions,
            pause,
            stop,
            accessible_action,
            Arc::new(Mutex::new(WorkflowProgress::default())),
        )
    }

    pub fn new_with_progress(
        store: Arc<Store>,
        actions: ActionExecutor,
        pause: Arc<PauseControl>,
        stop: Arc<AtomicBool>,
        progress: Arc<Mutex<WorkflowProgress>>,
    ) -> Self {
        Self::new_with_accessibility_and_progress(store, actions, pause, stop, None, progress)
    }

    pub fn new_with_accessibility_and_progress(
        store: Arc<Store>,
        actions: ActionExecutor,
        pause: Arc<PauseControl>,
        stop: Arc<AtomicBool>,
        accessible_action: Option<
            Arc<dyn Fn(&str, &str, &str, &str) -> std::result::Result<(), String> + Send + Sync>,
        >,
        progress: Arc<Mutex<WorkflowProgress>>,
    ) -> Self {
        Self {
            store,
            actions,
            pause,
            stop,
            accessible_action,
            progress,
        }
    }

    pub fn stop(&self) {
        self.stop.store(true, Ordering::Release);
    }

    pub fn run(&mut self, workflow_id: &str) -> Result<WorkflowResult> {
        self.run_with_limits(workflow_id, 1, None)
    }

    /// Run complete repetitions until the count or duration limit is reached.
    /// The duration limit is checked between complete repetitions.
    /// Run complete repetitions until the count or duration limit is reached.
    /// The duration limit is checked between complete repetitions.
    pub fn run_with_limits(
        &mut self,
        workflow_id: &str,
        repeat_count: u32,
        max_duration: Option<Duration>,
    ) -> Result<WorkflowResult> {
        let workflow = self
            .store
            .get_workflow(workflow_id)?
            .ok_or_else(|| Error::Storage(format!("workflow not found: {workflow_id}")))?;

        if !workflow.enabled {
            return Err(Error::Storage("workflow is disabled".into()));
        }

        let steps = self.store.list_workflow_steps(workflow_id)?;
        if steps.is_empty() {
            return Err(Error::Storage("workflow has no steps".into()));
        }

        // Parse and validate every step before recording or performing actions.
        let mut parsed_steps = Vec::with_capacity(steps.len());
        for step in &steps {
            if step.action_type.trim().is_empty() {
                return Err(Error::Storage(format!(
                    "step {} has no action type",
                    step.id
                )));
            }
            let parameters = serde_json::from_str::<Value>(&step.parameters_json).map_err(|e| {
                Error::Storage(format!("invalid parameters in step {}: {e}", step.id))
            })?;
            if step.action_type == "key_combo" {
                parse_key_combo(&parameters)?;
            }
            parsed_steps.push(parameters);
        }

        let execution_id = format!("exec-{}", now_nanos());
        let started_at = timestamp();

        self.store.create_execution_record(&ExecutionRecord {
            id: execution_id.clone(),
            workflow_id: Some(workflow.id.clone()),
            status: "running".into(),
            started_at,
            finished_at: None,
            result_json: "{}".into(),
        })?;

        let mut results = Vec::new();
        let mut failure = None;
        let started = std::time::Instant::now();
        let repeat_count = repeat_count.max(1);
        let mut repetitions_completed = 0u32;

        {
            let mut progress = self.progress.lock().unwrap_or_else(|e| e.into_inner());
            *progress = WorkflowProgress {
                status: "running".into(),
                current_repetition: 0,
                total_repetitions: repeat_count,
                current_step: 0,
                total_steps: steps.len(),
                steps_completed: 0,
                current_action: "Preparing workflow".into(),
                elapsed_ms: 0,
                repetitions_completed: 0,
                failed_action: None,
                error: None,
            };
        }

        while repetitions_completed < repeat_count
            && !self.stop.load(Ordering::Acquire)
            && !max_duration.is_some_and(|limit| started.elapsed() >= limit)
        {
            for (index, (step, parameters)) in steps.iter().zip(parsed_steps.iter()).enumerate() {
                {
                    let mut progress = self.progress.lock().unwrap_or_else(|e| e.into_inner());
                    progress.current_repetition = repetitions_completed + 1;
                    progress.current_step = index + 1;
                    progress.current_action = step.action_type.clone();
                }

                if let Err(error) = self.wait_until_active() {
                    failure = Some(error.to_string());
                    break;
                }

                match self.execute_step(&step.action_type, parameters) {
                    Ok(()) => {
                        results.push(StepResult {
                            step_id: step.id.clone(),
                            action: step.action_type.clone(),
                            status: "success".into(),
                            error: None,
                        });
                        let mut progress = self.progress.lock().unwrap_or_else(|e| e.into_inner());
                        progress.steps_completed += 1;
                    }
                    Err(error) => {
                        let message = error.to_string();
                        results.push(StepResult {
                            step_id: step.id.clone(),
                            action: step.action_type.clone(),
                            status: "failed".into(),
                            error: Some(message.clone()),
                        });
                        failure = Some(message);
                        break;
                    }
                }
            }

            if failure.is_some() || self.stop.load(Ordering::Acquire) {
                break;
            }

            repetitions_completed += 1;
        }

        // Never leave a held mouse button or key behind after a workflow.
        let cleanup = self.actions.release_all();
        if let Err(error) = cleanup {
            failure.get_or_insert_with(|| format!("input cleanup failed: {error}"));
        }

        let status = if self.stop.load(Ordering::Acquire) {
            "cancelled"
        } else if failure.is_some() {
            "failed"
        } else {
            "completed"
        };

        let elapsed_ms = started.elapsed().as_millis().min(u64::MAX as u128) as u64;
        let failed_action = results
            .iter()
            .find(|step| step.status == "failed")
            .map(|step| step.action.clone());

        {
            let mut progress = self.progress.lock().unwrap_or_else(|e| e.into_inner());
            progress.status = status.into();
            progress.elapsed_ms = elapsed_ms;
            progress.repetitions_completed = repetitions_completed;
            progress.failed_action = failed_action.clone();
            progress.error = failure.clone();
            progress.current_action = match status {
                "completed" => "Workflow completed".into(),
                "cancelled" => "Workflow cancelled".into(),
                _ => "Workflow failed".into(),
            };
        }

        let result = WorkflowResult {
            execution_id: execution_id.clone(),
            workflow_id: workflow.id,
            status: status.into(),
            steps_completed: results.iter().filter(|s| s.status == "success").count(),
            steps: results,
            error: failure,
            elapsed_ms,
            repetitions_completed,
            total_repetitions: repeat_count,
            failed_action,
        };

        let json = serde_json::to_string(&result).map_err(|e| Error::Storage(e.to_string()))?;

        self.store
            .finish_execution(&execution_id, status, &timestamp(), &json)?;

        Ok(result)
    }

    fn wait_until_active(&self) -> Result<()> {
        loop {
            if self.stop.load(Ordering::Acquire) {
                return Err(Error::Backend("workflow cancelled".into()));
            }

            if !self.pause.is_paused() {
                return Ok(());
            }

            thread::sleep(Duration::from_millis(50));
        }
    }

    fn execute_step(&mut self, action: &str, p: &Value) -> Result<()> {
        match action {
            "accessible_click" => {
                let application =
                    p.get("application")
                        .and_then(Value::as_str)
                        .ok_or_else(|| {
                            Error::Storage("accessible_click requires application".into())
                        })?;
                let role = p
                    .get("role")
                    .and_then(Value::as_str)
                    .ok_or_else(|| Error::Storage("accessible_click requires role".into()))?;
                let name = p
                    .get("name")
                    .and_then(Value::as_str)
                    .ok_or_else(|| Error::Storage("accessible_click requires name".into()))?;
                let action_name = p.get("action").and_then(Value::as_str).unwrap_or("click");

                let handler = self.accessible_action.as_ref().ok_or_else(|| {
                    Error::Backend(
                        "Accessible control actions are unavailable on this platform.".into(),
                    )
                })?;

                handler(application, role, name, action_name).map_err(Error::Backend)
            }
            "move_cursor" => {
                let x = number(p, "x")?;
                let y = number(p, "y")?;
                self.actions.move_cursor_to(x, y)
            }
            "move_cursor_relative" => {
                let dx = integer(p, "dx")?;
                let dy = integer(p, "dy")?;
                self.actions.move_cursor_by(dx, dy)
            }
            "click" => {
                if p.get("x").is_some() || p.get("y").is_some() {
                    let x = number(p, "x")?;
                    let y = number(p, "y")?;
                    self.actions.move_cursor_to(x, y)?;
                }
                let button = match p.get("button").and_then(Value::as_str).unwrap_or("left") {
                    "left" => Button::Left,
                    "right" => Button::Right,
                    "middle" => Button::Middle,
                    other => return Err(Error::Storage(format!("unknown mouse button: {other}"))),
                };
                self.actions.click(button)
            }
            "scroll" => {
                let horizontal = optional_integer(p, "horizontal")?.unwrap_or(0);
                let vertical = optional_integer(p, "vertical")?.unwrap_or(0);
                self.actions.scroll(horizontal, vertical)
            }
            "key_tap" => {
                let name = p
                    .get("key")
                    .and_then(Value::as_str)
                    .ok_or_else(|| Error::Storage("key_tap requires a key".into()))?;
                self.actions.tap_key(parse_key(name)?)
            }
            "key_combo" => {
                let (modifiers, key) = parse_key_combo(p)?;
                self.actions.chord(&modifiers, key)
            }
            "wait" => {
                let millis = integer(p, "milliseconds")?;
                let mut remaining = Duration::from_millis(millis.clamp(0, 86_400_000) as u64);

                while !remaining.is_zero() {
                    self.wait_until_active()?;
                    let slice = remaining.min(Duration::from_millis(25));
                    let started = std::time::Instant::now();
                    thread::sleep(slice);
                    if !self.pause.is_paused() {
                        remaining = remaining.saturating_sub(started.elapsed());
                    }
                }
                Ok(())
            }
            other => Err(Error::Storage(format!(
                "unsupported workflow action: {other}"
            ))),
        }
    }
}

fn number(p: &Value, key: &str) -> Result<f32> {
    let value = p
        .get(key)
        .and_then(Value::as_f64)
        .ok_or_else(|| Error::Storage(format!("missing numeric parameter: {key}")))?
        as f32;

    if !value.is_finite() || !(0.0..=1.0).contains(&value) {
        return Err(Error::Storage(format!("{key} must be between 0 and 1")));
    }
    Ok(value)
}

fn integer(p: &Value, key: &str) -> Result<i32> {
    optional_integer(p, key)?
        .ok_or_else(|| Error::Storage(format!("missing integer parameter: {key}")))
}

fn optional_integer(p: &Value, key: &str) -> Result<Option<i32>> {
    let Some(value) = p.get(key) else {
        return Ok(None);
    };

    let number = value
        .as_i64()
        .and_then(|n| i32::try_from(n).ok())
        .ok_or_else(|| Error::Storage(format!("{key} must be a 32-bit integer")))?;

    Ok(Some(number))
}

fn parse_key_combo(p: &Value) -> Result<(Vec<Key>, Key)> {
    let names = p
        .get("keys")
        .and_then(Value::as_array)
        .ok_or_else(|| Error::Storage("key_combo requires a keys array".into()))?;

    if names.len() < 2 {
        return Err(Error::Storage(
            "key_combo requires at least one modifier and one main key".into(),
        ));
    }

    let mut modifiers = Vec::with_capacity(names.len() - 1);

    for name in &names[..names.len() - 1] {
        let name = name
            .as_str()
            .ok_or_else(|| Error::Storage("key_combo keys must be strings".into()))?;

        if !matches!(
            name.to_ascii_lowercase().as_str(),
            "control" | "alt" | "shift" | "super"
        ) {
            return Err(Error::Storage(format!(
                "key_combo modifier is not supported: {name}"
            )));
        }

        modifiers.push(parse_key(name)?);
    }

    let main_name = names[names.len() - 1]
        .as_str()
        .ok_or_else(|| Error::Storage("key_combo keys must be strings".into()))?;

    if matches!(
        main_name.to_ascii_lowercase().as_str(),
        "control" | "alt" | "shift" | "super"
    ) {
        return Err(Error::Storage(
            "key_combo main key cannot be a modifier".into(),
        ));
    }

    let key = parse_key(main_name)?;
    Ok((modifiers, key))
}

fn parse_key(name: &str) -> Result<Key> {
    let key = match name.to_ascii_lowercase().as_str() {
        "a" => Key::A,
        "b" => Key::B,
        "c" => Key::C,
        "d" => Key::D,
        "e" => Key::E,
        "f" => Key::F,
        "g" => Key::G,
        "h" => Key::H,
        "i" => Key::I,
        "j" => Key::J,
        "k" => Key::K,
        "l" => Key::L,
        "m" => Key::M,
        "n" => Key::N,
        "o" => Key::O,
        "p" => Key::P,
        "q" => Key::Q,
        "r" => Key::R,
        "s" => Key::S,
        "t" => Key::T,
        "u" => Key::U,
        "v" => Key::V,
        "w" => Key::W,
        "x" => Key::X,
        "y" => Key::Y,
        "z" => Key::Z,
        "0" => Key::Digit0,
        "1" => Key::Digit1,
        "2" => Key::Digit2,
        "3" => Key::Digit3,
        "4" => Key::Digit4,
        "5" => Key::Digit5,
        "6" => Key::Digit6,
        "7" => Key::Digit7,
        "8" => Key::Digit8,
        "9" => Key::Digit9,
        "enter" => Key::Enter,
        "escape" => Key::Escape,
        "tab" => Key::Tab,
        "space" => Key::Space,
        "backspace" => Key::Backspace,
        "delete" => Key::Delete,
        "up" => Key::ArrowUp,
        "down" => Key::ArrowDown,
        "left" => Key::ArrowLeft,
        "right" => Key::ArrowRight,
        "home" => Key::Home,
        "end" => Key::End,
        "page_up" => Key::PageUp,
        "page_down" => Key::PageDown,
        "shift" => Key::Shift,
        "control" => Key::Control,
        "alt" => Key::Alt,
        "super" => Key::Super,
        _ => return Err(Error::Storage(format!("unsupported key: {name}"))),
    };
    Ok(key)
}

fn now_nanos() -> u128 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos()
}

fn timestamp() -> String {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
        .to_string()
}
