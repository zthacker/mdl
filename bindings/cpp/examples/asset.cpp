// A simulated asset's side of a link, in a loop: it decodes each command
// it receives, acts on it, and encodes telemetry to send. The ground's
// side of the same store is here too, so the program runs on its own: it
// encodes the commands the asset receives and decodes what the asset
// sends.
//
// The store is the `lab` one the tests use (bindings/c/examples/cases.rs
// writes it): a packet HK and a command GO.
//
// Usage: asset STORE

#include <cstdio>
#include <vector>

#include "mdl.hpp"

namespace {

// What the asset is: the state its commands change and its telemetry
// reports.
struct Asset {
    std::uint64_t level = 0;
    bool on = false;
    double volts = 3.3;
};

void say(std::string_view what, const mdl::Error& error) {
    const std::string_view code = error.code();
    const std::string_view message = error.message();
    std::fprintf(stderr, "%.*s: %.*s: %.*s\n", static_cast<int>(what.size()), what.data(),
                 static_cast<int>(code.size()), code.data(), static_cast<int>(message.size()),
                 message.data());
}

// The asset's side. Its results and its request are made once and used
// every cycle, so a cycle allocates nothing in this code once they've
// grown to their working size.
class Link {
public:
    explicit Link(const mdl::Runtime& runtime) : runtime_(runtime) {}

    // A command's bytes, as the link delivered them: decoded, and acted
    // on.
    bool receive(mdl::Bytes payload, Asset& asset) {
        if (runtime_.decode_command("lab", "lab_v1", mdl::Message().payload(payload),
                                    command_) != mdl::Status::ok) {
            say("command refused", command_.error());
            return false;
        }
        if (command_->command() == "lab.go") {
            asset.level = command_->argument("level").uint64().value_or(asset.level);
            asset.on = command_->argument("mode").text() == "ON";
        }
        return true;
    }

    // The asset's telemetry at `now`, encoded: the bytes to send, which
    // last until the next call.
    mdl::Bytes housekeeping(const Asset& asset, mdl::Instant now) {
        request_.clear()
            .set("lab_v1")
            .packet("HK")
            .native_id("L1")
            .param("lab.level", asset.level)
            .param("lab.mode", asset.on ? "ON" : "SAFE")
            .param("lab.volts", asset.volts)
            .param("lab.rate", mdl::Vec3{mdl::Frame::body, 0.0, 0.0, asset.on ? 0.1 : 0.0})
            .param("lab.att", mdl::Quat{mdl::Frame::body, 1.0, 0.0, 0.0, 0.0})
            .at(now);
        if (runtime_.encode_telemetry("lab", request_, packet_) != mdl::Status::ok) {
            say("telemetry refused", packet_.error());
            return mdl::Bytes();
        }
        return packet_->payload();
    }

private:
    const mdl::Runtime& runtime_;
    mdl::Result<mdl::DecodedCommand> command_;
    mdl::Result<mdl::EncodedTelemetry> packet_;
    mdl::TelemetryRequest request_;
};

} // namespace

int main(int argc, char** argv) {
    if (argc != 2) {
        std::fprintf(stderr, "usage: asset STORE\n");
        return 2;
    }
    mdl::Runtime runtime;
    mdl::Result<mdl::Nothing> problem;
    if (mdl::Runtime::open(argv[1], runtime, problem) != mdl::Status::ok) {
        say("the store doesn't open", problem.error());
        return 1;
    }

    Asset asset;
    Link link(runtime);
    mdl::CommandRequest order;
    mdl::Result<mdl::EncodedCommand> sent;
    mdl::Result<mdl::Decoded> seen;
    // 2026-01-01T00:00:00Z, the instant the set's clock counts from. A
    // simulation with a clock of its own adds its elapsed time to an
    // instant like this one.
    const mdl::Instant start{1'767'225'600, 0};

    for (std::uint16_t cycle = 0; cycle < 3; cycle++) {
        // The ground orders a level, and from the second cycle, power.
        order.clear()
            .set("lab_v1")
            .command("lab.go")
            .argument("level", 10 * (cycle + 1))
            .argument("mode", cycle > 0 ? "ON" : "SAFE")
            .target(1)
            .link("seq", cycle);
        if (runtime.encode("lab", order, sent) != mdl::Status::ok) {
            say("the ground's command", sent.error());
            return 1;
        }

        if (!link.receive(sent->payload(), asset)) {
            return 1;
        }
        const mdl::Instant now{start.seconds + 10 * cycle, 0};
        const mdl::Bytes payload = link.housekeeping(asset, now);
        if (payload.empty()) {
            return 1;
        }

        // The ground decodes what the asset sent.
        if (runtime.decode("lab", mdl::Message(payload, now), seen) != mdl::Status::ok) {
            say("the ground's decoding", seen.error());
            return 1;
        }
        const auto level = seen->sample("lab.level");
        const auto mode = seen->sample("lab.mode");
        if (!level || !mode || !level->good() || !mode->good()) {
            std::fprintf(stderr, "a sample is missing\n");
            return 1;
        }
        const std::string_view state = mode->value().text().value_or("?");
        std::printf("cycle %u: %zu bytes, level %llu, mode %.*s\n", static_cast<unsigned>(cycle),
                    payload.size(),
                    static_cast<unsigned long long>(level->value().uint64().value_or(0)),
                    static_cast<int>(state.size()), state.data());
    }
    return 0;
}
