//! Shared skill validation tests.

use obolargus_core::morpheus::model::{AttachedSkill, SkillCatalogEntry};
use obolargus_core::morpheus::skill::{
    MAX_BODY_CHARS, fingerprint, valid_fingerprint, validate_attached, validate_catalog,
    verify_body,
};

fn entry(name: &str) -> SkillCatalogEntry {
    SkillCatalogEntry {
        id: format!("id-{name}"),
        name: name.to_string(),
        description: "A test skill".to_string(),
        fingerprint: fingerprint("body"),
    }
}

#[test]
fn catalog_accepts_valid_unique_entries() {
    assert!(validate_catalog(&[entry("one"), entry("two")], 100).is_ok());
}

#[test]
fn catalog_rejects_bad_names_duplicates_and_oversize() {
    assert!(validate_catalog(&[entry("Bad")], 100).is_err());
    assert!(validate_catalog(&[entry("one"), entry("one")], 100).is_err());
    assert!(validate_catalog(&[entry("one")], 0).is_err());
}

#[test]
fn attached_skills_are_unique_and_fingerprinted() {
    let body = "Exact procedure.";
    let attached = AttachedSkill {
        id: "a".to_string(),
        name: "review".to_string(),
        fingerprint: fingerprint(body),
        body: body.to_string(),
    };
    assert!(validate_attached(std::slice::from_ref(&attached), 10).is_ok());
    assert!(validate_attached(&[attached.clone(), attached.clone()], 10).is_err());
    assert!(verify_body(body, &attached.fingerprint).is_ok());
    assert!(verify_body("changed", &attached.fingerprint).is_err());
}

#[test]
fn fingerprints_are_sha256_prefixed_and_bounded() {
    assert!(valid_fingerprint(&fingerprint("x")));
    assert!(!valid_fingerprint("sha256:not-hex"));
    assert_eq!(MAX_BODY_CHARS, 16_000);
}
