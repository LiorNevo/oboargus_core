//! Surface catalog, validation, and limits.
//!
//! The catalog is generated from `lx_client` profiles and embedded at build
//! time. Validation is closed over the catalog: a component or property the
//! catalog does not allow cannot reach the browser.

use std::collections::{BTreeMap, BTreeSet, HashSet};

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::morpheus::error::{ErrorCode, MorpheusError};

/// Embedded catalog generated from `lx_client` profiles.
pub const EMBEDDED_CATALOG: &str = include_str!("surfaces/catalog.json");

/// One component profile.
#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct SurfaceProfile {
    /// Component type.
    #[serde(rename = "type")]
    pub component_type: String,
    /// Profile version.
    pub version: i32,
    /// Human label.
    pub display_name: String,
    /// Model-facing description.
    pub description: String,
    /// Logical category.
    pub category: String,
    /// Agent-authorable props schema.
    pub agent_props: Value,
    /// Host-bound property names.
    pub host_props: Vec<String>,
    /// `none`, `single`, or `many`.
    pub children: String,
    /// Whether bindings are allowed.
    pub bindings: bool,
    /// Component-owned actions.
    pub native_actions: Vec<String>,
    /// Declared agent actions.
    pub agent_actions: Vec<String>,
    /// Side-effect class.
    pub side_effect: String,
    /// Resource class.
    pub resource: String,
    /// Adapters the component cannot work without.
    pub required_adapters: Vec<String>,
    /// Adapters that enable extra native behaviour.
    pub optional_adapters: Vec<String>,
    /// Read-only props/guard.
    pub read_only: Value,
    /// Whether the component is reserved.
    pub default_excluded: bool,
    /// Why it is reserved.
    pub exclusion_reason: Option<String>,
    /// Accessibility notes.
    pub accessibility_notes: String,
    /// Minimal valid props example.
    pub example: Value,
}

/// Catalog file shape.
#[derive(Debug, Clone, Deserialize)]
struct CatalogFile {
    version: String,
    fingerprint: String,
    components: BTreeMap<String, SurfaceProfile>,
}

/// Deployment-configurable surface bounds.
#[derive(Debug, Clone, Copy)]
pub struct SurfaceLimits {
    /// Surfaces per turn.
    pub max_per_turn: usize,
    /// Components per surface.
    pub max_components: usize,
    /// Nesting depth.
    pub max_depth: usize,
    /// Serialized data bytes.
    pub max_data_bytes: usize,
    /// Text property characters.
    pub max_text_chars: usize,
    /// Surface-level actions.
    pub max_actions: usize,
    /// Action context bytes.
    pub max_action_bytes: usize,
    /// Heavy components per surface.
    pub max_heavy: usize,
}

impl Default for SurfaceLimits {
    fn default() -> Self {
        Self {
            max_per_turn: 8,
            max_components: 80,
            max_depth: 8,
            max_data_bytes: 262_144,
            max_text_chars: 4_000,
            max_actions: 8,
            max_action_bytes: 8_192,
            max_heavy: 3,
        }
    }
}

/// A validated surface render request.
#[derive(Debug, Clone)]
pub struct ValidatedSurface {
    /// Optional anchor key.
    pub key: Option<String>,
    /// Displayed title.
    pub title: String,
    /// Validated flat component list.
    pub components: Value,
    /// Agent-authored data model.
    pub data: Value,
    /// Component count.
    pub component_count: i32,
    /// Serialized data size.
    pub data_bytes: i32,
}

/// Active surface catalog.
#[derive(Debug, Clone)]
pub struct SurfaceCatalog {
    version: String,
    fingerprint: String,
    profiles: BTreeMap<String, SurfaceProfile>,
    enabled: BTreeSet<String>,
    excluded: BTreeSet<String>,
    limits: SurfaceLimits,
}

