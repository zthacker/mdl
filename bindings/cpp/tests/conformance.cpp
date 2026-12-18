// The conformance cases (spec/conformance.md) through the typed API.
//
// Each cases file (bindings/c/examples/cases.rs writes them) gives a
// store and, for each case, an operation, its request as the values it
// is, and a digest of the result or the error's code. The request's
// values are given to the typed API one by one, each as the C++ type its
// kind is, so the request this header writes is its own work; the result
// is walked through the header's accessors into the same digest.
//
// Usage: conformance FILE.cases...

#include <algorithm>
#include <cinttypes>
#include <cstdio>
#include <cstdlib>
#include <string>
#include <vector>

#include "check.hpp"
#include "mdl.hpp"

namespace {

std::vector<std::uint8_t> unhex(std::string_view hex) {
    const auto digit = [](char c) {
        return static_cast<std::uint8_t>(c <= '9' ? c - '0' : c - 'a' + 10);
    };
    std::vector<std::uint8_t> bytes;
    bytes.reserve(hex.size() / 2);
    for (std::size_t at = 0; at + 1 < hex.size(); at += 2) {
        bytes.push_back(static_cast<std::uint8_t>((digit(hex[at]) << 4) | digit(hex[at + 1])));
    }
    return bytes;
}

// The digest bindings/c/examples/cases.rs documents: a line for each
// value, by its path. A value is listed whole from a view, or a result is
// listed part by part from what its typed accessors give, which comes to
// the same lines when each accessor reads the key it's named for.
class Digest {
public:
    void begin() { hash_ = 0xcbf29ce484222325u; }
    std::uint64_t end() const { return hash_; }

    std::uint64_t of(mdl::View value) {
        begin();
        std::string path;
        walk(value, path);
        return end();
    }

    void object(const std::string& path, std::size_t count) { counted(path, "|object|", count); }
    void list(const std::string& path, std::size_t count) { counted(path, "|list|", count); }
    void absent(const std::string& path) { line(path + "|absent"); }
    void boolean(const std::string& path, bool value) {
        line(path + (value ? "|bool|1" : "|bool|0"));
    }
    void integer(const std::string& path, std::uint64_t value) {
        char number[32];
        std::snprintf(number, sizeof number, "%" PRIu64, value);
        line(path + "|int|" + number);
    }
    void integer(const std::string& path, std::int64_t value) {
        char number[32];
        std::snprintf(number, sizeof number, "%" PRId64, value);
        line(path + "|int|" + number);
    }
    void text(const std::string& path, std::string_view value) {
        std::string text = path + "|text|";
        hex(text, mdl::Bytes(reinterpret_cast<const std::uint8_t*>(value.data()), value.size()));
        line(text);
    }
    void bytes(const std::string& path, mdl::Bytes value) {
        std::string text = path + "|bytes|";
        hex(text, value);
        line(text);
    }
    void instant(const std::string& path, mdl::Instant at) {
        char number[64];
        std::snprintf(number, sizeof number, "%" PRId64 "|%" PRIu32, at.seconds, at.nanos);
        line(path + "|instant|" + number);
    }
    // A value as a view holds it, at `path`.
    void value(const std::string& path, mdl::View view) {
        std::string at = path;
        walk(view, at);
    }
    // Text or an instant that may not be there.
    void maybe(const std::string& path, std::optional<std::string_view> value) {
        value ? text(path, *value) : absent(path);
    }
    void maybe(const std::string& path, std::optional<mdl::Instant> value) {
        value ? instant(path, *value) : absent(path);
    }

private:
    void counted(const std::string& path, const char* kind, std::size_t count) {
        char number[32];
        std::snprintf(number, sizeof number, "%zu", count);
        line(path + kind + number);
    }

    void line(const std::string& text) {
        for (const char c : text) {
            feed(static_cast<std::uint8_t>(c));
        }
        feed('\n');
    }

    void feed(std::uint8_t byte) { hash_ = (hash_ ^ byte) * 0x100000001b3u; }

