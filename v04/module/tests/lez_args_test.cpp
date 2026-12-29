#include <cstdint>
#include <vector>

#include <logos_test.h>
#include <nlohmann/json.hpp>

#include "lez_args.h"

namespace {

using json = nlohmann::json;

const std::string PROGRAM_A(64, 'a');
const std::string PROGRAM_B(64, 'b');
const std::string ACCOUNT_A(64, '1');
const std::string ACCOUNT_B(64, '2');

json step() {
    return {
        {"root", 1},
        // One account under two programs is two entries.
        {"accounts", json::array({{{"id", ACCOUNT_A}, {"program", PROGRAM_A}, {"signer", true}},
                                  {{"id", ACCOUNT_A}, {"program", PROGRAM_B}, {"signer", false}}})},
        {"message", "00ff1a"},
        {"payer", ACCOUNT_B},
    };
}

json without(const char* key) {
    json broken = step();
    broken.erase(key);
    return broken;
}

json with(const char* key, const json& value) {
    json changed = step();
    changed[key] = value;
    return changed;
}

}  // namespace

LOGOS_TEST(a_step_becomes_the_send_arguments) {
    const LezArgs args = toLezArgs(step());

    LOGOS_ASSERT_TRUE(args.accountIds == std::vector<std::string>({ACCOUNT_A, ACCOUNT_A}));
    LOGOS_ASSERT_TRUE(args.programIds == std::vector<std::string>({PROGRAM_A, PROGRAM_B}));
    LOGOS_ASSERT_TRUE(args.signers == std::vector<bool>({true, false}));
    LOGOS_ASSERT_TRUE(args.message == std::vector<std::uint8_t>({0x00, 0xff, 0x1a}));
    LOGOS_ASSERT_EQ(args.root, static_cast<std::uint64_t>(1));
    LOGOS_ASSERT_EQ(args.payerId, ACCOUNT_B);
}

LOGOS_TEST(a_step_that_lacks_a_field_is_refused) {
    for (const char* key : {"root", "accounts", "message", "payer"}) {
        LOGOS_ASSERT_THROWS(toLezArgs(without(key)));
    }
}

LOGOS_TEST(a_mistyped_step_is_refused) {
    LOGOS_ASSERT_THROWS(toLezArgs(with("message", "0")));
    LOGOS_ASSERT_THROWS(toLezArgs(with("message", "zz")));
    LOGOS_ASSERT_THROWS(toLezArgs(with("message", json::array({1, 2}))));
    LOGOS_ASSERT_THROWS(toLezArgs(with("root", 2)));
    LOGOS_ASSERT_THROWS(toLezArgs(with("root", -1)));
    LOGOS_ASSERT_THROWS(toLezArgs(with("accounts", json::array({{{"id", ACCOUNT_A}, {"signer", true}}}))));
}