impl SurfaceCatalog {
    /// Loads the embedded catalog and applies deployment filters.
    pub fn load(
        excluded_config: &str,
        adapters_config: &str,
        limits: SurfaceLimits,
    ) -> Result<Self, MorpheusError> {
        let file: CatalogFile = serde_json::from_str(EMBEDDED_CATALOG).map_err(|error| {
            MorpheusError::surface(
                ErrorCode::Infrastructure,
                format!("surface catalog parse: {error}"),
            )
        })?;
        let mut excluded = BTreeSet::new();
        let mut profiles = BTreeMap::new();
        for (name, profile) in file.components {
            if profile.default_excluded {
                excluded.insert(name.clone());
            }
            profiles.insert(name, profile);
        }
        let configured = parse_list(excluded_config);
        if !configured.is_empty() && !configured.iter().any(|value| value == "none") {
            for value in configured {
                excluded.insert(value);
            }
        }
        let adapters = parse_list(adapters_config);
        let all_adapters = adapters.is_empty() || adapters.iter().any(|value| value == "all");
        let adapter_set: BTreeSet<String> = adapters.into_iter().collect();
        let mut enabled = BTreeSet::new();
        for (name, profile) in &profiles {
            if excluded.contains(name) {
                continue;
            }
            let adapters_ok = all_adapters
                || profile
                    .required_adapters
                    .iter()
                    .all(|adapter| adapter_set.contains(adapter));
            if adapters_ok {
                enabled.insert(name.clone());
            }
        }
        Ok(Self {
            version: file.version,
            fingerprint: file.fingerprint,
            profiles,
            enabled,
            excluded,
            limits,
        })
    }

    /// Catalog version.
    pub fn version(&self) -> &str {
        &self.version
    }

    /// Catalog fingerprint.
    pub fn fingerprint(&self) -> &str {
        &self.fingerprint
    }

    /// Limits.
    pub fn limits(&self) -> SurfaceLimits {
        self.limits
    }

    /// Enabled profile names.
    pub fn enabled_types(&self) -> impl Iterator<Item = &String> {
        self.enabled.iter()
    }

    /// Enabled profile count.
    pub fn enabled_count(&self) -> usize {
        self.enabled.len()
    }

    /// Excluded profiles with a reason.
    pub fn excluded_profiles(&self) -> Vec<(&str, &str)> {
        self.excluded
            .iter()
            .filter_map(|name| {
                self.profiles.get(name).map(|profile| {
                    (
                        name.as_str(),
                        profile.exclusion_reason.as_deref().unwrap_or("deployment"),
                    )
                })
            })
            .collect()
    }

    /// Gets an enabled profile.
    pub fn profile(&self, name: &str) -> Option<&SurfaceProfile> {
        if self.enabled.contains(name) {
            self.profiles.get(name)
        } else {
            None
        }
    }

    /// Returns a compact prompt index.
    pub fn prompt_index(&self) -> String {
        let mut lines = Vec::new();
        for name in &self.enabled {
            if let Some(profile) = self.profiles.get(name) {
                lines.push(format!(
                    "- {} — {} ({}, {}, {})",
                    profile.component_type,
                    profile.description,
                    profile.category,
                    profile.side_effect,
                    profile.resource
                ));
            }
        }
        lines.join("\n")
    }

    /// Returns a JSON description for the model.
    pub fn describe(&self, name: &str) -> Result<Value, MorpheusError> {
        let profile = self.profile(name).ok_or_else(|| {
            MorpheusError::surface(
                if self.profiles.contains_key(name) {
                    ErrorCode::SurfaceUnsafe
                } else {
                    ErrorCode::InvalidSurface
                },
                format!("component is not enabled: {name}"),
            )
        })?;
        Ok(json!({
            "ok": true,
            "type": profile.component_type,
            "profile": {
                "display_name": profile.display_name,
                "description": profile.description,
                "category": profile.category,
                "agent_props": profile.agent_props,
                "children": profile.children,
                "agent_actions": profile.agent_actions,
                "native_actions": profile.native_actions,
                "side_effect": profile.side_effect,
                "resource": profile.resource,
                "required_adapters": profile.required_adapters,
                "optional_adapters": profile.optional_adapters,
                "example": profile.example,
            }
        }))
    }