    static void hex(std::string& to, mdl::Bytes bytes) {
        static const char digits[] = "0123456789abcdef";
        for (const std::uint8_t byte : bytes) {
            to.push_back(digits[byte >> 4]);
            to.push_back(digits[byte & 0xf]);
        }
    }

    void walk(mdl::View value, std::string& path) {
        switch (value.kind()) {
        case mdl::Kind::absent:
            absent(path);
            break;
        case mdl::Kind::boolean:
            boolean(path, *value.boolean());
            break;
        case mdl::Kind::integer:
            if (const auto n = value.uint64()) {
                integer(path, *n);
            } else if (const auto negative = value.int64()) {
                integer(path, *negative);
            } else {
                line(path + "|int|below 64 bits");
            }
            break;
        case mdl::Kind::number: {
            char number[32];
            std::snprintf(number, sizeof number, "%016" PRIx64,
                          std::bit_cast<std::uint64_t>(*value.number()));
            line(path + "|num|" + number);
            break;
        }
        case mdl::Kind::text:
            if (const auto held = value.text()) {
                text(path, *held);
            } else {
                line(path + "|text cut short");
            }
            break;
        case mdl::Kind::bytes:
            if (const auto held = value.bytes()) {
                bytes(path, *held);
            } else {
                line(path + "|bytes cut short");
            }
            break;
        case mdl::Kind::instant:
            if (const auto at = value.instant()) {
                instant(path, *at);
            } else {
                line(path + "|instant unread");
            }
            break;
        case mdl::Kind::list: {
            list(path, value.size());
            std::size_t index = 0;
            for (const mdl::View item : value.items()) {
                const std::size_t length = path.size();
                path += "/" + std::to_string(index++);
                walk(item, path);
                path.resize(length);
            }
            break;
        }
        case mdl::Kind::object:
            object(path, value.size());
            for (const mdl::View::Entry entry : value.entries()) {
                const std::size_t length = path.size();
                path += "/";
                path += entry.key;
                walk(entry.value, path);
                path.resize(length);
            }
            break;
        case mdl::Kind::malformed:
            line(path + "|malformed");
            break;
        }
    }

