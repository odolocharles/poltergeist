use adw::prelude::*;
use gtk::{gio, glib};
use poltergeist_backends::{
    dry_run::{DryRunInput, DryRunPower},
    NativeInput, NativePower, VideoCapture,
};
#[cfg(target_os = "linux")]
use poltergeist_backends::{
    AccessibilityRecorder, ActivityMonitor, MouseRecorder, RecordedAccessibilityEvent,
    RecordedMouseEvent,
};
use poltergeist_core::{
    state::new_state, Button, Config, Engine, InputBackend, Mode, MovementStyle, Paths,
    PauseControl, PowerBackend, ScrollMode, SharedConfig, SharedState, Store, WorkflowProgress,
};
use std::{
    cell::{Cell, RefCell},
    env, fs,
    path::PathBuf,
    rc::Rc,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Mutex,
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

const APP_ID: &str = "org.sorabbyngo.Poltergeist";

fn startup_entry_path() -> std::io::Result<PathBuf> {
    let config_dir = if let Some(path) = env::var_os("XDG_CONFIG_HOME") {
        PathBuf::from(path)
    } else if let Some(home) = env::var_os("HOME") {
        PathBuf::from(home).join(".config")
    } else {
        return Err(std::io::Error::new(
            std::io::ErrorKind::NotFound,
            "Neither XDG_CONFIG_HOME nor HOME is available.",
        ));
    };

    Ok(config_dir
        .join("autostart")
        .join(format!("{APP_ID}.desktop")))
}

fn desktop_exec_argument(path: &str) -> String {
    let escaped = path
        .replace('\\', "\\\\")
        .replace('"', "\\\"")
        .replace('`', "\\`")
        .replace('$', "\\$")
        .replace('%', "%%");

    format!("\"{escaped}\"")
}

fn sync_startup_entry(enabled: bool, minimized: bool) -> std::io::Result<()> {
    let path = startup_entry_path()?;

    if !enabled {
        match fs::remove_file(&path) {
            Ok(()) => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => return Err(error),
        }
        return Ok(());
    }

    let executable = env::current_exe()?;
    let mut exec = desktop_exec_argument(&executable.to_string_lossy());

    if minimized {
        exec = format!("/usr/bin/env POLTERGEIST_START_MINIMIZED=1 {exec}");
    }

    let contents = format!(
        "[Desktop Entry]\n\
         Type=Application\n\
         Name=Poltergeist\n\
         Comment=Local desktop automation\n\
         Exec={exec}\n\
         Icon={APP_ID}\n\
         Terminal=false\n\
         Categories=Utility;GTK;\n\
         StartupNotify=true\n"
    );

    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }

    let temporary = path.with_extension("desktop.tmp");
    fs::write(&temporary, contents)?;
    fs::rename(temporary, path)?;

    Ok(())
}

pub fn run() -> glib::ExitCode {
    let start_minimized = env::var("POLTERGEIST_START_MINIMIZED")
        .map(|value| value == "1")
        .unwrap_or(false);

    let app = adw::Application::builder().application_id(APP_ID).build();
    app.connect_activate(move |app| build_ui(app, start_minimized));
    app.run()
}

// ------------------------------------------------------------------ controller
/// Owns the config, the live telemetry and the engine thread.
struct Controller {
    cfg: SharedConfig,
    shared: SharedState,
    stop: RefCell<Option<Arc<AtomicBool>>>,
    worker: RefCell<Option<JoinHandle<()>>>,
    pause: RefCell<Option<Arc<PauseControl>>>,
    simulate: Cell<bool>,
    dirty_since: Cell<Option<Instant>>,
    storage_notice: Option<String>,
    store: Option<Arc<Store>>,
    workflow_progress: Arc<Mutex<WorkflowProgress>>,
}

type Backends = (Box<dyn InputBackend + Send>, Box<dyn PowerBackend + Send>);

fn dry() -> Backends {
    (
        Box::new(DryRunInput::quiet()),
        Box::new(DryRunPower::quiet()),
    )
}

impl Controller {
    fn new() -> Rc<Self> {
        let cfg = Config::load_or_create().unwrap_or_default();
        let (store, storage_notice) = match Store::open_default() {
            Ok(store) => (Some(Arc::new(store)), None),
            Err(error) => (None, Some(format!("Local database unavailable: {error}"))),
        };
        Rc::new(Self {
            cfg: cfg.shared(),
            shared: new_state(),
            stop: RefCell::new(None),
            worker: RefCell::new(None),
            pause: RefCell::new(None),
            simulate: Cell::new(false),
            dirty_since: Cell::new(None),
            storage_notice,
            store,
            workflow_progress: Arc::new(Mutex::new(WorkflowProgress::default())),
        })
    }

    fn running(&self) -> bool {
        self.worker.borrow().is_some()
    }

    fn read(&self) -> Config {
        self.cfg.read().unwrap_or_else(|e| e.into_inner()).clone()
    }

    fn edit(&self, f: impl FnOnce(&mut Config)) {
        let mut c = self.cfg.write().unwrap_or_else(|e| e.into_inner());
        let before = c.clone();
        f(&mut c);
        c.sanitize();
        if *c != before {
            self.dirty_since.set(Some(Instant::now()));
        }
    }

    fn save_now(&self) {
        let _ = self.read().save();
        self.dirty_since.set(None);
    }

    /// Returns a notice to show the user if real input was unavailable.
    fn start(&self) -> Option<String> {
        self.save_now();
        let mut notice = None;
        let (input, power) = if self.simulate.get() {
            dry()
        } else {
            match NativeInput::new() {
                Ok(i) => (
                    Box::new(i) as Box<dyn InputBackend + Send>,
                    Box::new(NativePower::default()) as Box<dyn PowerBackend + Send>,
                ),
                Err(e) => {
                    notice = Some(format!(
                        "Real input is unavailable ({e}). Running in simulation."
                    ));
                    self.simulate.set(true);
                    dry()
                }
            }
        };
        let stop = Arc::new(AtomicBool::new(false));
        let pause = Arc::new(PauseControl::new());
        *self.pause.borrow_mut() = Some(Arc::clone(&pause));
        let (cfg, state, s2) = (self.cfg.clone(), self.shared.clone(), stop.clone());
        let handle = thread::spawn(move || {
            #[cfg(target_os = "linux")]
            let _activity_monitor = match ActivityMonitor::start(Arc::clone(&pause)) {
                Ok(monitor) => Some(monitor),
                Err(error) => {
                    eprintln!("Poltergeist: physical activity monitoring unavailable: {error}");
                    None
                }
            };

            let mut engine =
                Engine::new(cfg, input, power, s2, state.clone()).with_pause_control(pause);
            if let Err(e) = engine.run() {
                let mut s = state.lock().unwrap_or_else(|e| e.into_inner());
                s.error = Some(e.to_string());
                s.running = false;
            }
        });
        *self.stop.borrow_mut() = Some(stop);
        *self.worker.borrow_mut() = Some(handle);
        notice
    }

    /// Run a saved workflow using the existing exclusive automation worker.
    fn start_workflow(
        &self,
        workflow_id: &str,
        repeat_count: u32,
        max_duration_seconds: Option<u64>,
    ) -> Option<String> {
        if self.worker.borrow().is_some() {
            return Some("Stop the current automation before starting a workflow.".into());
        }

        let Some(store) = self.store.as_ref().cloned() else {
            return Some("The local workflow database is unavailable.".into());
        };

        let input: Box<dyn InputBackend + Send> = if self.simulate.get() {
            Box::new(DryRunInput::quiet())
        } else {
            match NativeInput::new() {
                Ok(input) => Box::new(input),
                Err(error) => {
                    self.simulate.set(true);
                    return Some(format!("Real input unavailable: {error}"));
                }
            }
        };

        let stop = Arc::new(AtomicBool::new(false));
        let pause = Arc::new(PauseControl::new());
        *self.pause.borrow_mut() = Some(Arc::clone(&pause));

        let workflow_id = workflow_id.to_owned();
        let max_duration = max_duration_seconds.map(Duration::from_secs);
        let workflow_progress = Arc::clone(&self.workflow_progress);
        {
            let mut progress = workflow_progress.lock().unwrap_or_else(|e| e.into_inner());
            *progress = WorkflowProgress {
                status: "starting".into(),
                total_repetitions: repeat_count.max(1),
                current_action: "Starting workflow".into(),
                ..WorkflowProgress::default()
            };
        }
        let worker_stop = Arc::clone(&stop);
        let worker_pause = Arc::clone(&pause);
        let state = self.shared.clone();

        {
            let mut shared = state.lock().unwrap_or_else(|e| e.into_inner());
            shared.running = true;
            shared.error = None;
        }

        let handle = thread::spawn(move || {
            #[cfg(target_os = "linux")]
            let _activity_monitor = match ActivityMonitor::start(Arc::clone(&worker_pause)) {
                Ok(monitor) => Some(monitor),
                Err(error) => {
                    eprintln!("Poltergeist: activity monitoring unavailable: {error}");
                    None
                }
            };

            let actions = poltergeist_core::ActionExecutor::new(input, Arc::clone(&worker_stop));
            #[cfg(target_os = "linux")]
            let mut engine = poltergeist_core::WorkflowEngine::new_with_accessibility_and_progress(
                store,
                actions,
                worker_pause,
                worker_stop,
                Some(Arc::new(
                    |application: &str, role: &str, name: &str, action: &str| {
                        poltergeist_backends::accessibility::invoke_accessible_control(
                            application,
                            role,
                            name,
                            action,
                        )
                    },
                )),
                Arc::clone(&workflow_progress),
            );

            #[cfg(not(target_os = "linux"))]
            let mut engine = poltergeist_core::WorkflowEngine::new_with_progress(
                store,
                actions,
                worker_pause,
                worker_stop,
                Arc::clone(&workflow_progress),
            );

            let error = match engine.run_with_limits(&workflow_id, repeat_count, max_duration) {
                Ok(result) if result.status == "completed" => None,
                Ok(result) => Some(result.error.unwrap_or_else(|| {
                    format!("Workflow {} {}.", result.workflow_id, result.status)
                })),
                Err(error) => Some(error.to_string()),
            };

            let mut shared = state.lock().unwrap_or_else(|e| e.into_inner());
            shared.running = false;
            if let Some(error) = error {
                shared.error = Some(error);
            }
        });

        *self.stop.borrow_mut() = Some(stop);
        *self.worker.borrow_mut() = Some(handle);
        None
    }

    fn stop(&self) {
        if let Some(s) = self.stop.borrow_mut().take() {
            s.store(true, Ordering::Relaxed);
        }
        if let Some(h) = self.worker.borrow_mut().take() {
            let _ = h.join();
        }
        *self.pause.borrow_mut() = None;
    }

    fn toggle_pause(&self) {
        let Some(pause) = self.pause.borrow().as_ref().cloned() else {
            return;
        };
        if pause.is_paused() {
            pause.resume();
        } else {
            pause.pause();
        }
    }

    fn is_paused(&self) -> bool {
        self.pause
            .borrow()
            .as_ref()
            .is_some_and(|pause| pause.is_paused())
    }

    /// Cleans up a worker that ended by itself (for example after an error).
    fn reap(&self) -> Option<String> {
        let done = self
            .worker
            .borrow()
            .as_ref()
            .map(|h| h.is_finished())
            .unwrap_or(false);
        if !done {
            return None;
        }
        if let Some(h) = self.worker.borrow_mut().take() {
            let _ = h.join();
        }
        *self.stop.borrow_mut() = None;
        *self.pause.borrow_mut() = None;
        self.shared
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .error
            .take()
            .map(|e| format!("Engine stopped: {e}"))
    }
}

// --------------------------------------------------------------- row helpers
type Syncer = Box<dyn Fn()>;

fn bind_spin(
    ctl: &Rc<Controller>,
    group: &adw::PreferencesGroup,
    title: &str,
    (min, max, step): (f64, f64, f64),
    digits: u32,
    scale: f64,
    get: fn(&Config) -> f64,
    set: fn(&mut Config, f64),
    syncers: &mut Vec<Syncer>,
) -> adw::SpinRow {
    let row = adw::SpinRow::with_range(min, max, step);
    row.set_title(title);
    row.set_digits(digits);
    row.set_value(get(&ctl.read()) * scale);
    let c = ctl.clone();
    row.connect_value_notify(move |r| {
        let v = r.value() / scale;
        c.edit(|cfg| set(cfg, v));
    });
    let (c, r2) = (ctl.clone(), row.clone());
    syncers.push(Box::new(move || {
        let want = get(&c.read()) * scale;
        if (r2.value() - want).abs() > 1e-6 {
            r2.set_value(want);
        }
    }));
    group.add(&row);
    row
}

fn bind_switch(
    ctl: &Rc<Controller>,
    group: &adw::PreferencesGroup,
    title: &str,
    get: fn(&Config) -> bool,
    set: fn(&mut Config, bool),
    syncers: &mut Vec<Syncer>,
) {
    let row = adw::SwitchRow::new();
    row.set_title(title);
    row.set_active(get(&ctl.read()));
    let c = ctl.clone();
    row.connect_active_notify(move |r| {
        let v = r.is_active();
        c.edit(|cfg| set(cfg, v));
    });
    let (c, r2) = (ctl.clone(), row.clone());
    syncers.push(Box::new(move || {
        let want = get(&c.read());
        if r2.is_active() != want {
            r2.set_active(want);
        }
    }));
    group.add(&row);
}

fn bind_combo(
    ctl: &Rc<Controller>,
    group: &adw::PreferencesGroup,
    title: &str,
    options: &[&str],
    get: fn(&Config) -> u32,
    set: fn(&mut Config, u32),
) {
    let row = adw::ComboRow::new();
    row.set_title(title);
    row.set_model(Some(&gtk::StringList::new(options)));
    row.set_selected(get(&ctl.read()));
    let c = ctl.clone();
    row.connect_selected_notify(move |r| {
        let v = r.selected();
        c.edit(|cfg| set(cfg, v));
    });
    group.add(&row);
}

// ------------------------------------------------------ installed applications

/// Recognise browser applications without depending on one fixed browser list.
/// Linux desktop entries advertise HTTP/HTTPS handling through MimeType.
fn is_browser_application(id: &str, name: &str) -> bool {
    let id_lower = id.to_lowercase();
    let name_lower = name.to_lowercase();

    // External-link dispatchers are not browsers.
    if id_lower.contains("extlinks") || name_lower == "browser external" {
        return false;
    }

    // Useful fallback for browsers whose desktop entries omit MIME handlers.
    let known_browser_terms = [
        "firefox",
        "librewolf",
        "chromium",
        "chrome",
        "brave",
        "vivaldi",
        "opera",
        "falkon",
        "microsoft edge",
        "web browser",
    ];

    if known_browser_terms
        .iter()
        .any(|term| id_lower.contains(term) || name_lower.contains(term))
    {
        return true;
    }

    // Check the installed desktop entry for HTTP/HTTPS URL handlers.
    let roots = [
        PathBuf::from("/usr/share/applications"),
        PathBuf::from("/usr/local/share/applications"),
        env::var_os("HOME")
            .map(PathBuf::from)
            .unwrap_or_default()
            .join(".local/share/applications"),
    ];

    for root in roots {
        let entry = root.join(id);
        let Ok(contents) = fs::read_to_string(entry) else {
            continue;
        };

        let in_desktop_entry = contents.split("[Desktop Entry]").nth(1).unwrap_or("");

        let mime_types = in_desktop_entry
            .lines()
            .find_map(|line| line.strip_prefix("MimeType="))
            .unwrap_or("");

        if mime_types
            .split(';')
            .any(|mime| mime == "x-scheme-handler/http" || mime == "x-scheme-handler/https")
        {
            return true;
        }
    }

    false
}
fn refresh_browser_dropdown(ctl: &Rc<Controller>, dropdown: &gtk::ComboBoxText) {
    dropdown.remove_all();

    let Some(store) = ctl.store.as_ref() else {
        return;
    };

    let selected = store.list_applications().unwrap_or_default();
    let installed_ids: std::collections::HashSet<String> = gio::AppInfo::all()
        .into_iter()
        .filter_map(|info| info.id().map(|id| id.to_string()))
        .collect();

    for application in selected {
        if application.enabled
            && installed_ids.contains(&application.id)
            && is_browser_application(&application.id, &application.name)
        {
            dropdown.append(Some(&application.id), &application.name);
        }
    }

    if dropdown.active_id().is_none() {
        dropdown.set_active(Some(0));
    }
}

