//! Non-invasive AT-SPI event recorder for Linux desktop applications.

use atspi::proxy::accessible::ObjectRefExt;
use atspi::proxy::proxy_ext::ProxyExt;
use atspi::{
    events::{object::StateChangedEvent, Event},
    AccessibilityConnection, CoordType, State,
};
use futures_lite::{future::block_on, StreamExt};
use std::{
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
    thread::{self, JoinHandle},
    time::Duration,
};

/// An observed accessibility state change.
#[derive(Clone, Debug)]
pub struct RecordedAccessibilityEvent {
    pub name: String,
    pub role: String,
    pub state: String,
    pub enabled: bool,
    pub bounds: Option<(i32, i32, i32, i32)>,
    pub application: String,
    pub object_path: String,
    pub action_names: Vec<String>,
}

type EventCallback = Arc<dyn Fn(RecordedAccessibilityEvent) + Send + Sync + 'static>;

/// Receives accessibility events without intercepting user input.
pub struct AccessibilityRecorder {
    stop: Arc<AtomicBool>,
    worker: Option<JoinHandle<()>>,
}

impl AccessibilityRecorder {
    pub fn start<F>(callback: F) -> Result<Self, String>
    where
        F: Fn(RecordedAccessibilityEvent) + Send + Sync + 'static,
    {
        let stop = Arc::new(AtomicBool::new(false));
        let worker_stop = Arc::clone(&stop);
        let callback: EventCallback = Arc::new(callback);

        let worker = thread::Builder::new()
            .name("poltergeist-atspi-recorder".into())
            .spawn(move || {
                let result = block_on(async move {
                    let connection = AccessibilityConnection::new()
                        .await
                        .map_err(|e| format!("AT-SPI connection failed: {e}"))?;

                    connection
                        .register_event::<StateChangedEvent>()
                        .await
                        .map_err(|e| format!("AT-SPI event registration failed: {e}"))?;

                    let mut events = connection.event_stream();

                    while !worker_stop.load(Ordering::Relaxed) {
                        let next = futures_lite::future::or(async { events.next().await }, async {
                            std::thread::sleep(Duration::from_millis(200));
                            None
                        })
                        .await;

                        let Some(Ok(event)) = next else {
                            continue;
                        };

                        let Event::Object(object_event) = event else {
                            continue;
                        };

                        let Ok(state_event) =
                            StateChangedEvent::try_from(Event::Object(object_event))
                        else {
                            continue;
                        };

                        // Only record meaningful interaction-related states.
                        if !matches!(
                            state_event.state,
                            State::Pressed | State::Focused | State::Selected
                        ) {
                            continue;
                        }

                        let object = &state_event.item;

                        let Ok(proxy) = object.as_accessible_proxy(connection.connection()).await
                        else {
                            continue;
                        };

                        let name = proxy.name().await.unwrap_or_default();
                        let role = proxy.get_role_name().await.unwrap_or_default();

                        let mut action_names = Vec::new();
                        if let Ok(mut interfaces) = proxy.proxies().await {
                            if let Ok(action) = interfaces.action() {
                                if let Ok(count) = action.nactions().await {
                                    for index in 0..count {
                                        if let Ok(action_name) = action.get_name(index).await {
                                            action_names.push(action_name);
                                        }
                                    }
                                }
                            }
                        }

                        let bounds = if let Ok(interfaces) = proxy.get_interfaces().await {
                            if interfaces.contains(atspi::Interface::Component) {
                                let component = atspi::proxy::component::ComponentProxy::builder(
                                    connection.connection(),
                                )
                                .destination(object.name.as_str())
                                .and_then(|b| b.path(object.path.as_str()))
                                .and_then(|b| Ok(b))
                                .ok();

                                if let Some(builder) = component {
                                    if let Ok(component) = builder.build().await {
                                        component.get_extents(CoordType::Screen).await.ok()
                                    } else {
                                        None
                                    }
                                } else {
                                    None
                                }
                            } else {
                                None
                            }
                        } else {
                            None
                        };

                        (callback)(RecordedAccessibilityEvent {
                            name,
                            role,
                            state: state_event.state.to_string(),
                            enabled: state_event.enabled,
                            bounds,
                            application: object.name.to_string(),
                            object_path: object.path.to_string(),
                            action_names,
                        });
                    }

                    Ok::<(), String>(())
                });

                if let Err(error) = result {
                    eprintln!("Poltergeist accessibility recorder: {error}");
                }
            })
            .map_err(|e| format!("Could not start accessibility recorder: {e}"))?;

        Ok(Self {
            stop,
            worker: Some(worker),
        })
    }

    pub fn stop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);

        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

impl Drop for AccessibilityRecorder {
    fn drop(&mut self) {
        self.stop();
    }
}
