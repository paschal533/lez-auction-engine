#pragma once

#include <cstdint>
#include <string>
#include <vector>

#include <QByteArray>
#include <QJsonArray>
#include <QJsonDocument>
#include <QList>
#include <QString>
#include <QStringList>
#include <QVariant>
#include <QVariantList>
#include <nlohmann/json.hpp>

#include <logos_api.h>

#include "lez_core_api.h"

namespace lez_test_hooks {
// Makes the next send report a transport failure (a CallError), which the CMock store cannot express.
inline bool failNextSend = false;
// What a dry run answers; empty for the mocked send's own reply.
inline std::string dryRunReply;
inline bool lastWasDryRun = false;

inline void reset() {
    failNextSend = false;
    dryRunReply.clear();
    lastWasDryRun = false;
}
}  // namespace lez_test_hooks

// Test adapter between the universal module's std-based generated API and the
// Qt test framework's generated dependency client.
class UniversalLezCore {
public:
    explicit UniversalLezCore(LogosAPI* api)
        : qt_(lasting(api)) { }

    std::int64_t open(const std::string& config,
                      const std::string& storage,
                      const std::string& password,
                      bool force_rpc,
                      logos::CallError* error = nullptr) {
        return qt_.open(QString::fromStdString(config),
                        QString::fromStdString(storage),
                        QString::fromStdString(password),
                        force_rpc,
                        error);
    }

    nlohmann::json list_accounts(logos::CallError* error = nullptr) {
        const QVariantList accounts = qt_.list_accounts(error);
        const QByteArray text =
            QJsonDocument(QJsonArray::fromVariantList(accounts)).toJson(QJsonDocument::Compact);
        return nlohmann::json::parse(text.toStdString());
    }

    std::int64_t get_current_block_height(logos::CallError* error = nullptr) {
        return qt_.get_current_block_height(error);
    }

    std::vector<std::string> get_all_labels_for_account(const std::string& account_id,
                                                        bool is_private,
                                                        logos::CallError* error = nullptr) {
        std::vector<std::string> labels;
        for (const QString& label :
             qt_.get_all_labels_for_account(QString::fromStdString(account_id), is_private, error)) {
            labels.push_back(label.toStdString());
        }
        return labels;
    }

    std::string send_generic_public_transaction(
        const std::vector<std::string>& account_ids,
        std::uint64_t root_mention,
        const std::vector<bool>& signing_requirements,
        const std::vector<std::uint8_t>& message,
        const std::string& payer_account_id,
        const std::vector<std::string>& program_ids,
        const std::string& fee_params,
        bool dry_run,
        logos::CallError* error = nullptr) {
        const auto texts = [](const std::vector<std::string>& values) {
            QStringList list;
            for (const auto& value : values) list.push_back(QString::fromStdString(value));
            return list;
        };
        QList<bool> signing;
        for (const bool required : signing_requirements) signing.push_back(required);

        lez_test_hooks::lastWasDryRun = dry_run;
        if (lez_test_hooks::failNextSend) {
            lez_test_hooks::failNextSend = false;
            if (error != nullptr) {
                error->code = "object_unavailable";
                error->message = "test: lez_core did not answer";
            }
            return {};
        }

        const QByteArray bytes(reinterpret_cast<const char*>(message.data()),
                               static_cast<qsizetype>(message.size()));
        const std::string reply = qt_.send_generic_public_transaction(texts(account_ids),
                                                                      root_mention,
                                                                      signing,
                                                                      bytes,
                                                                      QString::fromStdString(payer_account_id),
                                                                      texts(program_ids),
                                                                      QString::fromStdString(fee_params),
                                                                      dry_run,
                                                                      error)
                                      .toStdString();
        return dry_run && !lez_test_hooks::dryRunReply.empty() ? lez_test_hooks::dryRunReply : reply;
    }

private:
    // The SDK keeps the first LogosAPI it is given for a module and its dependency, for the whole
    // process. A host has one; the test framework makes one a test, so the client gets its own.
    static LogosAPI* lasting(LogosAPI* api) {
        static LogosAPI* const one = new LogosAPI(api->moduleName());
        return one;
    }

    LezCore qt_;
};

struct LogosModules {
    explicit LogosModules(LogosAPI* api)
        : lez_core(api) { }

    UniversalLezCore lez_core;
};
