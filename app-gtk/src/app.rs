use adw::prelude::*;
use gtk::{gio, glib};
#[cfg(target_os = "linux")]
use poltergeist_backends::ActivityMonitor;
use poltergeist_backends::{
    dry_run::{DryRunInput, DryRunPower},
    NativeInput, NativePower,
};
use poltergeist_core::{
    state::new_state, Button, Config, Engine, InputBackend, Mode, MovementStyle, Paths,
    PauseControl, PowerBackend, ScrollMode, SharedConfig, SharedState, Store,
};
use std::{
    cell::{Cell, RefCell},
    env, fs,
    path::PathBuf,
    rc::Rc,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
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
    store: Option<Store>,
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
            Ok(store) => (Some(store), None),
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
) {
    let Some(store) = ctl.store.as_ref() else {
        toast.add_toast(adw::Toast::new("Local storage is unavailable."));
        return;
    };

    let application = match store.get_application(application_id) {
        Ok(Some(app)) if app.enabled => app,
        Ok(_) => {
            toast.add_toast(adw::Toast::new("This application is not saved or enabled."));
            return;
        }
        Err(error) => {
            toast.add_toast(adw::Toast::new(&format!(
                "Could not load application: {error}"
            )));
            return;
        }
    };

    if url.is_some() && !is_browser_application(&application.id, &application.name) {
        toast.add_toast(adw::Toast::new(
            "The saved application is not recognized as a browser.",
        ));
        return;
    }

    let app_info = gio::AppInfo::all()
        .into_iter()
        .find(|info| info.id().as_deref() == Some(application_id));

    let Some(app_info) = app_info else {
        toast.add_toast(adw::Toast::new("This application is no longer installed."));
        return;
    };

    let launch_result = match url {
        Some(address) => app_info.launch_uris(&[address], None::<&gio::AppLaunchContext>),
        None => app_info.launch(&[], None::<&gio::AppLaunchContext>),
    };

    let (outcome, details) = match launch_result {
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
            "Launch request {outcome}, but history could not be saved: {error}"
        )));
    } else if outcome == "success" {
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

    // -------------------------------------------------------------- NAVIGATION
    let stack = gtk::Stack::new();
    stack.set_hexpand(true);
    stack.set_vexpand(true);
    stack.add_titled(&home, Some("home"), "Home");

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
        .default_width(840)
        .default_height(620)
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
