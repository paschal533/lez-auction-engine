//! Making the flow's proofs look like the wallet's: every note is padded to the wallet's length
//! and every transaction to the wallet's number of private actions (LEZ v0.4.1
//! `lez/wallet/src/account_manager.rs` `CIPHERTEXT_PAD_SIZE` and `PADDED_PRIVATE_ACTIONS`), the
//! rest being dummies. Without it the claim would stand out by its size and by an empty filler
//! note, and the point of the claim is that it names nothing.

use lee::signature::PublicAccountSecret;
use lee_core::{
    CommitmentSetDigest, DummyInput, DummyOutput, EncryptedNote, SharedSecretKey,
    encryption::{Ciphertext, ViewingPublicKey},
};
use wallet::CIPHERTEXT_PAD_SIZE;

/// The private actions the wallet pads every transaction to. Its constant is private to it.
const PADDED_PRIVATE_ACTIONS: usize = 7;

/// 32 bytes from the operating system's randomness.
pub(super) fn random() -> [u8; 32] {
    *PublicAccountSecret::new_os_random().value()
}

/// A note nobody can open, of the padded length, under a throwaway key.
fn dummy_note() -> EncryptedNote {
    let len = usize::try_from(CIPHERTEXT_PAD_SIZE).unwrap_or_default();
    let bytes: Vec<u8> = std::iter::repeat_with(random).flatten().take(len).collect();
    let (_, epk) = SharedSecretKey::encapsulate(&ViewingPublicKey::from_seed(&random(), &random()));
    EncryptedNote {
        ciphertext: Ciphertext::from_inner(bytes),
        epk,
    }
}

pub(super) fn dummy_output() -> DummyOutput {
    DummyOutput {
        commitment_seed: random(),
        note: dummy_note(),
    }
}

/// The dummies that bring a transaction of `actions` private actions up to the wallet's number.
pub(super) fn dummies(actions: usize, root: CommitmentSetDigest) -> Vec<DummyInput> {
    std::iter::repeat_with(|| DummyInput {
        nullifier_seed: random(),
        commitment_root: root,
        output: dummy_output(),
    })
    .take(PADDED_PRIVATE_ACTIONS.saturating_sub(actions))
    .collect()
}

#[cfg(test)]
mod tests {
    use super::{CIPHERTEXT_PAD_SIZE, dummies, dummy_output};

    #[test]
    fn a_transaction_is_padded_to_seven_private_actions() {
        for (actions, padding) in [(1, 6), (3, 4), (7, 0), (9, 0)] {
            assert_eq!(dummies(actions, [0; 32]).len(), padding);
        }
    }

    #[test]
    fn a_dummy_note_is_random_and_as_long_as_a_padded_one() {
        let (one, other) = (dummy_output(), dummy_output());
        let len = usize::try_from(CIPHERTEXT_PAD_SIZE).expect("fits");
        assert_eq!(one.note.ciphertext.as_bytes().len(), len);
        assert_ne!(one, other);
    }
}
