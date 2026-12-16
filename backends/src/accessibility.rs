//! Linux accessibility discovery and control inspection through AT-SPI.
//!
//! Discovery is read-only. Actions are invoked only when a caller explicitly
//! supplies an accessible object and an advertised action index.

use atspi::proxy::action::ActionProxy;
use atspi::proxy::component::ComponentProxy;
use atspi::proxy::proxy_ext::ProxyExt;
use atspi::{
    proxy::accessible::{AccessibleProxy, ObjectRefExt},
    AccessibilityConnection, CoordType, Interface, ObjectRef, State,
};
use futures_lite::future::block_on;
use std::collections::HashSet;

const REGISTRY_NAME: &str = "org.a11y.atspi.Registry";
const REGISTRY_ROOT: &str = "/org/a11y/atspi/accessible/root";
const MAX_TREE_DEPTH: usize = 12;
const MAX_TREE_NODES: usize = 1200;
const MAX_TEXT_CHARS: i32 = 2000;

/// A discovered application root on the accessibility bus.
#[derive(Clone, Debug)]
pub struct AccessibleApplication {
    /// Human-readable application name.
    pub name: String,
    /// The application's AT-SPI root object.
    pub root: ObjectRef,
    /// Accessible controls discovered below the root.
    pub controls: Vec<AccessibleNode>,
}

/// Information about one accessible control.
#[derive(Clone, Debug)]
pub struct AccessibleNode {
    /// Accessible object reference. Use this for a later explicit action.
    pub object: ObjectRef,
    /// Human-readable accessible name.
    pub name: String,
    /// Accessible role, such as button, text, frame or document.
    pub role: String,
    /// Depth below the application root.
    pub depth: usize,
    /// Screen coordinates: x, y, width, height.
    pub bounds: Option<(i32, i32, i32, i32)>,
    /// Text exposed by the Text interface, when available.
    pub text: Option<String>,
    /// Number of advertised actions, when available.
    pub action_count: Option<i32>,
    /// Whether this control currently has keyboard focus.
    pub focused: bool,
    /// Whether this control is currently selected.
    pub selected: bool,
    /// Whether this control exposes the EditableText interface.
    pub editable_text: bool,
    /// Names of actions advertised by this control.
    pub action_names: Vec<String>,
    /// Error returned when screen bounds could not be retrieved.
    pub bounds_error: Option<String>,
}

/// Discover application roots registered with AT-SPI.
///
/// Returns an empty list when the registry is available but has no
/// accessible applications. Returns an error if the accessibility bus
/// cannot be reached.
pub fn discover_accessible_applications() -> Result<Vec<AccessibleApplication>, String> {
    block_on(async {
        let connection = AccessibilityConnection::new()
            .await
            .map_err(|error| format!("Could not connect to the accessibility bus: {error}"))?;

        let registry = AccessibleProxy::builder(connection.connection())
            .destination(REGISTRY_NAME)
            .map_err(|error| format!("Invalid AT-SPI registry destination: {error}"))?
            .path(REGISTRY_ROOT)
            .map_err(|error| format!("Invalid AT-SPI registry path: {error}"))?
            .build()
            .await
            .map_err(|error| format!("Could not access the AT-SPI registry: {error}"))?;

        let roots = registry
            .get_children()
            .await
            .map_err(|error| format!("Could not enumerate accessible applications: {error}"))?;

        let mut applications = Vec::new();

        for root in roots {
            let Ok(proxy) = root.as_accessible_proxy(connection.connection()).await else {
                continue;
            };

            let name = proxy.name().await.unwrap_or_default();
            if name.trim().is_empty() {
                continue;
            }

            applications.push(AccessibleApplication {
                name,
                root,
                controls: Vec::new(),
            });
        }

        applications
            .sort_by(|left, right| left.name.to_lowercase().cmp(&right.name.to_lowercase()));

        Ok(applications)
    })
}

