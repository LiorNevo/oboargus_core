//! Skill catalog validation and body fingerprints.
//!
//! Skills are stored in the user's browser. The server only sees a metadata
//! catalog and, on demand, a single turn-scoped body. These helpers are shared
//! by the send route, the skill-load route, and the engine so every entry point
//! applies the same rules.

use sha2::{Digest, Sha256};

use crate::morpheus::error::{ErrorCode, MorpheusError};
use crate::morpheus::model::{AttachedSkill, SkillCatalogEntry};

/// Maximum skill-name characters.
pub const MAX_NAME_CHARS: usize = 64;
/// Maximum description characters.
pub const MAX_DESCRIPTION_CHARS: usize = 1_024;
/// Maximum body characters.
pub const MAX_BODY_CHARS: usize = 16_000;

/// Returns whether a name matches `^[a-z0-9]+(-[a-z0-9]+)*$`.
pub fn valid_name(name: &str) -> bool {
    if name.is_empty() || name.chars().count() > MAX_NAME_CHARS {
        return false;
    }
    name.split('-').all(|part| {
        !part.is_empty()
            && part
                .chars()
                .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit())
    })
}

/// Validates a skill name.
pub fn validate_name(name: &str) -> Result<(), MorpheusError> {
    if valid_name(name) {
        Ok(())
    } else {
        Err(MorpheusError::validation(
            "Skill names must be 1-64 lowercase letters or digits separated by hyphens.",
        ))
    }
}

/// Validates a catalog description.
pub fn validate_description(description: &str) -> Result<(), MorpheusError> {
    if description.trim().is_empty() || description.chars().count() > MAX_DESCRIPTION_CHARS {
        return Err(MorpheusError::validation(
            "Skill descriptions must be 1-1024 characters.",
        ));
    }
    Ok(())
}

/// Validates a skill body against the configured cap.
pub fn validate_body(body: &str, max_chars: usize) -> Result<(), MorpheusError> {
    if body.trim().is_empty() {
        return Err(MorpheusError::provider(
            ErrorCode::SkillUnavailable,
            "skill body is empty",
        ));
    }
    if body.chars().count() > max_chars {
        return Err(MorpheusError::provider(
            ErrorCode::SkillTooLarge,
            format!("skill body exceeds {max_chars} characters"),
        ));
    }
    Ok(())
}

/// Computes the `sha256:<hex>` fingerprint of a body.
pub fn fingerprint(body: &str) -> String {
    let digest = Sha256::digest(body.as_bytes());
    let mut value = String::with_capacity(7 + digest.len() * 2);
    value.push_str("sha256:");
    for byte in digest {
        use std::fmt::Write as _;
        let _ = write!(value, "{byte:02x}");
    }
    value
}

/// Validates a fingerprint shape produced by the browser.
pub fn valid_fingerprint(value: &str) -> bool {
    value.len() == 71
        && value.starts_with("sha256:")
        && value[7..].chars().all(|c| c.is_ascii_hexdigit())
}

/// Validates and de-duplicates a turn catalog.
pub fn validate_catalog(
    entries: &[SkillCatalogEntry],
    max_entries: usize,
) -> Result<(), MorpheusError> {
    if entries.len() > max_entries {
        return Err(MorpheusError::provider(
            ErrorCode::SkillCatalogTooLarge,
            format!("skill catalog exceeds {max_entries} entries"),
        ));
    }
    let mut seen = std::collections::HashSet::new();
    for entry in entries {
        validate_name(&entry.name)?;
        validate_description(&entry.description)?;
        if entry.id.trim().is_empty() {
            return Err(MorpheusError::validation("Skill ids must not be empty."));
        }
        if !valid_fingerprint(&entry.fingerprint) {
            return Err(MorpheusError::validation(
                "Skill fingerprints must be sha256:<hex>.",
            ));
        }
        if !seen.insert(entry.name.as_str()) {
            return Err(MorpheusError::validation(
                "Skill names must be unique in one catalog.",
            ));
        }
    }
    Ok(())
}

/// Validates explicitly attached skills, including duplicate names.
pub fn validate_attached(
    entries: &[AttachedSkill],
    max_entries: usize,
) -> Result<(), MorpheusError> {
    if entries.len() > max_entries {
        return Err(MorpheusError::provider(
            ErrorCode::SkillCatalogTooLarge,
            format!("attached skills exceed {max_entries} entries"),
        ));
    }
    let mut seen = std::collections::HashSet::new();
    for entry in entries {
        validate_name(&entry.name)?;
        if entry.id.trim().is_empty() {
            return Err(MorpheusError::validation("Skill ids must not be empty."));
        }
        if !valid_fingerprint(&entry.fingerprint) {
            return Err(MorpheusError::validation(
                "Skill fingerprints must be sha256:<hex>.",
            ));
        }
        if !seen.insert(entry.name.as_str()) {
            return Err(MorpheusError::validation(
                "Attached skill names must be unique.",
            ));
        }
    }
    Ok(())
}

