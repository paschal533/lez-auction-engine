#include "lez_args.h"

#include <stdexcept>

namespace {

using json = nlohmann::json;

const json& field(const json& object, const char* key) {
    if (!object.is_object() || !object.contains(key)) {
        throw std::invalid_argument(std::string("plan step lacks \"") + key + "\"");
    }
    return object.at(key);
}

std::string textField(const json& object, const char* key) {
    const json& value = field(object, key);
    if (!value.is_string()) {
        throw std::invalid_argument(std::string("plan step \"") + key + "\" is not a string");
    }
    return value.get<std::string>();
}

int nibble(char digit) {
    if (digit >= '0' && digit <= '9') return digit - '0';
    if (digit >= 'a' && digit <= 'f') return digit - 'a' + 10;
    throw std::invalid_argument("plan step \"message\" is not lowercase hex");
}

std::vector<std::uint8_t> bytesField(const json& object, const char* key) {
    const std::string text = textField(object, key);
    if (text.size() % 2 != 0) throw std::invalid_argument("plan step \"message\" has half a byte");
    std::vector<std::uint8_t> bytes;
    bytes.reserve(text.size() / 2);
    for (std::size_t i = 0; i < text.size(); i += 2) {
        bytes.push_back(static_cast<std::uint8_t>(nibble(text[i]) * 16 + nibble(text[i + 1])));
    }
    return bytes;
}

}  // namespace

LezArgs toLezArgs(const json& step) {
    LezArgs args;
    const json& accounts = field(step, "accounts");
    if (!accounts.is_array()) throw std::invalid_argument("plan step \"accounts\" is not an array");
    for (const json& account : accounts) {
        args.accountIds.push_back(textField(account, "id"));
        args.programIds.push_back(textField(account, "program"));
        const json& signer = field(account, "signer");
        if (!signer.is_boolean()) throw std::invalid_argument("account \"signer\" is not a boolean");
        args.signers.push_back(signer.get<bool>());
    }
    const json& root = field(step, "root");
    // -1 becomes the largest index, which names no account either.
    if (!root.is_number_integer() || root.get<std::uint64_t>() >= args.accountIds.size()) {
        throw std::invalid_argument("plan step \"root\" names no account");
    }
    args.root = root.get<std::uint64_t>();
    args.message = bytesField(step, "message");
    args.payerId = textField(step, "payer");
    return args;
}
