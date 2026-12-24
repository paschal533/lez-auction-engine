//! `Debug` for the types that carry a private account or an unlinking factor: each
//! prints what it is and how big, never the account, an alias, an opening or a presentation.

use std::fmt;

use super::{Binding, Entry, PrivateAccount, PrivateFee, PrivateKeys, PrivatePlan};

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
        f.debug_struct("PrivateAccount")
            .field("role", &self.role)
            .field("openings", &self.openings.len())
            .finish_non_exhaustive()
    }
}

impl fmt::Debug for Binding {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Binding").finish_non_exhaustive()
    }
}

impl fmt::Debug for Entry {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Call { .. } => "Call { .. }",
            Self::Claim(_) => "Claim(..)",
        })
    }
}

impl fmt::Debug for PrivatePlan {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PrivatePlan")
            .field("asset", &self.asset)
            .field("entry", &self.entry)
            .field("signers", &self.signers)
            .field("private_signers", &self.private_signers.len())
            .field("public", &self.public.len())
            .field("private", &self.private.len())
            .field("also_claimed", &self.also_claimed.len())
            .field("presented", &self.presented.len())
            .field("promoted", &self.promoted.len())
            .field("bound", &self.bound.len())
            .finish_non_exhaustive()
    }
}