fn refresh_application_list(
    ctl: &Rc<Controller>,
    list: &gtk::ListBox,
    search: &str,
    count_label: &gtk::Label,
    browsers: &gtk::ComboBoxText,
    toasts: &adw::ToastOverlay,
) {
    while let Some(child) = list.first_child() {
        list.remove(&child);
    }

    let Some(store) = ctl.store.as_ref() else {
        count_label.set_text("Local application storage is unavailable.");
        return;
    };

    let selected = store.list_applications().unwrap_or_default();
    let selected_ids: std::collections::HashSet<String> =
        selected.iter().map(|app| app.id.clone()).collect();

    let enabled_count = selected.iter().filter(|app| app.enabled).count();
    count_label.set_text(&format!("{enabled_count} of 5 applications selected"));

    let query = search.trim().to_lowercase();
    let mut installed = gio::AppInfo::all();
    installed.sort_by_key(|info| info.display_name().to_lowercase());

    let mut shown = 0usize;

    for info in installed {
        if !info.should_show() {
            continue;
        }

        let Some(id) = info.id().map(|value| value.to_string()) else {
            continue;
        };
        let name = info.display_name().to_string();

        if name.trim().is_empty()
            || (!query.is_empty()
                && !name.to_lowercase().contains(&query)
                && !id.to_lowercase().contains(&query))
        {
            continue;
        }

        let is_selected = selected_ids.contains(&id);
        let row = gtk::Box::new(gtk::Orientation::Horizontal, 12);
        row.set_margin_top(5);
        row.set_margin_bottom(5);
        row.set_margin_start(8);
        row.set_margin_end(8);

        let label = gtk::Label::new(Some(&name));
        label.set_xalign(0.0);
        label.set_hexpand(true);
        label.set_ellipsize(gtk::pango::EllipsizeMode::End);
        row.append(&label);

        if is_browser_application(&id, &name) {
            let browser_tag = gtk::Label::new(Some("Browser"));
            browser_tag.add_css_class("accent");
            browser_tag.add_css_class("caption");
            row.append(&browser_tag);
        }

        let action = gtk::Button::with_label(if is_selected { "Remove" } else { "Add" });

        if !is_selected && enabled_count >= 5 {
            action.set_sensitive(false);
            action.set_tooltip_text(Some("Remove an application before adding another."));
        }

        {
            let c = ctl.clone();
            let list2 = list.clone();
            let count2 = count_label.clone();
            let browsers2 = browsers.clone();
            let toasts2 = toasts.clone();
            let query2 = search.to_string();
            let id2 = id.clone();
            let name2 = name.clone();

            action.connect_clicked(move |_| {
                let Some(store) = c.store.as_ref() else {
                    return;
                };

                let result = if is_selected {
                    store.delete_application(&id2).map(|_| ())
                } else {
                    let current = store.list_applications().unwrap_or_default();
                    if current.iter().filter(|app| app.enabled).count() >= 5 {
                        Err(poltergeist_core::Error::Storage(
                            "You can select up to five applications.".into(),
                        ))
                    } else {
                        let now = std::time::SystemTime::now()
                            .duration_since(std::time::UNIX_EPOCH)
                            .unwrap_or_default()
                            .as_secs()
                            .to_string();

                        store.create_application(&poltergeist_core::Application {
                            id: id2.clone(),
                            name: name2.clone(),
                            // GIO desktop ID is the stable launch identifier.
                            executable: id2.clone(),
                            arguments_json: "[]".into(),
                            enabled: true,
                            created_at: now,
                        })
                    }
                };

                match result {
                    Ok(()) => {
                        refresh_application_list(
                            &c, &list2, &query2, &count2, &browsers2, &toasts2,
                        );
                        refresh_browser_dropdown(&c, &browsers2);
                    }
                    Err(error) => {
                        toasts2.add_toast(adw::Toast::new(&format!(
                            "Could not update application: {error}"
                        )));
                    }
                }
            });
        }

        row.append(&action);
        list.append(&row);
        shown += 1;
    }

    if shown == 0 {
        let empty = gtk::Label::new(Some("No matching installed applications."));
        empty.add_css_class("dim-label");
        empty.set_margin_top(12);
        empty.set_margin_bottom(12);
        list.append(&empty);
    }
}

fn launch_saved_application(
    ctl: &Rc<Controller>,
    application_id: &str,
    url: Option<&str>,
    toast: &adw::ToastOverlay,
) -> bool {
    let Some(store) = ctl.store.as_ref() else {
        toast.add_toast(adw::Toast::new("Local storage is unavailable."));
        return false;
    };

    let application = match store.get_application(application_id) {
        Ok(Some(app)) if app.enabled => app,
        Ok(_) => {
            toast.add_toast(adw::Toast::new("Application is not saved or enabled."));
            return false;
        }
        Err(error) => {
            toast.add_toast(adw::Toast::new(&format!(
                "Could not load application: {error}"
            )));
            return false;
        }
    };

    if url.is_some() && !is_browser_application(&application.id, &application.name) {
        toast.add_toast(adw::Toast::new(
            "The saved application is not recognized as a browser.",
        ));
        return false;
    }

    let app_info = gio::AppInfo::all()
        .into_iter()
        .find(|info| info.id().as_deref() == Some(application_id));

    let Some(app_info) = app_info else {
        toast.add_toast(adw::Toast::new("Application is no longer installed."));
        return false;
    };

    let result = match url {
        Some(address) => app_info.launch_uris(&[address], None::<&gio::AppLaunchContext>),
        None => app_info.launch(&[], None::<&gio::AppLaunchContext>),
    };

    let launched = result.is_ok();
    let (outcome, details) = match result {
        Ok(()) => (
            "success",
            "The operating system accepted the launch request.".to_string(),
        ),
        Err(error) => ("failure", error.to_string()),
    };

    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default();

    let activity = poltergeist_core::ApplicationActivity {
        id: format!("activity-{}", now.as_nanos()),
        application_id: application.id.clone(),
        application_name: application.name.clone(),
        url: url.map(str::to_string),
        action: if url.is_some() {
            "website_open".into()
        } else {
            "application_launch".into()
        },
        outcome: outcome.into(),
        details: details.clone(),
        occurred_at: now.as_secs().to_string(),
    };

    if let Err(error) = store.create_application_activity(&activity) {
        toast.add_toast(adw::Toast::new(&format!(
            "Launch request {outcome}; history could not be saved: {error}"
        )));
    } else if launched {
        toast.add_toast(adw::Toast::new(&format!(
            "Launch request sent to {}.",
            application.name
        )));
    } else {
        toast.add_toast(adw::Toast::new(&format!(
            "Could not launch {}: {details}",
            application.name
        )));
    }

    launched
}

fn refresh_saved_applications(
    ctl: &Rc<Controller>,
    list: &gtk::ListBox,
    toasts: &adw::ToastOverlay,
) {
    while let Some(child) = list.first_child() {
        list.remove(&child);
    }

    let Some(store) = ctl.store.as_ref() else {
        return;
    };

    let applications = store.list_applications().unwrap_or_default();

    if applications.is_empty() {
        let empty = gtk::Label::new(Some("No applications saved yet. Add one above."));
        empty.add_css_class("dim-label");
        empty.set_margin_top(10);
        empty.set_margin_bottom(10);
        list.append(&empty);
        return;
    }

    for application in applications {
        let row = gtk::Box::new(gtk::Orientation::Horizontal, 10);
        row.set_margin_top(6);
        row.set_margin_bottom(6);
        row.set_margin_start(8);
        row.set_margin_end(8);

        let details = gtk::Box::new(gtk::Orientation::Vertical, 2);
        details.set_hexpand(true);

        let name = gtk::Label::new(Some(&application.name));
        name.set_xalign(0.0);
        name.set_ellipsize(gtk::pango::EllipsizeMode::End);
        details.append(&name);

        let state = gtk::Label::new(Some(if application.enabled {
            "Saved · Ready to launch"
        } else {
            "Saved · Disabled"
        }));
        state.set_xalign(0.0);
        state.add_css_class("dim-label");
        state.add_css_class("caption");
        details.append(&state);
        row.append(&details);

        let start = gtk::Button::with_label("Start");
        start.set_sensitive(application.enabled);
        start.set_tooltip_text(Some("Launch this saved application"));
        {
            let c = ctl.clone();
            let toast = toasts.clone();
            let id = application.id.clone();
            start.connect_clicked(move |_| {
                launch_saved_application(&c, &id, None, &toast);
            });
        }
        row.append(&start);
        list.append(&row);
    }
}

fn refresh_saved_websites(ctl: &Rc<Controller>, list: &gtk::ListBox, toasts: &adw::ToastOverlay) {
    while let Some(child) = list.first_child() {
        list.remove(&child);
    }

    let Some(store) = ctl.store.as_ref() else {
        return;
    };

    let targets = store.list_website_targets(false).unwrap_or_default();

    if targets.is_empty() {
        let empty = gtk::Label::new(Some("No websites saved yet. Save a URL above."));
        empty.add_css_class("dim-label");
        empty.set_margin_top(10);
        empty.set_margin_bottom(10);
        list.append(&empty);
        return;
    }

    for target in targets {
        let row = gtk::Box::new(gtk::Orientation::Horizontal, 10);
        row.set_margin_top(6);
        row.set_margin_bottom(6);
        row.set_margin_start(8);
        row.set_margin_end(8);

        let details = gtk::Box::new(gtk::Orientation::Vertical, 2);
        details.set_hexpand(true);

        let browser_name = target
            .application_id
            .as_deref()
            .and_then(|id| store.get_application(id).ok().flatten())
            .map(|app| app.name)
            .unwrap_or_else(|| "Browser unavailable".to_string());

        let title = gtk::Label::new(Some(&browser_name));
        title.set_xalign(0.0);
        details.append(&title);

        let address = gtk::Label::new(Some(&target.url));
        address.set_xalign(0.0);
        address.set_selectable(true);
        address.set_ellipsize(gtk::pango::EllipsizeMode::Middle);
        address.add_css_class("dim-label");
        address.add_css_class("caption");
        details.append(&address);
        row.append(&details);

        let open = gtk::Button::with_label("Open");
        open.set_sensitive(target.enabled && target.application_id.is_some());
        open.set_tooltip_text(Some("Open this URL in its saved browser"));
        {
            let c = ctl.clone();
            let toast = toasts.clone();
            let id = target.application_id.clone();
            let url = target.url.clone();
            open.connect_clicked(move |_| {
                if let Some(application_id) = id.as_deref() {
                    launch_saved_application(&c, application_id, Some(&url), &toast);
                }
            });
        }
        row.append(&open);
        list.append(&row);
    }
}

fn refresh_application_history(ctl: &Rc<Controller>, list: &gtk::ListBox) {
    while let Some(child) = list.first_child() {
        list.remove(&child);
    }

    let Some(store) = ctl.store.as_ref() else {
        return;
    };

    let records = store.list_application_activity(30).unwrap_or_default();

    if records.is_empty() {
        let empty = gtk::Label::new(Some("No launch activity recorded yet."));
        empty.add_css_class("dim-label");
        empty.set_margin_top(10);
        empty.set_margin_bottom(10);
        list.append(&empty);
        return;
    }

    for record in records {
        let description = match record.action.as_str() {
            "website_open" => format!(
                "{} · Open website · {}",
                record.application_name,
                record.url.as_deref().unwrap_or("")
            ),
            _ => format!("{} · Launch application", record.application_name),
        };

        let row = gtk::Box::new(gtk::Orientation::Vertical, 3);
        row.set_margin_top(6);
        row.set_margin_bottom(6);
        row.set_margin_start(8);
        row.set_margin_end(8);

        let label = gtk::Label::new(Some(&description));
        label.set_xalign(0.0);
        label.set_wrap(true);
        row.append(&label);

        let result = gtk::Label::new(Some(&format!(
            "{} · {} · {}",
            if record.outcome == "success" {
                "Request accepted"
            } else {
                "Failed"
            },
            record.occurred_at,
            record.details
        )));
        result.set_xalign(0.0);
        result.set_wrap(true);
        result.add_css_class("dim-label");
        result.add_css_class("caption");
        row.append(&result);

        list.append(&row);
    }
}

