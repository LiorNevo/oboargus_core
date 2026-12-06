//! Deterministic identities and owner scope for BX Wealth rows.
//!
//! The final seed package is static, so every id is derived from a stable
//! natural key. Re-generating an approved dataset must produce the same ids
//! and therefore the same migration content.

use uuid::Uuid;

/// Fixed namespace for all BX Wealth UUIDv5 identities.
///
/// This value must never change: doing so would silently re-key every seeded
/// row and break migration reproducibility.
pub const BX_WEALTH_NAMESPACE: Uuid = Uuid::from_u128(0x6f1c2f5e_5c1a_4d5b_9f5d_8b0a7c4e2d10);

/// Stable owner sentinel for final seeded data.
///
/// The runtime resolves this sentinel to the configured primary owner. It is
/// not a real actor id and must never be used for staging rows.
pub const BX_WEALTH_OWNER_SENTINEL: &str = "bx-wealth-primary";

/// A deterministic BX Wealth identifier.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
#[serde(transparent)]
pub struct BxId(pub Uuid);

impl BxId {
    /// Build an id from a natural key.
    pub fn from_natural_key(natural_key: &str) -> Self {
        Self(deterministic_id(natural_key))
    }

    /// Return the underlying UUID.
    pub fn as_uuid(&self) -> Uuid {
        self.0
    }
}

impl From<Uuid> for BxId {
    fn from(value: Uuid) -> Self {
        Self(value)
    }
}

impl From<BxId> for Uuid {
    fn from(value: BxId) -> Self {
        value.0
    }
}

/// Normalize a natural key to lower-case, trimmed, whitespace-collapsed text.
pub fn normalize_natural_key(value: &str) -> String {
    value
        .chars()
        .filter(|character| !character.is_whitespace())
        .collect::<String>()
        .to_lowercase()
}

/// Derive a UUIDv5 from a stable natural key.
pub fn deterministic_id(natural_key: &str) -> Uuid {
    Uuid::new_v5(
        &BX_WEALTH_NAMESPACE,
        normalize_natural_key(natural_key).as_bytes(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn natural_keys_are_normalized() {
        assert_eq!(normalize_natural_key("  BREP   X "), "brepx");
    }

    #[test]
    fn ids_are_stable() {
        let first = deterministic_id("fund:brep x");
        let second = deterministic_id("  FUND: BREP   X ");
        assert_eq!(first, second);
        assert_eq!(BxId::from_natural_key("fund:brep x").as_uuid(), first);
    }
}
