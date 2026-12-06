//! The per-field rules of the tighten-or-delay classification (spec §3.8, ADR-081). Each answers
//! one question: does the change from `old` to `new` loosen the engine? A change that loosens
//! nothing applies at once; any loosening waits `loosen_delay_ms`.

/// A limit whose higher value is looser (a cap, a maximum age, a tolerance).
#[must_use]
pub fn loosens_if_raised<T: PartialOrd>(old: T, new: T) -> bool {
    new > old
}

/// A limit whose lower value is looser (a minimum, a delay, a period).
#[must_use]
pub fn loosens_if_lowered<T: PartialOrd>(old: T, new: T) -> bool {
    new < old
}

/// A cap where 0 means no cap: 0 counts as `u128::MAX` on both sides, then higher is looser.
#[must_use]
pub fn loosens_if_raised_zero_inf(old: u128, new: u128) -> bool {
    let inf = |v: u128| if v == 0 { u128::MAX } else { v };
    inf(new) > inf(old)
}

/// A field with no safe direction: any change is a loosening.
#[must_use]
pub fn loosens_if_changed<T: PartialEq>(old: &T, new: &T) -> bool {
    old != new
}

/// A safety switch: turning it off loosens, turning it on tightens.
#[must_use]
pub fn loosens_if_turned_off(old: bool, new: bool) -> bool {
    old && !new
}

/// An auction schedule as interleaved `(elapsed_ms, discount_bps)` words. Only a schedule with the
/// same point times and each discount at or below the old one tightens; any other change (a
/// point added, removed or moved, a discount raised, a changed odd trailing word) loosens.
#[must_use]
pub fn schedule_loosens(old: &[u32], new: &[u32]) -> bool {
    if old.len() != new.len() {
        return true;
    }
    // `as_chunks::<2>` is `chunks_exact(2)` with the pairs typed (clippy
    // `chunks_exact_to_as_chunks`); the remainder is the odd trailing word, if any.
    let ((old_pairs, old_rest), (new_pairs, new_rest)) =
        (old.as_chunks::<2>(), new.as_chunks::<2>());
    if old_rest != new_rest {
        return true;
    }
    !old_pairs
        .iter()
        .zip(new_pairs)
        .all(|([t_old, d_old], [t_new, d_new])| t_new == t_old && d_new <= d_old)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn loosen_direction_primitives() {
        assert!(loosens_if_raised(1u64, 2));
        assert!(!loosens_if_raised(2u64, 1));
        assert!(!loosens_if_raised(2u64, 2));
        assert!(loosens_if_lowered(2u64, 1));
        assert!(!loosens_if_lowered(1u64, 2));
        assert!(!loosens_if_lowered(2u64, 2));
        assert!(loosens_if_changed(&1u8, &2));
        assert!(!loosens_if_changed(&1u8, &1));
        assert!(loosens_if_turned_off(true, false));
        assert!(!loosens_if_turned_off(false, true));
        assert!(!loosens_if_turned_off(true, true));
        assert!(!loosens_if_turned_off(false, false));
    }

    #[test]
    fn loosen_zero_is_infinity() {
        assert!(!loosens_if_raised_zero_inf(0, 1));
        assert!(loosens_if_raised_zero_inf(1, 0));
        assert!(!loosens_if_raised_zero_inf(0, 0));
        assert!(loosens_if_raised_zero_inf(1, 2));
        assert!(!loosens_if_raised_zero_inf(2, 1));
        assert!(
            !loosens_if_raised_zero_inf(u128::MAX, 0),
            "0 equals u128::MAX"
        );
    }

    #[test]
    fn loosen_schedule_rule() {
        let old = [0, 200, 2_700_000, 1_000];
        assert!(!schedule_loosens(&old, &old));
        assert!(!schedule_loosens(&old, &[0, 150, 2_700_000, 1_000]));
        assert!(!schedule_loosens(&old, &[0, 200, 2_700_000, 900]));
        assert!(schedule_loosens(&old, &[0, 250, 2_700_000, 1_000]));
        assert!(schedule_loosens(&old, &[0, 200, 2_600_000, 1_000]));
        assert!(schedule_loosens(&old, &[0, 200, 2_800_000, 1_000]));
        assert!(schedule_loosens(&old, &[0, 200]));
        assert!(schedule_loosens(
            &old,
            &[0, 200, 2_700_000, 1_000, 3_000_000, 1_000]
        ));
        assert!(schedule_loosens(&[0, 200, 5], &[0, 200, 6]));
        assert!(!schedule_loosens(&[], &[]));
    }
}