    /// Validates a `ui.render_surface` argument object.
    pub fn validate_render(&self, arguments: &Value) -> Result<ValidatedSurface, MorpheusError> {
        let object = arguments.as_object().ok_or_else(|| {
            MorpheusError::surface(
                ErrorCode::InvalidSurface,
                "surface arguments must be an object",
            )
        })?;
        let updating = object
            .get("surface_id")
            .is_some_and(|value| !value.is_null());
        let key = match object.get("key").and_then(Value::as_str) {
            Some(value) if !value.is_empty() => {
                if value.chars().count() > 40
                    || !value
                        .chars()
                        .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
                {
                    return Err(MorpheusError::surface(
                        ErrorCode::InvalidSurface,
                        "key must be 1-40 lowercase letters, digits, or hyphens",
                    ));
                }
                Some(value.to_string())
            }
            _ if updating => None,
            _ => {
                return Err(MorpheusError::surface(
                    ErrorCode::InvalidSurface,
                    "key is required for a new surface",
                ));
            }
        };
        let title = object
            .get("title")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|value| !value.is_empty() && value.chars().count() <= 120)
            .ok_or_else(|| {
                MorpheusError::surface(ErrorCode::InvalidSurface, "title must be 1-120 characters")
            })?
            .to_string();
        let components = object
            .get("components")
            .and_then(Value::as_array)
            .ok_or_else(|| {
                MorpheusError::surface(ErrorCode::InvalidSurface, "components must be an array")
            })?;
        if components.is_empty() || components.len() > self.limits.max_components {
            return Err(MorpheusError::surface(
                ErrorCode::SurfaceTooLarge,
                format!(
                    "components must contain 1-{} entries",
                    self.limits.max_components
                ),
            ));
        }
        let data = object.get("data").cloned().unwrap_or_else(|| json!({}));
        if !data.is_object() {
            return Err(MorpheusError::surface(
                ErrorCode::InvalidSurface,
                "data must be an object",
            ));
        }
        let data_bytes = serde_json::to_vec(&data)
            .map_err(|error| MorpheusError::surface(ErrorCode::InvalidSurface, error.to_string()))?
            .len();
        if data_bytes > self.limits.max_data_bytes {
            return Err(MorpheusError::surface(
                ErrorCode::SurfaceTooLarge,
                "surface data exceeds the configured limit",
            ));
        }
        check_value(
            &data,
            self.limits.max_text_chars,
            self.limits.max_data_bytes,
        )?;
        if let Some(actions) = object.get("actions").and_then(Value::as_array)
            && actions.len() > self.limits.max_actions
        {
            return Err(MorpheusError::surface(
                ErrorCode::SurfaceTooLarge,
                "too many surface actions",
            ));
        }
        let mut seen = HashSet::new();
        let mut children_by_id: BTreeMap<String, Vec<String>> = BTreeMap::new();
        let mut types_by_id: BTreeMap<String, String> = BTreeMap::new();
        let mut heavy = 0_usize;
        for component in components {
            let entry = component.as_object().ok_or_else(|| {
                MorpheusError::surface(ErrorCode::InvalidSurface, "component must be an object")
            })?;
            let id = entry
                .get("id")
                .and_then(Value::as_str)
                .filter(|value| !value.is_empty() && value.chars().count() <= 40)
                .ok_or_else(|| {
                    MorpheusError::surface(
                        ErrorCode::InvalidSurface,
                        "component id must be 1-40 characters",
                    )
                })?;
            if !seen.insert(id.to_string()) {
                return Err(MorpheusError::surface(
                    ErrorCode::InvalidSurface,
                    format!("duplicate component id: {id}"),
                ));
            }
            let component_type = entry.get("type").and_then(Value::as_str).ok_or_else(|| {
                MorpheusError::surface(ErrorCode::InvalidSurface, "component type is required")
            })?;
            let profile = self.profile(component_type).ok_or_else(|| {
                MorpheusError::surface(
                    if self.profiles.contains_key(component_type) {
                        ErrorCode::SurfaceUnsafe
                    } else {
                        ErrorCode::InvalidSurface
                    },
                    format!("component is not enabled: {component_type}"),
                )
            })?;
            let props = entry.get("props").and_then(Value::as_object);
            if let Some(props) = props {
                if props.len() > 200 {
                    return Err(MorpheusError::surface(
                        ErrorCode::SurfaceTooLarge,
                        "component props exceed the configured limit",
                    ));
                }
                for key in props.keys() {
                    let lower = key.to_ascii_lowercase();
                    if profile.host_props.iter().any(|host| host == key)
                        || key.starts_with("on")
                        || key == "dangerouslySetInnerHTML"
                        || key == "__proto__"
                        || key == "prototype"
                        || key == "constructor"
                        || matches!(
                            lower.as_str(),
                            "autosave" | "autosubmit" | "autorun" | "autoconfirm" | "autoapprove"
                        )
                    {
                        return Err(MorpheusError::surface(
                            ErrorCode::SurfaceUnsafe,
                            format!("{component_type}.{key} is host-bound or unsafe"),
                        ));
                    }
                }
                if let Some(actions) = props.get("actions").and_then(Value::as_array)
                    && actions.len() > self.limits.max_actions
                {
                    return Err(MorpheusError::surface(
                        ErrorCode::SurfaceTooLarge,
                        "too many component actions",
                    ));
                }
                for value in props.values() {
                    check_value(
                        value,
                        self.limits.max_text_chars,
                        self.limits.max_data_bytes,
                    )?;
                }
            }
            if let Some(children) = entry.get("children") {
                let list = children.as_array().ok_or_else(|| {
                    MorpheusError::surface(
                        ErrorCode::InvalidSurface,
                        "children must be an array of ids",
                    )
                })?;
                if list.len() > self.limits.max_components {
                    return Err(MorpheusError::surface(
                        ErrorCode::SurfaceTooLarge,
                        "too many child references",
                    ));
                }
                let mut refs = Vec::new();
                for child in list {
                    let child = child.as_str().ok_or_else(|| {
                        MorpheusError::surface(
                            ErrorCode::InvalidSurface,
                            "child references must be strings",
                        )
                    })?;
                    refs.push(child.to_string());
                }
                children_by_id.insert(id.to_string(), refs);
            } else {
                children_by_id.insert(id.to_string(), Vec::new());
            }
            types_by_id.insert(id.to_string(), component_type.to_string());
            if profile.resource == "heavy" {
                heavy += 1;
            }
        }
        if !seen.contains("root") {
            return Err(MorpheusError::surface(
                ErrorCode::InvalidSurface,
                "root component is required",
            ));
        }
        if heavy > self.limits.max_heavy {
            return Err(MorpheusError::surface(
                ErrorCode::SurfaceTooLarge,
                "too many heavy components",
            ));
        }
        for (id, refs) in &children_by_id {
            for child in refs {
                if !seen.contains(child) {
                    return Err(MorpheusError::surface(
                        ErrorCode::InvalidSurface,
                        format!("{id} references missing child {child}"),
                    ));
                }
            }
        }
        let mut visiting = HashSet::new();
        let mut visited = HashSet::new();
        let depth = depth_check(
            "root",
            &children_by_id,
            &mut visiting,
            &mut visited,
            self.limits.max_depth,
        )?;
        if depth == 0 {
            return Err(MorpheusError::surface(
                ErrorCode::InvalidSurface,
                "surface graph is empty",
            ));
        }
        // Validate the top-level action declarations against their owning
        // component profiles.
        if let Some(actions) = object.get("actions").and_then(Value::as_array) {
            for action in actions {
                let entry = action.as_object().ok_or_else(|| {
                    MorpheusError::surface(ErrorCode::InvalidAction, "action must be an object")
                })?;
                let name = entry
                    .get("name")
                    .and_then(Value::as_str)
                    .unwrap_or_default();
                let component_id = entry
                    .get("componentId")
                    .and_then(Value::as_str)
                    .unwrap_or("root");
                let component_type = types_by_id.get(component_id).ok_or_else(|| {
                    MorpheusError::surface(
                        ErrorCode::InvalidAction,
                        format!("action targets missing component {component_id}"),
                    )
                })?;
                let profile = self.profile(component_type).ok_or_else(|| {
                    MorpheusError::surface(ErrorCode::InvalidAction, "component is not enabled")
                })?;
                if !profile
                    .agent_actions
                    .iter()
                    .any(|allowed| allowed == "*" || allowed == name)
                {
                    return Err(MorpheusError::surface(
                        ErrorCode::InvalidAction,
                        format!("{component_type} does not declare action {name}"),
                    ));
                }
            }
        }
        Ok(ValidatedSurface {
            key,
            title,
            components: Value::Array(components.clone()),
            data,
            component_count: components.len() as i32,
            data_bytes: data_bytes as i32,
        })
    }
}

