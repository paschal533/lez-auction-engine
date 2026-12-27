#pragma once

#include <cstdint>
#include <string>
#include <vector>

#include <nlohmann/json.hpp>

// The arguments of `lez_core.send_generic_public_transaction` for one step of an `auction_ffi_prepare` plan.
// On LEZ 0.4 a transaction names actors, an account under a program, so there is one program per account.
struct LezArgs {
    std::vector<std::string> accountIds;
    std::vector<std::string> programIds;
    std::vector<bool> signers;
    std::uint64_t root = 0;             // index of the actor the message goes to
    std::vector<std::uint8_t> message;  // borsh, as the program reads it
    std::string payerId;
};

/// `step` is one entry of `plan.steps`: `accounts [{id, program, signer}]`, `root`, `message` (hex), `payer`.
/// Throws std::invalid_argument when a field is missing or mistyped, or the root names no account.
LezArgs toLezArgs(const nlohmann::json& step);
