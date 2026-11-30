//! Surface catalog conformance tests (no database required).

use obolargus_core::morpheus::surfaces::{SurfaceCatalog, SurfaceLimits};
use serde_json::json;

fn catalog() -> SurfaceCatalog {
    SurfaceCatalog::load("", "all", SurfaceLimits::default()).expect("catalog")
}

#[test]
fn catalog_exposes_content_and_reserves_chat_and_approval() {
    let catalog = catalog();
    assert!(catalog.enabled_count() >= 40);
    assert!(catalog.profile("Table").is_some());
    assert!(catalog.profile("SchemaForm").is_some());
    assert!(catalog.profile("MorpheusChat").is_none());
    assert!(catalog.profile("ApprovalCard").is_none());
    let excluded = catalog.excluded_profiles();
    assert!(
        excluded
            .iter()
            .any(|(name, reason)| *name == "MorpheusChat" && *reason == "chat_recursion")
    );
    assert!(
        excluded
            .iter()
            .any(|(name, reason)| *name == "ApprovalCard" && *reason == "approval_impersonation")
    );
}

#[test]
fn render_validation_rejects_host_props_and_cycles() {
    let catalog = catalog();
    let host_prop = json!({
        "key": "x",
        "title": "X",
        "components": [
            {"id": "root", "type": "Table", "props": {"store": {}}}
        ]
    });
    assert!(catalog.validate_render(&host_prop).is_err());

    let cycle = json!({
        "key": "x",
        "title": "X",
        "components": [
            {"id": "root", "type": "SurfaceCard", "children": ["child"]},
            {"id": "child", "type": "SurfaceCard", "children": ["root"]}
        ]
    });
    assert!(catalog.validate_render(&cycle).is_err());
}

#[test]
fn render_validation_accepts_an_anchored_table() {
    let catalog = catalog();
    let surface = json!({
        "key": "loads",
        "title": "Loads",
        "components": [
            {"id": "root", "type": "SurfaceCard", "props": {"title": "Loads"}, "children": ["table"]},
            {"id": "table", "type": "Table", "props": {"columns": [], "data": []}}
        ],
        "data": {}
    });
    let validated = catalog.validate_render(&surface).expect("valid");
    assert_eq!(validated.title, "Loads");
    assert_eq!(validated.component_count, 2);
    assert_eq!(validated.key.as_deref(), Some("loads"));
}