// ------------------------------------------------------------------------ UI
fn build_ui(app: &adw::Application, start_minimized: bool) {
    let ctl = Controller::new();
    let cfg0 = ctl.read();
    let paths = Paths::init(cfg0.output_root.clone()).ok();
    let mut syncers: Vec<Syncer> = Vec::new();
    let toasts = adw::ToastOverlay::new();

    // -------------------------------------------------------------- SETTINGS
    let settings_page = adw::PreferencesPage::new();

    let group = adw::PreferencesGroup::new();
    group.set_title("Automation mode");
    group.set_description(Some("Choose what Poltergeist should do while active."));
    bind_combo(
        &ctl,
        &group,
        "Mode",
        &["Keep awake", "Move cursor", "Both"],
        |c| match c.mode {
            Mode::KeepAwake => 0,
            Mode::Cursor => 1,
            Mode::Both => 2,
        },
        |c, v| {
            c.mode = match v {
                0 => Mode::KeepAwake,
                1 => Mode::Cursor,
                _ => Mode::Both,
            }
        },
    );
    settings_page.add(&group);

    let group = adw::PreferencesGroup::new();
    group.set_title("Cursor movement");
    bind_combo(
        &ctl,
        &group,
        "Movement style",
        &["Random", "Jitter", "Circle"],
        |c| match c.style {
            MovementStyle::Random => 0,
            MovementStyle::Jitter => 1,
            MovementStyle::Circle => 2,
        },
        |c, v| {
            c.style = match v {
                0 => MovementStyle::Random,
                1 => MovementStyle::Jitter,
                _ => MovementStyle::Circle,
            }
        },
    );
    bind_spin(
        &ctl,
        &group,
        "Minimum wait (seconds)",
        (0.2, 120.0, 0.5),
        1,
        1.0,
        |c| c.min_interval_s,
        |c, v| c.min_interval_s = v,
        &mut syncers,
    );
    bind_spin(
        &ctl,
        &group,
        "Maximum wait (seconds)",
        (0.2, 120.0, 0.5),
        1,
        1.0,
        |c| c.max_interval_s,
        |c, v| c.max_interval_s = v,
        &mut syncers,
    );
    bind_spin(
        &ctl,
        &group,
        "Movement range (% of screen)",
        (1.0, 50.0, 1.0),
        0,
        100.0,
        |c| c.radius as f64,
        |c, v| c.radius = v as f32,
        &mut syncers,
    );
    bind_switch(
        &ctl,
        &group,
        "Human-like curved paths",
        |c| c.humanize,
        |c, v| c.humanize = v,
        &mut syncers,
    );
    settings_page.add(&group);

    let group = adw::PreferencesGroup::new();
    group.set_title("Scrolling");
    bind_spin(
        &ctl,
        &group,
        "Scroll amount multiplier",
        (0.25, 5.0, 0.25),
        2,
        1.0,
        |c| c.scroll.multiplier as f64,
        |c, v| c.scroll.multiplier = v as f32,
        &mut syncers,
    );
    bind_spin(
        &ctl,
        &group,
        "Wheel steps per action",
        (1.0, 20.0, 1.0),
        0,
        1.0,
        |c| c.scroll.wheel_steps_per_action as f64,
        |c, v| c.scroll.wheel_steps_per_action = v as i32,
        &mut syncers,
    );
    bind_spin(
        &ctl,
        &group,
        "Pages per action",
        (1.0, 5.0, 1.0),
        0,
        1.0,
        |c| c.scroll.pages_per_action as f64,
        |c, v| c.scroll.pages_per_action = v as u32,
        &mut syncers,
    );
    bind_combo(
        &ctl,
        &group,
        "Scroll mode",
        &["Wheel", "Page"],
        |c| {
            if c.scroll.mode == ScrollMode::Page {
                1
            } else {
                0
            }
        },
        |c, v| {
            c.scroll.mode = if v == 1 {
                ScrollMode::Page
            } else {
                ScrollMode::Wheel
            }
        },
    );
    bind_switch(
        &ctl,
        &group,
        "Enable horizontal scrolling",
        |c| c.scroll.horizontal_enabled,
        |c, v| c.scroll.horizontal_enabled = v,
        &mut syncers,
    );
    settings_page.add(&group);

    let group = adw::PreferencesGroup::new();
    group.set_title("Automatic clicking");
    group.set_description(Some(
        "Configure click behavior and its target screen position.",
    ));
    bind_switch(
        &ctl,
        &group,
        "Enable automatic clicking",
        |c| c.click.enabled,
        |c, v| c.click.enabled = v,
        &mut syncers,
    );
    bind_combo(
        &ctl,
        &group,
        "Mouse button",
        &["Left", "Right", "Middle"],
        |c| match c.click.button {
            Button::Left => 0,
            Button::Right => 1,
            Button::Middle => 2,
        },
        |c, v| {
            c.click.button = match v {
                0 => Button::Left,
                1 => Button::Right,
                _ => Button::Middle,
            }
        },
    );
    bind_spin(
        &ctl,
        &group,
        "Target X (%)",
        (0.0, 100.0, 1.0),
        1,
        100.0,
        |c| c.click.x as f64,
        |c, v| c.click.x = v as f32,
        &mut syncers,
    );
    bind_spin(
        &ctl,
        &group,
        "Target Y (%)",
        (0.0, 100.0, 1.0),
        1,
        100.0,
        |c| c.click.y as f64,
        |c, v| c.click.y = v as f32,
        &mut syncers,
    );
    bind_spin(
        &ctl,
        &group,
        "Minimum click interval (seconds)",
        (0.2, 300.0, 0.5),
        1,
        1.0,
        |c| c.click.min_interval_s,
        |c, v| c.click.min_interval_s = v,
        &mut syncers,
    );
    bind_spin(
        &ctl,
        &group,
        "Maximum click interval (seconds)",
        (0.2, 300.0, 0.5),
        1,
        1.0,
        |c| c.click.max_interval_s,
        |c, v| c.click.max_interval_s = v,
        &mut syncers,
    );
    bind_spin(
        &ctl,
        &group,
        "Minimum button hold (ms)",
        (10.0, 400.0, 5.0),
        0,
        1.0,
        |c| c.click.hold_ms_min as f64,
        |c, v| c.click.hold_ms_min = v as u64,
        &mut syncers,
    );
    bind_spin(
        &ctl,
        &group,
        "Maximum button hold (ms)",
        (10.0, 400.0, 5.0),
        0,
        1.0,
        |c| c.click.hold_ms_max as f64,
        |c, v| c.click.hold_ms_max = v as u64,
        &mut syncers,
    );
    bind_spin(
        &ctl,
        &group,
        "Stop after clicks (0 = unlimited)",
        (0.0, 1000.0, 1.0),
        0,
        1.0,
        |c| c.click.max_clicks as f64,
        |c, v| c.click.max_clicks = v as u32,
        &mut syncers,
    );
    settings_page.add(&group);

    let group = adw::PreferencesGroup::new();
    group.set_title("Safety");
    let sim_row = adw::SwitchRow::new();
    sim_row.set_title("Simulation only");
    sim_row.set_subtitle("Test the automation without moving or clicking the real mouse.");
    sim_row.set_active(ctl.simulate.get());
    {
        let c = ctl.clone();
        sim_row.connect_active_notify(move |r| c.simulate.set(r.is_active()));
    }
    group.add(&sim_row);
    settings_page.add(&group);

    // ------------------------------------------------------- APPLICATION STARTUP
    let startup_group = adw::PreferencesGroup::new();
    startup_group.set_title("Application startup");
    startup_group.set_description(Some(
        "Choose whether Poltergeist opens automatically when you log in. \
         This does not start an automation session.",
    ));

    let startup_row = adw::SwitchRow::new();
    startup_row.set_title("Start Poltergeist when I log in");
    startup_row.set_subtitle("Open the application automatically after you sign in.");

    let startup_minimized_row = adw::SwitchRow::new();
    startup_minimized_row.set_title("Start minimized");
    startup_minimized_row
        .set_subtitle("Open the application minimized instead of showing its window.");

    let initial_startup = ctl.read();
    startup_row.set_active(initial_startup.startup_enabled);
    startup_minimized_row.set_active(initial_startup.startup_minimized);
    startup_minimized_row.set_sensitive(initial_startup.startup_enabled);

    {
        let c = ctl.clone();
        let minimized_row = startup_minimized_row.clone();
        let notifications = toasts.clone();

        startup_row.connect_active_notify(move |row| {
            let previous = c.read();
            let enabled = row.is_active();

            c.edit(|config| {
                config.startup_enabled = enabled;
                if !enabled {
                    config.startup_minimized = false;
                }
            });

            let updated = c.read();

            match sync_startup_entry(updated.startup_enabled, updated.startup_minimized) {
                Ok(()) => {
                    c.save_now();
                    minimized_row.set_active(updated.startup_minimized);
                    minimized_row.set_sensitive(updated.startup_enabled);
                }
                Err(error) => {
                    c.edit(|config| {
                        config.startup_enabled = previous.startup_enabled;
                        config.startup_minimized = previous.startup_minimized;
                    });
                    c.save_now();

                    row.set_active(previous.startup_enabled);
                    minimized_row.set_active(previous.startup_minimized);
                    minimized_row.set_sensitive(previous.startup_enabled);

                    notifications.add_toast(adw::Toast::new(&format!(
                        "Could not update login startup: {error}"
                    )));
                }
            }
        });
    }

    {
        let c = ctl.clone();
        let startup_row = startup_row.clone();
        let notifications = toasts.clone();

        startup_minimized_row.connect_active_notify(move |row| {
            let previous = c.read();
            let minimized = row.is_active();

            c.edit(|config| {
                config.startup_minimized = minimized;
            });

            let updated = c.read();

            match sync_startup_entry(updated.startup_enabled, updated.startup_minimized) {
                Ok(()) => c.save_now(),
                Err(error) => {
                    c.edit(|config| {
                        config.startup_enabled = previous.startup_enabled;
                        config.startup_minimized = previous.startup_minimized;
                    });
                    c.save_now();

                    row.set_active(previous.startup_minimized);
                    startup_row.set_active(previous.startup_enabled);

                    notifications.add_toast(adw::Toast::new(&format!(
                        "Could not update login startup: {error}"
                    )));
                }
            }
        });
    }

    startup_group.add(&startup_row);
    startup_group.add(&startup_minimized_row);
    settings_page.add(&startup_group);

    // -------------------------------------------------------------- HOME PAGE
    let home = gtk::Box::new(gtk::Orientation::Vertical, 18);
    home.set_margin_top(30);
    home.set_margin_bottom(24);
    home.set_margin_start(30);
    home.set_margin_end(30);
    home.set_valign(gtk::Align::Center);
    home.set_halign(gtk::Align::Center);
    home.set_width_request(440);

    let logo = gtk::Image::from_file(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../assets/poltergeist.svg"
    ));
    logo.set_pixel_size(76);
    logo.set_halign(gtk::Align::Center);
    home.append(&logo);

    let heading = gtk::Label::new(Some("Poltergeist"));
    heading.add_css_class("title-1");
    home.append(&heading);

    let credit = gtk::Label::new(Some("developed by odolo"));
    credit.add_css_class("dim-label");
    credit.add_css_class("caption");
    home.append(&credit);

    let subtitle = gtk::Label::new(Some("Local desktop automation"));
    subtitle.add_css_class("dim-label");
    home.append(&subtitle);

    let session_caption = gtk::Label::new(Some("SESSION DURATION"));
    session_caption.add_css_class("caption");
    session_caption.add_css_class("dim-label");
    home.append(&session_caption);

    let session_time = gtk::Label::new(Some("00:00:00"));
    session_time.add_css_class("title-1");
    session_time.add_css_class("numeric");
    home.append(&session_time);

    let status = gtk::Label::new(Some("Stopped"));
    status.add_css_class("heading");
    home.append(&status);

    let stats = gtk::Label::new(Some("No active session"));
    stats.add_css_class("dim-label");
    home.append(&stats);

    let start_button = gtk::Button::with_label("Start automation");
    start_button.add_css_class("suggested-action");
    start_button.set_height_request(48);
    home.append(&start_button);

    let pause_button = gtk::Button::with_label("Pause");
    pause_button.set_height_request(42);
    pause_button.set_sensitive(false);
    home.append(&pause_button);

    let stop_button = gtk::Button::with_label("Stop");
    stop_button.add_css_class("destructive-action");
    stop_button.set_height_request(42);
    stop_button.set_sensitive(false);
    home.append(&stop_button);

    let safety_note = gtk::Label::new(Some(
        "Your automation runs locally. Use Pause when you need to take control.",
    ));
    safety_note.set_wrap(true);
    safety_note.add_css_class("dim-label");
    safety_note.add_css_class("caption");
    home.append(&safety_note);

    // ------------------------------------------------ APPLICATIONS & WEBSITES
    let applications_page = gtk::Box::new(gtk::Orientation::Vertical, 14);
    applications_page.set_margin_top(22);
    applications_page.set_margin_bottom(22);
    applications_page.set_margin_start(24);
    applications_page.set_margin_end(24);

    let applications_title = gtk::Label::new(Some("Applications & Websites"));
    applications_title.add_css_class("title-1");
    applications_title.set_xalign(0.0);
    applications_page.append(&applications_title);

    let applications_description = gtk::Label::new(Some(
        "Search installed applications and select up to five. \
         Application selection does not launch or automate them.",
    ));
    applications_description.set_wrap(true);
    applications_description.set_xalign(0.0);
    applications_description.add_css_class("dim-label");
    applications_page.append(&applications_description);

    let application_search = gtk::SearchEntry::new();
    application_search.set_placeholder_text(Some("Search installed applications"));
    applications_page.append(&application_search);

    let application_count = gtk::Label::new(Some("Scanning installed applications…"));
    application_count.set_xalign(0.0);
    application_count.add_css_class("heading");
    applications_page.append(&application_count);

    let application_list = gtk::ListBox::new();
    application_list.set_selection_mode(gtk::SelectionMode::None);
    application_list.add_css_class("boxed-list");

    let application_scroll = gtk::ScrolledWindow::new();
    application_scroll.set_min_content_height(220);
    application_scroll.set_max_content_height(300);
    application_scroll.set_child(Some(&application_list));
    application_scroll.set_policy(gtk::PolicyType::Never, gtk::PolicyType::Automatic);
    applications_page.append(&application_scroll);

    let saved_apps_heading = gtk::Label::new(Some("Saved applications"));
    saved_apps_heading.add_css_class("title-2");
    saved_apps_heading.set_xalign(0.0);
    applications_page.append(&saved_apps_heading);

    let saved_apps_list = gtk::ListBox::new();
    saved_apps_list.set_selection_mode(gtk::SelectionMode::None);
    saved_apps_list.add_css_class("boxed-list");
    applications_page.append(&saved_apps_list);

    let website_heading = gtk::Label::new(Some("Website targets"));
    website_heading.add_css_class("title-2");
    website_heading.set_xalign(0.0);
    applications_page.append(&website_heading);

    let website_description = gtk::Label::new(Some(
        "Choose one of your selected browsers and save a website URL for it. \
         Saving a target does not open it yet.",
    ));
    website_description.set_wrap(true);
    website_description.set_xalign(0.0);
    website_description.add_css_class("dim-label");
    applications_page.append(&website_description);

    let browser_dropdown = gtk::ComboBoxText::new();
    browser_dropdown.set_hexpand(true);
    browser_dropdown.set_tooltip_text(Some("Selected browser"));
    applications_page.append(&browser_dropdown);

    let website_url = gtk::Entry::new();
    website_url.set_placeholder_text(Some("https://example.com"));
    website_url.set_input_purpose(gtk::InputPurpose::Url);
    applications_page.append(&website_url);

    let add_website_button = gtk::Button::with_label("Save website target");
    add_website_button.add_css_class("suggested-action");
    applications_page.append(&add_website_button);

    let website_notice = gtk::Label::new(Some(
        "Runtime browser launching and the global three-active-URL queue are not enabled yet.",
    ));
    website_notice.set_wrap(true);
    website_notice.set_xalign(0.0);
    website_notice.add_css_class("dim-label");
    website_notice.add_css_class("caption");
    applications_page.append(&website_notice);

    let saved_websites_heading = gtk::Label::new(Some("Saved websites"));
    saved_websites_heading.add_css_class("title-2");
    saved_websites_heading.set_xalign(0.0);
    applications_page.append(&saved_websites_heading);

    let saved_websites_list = gtk::ListBox::new();
    saved_websites_list.set_selection_mode(gtk::SelectionMode::None);
    saved_websites_list.add_css_class("boxed-list");
    applications_page.append(&saved_websites_list);

    let activity_heading = gtk::Label::new(Some("Recent activity"));
    activity_heading.add_css_class("title-2");
    activity_heading.set_xalign(0.0);
    applications_page.append(&activity_heading);

    let activity_list = gtk::ListBox::new();
    activity_list.set_selection_mode(gtk::SelectionMode::None);
    activity_list.add_css_class("boxed-list");
    applications_page.append(&activity_list);

    {
        let c = ctl.clone();
        let list = application_list.clone();
        let count = application_count.clone();
        let browsers = browser_dropdown.clone();
        let toast = toasts.clone();
        application_search.connect_search_changed(move |entry| {
            refresh_application_list(&c, &list, entry.text().as_str(), &count, &browsers, &toast);
        });
    }

    {
        let c = ctl.clone();
        let browser = browser_dropdown.clone();
        let url = website_url.clone();
        let toast = toasts.clone();
        let saved_websites_list = saved_websites_list.clone();
        let activity_list = activity_list.clone();

        add_website_button.connect_clicked(move |_| {
            let Some(store) = c.store.as_ref() else {
                toast.add_toast(adw::Toast::new("Local storage is unavailable."));
                return;
            };

            let Some(application_id) = browser.active_id() else {
                toast.add_toast(adw::Toast::new(
                    "Select an installed browser from your selected applications first.",
                ));
                return;
            };

            let address = url.text().trim().to_string();
            if !(address.starts_with("https://") || address.starts_with("http://")) {
                toast.add_toast(adw::Toast::new(
                    "Enter a complete website address beginning with http:// or https://.",
                ));
                return;
            }

            let browser_name = store
                .get_application(application_id.as_str())
                .ok()
                .flatten()
                .map(|app| app.name)
                .unwrap_or_else(|| application_id.to_string());

            let now = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_secs()
                .to_string();

            let target = poltergeist_core::WebsiteAutomationTarget {
                id: format!("website-{now}-{}", address.len()),
                application_id: Some(application_id.to_string()),
                name: address.clone(),
                url: address,
                enabled: true,
                created_at: now,
            };

            match store.create_website_target(&target) {
                Ok(()) => {
                    url.set_text("");
                    refresh_saved_websites(&c, &saved_websites_list, &toast);
                    refresh_application_history(&c, &activity_list);
                    toast.add_toast(adw::Toast::new(&format!(
                        "Website target saved for {browser_name}."
                    )));
                }
                Err(error) => toast.add_toast(adw::Toast::new(&format!(
                    "Could not save website target: {error}"
                ))),
            }
        });
    }

    refresh_application_list(
        &ctl,
        &application_list,
        "",
        &application_count,
        &browser_dropdown,
        &toasts,
    );
    refresh_browser_dropdown(&ctl, &browser_dropdown);
    refresh_saved_applications(&ctl, &saved_apps_list, &toasts);
    refresh_saved_websites(&ctl, &saved_websites_list, &toasts);
    refresh_application_history(&ctl, &activity_list);

    // ---------------------------------------------------------- DIAGNOSTICS
    let diagnostics = gtk::Box::new(gtk::Orientation::Vertical, 18);
    diagnostics.set_margin_top(24);
    diagnostics.set_margin_bottom(24);
    diagnostics.set_margin_start(24);
    diagnostics.set_margin_end(24);

    let diag_title = gtk::Label::new(Some("Diagnostics"));
    diag_title.add_css_class("title-1");
    diag_title.set_xalign(0.0);
    diagnostics.append(&diag_title);

    let diag_description = gtk::Label::new(Some(
        "Test real desktop input and review Poltergeist activity.",
    ));
    diag_description.set_wrap(true);
    diag_description.set_xalign(0.0);
    diag_description.add_css_class("dim-label");
    diagnostics.append(&diag_description);

    // INPUT TEST
    let input_frame = gtk::Frame::new(Some("Input test"));
    let input_content = gtk::Box::new(gtk::Orientation::Vertical, 10);
    input_content.set_margin_top(12);
    input_content.set_margin_bottom(12);
    input_content.set_margin_start(14);
    input_content.set_margin_end(14);

    let input_intro = gtk::Label::new(Some(
        "Use this button to verify that clicks are reaching the GTK application.",
    ));
    input_intro.set_wrap(true);
    input_intro.set_xalign(0.0);
    input_intro.add_css_class("dim-label");
    input_content.append(&input_intro);

    let pad_count = Rc::new(Cell::new(0u32));
    let pad = gtk::Button::with_label("Click test · 0 received");
    pad.set_height_request(64);
    pad.set_hexpand(true);
    {
        let n = pad_count.clone();
        pad.connect_clicked(move |button| {
            n.set(n.get() + 1);
            button.set_label(&format!("Click test · {} received", n.get()));
            button.add_css_class("suggested-action");

            let button2 = button.clone();
            glib::timeout_add_local_once(Duration::from_millis(350), move || {
                button2.remove_css_class("suggested-action");
            });
        });
    }
    input_content.append(&pad);

    let pad_hint = gtk::Label::new(Some(
        "To test Poltergeist's automated clicks, configure an auto-click target over this button.",
    ));
    pad_hint.set_wrap(true);
    pad_hint.set_xalign(0.0);
    pad_hint.add_css_class("dim-label");
    pad_hint.add_css_class("caption");
    input_content.append(&pad_hint);

    input_frame.set_child(Some(&input_content));
    diagnostics.append(&input_frame);

    // AUTOMATION ACTIVITY
    let activity_frame = gtk::Frame::new(Some("Automation activity"));
    let activity_content = gtk::Box::new(gtk::Orientation::Vertical, 8);
    activity_content.set_margin_top(12);
    activity_content.set_margin_bottom(12);
    activity_content.set_margin_start(14);
    activity_content.set_margin_end(14);

    let diag_stats = gtk::Label::new(Some("Waiting for activity"));
    diag_stats.set_xalign(0.0);
    diag_stats.add_css_class("heading");
    activity_content.append(&diag_stats);

    let activity_hint = gtk::Label::new(Some(
        "Movement and automatic-click totals update while the engine is running.",
    ));
    activity_hint.set_wrap(true);
    activity_hint.set_xalign(0.0);
    activity_hint.add_css_class("dim-label");
    activity_hint.add_css_class("caption");
    activity_content.append(&activity_hint);

    activity_frame.set_child(Some(&activity_content));
    diagnostics.append(&activity_frame);

    // RECENT EVENTS
    let events_frame = gtk::Frame::new(Some("Recent events"));
    let events_content = gtk::Box::new(gtk::Orientation::Vertical, 8);
    events_content.set_margin_top(12);
    events_content.set_margin_bottom(12);
    events_content.set_margin_start(14);
    events_content.set_margin_end(14);

    let log = gtk::Label::new(Some("No events recorded yet."));
    log.add_css_class("monospace");
    log.add_css_class("caption");
    log.set_xalign(0.0);
    log.set_selectable(true);
    log.set_wrap(true);

    let log_scroll = gtk::ScrolledWindow::new();
    log_scroll.set_min_content_height(130);
    log_scroll.set_max_content_height(210);
    log_scroll.set_child(Some(&log));
    log_scroll.set_policy(gtk::PolicyType::Automatic, gtk::PolicyType::Automatic);
    events_content.append(&log_scroll);

    events_frame.set_child(Some(&events_content));
    diagnostics.append(&events_frame);

    // STORAGE LOCATIONS
    if let Some(p) = &paths {
        let storage_expander = gtk::Expander::new(Some("Storage locations"));
        let path_info = gtk::Label::new(Some(&format!(
            "Screenshots\n{}\n\nRecordings\n{}",
            p.screenshots.display(),
            p.recordings.display()
        )));
        path_info.add_css_class("dim-label");
        path_info.add_css_class("caption");
        path_info.set_xalign(0.0);
        path_info.set_selectable(true);
        path_info.set_wrap(true);
        path_info.set_margin_top(10);
        storage_expander.set_child(Some(&path_info));
        diagnostics.append(&storage_expander);
    }

    // -------------------------------------------------------------- WORKFLOWS
    let workflows_page = gtk::Box::new(gtk::Orientation::Vertical, 12);
    workflows_page.set_margin_top(18);
    workflows_page.set_margin_bottom(18);
    workflows_page.set_margin_start(18);
    workflows_page.set_margin_end(18);

    let workflows_title = gtk::Label::new(Some("Desktop workflows"));
    workflows_title.set_xalign(0.0);
    workflows_title.add_css_class("title-2");
    workflows_page.append(&workflows_title);

    let workflows_hint = gtk::Label::new(Some(
        "Build reusable desktop automations from mouse, keyboard, scrolling and wait actions.",
    ));
    workflows_hint.set_xalign(0.0);
    workflows_hint.set_wrap(true);
    workflows_hint.add_css_class("dim-label");
    workflows_page.append(&workflows_hint);

    let workflow_selector = gtk::ComboBoxText::new();
    workflow_selector.set_hexpand(true);

    // ------------------------------------------------------ VISUAL WORKFLOW RECORDER
    #[cfg(target_os = "linux")]
    {
        #[derive(Clone)]
        enum TrainingEvent {
            Mouse(RecordedMouseEvent, Instant),
            VirtualMove {
                x: f32,
                y: f32,
                observed_at: Instant,
            },
            VirtualClick {
                button: String,
                x: f32,
                y: f32,
                observed_at: Instant,
            },
            Accessibility(RecordedAccessibilityEvent, Instant),
        }

        let recorder_panel = gtk::Box::new(gtk::Orientation::Vertical, 8);
        let recorder_title = gtk::Label::new(Some("Visual workflow training"));
        recorder_title.set_xalign(0.0);
        recorder_title.add_css_class("heading");
        recorder_panel.append(&recorder_title);

        let recorder_hint = gtk::Label::new(Some(
            "Open your application, watch it here, then record the actions you perform. \
             Avoid entering passwords or other sensitive information while recording.",
        ));
        recorder_hint.set_xalign(0.0);
        recorder_hint.set_wrap(true);
        recorder_hint.add_css_class("dim-label");
        recorder_panel.append(&recorder_hint);

        let preview_start = gtk::Button::with_label("Open app & preview");
        preview_start.add_css_class("suggested-action");

        let recorder_start = gtk::Button::with_label("Record");
        let recorder_pause = gtk::Button::with_label("Pause");
        recorder_pause.set_sensitive(false);
        let recorder_stop = gtk::Button::with_label("Stop");
        recorder_stop.set_sensitive(false);

        // One Stop button ends both recording and preview.
        let preview_stop = recorder_stop.clone();

        let recorder_controls = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        recorder_controls.append(&preview_start);
        recorder_controls.append(&recorder_start);
        recorder_controls.append(&recorder_pause);
        recorder_controls.append(&recorder_stop);
        recorder_panel.append(&recorder_controls);

        let preview_status = gtk::Label::new(Some(
            "Screen preview stopped. Starting it will request screen-sharing permission.",
        ));
        preview_status.set_xalign(0.0);
        preview_status.set_wrap(true);
        recorder_panel.append(&preview_status);

        // The preview expands with the window. The overlay keeps the training
        // cursor separate from the captured image and recorded video.
        let preview_picture = gtk::Picture::new();
        preview_picture.set_size_request(800, 500);
        preview_picture.set_can_shrink(true);
        preview_picture.set_hexpand(true);
        preview_picture.set_vexpand(true);
        preview_picture.set_keep_aspect_ratio(true);

        let cursor_x = Rc::new(Cell::new(0.0f64));
        let cursor_y = Rc::new(Cell::new(0.0f64));
        let cursor_visible = Rc::new(Cell::new(false));
        let cursor_has_position = Rc::new(Cell::new(false));
        let cursor_screen_x = Rc::new(Cell::new(0i32));
        let cursor_screen_y = Rc::new(Cell::new(0i32));
        let cursor_frame_width = Rc::new(Cell::new(1920i32));
        let cursor_frame_height = Rc::new(Cell::new(1080i32));

        let preview_overlay = gtk::Overlay::new();
        preview_overlay.set_size_request(800, 500);
        preview_overlay.set_hexpand(true);
        preview_overlay.set_child(Some(&preview_picture));

        let cursor_layer = gtk::DrawingArea::new();
        cursor_layer.set_hexpand(true);
        cursor_layer.set_vexpand(true);
        cursor_layer.set_can_target(true);

        {
            let x = cursor_x.clone();
            let y = cursor_y.clone();
            let visible = cursor_visible.clone();

            cursor_layer.set_draw_func(move |_, cr, _, _| {
                if !visible.get() {
                    return;
                }

                let x = x.get();
                let y = y.get();

                // High-contrast cursor marker with a dark outline.
                cr.set_line_width(4.0);
                cr.set_source_rgba(0.0, 0.0, 0.0, 0.95);
                cr.arc(x, y, 10.0, 0.0, std::f64::consts::TAU);
                let _ = cr.stroke();

                cr.set_line_width(2.5);
                cr.set_source_rgba(1.0, 0.82, 0.12, 1.0);
                cr.arc(x, y, 10.0, 0.0, std::f64::consts::TAU);
                let _ = cr.stroke();

                cr.move_to(x, y - 17.0);
                cr.line_to(x + 5.0, y - 5.0);
                cr.line_to(x + 17.0, y);
                cr.line_to(x + 5.0, y + 5.0);
                cr.line_to(x, y + 17.0);
                cr.line_to(x - 5.0, y + 5.0);
                cr.line_to(x - 17.0, y);
                cr.line_to(x - 5.0, y - 5.0);
                cr.close_path();

                cr.set_source_rgba(0.0, 0.0, 0.0, 0.95);
                cr.set_line_width(3.0);
                let _ = cr.stroke_preserve();

                cr.set_source_rgba(1.0, 0.82, 0.12, 0.95);
                let _ = cr.fill();
            });
        }

        preview_overlay.add_overlay(&cursor_layer);

        let preview_frame = gtk::Frame::new(Some("Live desktop · virtual training cursor"));
        preview_frame.set_size_request(820, 530);
        preview_frame.set_hexpand(true);
        preview_frame.set_child(Some(&preview_overlay));
        recorder_panel.append(&preview_frame);

        let cursor_hint = gtk::Label::new(Some(
            "Move inside the preview to position the virtual cursor. Click to record training actions; the real desktop is not clicked.",
        ));
        cursor_hint.set_xalign(0.0);
        cursor_hint.set_wrap(true);
        cursor_hint.add_css_class("dim-label");
        recorder_panel.append(&cursor_hint);

        let save_recording_button = gtk::Button::with_label("Save recording to selected workflow");
        save_recording_button.set_sensitive(false);
        recorder_panel.append(&save_recording_button);

        let recorder_status = gtk::Label::new(Some("Recorder stopped · 0 interactions"));
        recorder_status.set_xalign(0.0);
        recorder_panel.append(&recorder_status);

        let recorder_log = gtk::Label::new(Some("No recorded interactions yet."));
        recorder_log.set_xalign(0.0);
        recorder_log.set_yalign(0.0);
        recorder_log.set_wrap(true);
        recorder_log.set_selectable(true);

        let recorder_scroll = gtk::ScrolledWindow::new();
        recorder_scroll.set_min_content_height(150);
        recorder_scroll.set_max_content_height(260);
        recorder_scroll.set_policy(gtk::PolicyType::Automatic, gtk::PolicyType::Automatic);
        recorder_scroll.set_child(Some(&recorder_log));

        let recorder_frame = gtk::Frame::new(Some("Ordered interaction timeline"));
        recorder_frame.set_child(Some(&recorder_scroll));
        recorder_panel.append(&recorder_frame);
        workflows_page.append(&recorder_panel);

        let active_mouse: Rc<RefCell<Option<MouseRecorder>>> = Rc::new(RefCell::new(None));
        let active_accessibility: Rc<RefCell<Option<AccessibilityRecorder>>> =
            Rc::new(RefCell::new(None));
        let active_capture: Rc<RefCell<Option<Box<dyn VideoCapture>>>> =
            Rc::new(RefCell::new(None));
        let active_video_session: Rc<RefCell<Option<poltergeist_backends::VideoRecordingSession>>> =
            Rc::new(RefCell::new(None));
        let active_video_path: Rc<RefCell<Option<std::path::PathBuf>>> =
            Rc::new(RefCell::new(None));
        let recording_paused = Arc::new(std::sync::atomic::AtomicBool::new(false));

        {
            let session = active_video_session.clone();
            let events_paused = recording_paused.clone();
            let pause_button = recorder_pause.clone();
            let status = preview_status.clone();

            recorder_pause.connect_clicked(move |_| {
                let session_ref = session.borrow();
                let Some(instance) = session_ref.as_ref() else {
                    return;
                };

                match instance.status() {
                    "recording" => {
                        instance.pause();
                        events_paused.store(true, std::sync::atomic::Ordering::Release);
                        pause_button.set_label("Resume");
                        status.set_text("Recording paused.");
                    }
                    "paused" => {
                        instance.resume();
                        events_paused.store(false, std::sync::atomic::Ordering::Release);
                        pause_button.set_label("Pause");
                        status.set_text("Recording resumed.");
                    }
                    _ => {}
                }
            });
        }

        {
            let capture = active_capture.clone();
            let start = preview_start.clone();
            let stop = preview_stop.clone();
            let status = preview_status.clone();
            let picture = preview_picture.clone();
            let toast = toasts.clone();

            preview_start.connect_clicked(move |_| {
                if capture.borrow().is_some() {
                    return;
                }

                let dialog = gtk::Dialog::builder()
                    .title("Choose an application to train")
                    .modal(true)
                    .default_width(480)
                    .build();

                dialog.add_button("Cancel", gtk::ResponseType::Cancel);
                dialog.add_button("Launch and preview", gtk::ResponseType::Accept);

                let content = gtk::Box::new(gtk::Orientation::Vertical, 10);
                content.set_margin_top(16);
                content.set_margin_bottom(16);
                content.set_margin_start(16);
                content.set_margin_end(16);

                let app_label = gtk::Label::new(Some("Choose an application"));
                app_label.set_xalign(0.0);
                content.append(&app_label);

                let app_dropdown = gtk::ComboBoxText::new();
                app_dropdown.set_hexpand(true);

                let mut apps = gio::AppInfo::all();
                apps.sort_by_key(|app| app.display_name().to_lowercase());

                for app in apps {
                    if !app.should_show() {
                        continue;
                    }

                    let Some(id) = app.id() else {
                        continue;
                    };

                    let name = app.display_name();
                    if !name.trim().is_empty() {
                        app_dropdown.append(Some(id.as_str()), &name);
                    }
                }

                app_dropdown.set_active(Some(0));
                content.append(&app_dropdown);

                let url_label = gtk::Label::new(Some(
                    "Website URL (optional)",
                ));
                url_label.set_xalign(0.0);
                content.append(&url_label);

                let url_entry = gtk::Entry::new();
                url_entry.set_placeholder_text(Some("https://example.com"));
                url_entry.set_input_purpose(gtk::InputPurpose::Url);
                content.append(&url_entry);

                let hint = gtk::Label::new(Some(
                    "Choose an application, or enter a website address to open in it. Poltergeist will then request screen-sharing permission.",
                ));
                hint.set_wrap(true);
                hint.set_xalign(0.0);
                hint.add_css_class("dim-label");
                content.append(&hint);

                dialog.content_area().append(&content);

                let capture = capture.clone();
                let start = start.clone();
                let stop = stop.clone();
                let status = status.clone();
                let picture = picture.clone();
                let toast = toast.clone();

                dialog.connect_response(move |dialog, response| {
                    if response != gtk::ResponseType::Accept {
                        dialog.close();
                        return;
                    }

                    let Some(application_id) = app_dropdown.active_id() else {
                        toast.add_toast(adw::Toast::new(
                            "Choose an installed application first.",
                        ));
                        return;
                    };

                    let Some(application) = gio::AppInfo::all()
                        .into_iter()
                        .find(|app| {
                            app.id().as_deref() == Some(application_id.as_str())
                        })
                    else {
                        toast.add_toast(adw::Toast::new(
                            "The selected application is no longer available.",
                        ));
                        return;
                    };

                    let address = url_entry.text().trim().to_string();

                    if !address.is_empty()
                        && !(address.starts_with("https://")
                            || address.starts_with("http://"))
                    {
                        toast.add_toast(adw::Toast::new(
                            "Enter a complete URL beginning with http:// or https://.",
                        ));
                        return;
                    }

                    let launch_result = if address.is_empty() {
                        application.launch(
                            &[],
                            None::<&gio::AppLaunchContext>,
                        )
                    } else {
                        application.launch_uris(
                            &[address.as_str()],
                            None::<&gio::AppLaunchContext>,
                        )
                    };

                    if let Err(error) = launch_result {
                        toast.add_toast(adw::Toast::new(
                            &format!("Could not launch application: {error}"),
                        ));
                        return;
                    }

                    dialog.close();

                    let windows =
                        poltergeist_backends::screen_capture::available_windows()
                            .unwrap_or_default();

                    if windows.is_empty() {
                        picture.set_paintable(gtk::gdk::Paintable::NONE);
                        status.set_text("Requesting desktop screen-sharing permission...");
                        start.set_sensitive(false);

                        match poltergeist_backends::start_display_capture() {
                            Ok(instance) => {
                                *capture.borrow_mut() = Some(instance);
                            }
                            Err(error) => {
                                start.set_sensitive(true);
                                toast.add_toast(adw::Toast::new(&format!(
                                    "Could not start screen capture: {error}"
                                )));
                                return;
                            }
                        }

                        stop.set_sensitive(true);
                        toast.add_toast(adw::Toast::new(
                            "Application launched. Choose a screen in the system sharing dialog.",
                        ));
                        return;
                    }

                    let window_dialog = gtk::Dialog::builder()
                        .title("Choose a window to train")
                        .modal(true)
                        .default_width(460)
                        .build();

                    window_dialog.add_button("Cancel", gtk::ResponseType::Cancel);
                    window_dialog.add_button("Start preview", gtk::ResponseType::Accept);

                    let window_content =
                        gtk::Box::new(gtk::Orientation::Vertical, 10);
                    window_content.set_margin_top(16);
                    window_content.set_margin_bottom(16);
                    window_content.set_margin_start(16);
                    window_content.set_margin_end(16);

                    let window_label =
                        gtk::Label::new(Some("Available application windows"));
                    window_label.set_xalign(0.0);
                    window_content.append(&window_label);

                    let windows = Rc::new(RefCell::new(windows));
                    let window_dropdown = gtk::ComboBoxText::new();
                    window_dropdown.set_hexpand(true);

                    for (index, window) in windows.borrow().iter().enumerate() {
                        let title = if let Some(app) = &window.app_name {
                            format!("{} — {}", app, window.title)
                        } else {
                            window.title.clone()
                        };

                        window_dropdown.append(Some(&index.to_string()), &title);
                    }

                    window_dropdown.set_active(Some(0));
                    window_content.append(&window_dropdown);

                    let refresh_windows = gtk::Button::with_label("Refresh windows");
                    {
                        let windows = windows.clone();
                        let dropdown = window_dropdown.clone();

                        refresh_windows.connect_clicked(move |_| {
                            match poltergeist_backends::screen_capture::available_windows() {
                                Ok(updated) => {
                                    dropdown.remove_all();

                                    for (index, window) in updated.iter().enumerate() {
                                        let title = if let Some(app) = &window.app_name {
                                            format!("{} — {}", app, window.title)
                                        } else {
                                            window.title.clone()
                                        };

                                        dropdown.append(
                                            Some(&index.to_string()),
                                            &title,
                                        );
                                    }

                                    dropdown.set_active(
                                        if updated.is_empty() { None } else { Some(0) },
                                    );

                                    let count = updated.len();
                                    *windows.borrow_mut() = updated;

                                    eprintln!(
                                        "Poltergeist: refreshed window list ({count} windows)"
                                    );
                                }
                                Err(error) => {
                                    eprintln!(
                                        "Poltergeist: window enumeration failed: {error}"
                                    );
                                }
                            }
                        });
                    }
                    window_content.append(&refresh_windows);

                    let window_hint = gtk::Label::new(Some(
                        "If the application window is not listed, cancel and use the desktop screen-sharing picker instead.",
                    ));
                    window_hint.set_wrap(true);
                    window_hint.set_xalign(0.0);
                    window_hint.add_css_class("dim-label");
                    window_content.append(&window_hint);

                    window_dialog.content_area().append(&window_content);

                    let capture = capture.clone();
                    let start = start.clone();
                    let stop = stop.clone();
                    let status = status.clone();
                    let picture = picture.clone();
                    let toast = toast.clone();

                    window_dialog.connect_response(move |window_dialog, response| {
                        if response != gtk::ResponseType::Accept {
                            window_dialog.close();
                            return;
                        }

                        let Some(index) = window_dropdown
                            .active_id()
                            .and_then(|value| value.parse::<usize>().ok())
                        else {
                            toast.add_toast(adw::Toast::new(
                                "Select an application window first.",
                            ));
                            return;
                        };

                        let selected_window = windows.borrow().get(index).cloned();
                        let Some(window) = selected_window else {
                            toast.add_toast(adw::Toast::new(
                                "The selected window is no longer available.",
                            ));
                            return;
                        };

                        picture.set_paintable(gtk::gdk::Paintable::NONE);
                        status.set_text(&format!(
                            "Starting preview: {}",
                            window.title
                        ));
                        start.set_sensitive(false);

                        match poltergeist_backends::start_window_capture(
                            window.id.clone(),
                        ) {
                            Ok(instance) => {
                                *capture.borrow_mut() = Some(instance);
                            }
                            Err(error) => {
                                start.set_sensitive(true);
                                toast.add_toast(adw::Toast::new(&format!(
                                    "Could not capture selected window: {error}"
                                )));
                                return;
                            }
                        }

                        stop.set_sensitive(true);
                        window_dialog.close();

                        toast.add_toast(adw::Toast::new(
                            "Starting capture of the selected application window.",
                        ));
                    });

                    window_dialog.present();
                });

                dialog.present();
            });
        }

        {
            let capture = active_capture.clone();
            let session = active_video_session.clone();
            let video_path = active_video_path.clone();
            let start = preview_start.clone();
            let stop = preview_stop.clone();
            let status = preview_status.clone();
            let picture = preview_picture.clone();
            let toast = toasts.clone();

            preview_stop.connect_clicked(move |_| {
                let mut final_status = "Screen preview stopped.".to_string();

                if let Some(mut instance) = session.borrow_mut().take() {
                    let path = video_path.borrow_mut().take();

                    match instance.stop() {
                        Ok(stats) => {
                            if let Some(path) = path {
                                final_status = format!("Recording saved: {}", path.display());

                                let message = format!(
                                    "Saved {} · {} frames · {} dropped",
                                    path.display(),
                                    stats.frames_written,
                                    stats.frames_dropped,
                                );

                                toast.add_toast(adw::Toast::new(&message));
                                eprintln!("Poltergeist: {message}");
                            }
                        }
                        Err(error) => {
                            final_status = format!("Video finalization failed: {error}");
                            toast.add_toast(adw::Toast::new(&final_status));
                        }
                    }
                }

                if let Some(mut instance) = capture.borrow_mut().take() {
                    instance.stop();
                }

                picture.set_paintable(gtk::gdk::Paintable::NONE);
                status.set_text(&final_status);
                start.set_sensitive(true);
                stop.set_sensitive(false);
            });
        }

        {
            let capture = active_capture.clone();
            let session = active_video_session.clone();
            let picture = preview_picture.clone();
            let status = preview_status.clone();
            let start = preview_start.clone();
            let stop = preview_stop.clone();
            let pause_button = recorder_pause.clone();
            let mouse = active_mouse.clone();
            let accessibility = active_accessibility.clone();
            let video_path = active_video_path.clone();
            let recorder_start = recorder_start.clone();
            let recorder_stop = recorder_stop.clone();
            let recorder_status = recorder_status.clone();
            let recorder_log = recorder_log.clone();
            let save_button = save_recording_button.clone();
            let toast = toasts.clone();
            let events_paused = recording_paused.clone();
            let cursor_layer = cursor_layer.clone();
            let cursor_frame_width = cursor_frame_width.clone();
            let cursor_frame_height = cursor_frame_height.clone();

            glib::timeout_add_local(Duration::from_millis(33), move || {
                let session_error = session
                    .borrow()
                    .as_ref()
                    .and_then(|instance| instance.error());

                let capture_error = capture
                    .borrow()
                    .as_ref()
                    .and_then(|instance| instance.capture_error());

                if let Some(error) = session_error.or(capture_error) {
                    let message = format!("Screen capture stopped: {error}");
                    status.set_text(&message);

                    if let Some(mut instance) = session.borrow_mut().take() {
                        let _ = instance.stop();
                    }
                    if let Some(mut instance) = capture.borrow_mut().take() {
                        instance.stop();
                    }
                    if let Some(mut instance) = mouse.borrow_mut().take() {
                        instance.stop();
                    }
                    if let Some(mut instance) = accessibility.borrow_mut().take() {
                        instance.stop();
                    }

                    video_path.borrow_mut().take();
                    events_paused.store(false, std::sync::atomic::Ordering::Release);

                    picture.set_paintable(gtk::gdk::Paintable::NONE);
                    start.set_sensitive(true);
                    stop.set_sensitive(false);
                    pause_button.set_sensitive(false);
                    pause_button.set_label("Pause");
                    recorder_start.set_sensitive(true);
                    recorder_stop.set_sensitive(false);
                    recorder_status.set_text("Recorder stopped · capture failed");
                    recorder_log.set_text(&message);
                    save_button.set_sensitive(true);
                    toast.add_toast(adw::Toast::new(&message));
                    return glib::ControlFlow::Continue;
                }

                let frame = session
                    .borrow()
                    .as_ref()
                    .and_then(|instance| instance.latest_frame())
                    .or_else(|| {
                        capture
                            .borrow()
                            .as_ref()
                            .and_then(|instance| instance.latest_frame())
                    });

                if let Some(frame_ref) = frame.as_ref() {
                    cursor_frame_width.set(frame_ref.width as i32);
                    cursor_frame_height.set(frame_ref.height as i32);
                    cursor_layer.queue_draw();

                    let bytes = glib::Bytes::from_owned(frame_ref.pixels.clone());
                    let texture = gtk::gdk::MemoryTexture::new(
                        frame_ref.width as i32,
                        frame_ref.height as i32,
                        gtk::gdk::MemoryFormat::B8g8r8a8,
                        &bytes,
                        frame_ref.stride,
                    );

                    picture.set_paintable(Some(&texture));
                }

                if let Some(instance) = session.borrow().as_ref() {
                    let stats = instance.stats();
                    let state = instance.status();
                    let dimensions = frame
                        .as_ref()
                        .map(|f| format!("{} × {}", f.width, f.height))
                        .unwrap_or_else(|| "Screen".to_string());

                    status.set_text(&format!(
                        "{} · {} · {} frames · {} dropped",
                        dimensions, state, stats.frames_written, stats.frames_dropped,
                    ));
                    pause_button.set_sensitive(state == "recording" || state == "paused");
                    pause_button.set_label(if state == "paused" { "Resume" } else { "Pause" });
                } else {
                    pause_button.set_sensitive(false);
                    pause_button.set_label("Pause");
                    if let Some(frame) = frame {
                        status
                            .set_text(
                                &format!("Live screen · {} × {}", frame.width, frame.height,),
                            );
                    }
                }

                glib::ControlFlow::Continue
            });
        }

        let (event_sender, event_receiver) = std::sync::mpsc::channel::<TrainingEvent>();
        let event_receiver = Rc::new(RefCell::new(event_receiver));
        let recorded_events: Rc<RefCell<Vec<TrainingEvent>>> = Rc::new(RefCell::new(Vec::new()));

        // Virtual pointer input is handled only by the preview overlay. It is
        // converted to relative desktop-pixel movements for workflow playback.
        {
            let motion = gtk::EventControllerMotion::new();
            let sender = event_sender.clone();
            let paused = recording_paused.clone();
            let start_button = recorder_start.clone();
            let layer = cursor_layer.clone();
            let x_state = cursor_x.clone();
            let y_state = cursor_y.clone();
            let visible = cursor_visible.clone();
            let frame_width = cursor_frame_width.clone();
            let frame_height = cursor_frame_height.clone();

            motion.connect_motion(move |_, x, y| {
                let width = layer.width() as f64;
                let height = layer.height() as f64;
                let source_width = frame_width.get().max(1) as f64;
                let source_height = frame_height.get().max(1) as f64;

                if width <= 0.0 || height <= 0.0 {
                    return;
                }

                // Match GTK's Contain fit so letterboxed margins are not
                // interpreted as coordinates on the captured screen.
                let scale = (width / source_width).min(height / source_height);
                if scale <= 0.0 {
                    return;
                }

                let image_width = source_width * scale;
                let image_height = source_height * scale;
                let offset_x = (width - image_width) / 2.0;
                let offset_y = (height - image_height) / 2.0;

                if x < offset_x
                    || y < offset_y
                    || x > offset_x + image_width
                    || y > offset_y + image_height
                {
                    return;
                }

                let screen_x = ((x - offset_x) / scale).round() as i32;
                let screen_y = ((y - offset_y) / scale).round() as i32;

                x_state.set(x);
                y_state.set(y);
                visible.set(true);
                layer.queue_draw();

                if !start_button.is_sensitive()
                    && !paused.load(std::sync::atomic::Ordering::Acquire)
                {
                    let _ = sender.send(TrainingEvent::VirtualMove {
                        x: (screen_x as f32 / source_width as f32).clamp(0.0, 1.0),
                        y: (screen_y as f32 / source_height as f32).clamp(0.0, 1.0),
                        observed_at: Instant::now(),
                    });
                }
            });

            motion.connect_leave({
                let visible = cursor_visible.clone();
                let layer = cursor_layer.clone();
                move |_| {
                    visible.set(false);
                    layer.queue_draw();
                }
            });

            cursor_layer.add_controller(motion);
        }

        {
            let click = gtk::GestureClick::new();
            click.set_button(1);

            let sender = event_sender.clone();
            let paused = recording_paused.clone();
            let start_button = recorder_start.clone();
            let layer = cursor_layer.clone();
            let x_state = cursor_x.clone();
            let y_state = cursor_y.clone();
            let visible = cursor_visible.clone();
            let frame_width = cursor_frame_width.clone();
            let frame_height = cursor_frame_height.clone();

            click.connect_pressed(move |_, _, x, y| {
                let width = layer.width() as f64;
                let height = layer.height() as f64;
                let source_width = frame_width.get().max(1) as f64;
                let source_height = frame_height.get().max(1) as f64;

                if width <= 0.0 || height <= 0.0 {
                    return;
                }

                let scale = (width / source_width).min(height / source_height);
                if scale <= 0.0 {
                    return;
                }

                let offset_x = (width - source_width * scale) / 2.0;
                let offset_y = (height - source_height * scale) / 2.0;

                if x < offset_x
                    || y < offset_y
                    || x > offset_x + source_width * scale
                    || y > offset_y + source_height * scale
                {
                    return;
                }

                x_state.set(x);
                y_state.set(y);
                visible.set(true);
                layer.queue_draw();

                if !start_button.is_sensitive()
                    && !paused.load(std::sync::atomic::Ordering::Acquire)
                {
                    let screen_x = ((x - offset_x) / scale).round() as i32;
                    let screen_y = ((y - offset_y) / scale).round() as i32;

                    let _ = sender.send(TrainingEvent::VirtualClick {
                        button: "left".into(),
                        x: (screen_x as f32 / source_width as f32).clamp(0.0, 1.0),
                        y: (screen_y as f32 / source_height as f32).clamp(0.0, 1.0),
                        observed_at: Instant::now(),
                    });
                }
            });

            cursor_layer.add_controller(click);
        }

        {
            let mouse = active_mouse.clone();
            let accessibility = active_accessibility.clone();
            let start_button = recorder_start.clone();
            let stop_button = recorder_stop.clone();
            let pause_button = recorder_pause.clone();
            let status = recorder_status.clone();
            let log = recorder_log.clone();
            let sender = event_sender.clone();
            let toast = toasts.clone();
            let events = recorded_events.clone();
            let save_button = save_recording_button.clone();
            let capture = active_capture.clone();
            let video_session = active_video_session.clone();
            let video_path = active_video_path.clone();
            let events_paused = recording_paused.clone();

            recorder_start.connect_clicked(move |_| {
                if mouse.borrow().is_some()
                    || accessibility.borrow().is_some()
                    || video_session.borrow().is_some()
                {
                    return;
                }

                if capture.borrow().is_none() {
                    toast.add_toast(adw::Toast::new(
                        "Start the screen preview before beginning a video recording.",
                    ));
                    return;
                }

                // Each recording starts a fresh sequence; never append stale events.
                events.borrow_mut().clear();
                events_paused.store(false, std::sync::atomic::Ordering::Release);
                save_button.set_sensitive(false);
                status.set_text("Starting recording...");
                log.set_text("Starting physical input and accessibility recording...");

                let mouse_sender = sender.clone();
                let mouse_paused = events_paused.clone();
                let mouse_callback = Arc::new(move |event| {
                    if !mouse_paused.load(std::sync::atomic::Ordering::Acquire) {
                        let _ = mouse_sender.send(TrainingEvent::Mouse(event, Instant::now()));
                    }
                });

                match MouseRecorder::start(mouse_callback) {
                    Ok(instance) => {
                        *mouse.borrow_mut() = Some(instance);
                    }
                    Err(error) => {
                        log.set_text("Mouse recorder could not start.");
                        toast.add_toast(adw::Toast::new(&format!(
                            "Could not start mouse recording: {error}"
                        )));
                        return;
                    }
                }

                // Transfer the authorized preview capture into the video session.
                let capture_instance = capture
                    .borrow_mut()
                    .take()
                    .expect("capture presence checked before starting recording");

                let videos_dir = std::env::var_os("XDG_VIDEOS_DIR")
                    .map(std::path::PathBuf::from)
                    .or_else(|| {
                        std::env::var_os("HOME")
                            .map(|home| std::path::PathBuf::from(home).join("Videos"))
                    })
                    .unwrap_or_else(|| std::env::temp_dir().join("Videos"));

                let timestamp = std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .unwrap_or_default()
                    .as_nanos();

                let output_path = videos_dir
                    .join("Poltergeist")
                    .join(format!("recording-{timestamp}.mp4"));

                let sink = match poltergeist_backends::Mp4FileSink::create(
                    &output_path,
                    30,
                ) {
                    Ok(sink) => Box::new(sink),
                    Err(error) => {
                        *capture.borrow_mut() = Some(capture_instance);
                        if let Some(mut instance) = mouse.borrow_mut().take() {
                            instance.stop();
                        }
                        toast.add_toast(adw::Toast::new(&format!(
                            "Could not create MP4 recording: {error}"
                        )));
                        return;
                    }
                };

                match poltergeist_backends::VideoRecordingSession::start(
                    capture_instance,
                    sink,
                ) {
                    Ok(session) => {
                        *video_session.borrow_mut() = Some(session);
                        *video_path.borrow_mut() = Some(output_path.clone());
                        toast.add_toast(adw::Toast::new(&format!(
                            "Video recording started: {}",
                            output_path.display()
                        )));
                    }
                    Err(error) => {
                        if let Some(mut instance) = mouse.borrow_mut().take() {
                            instance.stop();
                        }
                        toast.add_toast(adw::Toast::new(&format!(
                            "Could not start video recording: {error}. Restart the preview and try again."
                        )));
                        return;
                    }
                }

                let accessibility_sender = sender.clone();
                let accessibility_paused = events_paused.clone();

                match AccessibilityRecorder::start(move |event| {
                    if !accessibility_paused.load(std::sync::atomic::Ordering::Acquire) {
                        let _ = accessibility_sender
                            .send(TrainingEvent::Accessibility(event, Instant::now()));
                    }
                }) {
                    Ok(instance) => {
                        *accessibility.borrow_mut() = Some(instance);
                        start_button.set_sensitive(false);
                        stop_button.set_sensitive(true);
                        pause_button.set_sensitive(true);
                        pause_button.set_label("Pause");
                        save_button.set_sensitive(false);
                        status.set_text("Recording · 0 interactions");
                        log.set_text(
                            "Recording physical clicks and accessibility events...\n\
                             Perform your complete sequence: click, navigate back, \
                             open another control, and continue.",
                        );
                        toast.add_toast(adw::Toast::new("Visual workflow recording started."));
                    }
                    Err(error) => {
                        // Physical input recording remains usable without AT-SPI.
                        status.set_text("Recording · accessibility helper unavailable");
                        log.set_text(&format!(
                            "Recording mouse and keyboard actions.                              Accessibility assistance is unavailable: {error}"
                        ));
                        start_button.set_sensitive(false);
                        stop_button.set_sensitive(true);
                        pause_button.set_sensitive(true);
                        pause_button.set_label("Pause");
                        save_button.set_sensitive(false);
                        toast.add_toast(adw::Toast::new(
                            "Recording started. Accessibility assistance is unavailable."
                        ));
                    }
                }
            });
        }

        {
            let mouse = active_mouse.clone();
            let accessibility = active_accessibility.clone();
            let start_button = recorder_start.clone();
            let stop_button = recorder_stop.clone();
            let pause_button = recorder_pause.clone();
            let status = recorder_status.clone();
            let toast = toasts.clone();
            let save_button = save_recording_button.clone();
            let capture = active_capture.clone();
            let active_video_session = active_video_session.clone();
            let video_path = active_video_path.clone();
            let preview_picture = preview_picture.clone();
            let preview_status = preview_status.clone();
            let preview_start = preview_start.clone();
            let events_paused = recording_paused.clone();

            recorder_stop.connect_clicked(move |_| {
                events_paused.store(false, std::sync::atomic::Ordering::Release);

                if let Some(mut instance) = mouse.borrow_mut().take() {
                    instance.stop();
                }

                if let Some(mut instance) = accessibility.borrow_mut().take() {
                    instance.stop();
                }

                if let Some(mut instance) = capture.borrow_mut().take() {
                    instance.stop();
                }

                if let Some(mut instance) = active_video_session.borrow_mut().take() {
                    let path = video_path.borrow_mut().take();
                    match instance.stop() {
                        Ok(stats) => {
                            if let Some(path) = path {
                                toast.add_toast(adw::Toast::new(&format!(
                                    "Saved {} · {} frames · {} dropped",
                                    path.display(),
                                    stats.frames_written,
                                    stats.frames_dropped,
                                )));
                            }
                        }
                        Err(error) => {
                            toast.add_toast(adw::Toast::new(&format!(
                                "Video finalization failed: {error}"
                            )));
                        }
                    }
                }

                preview_picture.set_paintable(gtk::gdk::Paintable::NONE);
                preview_status.set_text("Preview stopped.");
                preview_start.set_sensitive(true);

                start_button.set_sensitive(true);
                stop_button.set_sensitive(false);
                pause_button.set_sensitive(false);
                pause_button.set_label("Pause");
                save_button.set_sensitive(true);
                status.set_text("Recorder stopped");
                toast.add_toast(adw::Toast::new("Visual workflow recording stopped."));
            });
        }

        {
            let events = recorded_events.clone();
            let selector = workflow_selector.clone();
            let store = ctl.store.clone();
            let toast = toasts.clone();

            save_recording_button.connect_clicked(move |_| {
                let Some(store) = store.as_ref() else {
                    toast.add_toast(adw::Toast::new("Local workflow storage is unavailable."));
                    return;
                };

                let Some(workflow_id) = selector.active_id() else {
                    toast.add_toast(adw::Toast::new(
                        "Select a workflow before saving the recording.",
                    ));
                    return;
                };

                // Save physical input actions using one shared monotonic clock.
                // Accessibility observations remain in the timeline, but are not
                // converted into synthetic clicks or text-entry actions.
                let recorded = events.borrow();
                let mut drafts: Vec<(Instant, String, serde_json::Value)> = Vec::new();

                for event in recorded.iter() {
                    match event {
                        TrainingEvent::VirtualMove { x, y, observed_at } => {
                            drafts.push((
                                *observed_at,
                                "move_cursor".into(),
                                serde_json::json!({"x": x, "y": y}),
                            ));
                            continue;
                        }
                        TrainingEvent::VirtualClick { button, x, y, observed_at } => {
                            if ["left", "right", "middle"].contains(&button.as_str()) {
                                drafts.push((
                                    *observed_at,
                                    "click".into(),
                                    serde_json::json!({
                                        "button": button,
                                        "x": x,
                                        "y": y
                                    }),
                                ));
                            }
                            continue;
                        }
                        _ => {}
                    }

                    let TrainingEvent::Mouse(mouse_event, observed_at) = event else {
                        continue;
                    };

                    match mouse_event {
                        RecordedMouseEvent::Move { dx, dy, .. } => {
                            if *dx != 0 || *dy != 0 {
                                drafts.push((
                                    *observed_at,
                                    "move_cursor_relative".into(),
                                    serde_json::json!({
                                        "dx": dx,
                                        "dy": dy
                                    }),
                                ));
                            }
                        }
                        RecordedMouseEvent::Click { button, .. } => {
                            if !["left", "right", "middle"].contains(&button.as_str()) {
                                continue;
                            }

                            drafts.push((
                                *observed_at,
                                "click".into(),
                                serde_json::json!({
                                    "button": button
                                }),
                            ));
                        }
                        RecordedMouseEvent::Scroll {
                            horizontal,
                            vertical,
                            ..
                        } => {
                            if *horizontal != 0 || *vertical != 0 {
                                drafts.push((
                                    *observed_at,
                                    "scroll".into(),
                                    serde_json::json!({
                                        "horizontal": horizontal,
                                        "vertical": vertical
                                    }),
                                ));
                            }
                        }
                        RecordedMouseEvent::Key { key, .. } => {
                            drafts.push((
                                *observed_at,
                                "key_tap".into(),
                                serde_json::json!({
                                    "key": key
                                }),
                            ));
                        }
                        RecordedMouseEvent::KeyCombo { keys, .. } => {
                            drafts.push((
                                *observed_at,
                                "key_combo".into(),
                                serde_json::json!({
                                    "keys": keys
                                }),
                            ));
                        }
                    }
                }

                // The event receiver can batch callbacks, so sort by their
                // actual observation time before creating workflow steps.
                drafts.sort_by_key(|(observed_at, _, _)| *observed_at);

                if drafts.is_empty() {
                    toast.add_toast(adw::Toast::new(
                        "No supported mouse, scroll or keyboard actions were recorded.",
                    ));
                    return;
                }

                let first_event_time = drafts[0].0;

                let existing = match store.list_workflow_steps(workflow_id.as_str()) {
                    Ok(steps) => steps,
                    Err(error) => {
                        toast.add_toast(adw::Toast::new(&format!(
                            "Could not load workflow steps: {error}"
                        )));
                        return;
                    }
                };

                let mut position = existing
                    .iter()
                    .map(|step| step.position)
                    .max()
                    .unwrap_or(-1)
                    + 1;

                let timestamp = std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .unwrap_or_default()
                    .as_nanos();

                let mut previous_elapsed = 0u64;
                let mut saved = 0usize;
                let mut failed = false;

                for (index, (observed_at, action_type, parameters)) in
                    drafts.iter().enumerate()
                {
                    let elapsed_ms = observed_at
                        .saturating_duration_since(first_event_time)
                        .as_millis()
                        .min(u64::MAX as u128) as u64;

                    // Store the time between successive recorded events as a
                    // workflow wait step. Large waits are supported by the engine.
                    let delay = elapsed_ms.saturating_sub(previous_elapsed);
                    if delay > 0 {
                        let wait_step = poltergeist_core::storage::WorkflowStep {
                            id: format!("recorded-{timestamp}-{index}-wait"),
                            workflow_id: workflow_id.to_string(),
                            position,
                            action_type: "wait".into(),
                            parameters_json: serde_json::json!({
                                "milliseconds": delay.min(i32::MAX as u64)
                            })
                            .to_string(),
                            created_at: timestamp.to_string(),
                        };

                        if let Err(error) = store.create_workflow_step(&wait_step) {
                            toast.add_toast(adw::Toast::new(&format!(
                                "Saved {saved} actions before an error: {error}"
                            )));
                            failed = true;
                            break;
                        }
                        position += 1;
                    }

                    let step = poltergeist_core::storage::WorkflowStep {
                        id: format!("recorded-{timestamp}-{index}-action"),
                        workflow_id: workflow_id.to_string(),
                        position,
                        action_type: action_type.clone(),
                        parameters_json: parameters.to_string(),
                        created_at: timestamp.to_string(),
                    };

                    match store.create_workflow_step(&step) {
                        Ok(()) => {
                            saved += 1;
                            position += 1;
                        }
                        Err(error) => {
                            toast.add_toast(adw::Toast::new(&format!(
                                "Saved {saved} actions before an error: {error}"
                            )));
                            failed = true;
                            break;
                        }
                    }

                    previous_elapsed = elapsed_ms;
                }

                if !failed {
                    toast.add_toast(adw::Toast::new(&format!(
                        "Saved {saved} recorded actions, including mouse, keyboard, scrolling and timing."
                    )));
                }
            });
        }

        {
            let receiver = event_receiver.clone();
            let recorded_events = recorded_events.clone();
            let status = recorder_status.clone();
            let log = recorder_log.clone();
            let mut lines: Vec<String> = Vec::new();
            let mut count: u64 = 0;

            glib::timeout_add_local(Duration::from_millis(50), move || {
                let mut changed = false;

                for event in receiver.borrow().try_iter() {
                    recorded_events.borrow_mut().push(event.clone());

                    let line = match event {
                        TrainingEvent::VirtualMove { .. } => {
                            continue;
                        }
                        TrainingEvent::VirtualClick { button, x, y, .. } => {
                            format!("PREVIEW CLICK · {button} · x {:.3} · y {:.3}", x, y)
                        }
                        TrainingEvent::Mouse(RecordedMouseEvent::Move { .. }, _) => {
                            // Movement is deliberately omitted from the interaction
                            // timeline so it cannot bury the actual button clicks.
                            continue;
                        }
                        TrainingEvent::Mouse(
                            RecordedMouseEvent::Click { button, elapsed_ms },
                            _,
                        ) => {
                            format!("PHYSICAL CLICK · {elapsed_ms} ms · {button} button")
                        }
                        TrainingEvent::Mouse(
                            RecordedMouseEvent::Scroll {
                                horizontal,
                                vertical,
                                elapsed_ms,
                            },
                            _,
                        ) => {
                            format!(
                                "SCROLL · {elapsed_ms} ms · horizontal {horizontal} · vertical {vertical}"
                            )
                        }
                        TrainingEvent::Mouse(RecordedMouseEvent::Key { key, elapsed_ms }, _) => {
                            format!("KEY PRESS · {elapsed_ms} ms · {key}")
                        }
                        TrainingEvent::Mouse(
                            RecordedMouseEvent::KeyCombo { keys, elapsed_ms },
                            _,
                        ) => {
                            format!("KEY SHORTCUT · {elapsed_ms} ms · {}", keys.join(" + "))
                        }
                        TrainingEvent::Accessibility(event, _) => {
                            let control_name = if event.name.trim().is_empty() {
                                "(unnamed control)"
                            } else {
                                event.name.as_str()
                            };

                            let bounds = event
                                .bounds
                                .map(|(x, y, width, height)| {
                                    format!(" · screen bounds ({x}, {y}, {width}, {height})")
                                })
                                .unwrap_or_default();

                            format!(
                                "CONTROL EVENT · {} · {} · {} · {} · {} · actions: {}{}",
                                event.application,
                                event.role,
                                control_name,
                                event.state,
                                if event.enabled { "enabled" } else { "disabled" },
                                if event.action_names.is_empty() {
                                    "none".to_string()
                                } else {
                                    event.action_names.join(", ")
                                },
                                bounds,
                            )
                        }
                    };

                    count += 1;
                    changed = true;
                    lines.push(format!("{count}. {line}"));

                    if lines.len() > 100 {
                        lines.remove(0);
                    }
                }

                if changed {
                    status.set_text(&format!("Recording · {count} interactions observed"));
                    log.set_text(&lines.join("\n"));
                }

                glib::ControlFlow::Continue
            });
        }
    }

    let launch_target_selector = gtk::ComboBoxText::new();
    launch_target_selector.set_hexpand(true);
    launch_target_selector.append(Some("none"), "Do not launch an application");
    launch_target_selector.set_active_id(Some("none"));

    let launch_target_label = gtk::Label::new(Some("Launch before running workflow"));
    launch_target_label.set_xalign(0.0);
    launch_target_label.add_css_class("heading");
    workflows_page.append(&launch_target_label);
    workflows_page.append(&launch_target_selector);

    let workflow_name = gtk::Entry::new();
    workflow_name.set_placeholder_text(Some("New workflow name"));
    workflow_name.set_hexpand(true);

    let workflow_description = gtk::Entry::new();
    workflow_description.set_placeholder_text(Some("Description (optional)"));
    workflow_description.set_hexpand(true);

    let create_workflow_button = gtk::Button::with_label("Create workflow");
    create_workflow_button.add_css_class("suggested-action");

    let create_row = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    create_row.append(&workflow_name);
    create_row.append(&create_workflow_button);
    workflows_page.append(&create_row);
    workflows_page.append(&workflow_description);
    workflows_page.append(&workflow_selector);

    let recording_instructions = gtk::Label::new(Some(
        "Create workflows by recording your actions above. No manual action descriptions are needed.",
    ));
    recording_instructions.set_xalign(0.0);
    recording_instructions.set_wrap(true);
    recording_instructions.add_css_class("dim-label");
    workflows_page.append(&recording_instructions);

    let repeat_count_label = gtk::Label::new(Some("Repeat count"));
    let repeat_count_spin = gtk::SpinButton::with_range(1.0, 1000.0, 1.0);
    repeat_count_spin.set_value(1.0);
    repeat_count_spin.set_numeric(true);

    let duration_label = gtk::Label::new(Some("Maximum minutes (0 = unlimited)"));
    let duration_spin = gtk::SpinButton::with_range(0.0, 1440.0, 1.0);
    duration_spin.set_value(0.0);
    duration_spin.set_numeric(true);

    let repeat_help = gtk::Label::new(Some(
        "The duration limit includes pauses. The current repetition always finishes before the next one is skipped.",
    ));
    repeat_help.set_xalign(0.0);
    repeat_help.set_wrap(true);
    repeat_help.add_css_class("dim-label");

    let run_workflow_button = gtk::Button::with_label("Run workflow");
    run_workflow_button.add_css_class("suggested-action");
    let workflow_pause_button = gtk::Button::with_label("Pause");
    let workflow_stop_button = gtk::Button::with_label("Stop workflow");

    let toggle_workflow_button = gtk::Button::with_label("Enable / Disable");
    let controls = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    controls.append(&repeat_count_label);
    controls.append(&repeat_count_spin);
    controls.append(&duration_label);
    controls.append(&duration_spin);
    controls.append(&run_workflow_button);
    controls.append(&workflow_pause_button);
    controls.append(&workflow_stop_button);
    controls.append(&toggle_workflow_button);
    workflows_page.append(&controls);
    workflows_page.append(&repeat_help);

    {
        let controller = Rc::clone(&ctl);
        workflow_pause_button.connect_clicked(move |_| {
            controller.toggle_pause();
        });
    }
    {
        let controller = Rc::clone(&ctl);
        workflow_stop_button.connect_clicked(move |_| {
            controller.stop();
        });
    }

    let workflow_progress_bar = gtk::ProgressBar::new();
    workflow_progress_bar.set_show_text(true);
    workflow_progress_bar.set_text(Some("Waiting for workflow"));
    workflow_progress_bar.set_hexpand(true);

    let workflow_progress_label = gtk::Label::new(Some("No workflow running."));
    workflow_progress_label.set_xalign(0.0);
    workflow_progress_label.set_wrap(true);
    workflow_progress_label.set_selectable(true);

    let workflow_action_label = gtk::Label::new(Some(""));
    workflow_action_label.set_xalign(0.0);
    workflow_action_label.set_wrap(true);
    workflow_action_label.add_css_class("dim-label");

    let progress_frame = gtk::Frame::new(Some("Live workflow progress"));
    let progress_box = gtk::Box::new(gtk::Orientation::Vertical, 6);
    progress_box.set_margin_top(8);
    progress_box.set_margin_bottom(8);
    progress_box.set_margin_start(8);
    progress_box.set_margin_end(8);
    progress_box.append(&workflow_progress_bar);
    progress_box.append(&workflow_progress_label);
    progress_box.append(&workflow_action_label);
    progress_frame.set_child(Some(&progress_box));
    workflows_page.append(&progress_frame);

    let workflow_steps_label = gtk::Label::new(Some("Select a workflow to see its steps."));
    workflow_steps_label.set_xalign(0.0);
    workflow_steps_label.set_yalign(0.0);
    workflow_steps_label.set_wrap(true);
    workflow_steps_label.set_selectable(true);

    let steps_frame = gtk::Frame::new(Some("Workflow steps"));
    steps_frame.set_child(Some(&workflow_steps_label));
    workflows_page.append(&steps_frame);

    let step_selector = gtk::ComboBoxText::new();
    step_selector.set_hexpand(true);
    let step_edit_controls = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    let step_up_button = gtk::Button::with_label("Move Up");
    let step_down_button = gtk::Button::with_label("Move Down");
    let step_delete_button = gtk::Button::with_label("Delete Step");
    step_delete_button.add_css_class("destructive-action");
    step_edit_controls.append(&step_selector);
    step_edit_controls.append(&step_up_button);
    step_edit_controls.append(&step_down_button);
    step_edit_controls.append(&step_delete_button);
    workflows_page.append(&step_edit_controls);

    let history_label = gtk::Label::new(Some("No execution history yet."));
    history_label.set_xalign(0.0);
    history_label.set_yalign(0.0);
    history_label.set_wrap(true);
    history_label.set_selectable(true);

    let history_frame = gtk::Frame::new(Some("Recent execution history"));
    history_frame.set_child(Some(&history_label));

    let refresh_history_button = gtk::Button::with_label("Refresh history");
    workflows_page.append(&refresh_history_button);
    workflows_page.append(&history_frame);

    {
        let progress = Arc::clone(&ctl.workflow_progress);
        let bar = workflow_progress_bar.clone();
        let summary = workflow_progress_label.clone();
        let action = workflow_action_label.clone();
        let pause_button = workflow_pause_button.clone();
        let stop_button = workflow_stop_button.clone();
        let controller = Rc::clone(&ctl);

        glib::timeout_add_local(Duration::from_millis(250), move || {
            let snapshot = progress.lock().unwrap_or_else(|e| e.into_inner()).clone();
            let total = snapshot.total_repetitions.max(1);
            let total_actions = snapshot.total_steps.saturating_mul(total as usize);
            let completed_actions = snapshot.steps_completed;
            let fraction = if total_actions == 0 {
                0.0
            } else {
                (completed_actions as f64 / total_actions as f64).clamp(0.0, 1.0)
            };
            bar.set_fraction(fraction);
            bar.set_text(Some(&format!("{:.0}%", fraction * 100.0)));

            let active = snapshot.status == "running" || snapshot.status == "starting";
            pause_button.set_sensitive(active);
            stop_button.set_sensitive(active);
            pause_button.set_label(if controller.is_paused() {
                "Resume"
            } else {
                "Pause"
            });

            if snapshot.status.is_empty() {
                summary.set_text("No workflow running.");
            } else {
                summary.set_text(&format!(
                    "{} · Repetitions {}/{} · Step {}/{} · {} completed · {:.1}s",
                    snapshot.status,
                    snapshot.repetitions_completed,
                    snapshot.total_repetitions,
                    snapshot.current_step,
                    snapshot.total_steps,
                    snapshot.steps_completed,
                    snapshot.elapsed_ms as f64 / 1000.0,
                ));
            }
            if let Some(error) = snapshot.error.as_deref() {
                let failed = snapshot.failed_action.as_deref().unwrap_or("Workflow");
                action.set_text(&format!("Failed action: {failed}\n{error}"));
            } else {
                action.set_text(&snapshot.current_action);
            }
            glib::ControlFlow::Continue
        });
    }

    let workflow_store = ctl.store.as_ref().cloned();

    if let Some(store) = workflow_store.as_ref() {
        match store.list_applications() {
            Ok(applications) => {
                for application in applications.into_iter().filter(|app| app.enabled) {
                    let target_id = format!("application:{}", application.id);
                    let label = format!("Application · {}", application.name);
                    launch_target_selector.append(Some(&target_id), &label);
                }
            }
            Err(error) => toasts.add_toast(adw::Toast::new(&format!(
                "Could not load applications: {error}"
            ))),
        }

        match store.list_website_targets(true) {
            Ok(targets) => {
                for target in targets {
                    if target.application_id.is_some() {
                        let target_id = format!("website:{}", target.id);
                        let label = format!("Website · {}", target.name);
                        launch_target_selector.append(Some(&target_id), &label);
                    }
                }
            }
            Err(error) => toasts.add_toast(adw::Toast::new(&format!(
                "Could not load websites: {error}"
            ))),
        }

        match store.list_workflows() {
            Ok(workflows) => {
                for workflow in workflows {
                    workflow_selector.append(Some(&workflow.id), &workflow.name);
                }
            }
            Err(error) => {
                toasts.add_toast(adw::Toast::new(&format!(
                    "Could not load workflows: {error}"
                )));
            }
        }

        if let Ok(records) = store.list_execution_records(15) {
            let mut lines = Vec::new();
            for record in records {
                lines.push(format!(
                    "{} · {} · {}",
                    record.started_at,
                    record.status,
                    record.workflow_id.as_deref().unwrap_or("deleted workflow")
                ));
            }
            if !lines.is_empty() {
                history_label.set_text(&lines.join("\n"));
            }
        }
    }

    {
        let store = workflow_store.clone();
        let name = workflow_name.clone();
        let description = workflow_description.clone();
        let selector = workflow_selector.clone();
        let toast = toasts.clone();

        create_workflow_button.connect_clicked(move |_| {
            let Some(store) = store.as_ref() else {
                toast.add_toast(adw::Toast::new("Local workflow storage is unavailable."));
                return;
            };

            let workflow_name = name.text().trim().to_string();
            if workflow_name.is_empty() {
                toast.add_toast(adw::Toast::new("Enter a workflow name first."));
                return;
            }

            let now = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_secs()
                .to_string();
            let id = format!("workflow-{}-{}", now, std::process::id());

            let workflow = poltergeist_core::storage::Workflow {
                id: id.clone(),
                name: workflow_name.clone(),
                description: description.text().to_string(),
                enabled: true,
                created_at: now.clone(),
                updated_at: now,
            };

            match store.create_workflow(&workflow) {
                Ok(()) => {
                    selector.append(Some(&id), &workflow_name);
                    selector.set_active_id(Some(&id));
                    name.set_text("");
                    description.set_text("");
                    toast.add_toast(adw::Toast::new("Workflow created."));
                }
                Err(error) => {
                    toast.add_toast(adw::Toast::new(&format!(
                        "Could not create workflow: {error}"
                    )));
                }
            }
        });
    }

    let refresh_steps: Rc<dyn Fn()> = {
        let store = workflow_store.clone();
        let selector = workflow_selector.clone();
        let label = workflow_steps_label.clone();
        let step_selector = step_selector.clone();

        Rc::new(move || {
            step_selector.remove_all();

            let Some(store) = store.as_ref() else {
                label.set_text("Local storage is unavailable.");
                return;
            };

            let Some(id) = selector.active_id() else {
                label.set_text("Select a workflow to see its steps.");
                return;
            };

            match store.list_workflow_steps(id.as_str()) {
                Ok(steps) if steps.is_empty() => {
                    label.set_text("This workflow has no steps yet.");
                }
                Ok(steps) => {
                    let mut lines = Vec::new();

                    for (index, step) in steps.iter().enumerate() {
                        let parameters =
                            serde_json::from_str::<serde_json::Value>(&step.parameters_json)
                                .unwrap_or_default();

                        let description = match step.action_type.as_str() {
                            "accessible_click" => format!(
                                "Click {} in {}",
                                parameters
                                    .get("name")
                                    .and_then(|v| v.as_str())
                                    .unwrap_or("control"),
                                parameters
                                    .get("application")
                                    .and_then(|v| v.as_str())
                                    .unwrap_or("application"),
                            ),
                            "click" => "Mouse click".to_string(),
                            "move_cursor" => "Move cursor".to_string(),
                            "move_cursor_relative" => "Relative mouse movement".to_string(),
                            "scroll" => "Scroll".to_string(),
                            "key_tap" => "Keyboard action".to_string(),
                            "wait" => "Wait".to_string(),
                            other => format!("Recorded action: {other}"),
                        };

                        lines.push(format!("{}. {}", index + 1, description));
                        step_selector.append(
                            Some(&step.id),
                            &format!("Step {} · {}", index + 1, description),
                        );
                    }

                    label.set_text(&lines.join("\\n"));
                    if step_selector.active_id().is_none() {
                        step_selector.set_active(Some(0));
                    }
                }
                Err(error) => label.set_text(&format!("Could not load steps: {error}")),
            }
        })
    };

    {
        let refresh = refresh_steps.clone();
        workflow_selector.connect_changed(move |_| refresh());
    }

    {
        let store = workflow_store.clone();
        let workflow_selector = workflow_selector.clone();
        let step_selector = step_selector.clone();
        let refresh = refresh_steps.clone();
        let toast = toasts.clone();

        step_up_button.connect_clicked(move |_| {
            let (Some(store), Some(workflow_id), Some(step_id)) = (
                store.as_ref(),
                workflow_selector.active_id(),
                step_selector.active_id(),
            ) else {
                toast.add_toast(adw::Toast::new("Select a workflow and a step first."));
                return;
            };

            let steps = match store.list_workflow_steps(workflow_id.as_str()) {
                Ok(steps) => steps,
                Err(error) => {
                    toast.add_toast(adw::Toast::new(&format!("Could not load steps: {error}")));
                    return;
                }
            };

            let Some(index) = steps.iter().position(|step| step.id == step_id.as_str()) else {
                toast.add_toast(adw::Toast::new("The selected step no longer exists."));
                return;
            };

            if index == 0 {
                toast.add_toast(adw::Toast::new("This step is already first."));
                return;
            }

            let mut ids: Vec<String> = steps.iter().map(|step| step.id.clone()).collect();
            ids.swap(index, index - 1);

            match store.reorder_workflow_steps(workflow_id.as_str(), &ids) {
                Ok(()) => {
                    refresh();
                    step_selector.set_active_id(Some(step_id.as_str()));
                    toast.add_toast(adw::Toast::new("Step moved up."));
                }
                Err(error) => {
                    toast.add_toast(adw::Toast::new(&format!("Could not move step: {error}")))
                }
            }
        });
    }

    {
        let store = workflow_store.clone();
        let workflow_selector = workflow_selector.clone();
        let step_selector = step_selector.clone();
        let refresh = refresh_steps.clone();
        let toast = toasts.clone();

        step_down_button.connect_clicked(move |_| {
            let (Some(store), Some(workflow_id), Some(step_id)) = (
                store.as_ref(),
                workflow_selector.active_id(),
                step_selector.active_id(),
            ) else {
                toast.add_toast(adw::Toast::new("Select a workflow and a step first."));
                return;
            };

            let steps = match store.list_workflow_steps(workflow_id.as_str()) {
                Ok(steps) => steps,
                Err(error) => {
                    toast.add_toast(adw::Toast::new(&format!("Could not load steps: {error}")));
                    return;
                }
            };

            let Some(index) = steps.iter().position(|step| step.id == step_id.as_str()) else {
                toast.add_toast(adw::Toast::new("The selected step no longer exists."));
                return;
            };

            if index + 1 >= steps.len() {
                toast.add_toast(adw::Toast::new("This step is already last."));
                return;
            }

            let mut ids: Vec<String> = steps.iter().map(|step| step.id.clone()).collect();
            ids.swap(index, index + 1);

            match store.reorder_workflow_steps(workflow_id.as_str(), &ids) {
                Ok(()) => {
                    refresh();
                    step_selector.set_active_id(Some(step_id.as_str()));
                    toast.add_toast(adw::Toast::new("Step moved down."));
                }
                Err(error) => {
                    toast.add_toast(adw::Toast::new(&format!("Could not move step: {error}")))
                }
            }
        });
    }

    {
        let store = workflow_store.clone();
        let workflow_selector = workflow_selector.clone();
        let step_selector = step_selector.clone();
        let refresh = refresh_steps.clone();
        let toast = toasts.clone();

        step_delete_button.connect_clicked(move |_| {
            let (Some(workflow_id), Some(step_id)) =
                (workflow_selector.active_id(), step_selector.active_id())
            else {
                toast.add_toast(adw::Toast::new("Select a workflow and a step first."));
                return;
            };

            let Some(store) = store.as_ref() else {
                toast.add_toast(adw::Toast::new("Local storage is unavailable."));
                return;
            };

            let selected_step = match store.list_workflow_steps(workflow_id.as_str()) {
                Ok(steps) => steps.into_iter().find(|step| step.id == step_id.as_str()),
                Err(error) => {
                    toast.add_toast(adw::Toast::new(&format!("Could not load steps: {error}")));
                    return;
                }
            };

            let Some(selected_step) = selected_step else {
                toast.add_toast(adw::Toast::new("The selected step no longer exists."));
                return;
            };

            let dialog = gtk::MessageDialog::new(
                None::<&gtk::Window>,
                gtk::DialogFlags::MODAL,
                gtk::MessageType::Warning,
                gtk::ButtonsType::YesNo,
                &format!(
                    "Delete step {} ({})? This cannot be undone.",
                    selected_step.position + 1,
                    selected_step.action_type
                ),
            );

            dialog.set_title(Some("Confirm step deletion"));

            let store = store.clone();
            let refresh = refresh.clone();
            let toast = toast.clone();
            let workflow_id = workflow_id.to_string();
            let step_id = step_id.to_string();

            dialog.connect_response(move |dialog, response| {
                dialog.close();

                if response != gtk::ResponseType::Yes {
                    return;
                }

                match store.delete_workflow_step_and_reindex(&workflow_id, &step_id) {
                    Ok(true) => {
                        refresh();
                        toast.add_toast(adw::Toast::new("Workflow step deleted."));
                    }
                    Ok(false) => {
                        toast.add_toast(adw::Toast::new("The step was already deleted."));
                        refresh();
                    }
                    Err(error) => {
                        toast.add_toast(adw::Toast::new(&format!("Could not delete step: {error}")))
                    }
                }
            });

            dialog.present();
        });
    }

    {
        let controller = ctl.clone();
        let selector = workflow_selector.clone();
        let target_selector = launch_target_selector.clone();
        let store = workflow_store.clone();
        let toast = toasts.clone();

        run_workflow_button.connect_clicked(move |_| {
            let Some(id) = selector.active_id() else {
                toast.add_toast(adw::Toast::new("Select a workflow first."));
                return;
            };

            let target = target_selector.active_id();
            if let Some(target) = target {
                if target != "none" {
                    let Some(store) = store.as_ref() else {
                        toast.add_toast(adw::Toast::new("Local storage is unavailable."));
                        return;
                    };

                    let launched = if let Some(app_id) = target.strip_prefix("application:") {
                        launch_saved_application(&controller, app_id, None, &toast)
                    } else if let Some(website_id) = target.strip_prefix("website:") {
                        match store.get_website_target(website_id) {
                            Ok(Some(website)) if website.enabled => {
                                match website.application_id.as_deref() {
                                    Some(app_id) => launch_saved_application(
                                        &controller,
                                        app_id,
                                        Some(&website.url),
                                        &toast,
                                    ),
                                    None => {
                                        toast.add_toast(adw::Toast::new(
                                            "Website has no saved browser.",
                                        ));
                                        false
                                    }
                                }
                            }
                            Ok(_) => {
                                toast.add_toast(adw::Toast::new("Website is missing or disabled."));
                                false
                            }
                            Err(error) => {
                                toast.add_toast(adw::Toast::new(&format!(
                                    "Could not load website: {error}"
                                )));
                                false
                            }
                        }
                    } else {
                        false
                    };

                    if !launched {
                        return;
                    }
                }
            }

            let repeat_count = repeat_count_spin.value_as_int().max(1) as u32;
            let duration_minutes = duration_spin.value_as_int().max(0) as u64;
            let max_duration_seconds = if duration_minutes == 0 {
                None
            } else {
                Some(duration_minutes.saturating_mul(60))
            };

            if let Some(message) =
                controller.start_workflow(id.as_str(), repeat_count, max_duration_seconds)
            {
                toast.add_toast(adw::Toast::new(&message));
            } else {
                toast.add_toast(adw::Toast::new("Workflow started."));
            }
        });
    }

    {
        let store = workflow_store.clone();
        let selector = workflow_selector.clone();
        let toast = toasts.clone();

        toggle_workflow_button.connect_clicked(move |_| {
            let Some(store) = store.as_ref() else {
                return;
            };
            let Some(id) = selector.active_id() else {
                toast.add_toast(adw::Toast::new("Select a workflow first."));
                return;
            };

            match store.get_workflow(id.as_str()) {
                Ok(Some(mut workflow)) => {
                    workflow.enabled = !workflow.enabled;
                    workflow.updated_at = std::time::SystemTime::now()
                        .duration_since(std::time::UNIX_EPOCH)
                        .unwrap_or_default()
                        .as_secs()
                        .to_string();

                    match store.update_workflow(&workflow) {
                        Ok(true) => toast.add_toast(adw::Toast::new(if workflow.enabled {
                            "Workflow enabled."
                        } else {
                            "Workflow disabled."
                        })),
                        Ok(false) => toast.add_toast(adw::Toast::new("Workflow no longer exists.")),
                        Err(error) => toast.add_toast(adw::Toast::new(&format!(
                            "Could not update workflow: {error}"
                        ))),
                    }
                }
                Ok(None) => toast.add_toast(adw::Toast::new("Workflow not found.")),
                Err(error) => toast.add_toast(adw::Toast::new(&format!(
                    "Could not load workflow: {error}"
                ))),
            }
        });
    }

    {
        let store = workflow_store.clone();
        let label = history_label.clone();
        let toast = toasts.clone();

        refresh_history_button.connect_clicked(move |_| {
            let Some(store) = store.as_ref() else {
                return;
            };

            match store.list_execution_records(15) {
                Ok(records) => {
                    let lines: Vec<String> = records
                        .iter()
                        .map(|record| {
                            format!(
                                "{} · {} · {}",
                                record.started_at,
                                record.status,
                                record.workflow_id.as_deref().unwrap_or("deleted workflow")
                            )
                        })
                        .collect();

                    let history_text = if lines.is_empty() {
                        "No execution history yet.".to_string()
                    } else {
                        lines.join("\n")
                    };
                    label.set_text(&history_text);
                }
                Err(error) => toast.add_toast(adw::Toast::new(&format!(
                    "Could not refresh history: {error}"
                ))),
            }
        });
    }

    let workflows_scroll = gtk::ScrolledWindow::new();
    workflows_scroll.set_child(Some(&workflows_page));
    workflows_scroll.set_policy(gtk::PolicyType::Never, gtk::PolicyType::Automatic);

    // -------------------------------------------------------------- NAVIGATION
    let stack = gtk::Stack::new();
    stack.set_hexpand(true);
    stack.set_vexpand(true);
    stack.add_titled(&home, Some("home"), "Home");
    stack.add_titled(&workflows_scroll, Some("workflows"), "Workflows");

    let applications_scroll = gtk::ScrolledWindow::new();
    applications_scroll.set_child(Some(&applications_page));
    applications_scroll.set_policy(gtk::PolicyType::Never, gtk::PolicyType::Automatic);
    stack.add_titled(&applications_scroll, Some("applications"), "Applications");

    let settings_scroll = gtk::ScrolledWindow::new();
    settings_scroll.set_child(Some(&settings_page));
    settings_scroll.set_policy(gtk::PolicyType::Never, gtk::PolicyType::Automatic);
    stack.add_titled(&settings_scroll, Some("settings"), "Settings");

    let diagnostics_scroll = gtk::ScrolledWindow::new();
    diagnostics_scroll.set_child(Some(&diagnostics));
    diagnostics_scroll.set_policy(gtk::PolicyType::Never, gtk::PolicyType::Automatic);
    stack.add_titled(&diagnostics_scroll, Some("diagnostics"), "Diagnostics");

    let sidebar = gtk::StackSidebar::new();
    sidebar.set_stack(&stack);
    sidebar.set_width_request(150);

    let content = gtk::Box::new(gtk::Orientation::Horizontal, 0);
    content.append(&sidebar);
    content.append(&gtk::Separator::new(gtk::Orientation::Vertical));
    content.append(&stack);

    // -------------------------------------------------------------- HEADER
    let header = adw::HeaderBar::new();
    header.set_title_widget(Some(&adw::WindowTitle::new(
        "Poltergeist",
        "offline · local only",
    )));

    let minimize_button = gtk::Button::with_label("Minimize");
    minimize_button.set_tooltip_text(Some("Minimize Poltergeist without stopping automation."));
    header.pack_end(&minimize_button);

    let maximize_button = gtk::Button::with_label("Maximize / Restore");
    maximize_button.set_tooltip_text(Some("Toggle between maximized and normal window size."));
    header.pack_end(&maximize_button);

    let toolbar = adw::ToolbarView::new();
    toolbar.add_top_bar(&header);
    toolbar.set_content(Some(&content));

    toasts.set_child(Some(&toolbar));
    if let Some(message) = ctl.storage_notice.as_deref() {
        toasts.add_toast(adw::Toast::new(message));
    }

    let window = adw::ApplicationWindow::builder()
        .application(app)
        .title("Poltergeist")
        .default_width(1180)
        .default_height(820)
        .content(&toasts)
        .build();
    window.set_resizable(true);
    gtk::Window::set_default_icon_name(APP_ID);

    {
        let w = window.clone();
        minimize_button.connect_clicked(move |_| {
            w.minimize();
        });
    }

    {
        let w = window.clone();
        maximize_button.connect_clicked(move |_| {
            if w.is_maximized() {
                w.unmaximize();
            } else {
                w.maximize();
            }
        });
    }

    // -------------------------------------------------------------- ACTIONS
    {
        let c = ctl.clone();
        let toasts = toasts.clone();
        start_button.connect_clicked(move |_| {
            if let Some(message) = c.start() {
                toasts.add_toast(adw::Toast::new(&message));
            }
        });
    }
    {
        let c = ctl.clone();
        pause_button.connect_clicked(move |_| c.toggle_pause());
    }
    {
        let c = ctl.clone();
        stop_button.connect_clicked(move |_| c.stop());
    }

    let fullscreen = gio::SimpleAction::new("fullscreen", None);
    {
        let w = window.clone();
        fullscreen.connect_activate(move |_, _| {
            w.set_fullscreened(!w.is_fullscreen());
        });
    }
    window.add_action(&fullscreen);
    app.set_accels_for_action("win.fullscreen", &["F11"]);

    // -------------------------------------------------------------- LIVE UPDATE
    {
        let (c, start, pause, stop, status, session, stats, diag_stats, log, sim) = (
            ctl.clone(),
            start_button.clone(),
            pause_button.clone(),
            stop_button.clone(),
            status.clone(),
            session_time.clone(),
            stats.clone(),
            diag_stats.clone(),
            log.clone(),
            sim_row.clone(),
        );

        glib::timeout_add_local(Duration::from_millis(250), move || {
            if let Some(message) = c.reap() {
                toasts.add_toast(adw::Toast::new(&message));
            }

            for sync in &syncers {
                sync();
            }

            if sim.is_active() != c.simulate.get() {
                sim.set_active(c.simulate.get());
            }

            let snapshot = c.shared.lock().unwrap_or_else(|e| e.into_inner());
            let running = snapshot.running;
            let paused = snapshot.paused;
            let manually_paused = snapshot.manually_paused;

            start.set_sensitive(!running);
            pause.set_sensitive(running);
            stop.set_sensitive(running);

            if !running {
                status.set_text("Stopped");
                session.set_text("00:00:00");
                pause.set_label("Pause");
                stats.set_text("Ready when you are");
            } else {
                let elapsed = snapshot
                    .started_at
                    .map(|instant| instant.elapsed().as_secs())
                    .unwrap_or(0);
                let hours = elapsed / 3600;
                let minutes = (elapsed % 3600) / 60;
                let seconds = elapsed % 60;
                session.set_text(&format!("{hours:02}:{minutes:02}:{seconds:02}"));

                if manually_paused {
                    status.set_text("Manually paused");
                } else if paused {
                    status.set_text("Automatically paused · waiting for inactivity");
                } else if c.simulate.get() {
                    status.set_text("Running · simulation");
                } else {
                    status.set_text("Running");
                }

                pause.set_label(if paused {
                    "Resume automation"
                } else {
                    "Pause automation"
                });
                stats.set_text(&format!(
                    "{} movements · {} automatic clicks",
                    snapshot.move_count, snapshot.click_count
                ));
            }

            diag_stats.set_text(&format!(
                "Movements: {}    Automatic clicks: {}",
                snapshot.move_count, snapshot.click_count
            ));

            log.set_text(
                &snapshot
                    .log
                    .iter()
                    .rev()
                    .take(12)
                    .cloned()
                    .collect::<Vec<_>>()
                    .join("\n"),
            );

            drop(snapshot);

            if let Some(t) = c.dirty_since.get() {
                if t.elapsed() > Duration::from_millis(600) {
                    c.save_now();
                }
            }

            glib::ControlFlow::Continue
        });
    }

    {
        let c = ctl.clone();
        window.connect_close_request(move |_| {
            c.stop();
            c.save_now();
            glib::Propagation::Proceed
        });
    }

    window.present();

    if start_minimized {
        window.minimize();
    }
}