    std::uint64_t hash_ = 0;
};

// An event time through its accessors: the keys its kind has, in
// spec/api.md section 3.1's order.
void typed(Digest& lines, const std::string& path, const mdl::EventTime& time) {
    switch (time.kind()) {
    case mdl::EventTime::Kind::ground:
    case mdl::EventTime::Kind::at:
        lines.object(path, 2);
        lines.text(path + "/kind", time.kind() == mdl::EventTime::Kind::at ? "at" : "ground");
        lines.maybe(path + "/time", time.time());
        break;
    case mdl::EventTime::Kind::since_boot:
        lines.object(path, 3);
        lines.text(path + "/kind", "since_boot");
        lines.integer(path + "/value", time.value().value_or(0));
        lines.text(path + "/unit", time.unit());
        break;
    case mdl::EventTime::Kind::unknown:
        lines.value(path, time.view());
        break;
    }
}

// Each typed result through its accessors, in spec/api.md section 3's key
// order: the digest of these lines is the result's own only if every
// accessor gives what its key holds.
std::uint64_t typed(Digest& lines, const mdl::Decoded& decoded) {
    lines.begin();
    lines.object("", 12);
    lines.text("/family", decoded.family());
    lines.value("/native_id", decoded.native_id());
    lines.text("/asset", decoded.asset());
    lines.boolean("/stand_in", decoded.stand_in());
    lines.text("/set", decoded.set());
    lines.text("/def_version", decoded.def_version());
    lines.text("/packet", decoded.packet());
    typed(lines, "/event_time", decoded.event_time());
    lines.maybe("/booted", decoded.booted());
    lines.list("/samples", decoded.samples().size());
    std::size_t index = 0;
    std::vector<std::string_view> seen;
    for (const mdl::Sample sample : decoded.samples()) {
        const std::string path = "/samples/" + std::to_string(index++);
        lines.object(path, 7);
        lines.text(path + "/param", sample.param());
        // sample() gives a param's first sample.
        if (std::find(seen.begin(), seen.end(), sample.param()) == seen.end()) {
            seen.push_back(sample.param());
            const auto first = decoded.sample(sample.param());
            CHECK(first && first->path() == sample.path() && first->index() == sample.index());
        }
        // A vector or a quaternion through its own accessor, where the
        // value is one.
        if (const auto quat = sample.quat()) {
            lines.object(path + "/value", 5);
            lines.text(path + "/value/frame", mdl::frame_name(quat->frame));
            lines.value(path + "/value/w", sample.value()["w"]);
            lines.value(path + "/value/x", sample.value()["x"]);
            lines.value(path + "/value/y", sample.value()["y"]);
            lines.value(path + "/value/z", sample.value()["z"]);
            CHECK(quat->w == sample.value()["w"].number() || quat->w != quat->w);
        } else if (const auto vec3 = sample.vec3()) {
            lines.object(path + "/value", 4);
            lines.text(path + "/value/frame", mdl::frame_name(vec3->frame));
            lines.value(path + "/value/x", sample.value()["x"]);
            lines.value(path + "/value/y", sample.value()["y"]);
            lines.value(path + "/value/z", sample.value()["z"]);
            CHECK(vec3->z == sample.value()["z"].number() || vec3->z != vec3->z);
        } else {
            // What has a frame is one of the two, whichever frame it is.
            CHECK(!sample.value().has("frame"));
            lines.value(path + "/value", sample.value());
        }
        lines.maybe(path + "/unit", sample.unit());
        lines.text(path + "/path", sample.path());
        if (const auto at = sample.index()) {
            lines.integer(path + "/index", *at);
        } else {
            lines.absent(path + "/index");
        }
        if (const auto offset = sample.time_offset_ns()) {
            // An integer that isn't negative is listed unsigned.
            *offset < 0 ? lines.integer(path + "/time_offset_ns", *offset)
                        : lines.integer(path + "/time_offset_ns",
                                        static_cast<std::uint64_t>(*offset));
        } else {
            lines.absent(path + "/time_offset_ns");
        }
        lines.text(path + "/quality", sample.quality());
        CHECK(sample.good() == (sample.quality() == "good"));
    }
    lines.value("/record", decoded.record());
    lines.value("/engineering", decoded.engineering());
    return lines.end();
}

std::uint64_t typed(Digest& lines, const mdl::EncodedCommand& encoded) {
    lines.begin();
    lines.object("", 12);
    lines.text("/family", encoded.family());
    lines.text("/set", encoded.set());
    lines.text("/def_version", encoded.def_version());
    lines.text("/packet", encoded.packet());
    lines.text("/command", encoded.command());
    lines.bytes("/payload", encoded.payload());
    lines.value("/metadata", encoded.metadata());
    lines.value("/defaulted", encoded.defaulted());
    lines.maybe("/deprecated", encoded.deprecated());
    lines.value("/significance", encoded.significance());
    lines.value("/verifiers", encoded.verifiers());
    lines.value("/record", encoded.record());
    return lines.end();
}

std::uint64_t typed(Digest& lines, const mdl::DecodedCommand& decoded) {
    lines.begin();
    lines.object("", 10);
    lines.text("/family", decoded.family());
    lines.text("/set", decoded.set());
    lines.text("/def_version", decoded.def_version());
    lines.text("/packet", decoded.packet());
    lines.text("/command", decoded.command());
    lines.object("/arguments", decoded.arguments().size());
    for (const mdl::View::Entry entry : decoded.arguments().entries()) {
        // Each argument found again by its name.
        lines.value("/arguments/" + std::string(entry.key), decoded.argument(entry.key));
    }
    lines.value("/defaulted", decoded.defaulted());
    lines.value("/target", decoded.target());
    lines.value("/link", decoded.link());
    lines.value("/record", decoded.record());
    return lines.end();
}

std::uint64_t typed(Digest& lines, const mdl::EncodedTelemetry& encoded) {
    lines.begin();
    lines.object("", 10);
    lines.text("/family", encoded.family());
    lines.text("/set", encoded.set());
    lines.text("/def_version", encoded.def_version());
    lines.text("/packet", encoded.packet());
    lines.value("/native_id", encoded.native_id());
    lines.bytes("/payload", encoded.payload());
    lines.value("/metadata", encoded.metadata());
    lines.value("/record", encoded.record());
    typed(lines, "/event_time", encoded.event_time());
    lines.maybe("/booted", encoded.booted());
    return lines.end();
}

// A value written through the writer's typed calls, as its kind says.
void write(mdl::Writer& to, mdl::View value) {
    switch (value.kind()) {
    case mdl::Kind::boolean:
        to.boolean(*value.boolean());
        break;
    case mdl::Kind::integer:
        if (const auto n = value.uint64()) {
            to.integer(*n);
        } else if (const auto negative = value.int64()) {
            to.integer(*negative);
        } else {
            to.value(value);
        }
        break;
    case mdl::Kind::number:
        to.number(*value.number());
        break;
    case mdl::Kind::text:
        to.text(*value.text());
        break;
    case mdl::Kind::bytes:
        to.bytes(*value.bytes());
        break;
    case mdl::Kind::instant:
        to.instant(*value.instant());
        break;
    case mdl::Kind::list:
        to.list(value.size());
        for (const mdl::View item : value.items()) {
            write(to, item);
        }
        break;
    case mdl::Kind::object:
        to.object(value.size());
        for (const mdl::View::Entry entry : value.entries()) {
            to.text(entry.key);
            write(to, entry.value);
        }
        break;
    case mdl::Kind::absent:
    case mdl::Kind::malformed:
        to.absent();
        break;
    }
}

// A scalar given to `give` as the C++ type its kind is; false for a
// list, an object or nothing, which the caller writes whole.
template <typename Give>
bool scalar(mdl::View value, Give&& give) {
    switch (value.kind()) {
    case mdl::Kind::boolean:
        give(*value.boolean());
        return true;
    case mdl::Kind::integer:
        if (const auto n = value.uint64()) {
            give(*n);
            return true;
        }
        if (const auto negative = value.int64()) {
            give(*negative);
            return true;
        }
        return false;
    case mdl::Kind::number:
        give(*value.number());
        return true;
    case mdl::Kind::text:
        give(*value.text());
        return true;
    case mdl::Kind::bytes:
        give(*value.bytes());
        return true;
    case mdl::Kind::instant:
        give(*value.instant());
        return true;
    default:
        return false;
    }
}

mdl::NativeId native_id(mdl::View value) {
    if (const auto text = value.text()) {
        return mdl::NativeId(*text);
    }
    if (const auto n = value.uint64()) {
        return mdl::NativeId(*n);
    }
    return mdl::NativeId(value.int64().value_or(0));
}

void fill(mdl::Message& message, mdl::View request) {
    message.clear().payload(request["payload"].bytes().value_or(mdl::Bytes()));
    if (const auto at = request["ground_time"].instant()) {
        message.ground_time(*at);
    }
    for (const mdl::View::Entry entry : request["metadata"].entries()) {
        if (const auto text = entry.value.text()) {
            message.metadata(entry.key, *text);
        } else if (const auto n = entry.value.uint64()) {
            message.metadata(entry.key, *n);
        } else {
            message.metadata(entry.key, entry.value.int64().value_or(0));
        }
    }
}

// A vector or a quaternion, where a param's value is one. Every frame a
// case names is one this header names: one it doesn't is the header's
// fault, counted, and not given some other way.
bool composite(mdl::TelemetryRequest& to, std::string_view name, mdl::View value) {
    if (!value.has("frame")) {
        return false;
    }
    const auto frame = mdl::frame_named(value["frame"].text().value_or(std::string_view()));
    const auto x = value["x"].number();
    const auto y = value["y"].number();
    const auto z = value["z"].number();
    CHECK(frame.has_value());
    if (!frame || !x || !y || !z) {
        return false;
    }
    if (const auto w = value["w"].number()) {
        to.param(name, mdl::Quat{*frame, *w, *x, *y, *z});
    } else {
        to.param(name, mdl::Vec3{*frame, *x, *y, *z});
    }
    return true;
}

struct Case {
    std::string name;
    std::string op;
    std::vector<std::uint8_t> request;
};

struct Runner {
    mdl::Runtime runtime;
    mdl::Result<mdl::Nothing> problem;
    mdl::Result<mdl::Decoded> decoded;
    mdl::Result<mdl::DecodedCommand> command;
    mdl::Result<mdl::EncodedCommand> encoded;
    mdl::Result<mdl::EncodedTelemetry> packet;
    mdl::Result<mdl::MaybeInstant> when;
    mdl::Message message;
    mdl::CommandRequest request;
    mdl::TelemetryRequest telemetry;
    Digest digest;
    std::size_t ran = 0;

