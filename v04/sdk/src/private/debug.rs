//! `Debug` for the types that carry the bidder's private account or an unlinking factor: each
//! prints what it is and how big, never the account, an alias, an opening or a presentation.

use std::fmt;

use super::{PrivateAccount, PrivateFee, PrivateKeys, PrivatePlan};

impl fmt::Debug for PrivateKeys {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PrivateKeys").finish_non_exhaustive()
    }
}

impl fmt::Debug for PrivateFee {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InProof {
                recipient, amount, ..
            } => f
                .debug_struct("InProof")
                .field("recipient", recipient)
                .field("amount", amount)
                .finish_non_exhaustive(),
            Self::Declared { payer } => f.debug_struct("Declared").field("payer", payer).finish(),
        }
    }
}

impl fmt::Debug for PrivateAccount {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let (kind, openings) = match self {
            Self::Regular { openings, .. } => ("Regular", openings.len()),
            Self::Holding { openings, .. } => ("Holding", openings.len()),
        };
        f.debug_struct(kind)
            .field("openings", &openings)
            .finish_non_exhaustive()
    }
}

impl fmt::Debug for PrivatePlan {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PrivatePlan")
            .field("asset", &self.asset)
            .field("signers", &self.signers)
            .field("public", &self.public.len())
            .field("private", &self.private.len())
            .field("presented", &self.presented.len())
            .field("promoted", &self.promoted.len())
            .field("message_bytes", &self.message.len())
            .finish_non_exhaustive()
    }
}
