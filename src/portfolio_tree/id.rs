//! Deterministic identities and fixed keys for the unified portfolio tree.

use uuid::Uuid;

/// Fixed namespace for owner-keyed portfolio tree UUIDv5 identities.
pub const PORTFOLIO_TREE_NAMESPACE: Uuid = Uuid::from_u128(0x0b0f3a9c_7e4d_4d2a_9c1b_5f8a6e3c2d41);

/// One of the three fixed ownership roots.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum RootKey {
    NevoFamily,
    Ariela,
    Nadav,
}

impl RootKey {
    /// Stable database key.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::NevoFamily => "nevo_family",
            Self::Ariela => "ariela",
            Self::Nadav => "nadav",
        }
    }

    /// Exact display name.
    pub const fn display_name(self) -> &'static str {
        match self {
            Self::NevoFamily => "Nevo Family",
            Self::Ariela => "Ariela",
            Self::Nadav => "Nadav",
        }
    }

    /// Stable ordering of roots in the tree response.
    pub const fn sort_order(self) -> i32 {
        match self {
            Self::NevoFamily => 0,
            Self::Ariela => 1,
            Self::Nadav => 2,
        }
    }

    /// All roots in response order.
    pub const fn all() -> [Self; 3] {
        [Self::NevoFamily, Self::Ariela, Self::Nadav]
    }

    /// Parse a stored key.
    pub fn parse(value: &str) -> Option<Self> {
        Self::all().into_iter().find(|key| key.as_str() == value)
    }
}

/// Starter portfolios seeded under the fixed roots.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum StarterKey {
    SavingsPension,
    BxWealth,
    RealEstate,
    Cash,
    Debts,
    Lian,
    SchwabLian,
    Lian529,
    LianIra,
    LianStep,
    Orian,
    SchwabOrian,
    Orian529,
    OrianStep,
    SchwabAriela,
    SchwabNadav,
}

impl StarterKey {
    /// Stable database key.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::SavingsPension => "savings_pension",
            Self::BxWealth => "bx_wealth",
            Self::RealEstate => "real_estate",
            Self::Cash => "cash",
            Self::Debts => "debts",
            Self::Lian => "lian",
            Self::SchwabLian => "schwab_lian",
            Self::Lian529 => "lian_529",
            Self::LianIra => "lian_ira",
            Self::LianStep => "lian_step",
            Self::Orian => "orian",
            Self::SchwabOrian => "schwab_orian",
            Self::Orian529 => "orian_529",
            Self::OrianStep => "orian_step",
            Self::SchwabAriela => "schwab_ariela",
            Self::SchwabNadav => "schwab_nadav",
        }
    }

    /// Exact display name.
    pub const fn display_name(self) -> &'static str {
        match self {
            Self::SavingsPension => "Savings & Pension",
            Self::BxWealth => "BX Wealth",
            Self::RealEstate => "Real Estate",
            Self::Cash => "Cash",
            Self::Debts => "Debts",
            Self::Lian => "Lian",
            Self::SchwabLian => "Schwab Lian",
            Self::Lian529 => "Lian 529",
            Self::LianIra => "Lian IRA",
            Self::LianStep => "Lian Step",
            Self::Orian => "Orian",
            Self::SchwabOrian => "Schwab Orian",
            Self::Orian529 => "Orian 529",
            Self::OrianStep => "Orian Step",
            Self::SchwabAriela => "Schwab Ariela",
            Self::SchwabNadav => "Schwab Nadav",
        }
    }

    /// Parent starter key when this starter is nested under another starter.
    pub const fn parent_starter(self) -> Option<Self> {
        match self {
            Self::SchwabLian | Self::Lian529 | Self::LianIra | Self::LianStep => Some(Self::Lian),
            Self::SchwabOrian | Self::Orian529 | Self::OrianStep => Some(Self::Orian),
            _ => None,
        }
    }

    /// Root under which this starter lives.
    pub const fn root(self) -> RootKey {
        match self {
            Self::SchwabAriela => RootKey::Ariela,
            Self::SchwabNadav => RootKey::Nadav,
            _ => RootKey::NevoFamily,
        }
    }

    /// Deterministic ordering among sibling starters.
    pub const fn sort_order(self) -> i32 {
        match self {
            Self::SavingsPension => 0,
            Self::BxWealth => 1,
            Self::RealEstate => 2,
            Self::Cash => 3,
            Self::Debts => 4,
            Self::Lian => 5,
            Self::SchwabLian => 0,
            Self::Lian529 => 1,
            Self::LianIra => 2,
            Self::LianStep => 3,
            Self::Orian => 6,
            Self::SchwabOrian => 0,
            Self::Orian529 => 1,
            Self::OrianStep => 2,
            Self::SchwabAriela => 0,
            Self::SchwabNadav => 1,
        }
    }

    /// Every seeded starter in a stable order.
    pub const fn all() -> [Self; 16] {
        [
            Self::SavingsPension,
            Self::BxWealth,
            Self::RealEstate,
            Self::Cash,
            Self::Debts,
            Self::Lian,
            Self::SchwabLian,
            Self::Lian529,
            Self::LianIra,
            Self::LianStep,
            Self::Orian,
            Self::SchwabOrian,
            Self::Orian529,
            Self::OrianStep,
            Self::SchwabAriela,
            Self::SchwabNadav,
        ]
    }

    /// Parse a stored key.
    pub fn parse(value: &str) -> Option<Self> {
        Self::all().into_iter().find(|key| key.as_str() == value)
    }
}

/// Deterministic UUID for a root owned by `owner_id`.
pub fn root_uuid(owner_id: &str, root: RootKey) -> Uuid {
    let natural = format!("{owner_id}:root:{}", root.as_str());
    Uuid::new_v5(&PORTFOLIO_TREE_NAMESPACE, natural.as_bytes())
}

/// Deterministic UUID for a starter owned by `owner_id`.
pub fn starter_uuid(owner_id: &str, starter: StarterKey) -> Uuid {
    let natural = format!("{owner_id}:starter:{}", starter.as_str());
    Uuid::new_v5(&PORTFOLIO_TREE_NAMESPACE, natural.as_bytes())
}