    // The case's call: its status, the result as a value, the digest of
    // the result as its typed accessors give it, and the error.
    struct Outcome {
        mdl::Status status;
        mdl::View value;
        std::uint64_t typed;
        mdl::Error error;
    };

    Outcome run(const Case& given) {
        const mdl::View asked{mdl::Bytes(given.request)};
        const std::string_view family = asked["family"].text().value_or(std::string_view());
        if (given.op == "decode") {
            fill(message, asked);
            const mdl::Status status = runtime.decode(family, message, decoded);
            return {status, decoded->view(), typed(digest, *decoded), decoded.error()};
        }
        if (given.op == "decode_command") {
            fill(message, asked);
            const std::string_view set = asked["set"].text().value_or(std::string_view());
            const mdl::Status status = runtime.decode_command(family, set, message, command);
            return {status, command->view(), typed(digest, *command), command.error()};
        }
        if (given.op == "encode") {
            request.clear()
                .set(asked["set"].text().value_or(std::string_view()))
                .command(asked["command"].text().value_or(std::string_view()));
            for (const mdl::View::Entry entry : asked["arguments"].entries()) {
                const bool given_as_scalar = scalar(
                    entry.value, [&](const auto& value) { request.argument(entry.key, value); });
                if (!given_as_scalar) {
                    request.argument_with(entry.key,
                                          [&](mdl::Writer& to) { write(to, entry.value); });
                }
            }
            if (asked.has("native_id")) {
                request.target(native_id(asked["native_id"]));
            }
            for (const mdl::View::Entry entry : asked["link"].entries()) {
                const bool given_as_scalar =
                    scalar(entry.value, [&](const auto& value) { request.link(entry.key, value); });
                if (!given_as_scalar) {
                    request.link_with(entry.key, [&](mdl::Writer& to) { write(to, entry.value); });
                }
            }
            const mdl::Status status = runtime.encode(family, request, encoded);
            return {status, encoded->view(), typed(digest, *encoded), encoded.error()};
        }
        if (given.op == "encode_telemetry") {
            telemetry.clear()
                .set(asked["set"].text().value_or(std::string_view()))
                .packet(asked["packet"].text().value_or(std::string_view()))
                .native_id(native_id(asked["native_id"]));
            for (const mdl::View::Entry entry : asked["params"].entries()) {
                // A param the packet holds once is given as its one value.
                const mdl::View only = entry.value.size() == 1 ? entry.value[0] : mdl::View();
                const bool given_alone =
                    entry.value.size() == 1 &&
                    (scalar(only, [&](const auto& value) { telemetry.param(entry.key, value); }) ||
                     composite(telemetry, entry.key, only));
                if (!given_alone) {
                    telemetry.param_with(entry.key,
                                         [&](mdl::Writer& to) { write(to, entry.value); });
                }
            }
            for (const mdl::View::Entry entry : asked["raw"].entries()) {
                const bool given_as_scalar = scalar(
                    entry.value, [&](const auto& value) { telemetry.raw(entry.key, value); });
                if (!given_as_scalar) {
                    telemetry.raw_with(entry.key,
                                       [&](mdl::Writer& to) { write(to, entry.value); });
                }
            }
            if (const auto at = asked["at"].instant()) {
                telemetry.at(*at);
            }
            if (const auto booted = asked["booted"].instant()) {
                telemetry.booted(*booted);
            }
            const mdl::Status status = runtime.encode_telemetry(family, telemetry, packet);
            return {status, packet->view(), typed(digest, *packet), packet.error()};
        }
        const mdl::Status status =
            mdl::instant(mdl::EventTime(asked["event_time"]), asked["booted"].instant(), when);
        digest.begin();
        digest.maybe("", when->instant());
        return {status, when->view(), digest.end(), when.error()};
    }