/// Verifies a provided body matches the expected fingerprint.
pub fn verify_body(body: &str, expected: &str) -> Result<(), MorpheusError> {
    if fingerprint(body) == expected {
        Ok(())
    } else {
        Err(MorpheusError::provider(
            ErrorCode::SkillChanged,
            "skill body fingerprint mismatch",
        ))
    }
}

/// Renders the enabled-skill catalog for the system prompt.
pub fn catalog_prompt(entries: &[crate::morpheus::model::TurnSkillRecord]) -> String {
    if entries.is_empty() {
        return String::new();
    }
    let mut text = String::from(
        "<available-skills>\nLoad a skill body only when it applies to the request by calling skill__load with its exact name.\n",
    );
    for entry in entries {
        text.push_str(&format!("- {}: {}\n", entry.skill_name, entry.description));
    }
    text.push_str("</available-skills>");
    text
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_are_lowercase_hyphenated() {
        assert!(valid_name("market-review"));
        assert!(valid_name("a1"));
        assert!(!valid_name("Upper"));
        assert!(!valid_name("two--hyphens"));
        assert!(!valid_name("-leading"));
        assert!(!valid_name("trailing-"));
        assert!(!valid_name(&"a".repeat(65)));
    }

    #[test]
    fn fingerprint_is_stable_and_prefixed() {
        let first = fingerprint("hello");
        assert_eq!(first, fingerprint("hello"));
        assert!(valid_fingerprint(&first));
        assert_ne!(first, fingerprint("hello!"));
    }

    #[test]
    fn catalog_rejects_duplicates_and_bad_fingerprints() {
        let entry = SkillCatalogEntry {
            id: "one".to_string(),
            name: "market-review".to_string(),
            description: "Review markets".to_string(),
            fingerprint: fingerprint("body"),
        };
        assert!(validate_catalog(std::slice::from_ref(&entry), 10).is_ok());
        assert!(validate_catalog(&[entry.clone(), entry.clone()], 10).is_err());
        let mut broken = entry;
        broken.fingerprint = "nope".to_string();
        assert!(validate_catalog(&[broken], 10).is_err());
    }

    #[test]
    fn body_verification_reports_a_change() {
        let body = "original";
        assert!(verify_body(body, &fingerprint(body)).is_ok());
        assert!(verify_body("changed", &fingerprint(body)).is_err());
    }

    #[test]
    fn descriptions_and_bodies_enforce_limits() {
        assert!(validate_description("").is_err());
        assert!(validate_description(&"a".repeat(MAX_DESCRIPTION_CHARS + 1)).is_err());
        assert!(validate_description("Review markets").is_ok());
        assert!(validate_body("   ", 10).is_err());
        assert!(validate_body("too long", 3).is_err());
        assert!(validate_body("ok", 2).is_ok());
    }

    #[test]
    fn catalog_and_attached_validation_cover_all_failures() {
        let entry = SkillCatalogEntry {
            id: "one".to_string(),
            name: "market-review".to_string(),
            description: "Review markets".to_string(),
            fingerprint: fingerprint("body"),
        };
        assert!(validate_catalog(std::slice::from_ref(&entry), 0).is_err());
        let mut missing_id = entry.clone();
        missing_id.id = " ".to_string();
        assert!(validate_catalog(&[missing_id], 10).is_err());
        let mut bad_name = entry.clone();
        bad_name.name = "Bad Name".to_string();
        assert!(validate_catalog(&[bad_name], 10).is_err());

        let attached = AttachedSkill {
            id: "one".to_string(),
            name: "market-review".to_string(),
            fingerprint: fingerprint("body"),
            body: "body".to_string(),
        };
        assert!(validate_attached(std::slice::from_ref(&attached), 0).is_err());
        let mut missing_id = attached.clone();
        missing_id.id = " ".to_string();
        assert!(validate_attached(&[missing_id], 10).is_err());
        let mut bad_fingerprint = attached.clone();
        bad_fingerprint.fingerprint = "nope".to_string();
        assert!(validate_attached(&[bad_fingerprint], 10).is_err());
        assert!(validate_attached(&[attached.clone(), attached], 10).is_err());
    }

    #[test]
    fn catalog_prompt_renders_records() {
        assert_eq!(catalog_prompt(&[]), "");
        let record = crate::morpheus::model::TurnSkillRecord {
            id: uuid::Uuid::new_v4(),
            turn_id: uuid::Uuid::new_v4(),
            skill_name: "market-review".to_string(),
            description: "Review markets".to_string(),
            fingerprint: fingerprint("body"),
            attached: false,
            created_at: chrono::Utc::now(),
        };
        let prompt = catalog_prompt(&[record]);
        assert!(prompt.contains("<available-skills>"));
        assert!(prompt.contains("- market-review: Review markets"));
        assert!(prompt.ends_with("</available-skills>"));
    }
}
