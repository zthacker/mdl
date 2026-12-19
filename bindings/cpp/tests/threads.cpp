// One runtime, called from several threads at once: each thread has its
// own requests and results, as the header asks, and every call gives what
// it would alone.
//
// Usage: threads STORE

#include <array>
#include <atomic>
#include <cstdio>
#include <thread>

#include "check.hpp"
#include "mdl.hpp"

namespace {

constexpr unsigned threads = 8;
constexpr std::uint64_t cycles = 400;

// One thread's cycles: a command and a packet that hold its own number,
// encoded and decoded back. Returns how many went wrong.
std::uint64_t work(const mdl::Runtime& runtime, unsigned thread) {
    const mdl::Instant epoch{1'767'225'600, 0};
    mdl::CommandRequest command;
    mdl::TelemetryRequest telemetry;
    mdl::Message message;
    mdl::Result<mdl::EncodedCommand> sent;
    mdl::Result<mdl::DecodedCommand> received;
    mdl::Result<mdl::EncodedTelemetry> packet;
    mdl::Result<mdl::Decoded> decoded;
    mdl::Result<mdl::Binding> binding;
    std::uint64_t wrong = 0;
    for (std::uint64_t cycle = 0; cycle < cycles; cycle++) {
        const std::uint64_t level = (thread * 31 + cycle) % 256;
        const mdl::Instant now{epoch.seconds + static_cast<std::int64_t>(thread * 1000 + cycle),
                               0};
        bool good = true;
        command.clear().set("lab_v1").command("lab.go").argument("level", level).target(thread);
        command.link("seq", static_cast<std::uint16_t>(cycle));
        good &= runtime.encode("lab", command, sent) == mdl::Status::ok;
        message.clear().payload(sent->payload());
        good &= runtime.decode_command("lab", "lab_v1", message, received) == mdl::Status::ok;
        good &= received->argument("level").uint64() == level;
        good &= received->target().uint64() == thread;

        telemetry.clear()
            .set("lab_v1")
            .packet("HK")
            .native_id("L1")
            .param("lab.level", level)
            .param("lab.mode", "ON")
            .param("lab.volts", 1.0)
            .param("lab.rate", mdl::Vec3{})
            .param("lab.att", mdl::Quat{})
            .at(now);
        good &= runtime.encode_telemetry("lab", telemetry, packet) == mdl::Status::ok;
        message.clear().payload(packet->payload()).ground_time(now);
        good &= runtime.decode("lab", message, decoded) == mdl::Status::ok;
        const auto seen = decoded->sample("lab.level");
        good &= seen && seen->value().uint64() == level;
        good &= decoded->event_time().time() == now;
        // A refusal on one thread is that thread's alone.
        command.clear().set("lab_v1").command("lab.go").argument("level", 256).target(1);
        good &= runtime.encode("lab", command, sent) == mdl::Status::error;
        good &= sent.error().code() == "out_of_range";
        good &= runtime.binding("lab", "L1", now, binding) == mdl::Status::ok && binding->found();
        wrong += good ? 0u : 1u;
    }
    return wrong;
}

} // namespace

int main(int argc, char** argv) {
    if (argc != 2) {
        std::fprintf(stderr, "usage: threads STORE\n");
        return 2;
    }
    mdl::Runtime runtime;
    mdl::Result<mdl::Nothing> problem;
    if (mdl::Runtime::open(argv[1], runtime, problem) != mdl::Status::ok) {
        std::fprintf(stderr, "the store doesn't open\n");
        return 1;
    }
    std::atomic<std::uint64_t> wrong{0};
    std::array<std::thread, threads> running;
    for (unsigned thread = 0; thread < threads; thread++) {
        running[thread] = std::thread(
            [&runtime, &wrong, thread] { wrong.fetch_add(work(runtime, thread)); });
    }
    for (std::thread& thread : running) {
        thread.join();
    }
    CHECK(wrong.load() == 0);
    std::printf("threads: %u threads of %llu cycles, %d failed\n", threads,
                static_cast<unsigned long long>(cycles), check::failures);
    return check::failures == 0 ? 0 : 1;
}