/// Inspect the accessible tree of a previously discovered application.
///
/// The application root reference must come from
/// `discover_accessible_applications`. The traversal is bounded to protect
/// against unusually large or cyclic accessibility trees.
pub fn inspect_accessible_application(
    application: &AccessibleApplication,
) -> Result<AccessibleApplication, String> {
    block_on(async {
        let connection = AccessibilityConnection::new()
            .await
            .map_err(|error| format!("Could not connect to the accessibility bus: {error}"))?;

        let mut result = AccessibleApplication {
            name: application.name.clone(),
            root: application.root.clone(),
            controls: Vec::new(),
        };

        let mut pending = vec![(application.root.clone(), 0usize)];
        let mut visited = HashSet::new();

        while let Some((object, depth)) = pending.pop() {
            if result.controls.len() >= MAX_TREE_NODES {
                break;
            }
            if depth > MAX_TREE_DEPTH {
                continue;
            }

            let identity = (object.name.to_string(), object.path.to_string());
            if !visited.insert(identity) {
                continue;
            }

            let Ok(proxy) = object.as_accessible_proxy(connection.connection()).await else {
                continue;
            };

            let name = proxy.name().await.unwrap_or_default();
            let role = proxy.get_role_name().await.unwrap_or_default();

            let state = proxy.get_state().await.ok();
            let focused = state.as_ref().is_some_and(|s| s.contains(State::Focused));
            let selected = state.as_ref().is_some_and(|s| s.contains(State::Selected));

            let mut bounds = None;
            let mut bounds_error = None;
            let mut text = None;
            let mut action_count = None;
            let mut action_names = Vec::new();
            let mut editable_text = false;

            if let Ok(advertised) = proxy.get_interfaces().await {
                editable_text = advertised.contains(Interface::EditableText);
                let has_component = advertised.contains(Interface::Component);
                let has_text = advertised.contains(Interface::Text);
                let has_action = advertised.contains(Interface::Action);

                if has_component {
                    let component_result = async {
                        ComponentProxy::builder(connection.connection())
                            .destination(object.name.as_str())?
                            .path(object.path.as_str())?
                            .build()
                            .await
                    }
                    .await;

                    match component_result {
                        Ok(component) => match component.get_extents(CoordType::Screen).await {
                            Ok(value) => bounds = Some(value),
                            Err(error) => bounds_error = Some(error.to_string()),
                        },
                        Err(error) => bounds_error = Some(error.to_string()),
                    }
                }

                if has_text {
                    let text_result = async {
                        atspi::proxy::text::TextProxy::builder(connection.connection())
                            .destination(object.name.as_str())?
                            .path(object.path.as_str())?
                            .build()
                            .await
                    }
                    .await;

                    if let Ok(text_proxy) = text_result {
                        if let Ok(character_count) = text_proxy.character_count().await {
                            if character_count > 0 {
                                let end = character_count.min(MAX_TEXT_CHARS);
                                text = text_proxy.get_text(0, end).await.ok();
                                if text.as_ref().is_some_and(|value| value.is_empty()) {
                                    text = None;
                                }
                            }
                        }
                    }
                }

                if has_action {
                    let action_result = async {
                        ActionProxy::builder(connection.connection())
                            .destination(object.name.as_str())?
                            .path(object.path.as_str())?
                            .build()
                            .await
                    }
                    .await;

                    if let Ok(action) = action_result {
                        action_count = action.nactions().await.ok();
                        if let Some(count) = action_count {
                            for index in 0..count {
                                if let Ok(name) = action.get_name(index).await {
                                    action_names.push(name);
                                }
                            }
                        }
                    }
                }
            }

            result.controls.push(AccessibleNode {
                object: object.clone(),
                name,
                role,
                depth,
                bounds,
                text,
                action_count,
                focused,
                selected,
                editable_text,
                action_names,
                bounds_error,
            });

            if depth < MAX_TREE_DEPTH {
                if let Ok(children) = proxy.get_children().await {
                    for child in children.into_iter().rev() {
                        pending.push((child, depth + 1));
                    }
                }
            }
        }

        Ok(result)
    })
}

/// Invoke one explicitly selected action advertised by an accessible object.
///
/// `action_index` is zero-based. The object must have been obtained from an
/// accessible tree inspection. A `false` result means the application
/// declined or could not perform the action.
pub fn invoke_accessible_action(object: &ObjectRef, action_index: i32) -> Result<bool, String> {
    if action_index < 0 {
        return Err("Action index cannot be negative.".into());
    }

    block_on(async {
        let connection = AccessibilityConnection::new()
            .await
            .map_err(|error| format!("Could not connect to the accessibility bus: {error}"))?;

        let proxy = object
            .as_accessible_proxy(connection.connection())
            .await
            .map_err(|error| format!("The accessible control is no longer available: {error}"))?;

        let mut interfaces = proxy
            .proxies()
            .await
            .map_err(|error| format!("Could not inspect the accessible control: {error}"))?;

        let action = interfaces.action().map_err(|error| {
            format!("This control does not expose an Action interface: {error}")
        })?;

        let count = action
            .nactions()
            .await
            .map_err(|error| format!("Could not read the control's action count: {error}"))?;

        if action_index >= count {
            return Err(format!(
                "Action index {action_index} is outside the available range 0..{count}."
            ));
        }

        action
            .do_action(action_index)
            .await
            .map_err(|error| format!("The accessibility action failed: {error}"))
    })
}

/// Resolve a control again at execution time and invoke its advertised action.
///
/// Matching is deliberately exact. If zero or multiple controls match, no
/// action is performed.
pub fn invoke_accessible_control(
    application_name: &str,
    role: &str,
    control_name: &str,
    action_name: &str,
) -> Result<(), String> {
    let applications = discover_accessible_applications()?;
    let mut matches = Vec::new();

    for application in applications {
        let display_match = application.name.eq_ignore_ascii_case(application_name);
        let bus_match = application
            .root
            .name
            .to_string()
            .eq_ignore_ascii_case(application_name);

        if !display_match && !bus_match {
            continue;
        }

        let inspected = inspect_accessible_application(&application)?;

        for control in inspected.controls {
            if control.role.eq_ignore_ascii_case(role) && control.name == control_name {
                for (index, advertised_action) in control.action_names.iter().enumerate() {
                    if advertised_action.eq_ignore_ascii_case(action_name) {
                        matches.push((control.object.clone(), index as i32));
                    }
                }
            }
        }
    }

    match matches.len() {
        0 => Err(format!(
            "Could not find {role} '{control_name}' with action '{action_name}' in '{application_name}'."
        )),
        1 => {
            let (object, index) = matches.remove(0);
            if invoke_accessible_action(&object, index)? {
                Ok(())
            } else {
                Err(format!(
                    "Application declined action '{action_name}' on '{control_name}'."
                ))
            }
        }
        count => Err(format!(
            "Found {count} matching controls named '{control_name}' in '{application_name}'; refusing an ambiguous action."
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn action_index_validation_rejects_negative_values() {
        let result = invoke_accessible_action(&ObjectRef::default(), -1);
        assert!(result.is_err());
        assert!(result.unwrap_err().contains("cannot be negative"));
    }

    #[test]
    fn traversal_limits_are_sensible() {
        assert!(MAX_TREE_DEPTH > 0);
        assert!(MAX_TREE_NODES >= 100);
        assert!(MAX_TEXT_CHARS > 0);
    }
}