fn parse_list(value: &str) -> Vec<String> {
    value
        .split(',')
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_string)
        .collect()
}

fn check_value(value: &Value, max_text: usize, max_bytes: usize) -> Result<(), MorpheusError> {
    match value {
        Value::String(text) => {
            if text.chars().count() > max_text {
                return Err(MorpheusError::surface(
                    ErrorCode::SurfaceTooLarge,
                    "surface text exceeds the configured limit",
                ));
            }
            if text
                .trim_start()
                .to_ascii_lowercase()
                .starts_with("javascript:")
            {
                return Err(MorpheusError::surface(
                    ErrorCode::SurfaceUnsafe,
                    "javascript URLs are not allowed",
                ));
            }
        }
        Value::Array(items) => {
            for item in items {
                check_value(item, max_text, max_bytes)?;
            }
        }
        Value::Object(map) => {
            if map.len() > 500 {
                return Err(MorpheusError::surface(
                    ErrorCode::SurfaceTooLarge,
                    "object property count exceeds the configured limit",
                ));
            }
            for (key, item) in map {
                if matches!(
                    key.as_str(),
                    "__proto__" | "prototype" | "constructor" | "dangerouslySetInnerHTML"
                ) {
                    return Err(MorpheusError::surface(
                        ErrorCode::SurfaceUnsafe,
                        "unsafe property key",
                    ));
                }
                check_value(item, max_text, max_bytes)?;
            }
        }
        _ => {}
    }
    let _ = max_bytes;
    Ok(())
}