    void check(const Case& given, std::string_view expected, std::string_view value,
               const char* file) {
        ran += 1;
        const Outcome outcome = run(given);
        bool same = false;
        if (expected == "ok") {
            char digest_text[17];
            std::snprintf(digest_text, sizeof digest_text, "%016" PRIx64,
                          digest.of(outcome.value));
            char typed_text[17];
            std::snprintf(typed_text, sizeof typed_text, "%016" PRIx64, outcome.typed);
            same = outcome.status == mdl::Status::ok && value == digest_text &&
                   value == typed_text;
        } else {
            same = outcome.status == mdl::Status::error && outcome.error.code() == value &&
                   outcome.error.problems().size() == 0 && !outcome.error.message().empty();
        }
        if (!same) {
            check::failures += 1;
            const std::string_view code = outcome.error.code();
            std::fprintf(stderr, "%s: case %s (%s): expected %.*s %.*s, got status %u %.*s\n",
                         file, given.name.c_str(), given.op.c_str(),
                         static_cast<int>(expected.size()), expected.data(),
                         static_cast<int>(value.size()), value.data(),
                         static_cast<unsigned>(outcome.status), static_cast<int>(code.size()),
                         code.data());
        }
    }
};

bool run_file(Runner& runner, const char* path) {
    std::FILE* file = std::fopen(path, "r");
    if (file == nullptr) {
        std::fprintf(stderr, "%s: can't be read\n", path);
        return false;
    }
    std::string line;
    std::string store;
    std::optional<std::string> bindings;
    bool opened = false;
    Case given;
    int c = 0;
    while (c != EOF) {
        line.clear();
        while ((c = std::fgetc(file)) != EOF && c != '\n') {
            line.push_back(static_cast<char>(c));
        }
        const std::size_t space = line.find(' ');
        if (space == std::string::npos) {
            continue;
        }
        const std::string_view word = std::string_view(line).substr(0, space);
        const std::string_view value = std::string_view(line).substr(space + 1);
        if (word == "store") {
            store = value;
        } else if (word == "bindings") {
            const std::vector<std::uint8_t> text = unhex(value);
            bindings = std::string(text.begin(), text.end());
        } else if (word == "case") {
            const std::vector<std::uint8_t> name = unhex(value);
            given.name.assign(name.begin(), name.end());
        } else if (word == "op") {
            given.op = value;
        } else if (word == "request") {
            given.request = unhex(value);
        } else if (word == "ok" || word == "error") {
            if (!opened && !store.empty()) {
                const std::optional<std::string_view> text =
                    bindings ? std::optional<std::string_view>(*bindings) : std::nullopt;
                if (mdl::Runtime::open(store, runner.runtime, runner.problem, text) !=
                    mdl::Status::ok) {
                    const std::string_view code = runner.problem.error().code();
                    std::fprintf(stderr, "%s: the store doesn't open: %.*s\n", path,
                                 static_cast<int>(code.size()), code.data());
                    std::fclose(file);
                    return false;
                }
                opened = true;
            }
            runner.check(given, word, value, path);
        }
    }
    std::fclose(file);
    return true;
}

} // namespace

int main(int argc, char** argv) {
    Runner runner;
    for (int file = 1; file < argc; file++) {
        if (!run_file(runner, argv[file])) {
            check::failures += 1;
        }
    }
    std::printf("%zu cases in %d files, %d failed\n", runner.ran, argc - 1, check::failures);
    if (runner.ran == 0) {
        std::fprintf(stderr, "no cases ran\n");
        return 1;
    }
    return check::failures == 0 ? 0 : 1;
}
