//! Household member directory derived from the masked household profile.

use serde::{Deserialize, Serialize};
use serde_json::Value;

/// One selectable household member.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HouseholdMember {
    /// Stable key stored on member-attributed documents.
    pub key: String,
    /// Display name.
    pub name: String,
    /// `taxpayer`, `spouse`, or `dependent`.
    pub role: String,
    /// Optional relationship label (for example `daughter`).
    pub relationship: Option<String>,
}

fn value_text(value: Option<&Value>, fallback: &str) -> String {
    value
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|text| !text.is_empty())
        .unwrap_or(fallback)
        .to_string()
}

/// Build the member list from a household's masked `taxpayer_profile`.
pub fn household_members(profile: &Value) -> Vec<HouseholdMember> {
    let mut members = Vec::new();
    if let Some(taxpayers) = profile.get("taxpayers").and_then(Value::as_array) {
        for (index, member) in taxpayers.iter().enumerate() {
            let role = value_text(member.get("role"), "taxpayer").to_lowercase();
            let key = match role.as_str() {
                "taxpayer"
                    if !members
                        .iter()
                        .any(|member: &HouseholdMember| member.key == "taxpayer") =>
                {
                    "taxpayer".to_string()
                }
                "spouse"
                    if !members
                        .iter()
                        .any(|member: &HouseholdMember| member.key == "spouse") =>
                {
                    "spouse".to_string()
                }
                _ => format!("{role}:{index}"),
            };
            members.push(HouseholdMember {
                key,
                name: value_text(member.get("name"), "Taxpayer"),
                role,
                relationship: None,
            });
        }
    }
    if let Some(dependents) = profile.get("dependents").and_then(Value::as_array) {
        for (index, member) in dependents.iter().enumerate() {
            let relationship = member
                .get("relationship")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|text| !text.is_empty())
                .map(str::to_string);
            members.push(HouseholdMember {
                key: format!("dependent:{}", index + 1),
                name: value_text(member.get("name"), "Dependent"),
                role: "dependent".to_string(),
                relationship,
            });
        }
    }
    members
}

/// Find one member by key in a household's masked profile.
pub fn member_by_key(profile: &Value, key: &str) -> Option<HouseholdMember> {
    let key = key.trim();
    household_members(profile)
        .into_iter()
        .find(|member| member.key == key)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tax::model::masked_profile;

    #[test]
    fn derives_taxpayer_spouse_and_dependent_keys() {
        let members = household_members(&masked_profile());
        let keys: Vec<&str> = members.iter().map(|m| m.key.as_str()).collect();
        assert_eq!(
            keys,
            vec!["taxpayer", "spouse", "dependent:1", "dependent:2"]
        );
        assert_eq!(members[0].name, "Lior Nevo");
        assert_eq!(members[1].role, "spouse");
        assert_eq!(members[2].relationship.as_deref(), Some("daughter"));
        assert_eq!(
            member_by_key(&masked_profile(), " spouse ")
                .expect("spouse")
                .name,
            "Sarit Nevo"
        );
        assert!(member_by_key(&masked_profile(), "unknown").is_none());
    }

    #[test]
    fn handles_missing_profiles_and_unknown_taxpayer_roles() {
        assert!(household_members(&serde_json::json!({})).is_empty());
        let profile = serde_json::json!({
            "taxpayers": [{"role": "representative"}, {}],
            "dependents": [{}]
        });
        let members = household_members(&profile);
        assert_eq!(members[0].key, "representative:0");
        assert_eq!(members[0].name, "Taxpayer");
        assert_eq!(members[1].key, "taxpayer");
        assert_eq!(members[2].key, "dependent:1");
        assert_eq!(members[2].name, "Dependent");
        assert_eq!(members[2].relationship, None);
    }
}