fn depth_check(
    id: &str,
    children: &BTreeMap<String, Vec<String>>,
    visiting: &mut HashSet<String>,
    visited: &mut HashSet<String>,
    max_depth: usize,
) -> Result<usize, MorpheusError> {
    if visiting.contains(id) {
        return Err(MorpheusError::surface(
            ErrorCode::InvalidSurface,
            "component graph contains a cycle",
        ));
    }
    if visited.contains(id) {
        return Ok(1);
    }
    visiting.insert(id.to_string());
    let mut depth = 1;
    if let Some(refs) = children.get(id) {
        for child in refs {
            let child_depth = depth_check(child, children, visiting, visited, max_depth)?;
            depth = depth.max(child_depth + 1);
        }
    }
    visiting.remove(id);
    visited.insert(id.to_string());
    if depth > max_depth {
        return Err(MorpheusError::surface(
            ErrorCode::SurfaceTooLarge,
            "component nesting exceeds the configured depth",
        ));
    }
    Ok(depth)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn catalog() -> SurfaceCatalog {
        SurfaceCatalog::load("", "all", SurfaceLimits::default()).expect("catalog")
    }

    #[test]
    fn loads_the_embedded_catalog_and_excludes_reserved_components() {
        let catalog = catalog();
        assert!(catalog.enabled_count() > 30);
        assert!(catalog.profile("Table").is_some());
        assert!(catalog.profile("MorpheusChat").is_none());
        assert!(catalog.profile("ApprovalCard").is_none());
        assert!(!catalog.prompt_index().is_empty());
    }

    #[test]
    fn validates_a_table_surface_and_rejects_unsafe_props() {
        let catalog = catalog();
        let valid = json!({
            "key": "loads",
            "title": "Loads",
            "components": [
                {"id":"root","type":"SurfaceCard","props":{"title":"Loads"},"children":["t"]},
                {"id":"t","type":"Table","props":{"columns":[],"data":[]}}
            ],
            "data": {}
        });
        let surface = catalog.validate_render(&valid).expect("valid");
        assert_eq!(surface.component_count, 2);
        let bad = json!({
            "key": "x",
            "title": "X",
            "components": [{"id":"root","type":"Table","props":{"onChange":{}}}]
        });
        assert!(catalog.validate_render(&bad).is_err());
        let bad = json!({
            "key": "x",
            "title": "X",
            "components": [{"id":"root","type":"MorpheusChat","props":{}}]
        });
        assert!(catalog.validate_render(&bad).is_err());
    }

    #[test]
    fn rejects_cycles_and_missing_children() {
        let catalog = catalog();
        let cycle = json!({
            "key": "x",
            "title": "X",
            "components": [
                {"id":"root","type":"SurfaceCard","children":["a"]},
                {"id":"a","type":"SurfaceCard","children":["root"]}
            ]
        });
        assert!(catalog.validate_render(&cycle).is_err());
        let missing = json!({
            "key": "x",
            "title": "X",
            "components": [{"id":"root","type":"SurfaceCard","children":["nope"]}]
        });
        assert!(catalog.validate_render(&missing).is_err());
    }

    #[test]
    fn deployment_exclusions_and_adapter_filtering_apply() {
        let catalog =
            SurfaceCatalog::load("Table", "dashboardData", SurfaceLimits::default()).expect("cat");
        assert!(catalog.profile("Table").is_none());
        assert!(catalog.profile("FlowEditor").is_none());
        assert!(catalog.profile("Dashboard").is_some());
    }

    #[test]
    fn describe_returns_the_profile_and_actions() {
        let catalog = catalog();
        let described = catalog.describe("Table").expect("described");
        assert_eq!(described["type"], "Table");
        assert!(described["profile"]["agent_actions"].is_array());
    }
}
