//! Verus-verified slices of the shared domain crate.
//!
//! The first slice covers the inclusive day walk used by range market-data
//! loads, where an off-by-one changes which dates are synced.

use vstd::prelude::*;

verus! {

/// Offsets `0..count`, one per inclusive day of a date range.
pub fn day_offsets(count: u64) -> (offsets: Vec<u64>)
    ensures
        offsets@.len() == count as int,
        forall|index: int| 0 <= index < offsets@.len() ==> offsets@[index] == index as u64,
{
    let mut offsets: Vec<u64> = Vec::new();
    let mut index: u64 = 0;
    while index < count
        invariant
            index <= count,
            offsets@.len() == index as int,
            forall|position: int|
                0 <= position < offsets@.len() ==> offsets@[position] == position as u64,
        decreases count - index,
    {
        offsets.push(index);
        index += 1;
    }
    offsets
}

/// Whether a holdings share in basis points is within `0..=100` and leaves a
/// non-negative realized share after the 20-point realized offset.
pub fn valid_share_basis_points(share_bp: u64) -> (valid: bool)
    ensures
        valid == (20 <= share_bp && share_bp <= 100),
{
    if share_bp < 20 {
        false
    } else {
        share_bp <= 100
    }
}

} // verus!

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn offsets_are_contiguous_and_cover_the_span() {
        assert_eq!(day_offsets(0), Vec::<u64>::new());
        assert_eq!(day_offsets(1), vec![0]);
        assert_eq!(day_offsets(4), vec![0, 1, 2, 3]);
    }

    #[test]
    fn allocation_share_bounds_hold() {
        assert!(!valid_share_basis_points(19));
        assert!(valid_share_basis_points(20));
        assert!(valid_share_basis_points(100));
        assert!(!valid_share_basis_points(101));
    }
}
