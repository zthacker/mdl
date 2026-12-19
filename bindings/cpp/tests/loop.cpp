// A simulated asset's loop, counted: once the requests and results have
// held a cycle's largest, the header allocates nothing more, cycle after
// cycle, whatever the calls return. A buffer grows only for a request or
// a result larger than any it has held. Every allocation C++ makes in
// this program goes through the operator new below. The library's own
// don't: it never calls C++'s, and what it allocates in a call it frees
// before the call returns.
//
// Usage: loop STORE

#include <array>
#include <cstdio>
#include <cstdlib>
#include <new>

#include "check.hpp"
#include "mdl.hpp"

namespace {

std::size_t allocations = 0;

void* allocate(std::size_t size) noexcept {
    allocations += 1;
    void* const room = std::malloc(size == 0 ? 1 : size);
    if (room == nullptr) {
        std::abort();
    }
    return room;
}

} // namespace

// The array forms and the nothrow ones call these two by default. No type
// here is aligned beyond what malloc gives, so the aligned forms aren't
// used.
void* operator new(std::size_t size) { return allocate(size); }
void operator delete(void* room) noexcept { std::free(room); }
void operator delete(void* room, std::size_t) noexcept { std::free(room); }

namespace {

// The last cycle, and the largest: an odd tick sends the longer mode, and
// its level is the greatest there is.
constexpr std::uint64_t largest = 1999;

// What one side of the link keeps between cycles.
struct Loop {
    mdl::CommandRequest command;
    mdl::TelemetryRequest telemetry;
    mdl::Message message;
    mdl::Result<mdl::EncodedCommand> sent;
    mdl::Result<mdl::DecodedCommand> received;
    mdl::Result<mdl::EncodedTelemetry> packet;
    mdl::Result<mdl::Decoded> decoded;
    mdl::Result<mdl::DecodedMany> many;
    mdl::Result<mdl::Binding> binding;
    mdl::Result<mdl::MaybeInstant> when;
    std::array<mdl::Message, 2> messages;
    std::array<std::uint8_t, 36> damaged = {};
    std::uint64_t level_seen = 0;
};

// One cycle at `tick`: a command up, telemetry down, each decoded by the
// other side, a packet damaged on the way, and the lookups a consumer
// makes. Returns whether everything went as it should.
bool cycle(const mdl::Runtime& runtime, Loop& loop, std::uint64_t tick) {
    const mdl::Instant epoch{1'767'225'600, 0};
    const mdl::Instant now{epoch.seconds + static_cast<std::int64_t>(tick), 0};
    const std::uint8_t level = static_cast<std::uint8_t>(tick % 200);
    const std::array<std::uint8_t, 3> steps = {level, 2, 3};
    bool good = true;

    loop.command.clear()
        .set("lab_v1")
        .command("lab.go")
        .argument("level", level)
        .argument("mode", tick % 2 == 0 ? "ON" : "SAFE")
        .argument("steps", mdl::list(steps))
        .target(9)
        .link("seq", static_cast<std::uint16_t>(tick));
    good &= runtime.encode("lab", loop.command, loop.sent) == mdl::Status::ok;
    loop.message.clear().payload(loop.sent->payload());
    good &= runtime.decode_command("lab", "lab_v1", loop.message, loop.received) ==
            mdl::Status::ok;
    good &= loop.received->argument("level").uint64() == level;
    good &= loop.received->argument("steps").size() == 3;

    loop.telemetry.clear()
        .set("lab_v1")
        .packet("HK")
        .native_id("L1")
        .param("lab.level", level)
        .param("lab.mode", tick % 2 == 0 ? "ON" : "SAFE")
        .param("lab.volts", 3.0 + 0.001 * static_cast<double>(level))
        .param("lab.rate", mdl::Vec3{mdl::Frame::body, 0.5, -0.25, 2.0})
        .param("lab.att", mdl::Quat{mdl::Frame::body, 1.0, 0.0, 0.0, 0.0})
        .at(now);
    good &= runtime.encode_telemetry("lab", loop.telemetry, loop.packet) == mdl::Status::ok;
    loop.message.clear().payload(loop.packet->payload()).ground_time(now);
    loop.message.metadata("pass", tick).metadata("station", "north");
    good &= runtime.decode("lab", loop.message, loop.decoded) == mdl::Status::ok;
    std::size_t samples = 0;
    for (const mdl::Sample sample : loop.decoded->samples()) {
        samples += sample.good() ? 1u : 0u;
    }
    good &= samples == 5;
    const auto seen = loop.decoded->sample("lab.level");
    good &= seen && seen->value().uint64() == level;
    loop.level_seen = seen ? seen->value().uint64().value_or(0) : 0;
    const auto rate = loop.decoded->sample("lab.rate");
    good &= rate && rate->vec3() && rate->vec3()->z == 2.0;

    // The packet with its mode damaged, and the two together.
    good &= loop.packet->payload().size() == loop.damaged.size();
    if (good) {
        std::copy(loop.packet->payload().begin(), loop.packet->payload().end(),
                  loop.damaged.begin());
    }
    loop.damaged[5] = 5;
    loop.messages[0].clear().payload(loop.packet->payload()).ground_time(now);
    loop.messages[1].clear().payload(loop.damaged).ground_time(now);
    good &= runtime.decode_many("lab", loop.messages, loop.many) == mdl::Status::ok;
    good &= loop.many->size() == 2 && (*loop.many)[1].ok();
    const auto damaged = (*loop.many)[1].decoded().sample("lab.mode");
    good &= damaged && !damaged->good();

    // A refusal, a request that isn't one, and a packet cut short.
    loop.command.clear().set("lab_v1").command("lab.go").argument("level", 256).target(1);
    good &= runtime.encode("lab", loop.command, loop.sent) == mdl::Status::error;
    good &= loop.sent.error().code() == "out_of_range";
    loop.message.clear().payload(loop.damaged);
    good &= runtime.decode("lab", loop.message, loop.decoded) == mdl::Status::invalid;
    loop.message.payload(mdl::Bytes(loop.damaged).first(3)).ground_time(now);
    good &= runtime.decode("lab", loop.message, loop.decoded) == mdl::Status::error;

    good &= runtime.binding("lab", "L1", now, loop.binding) == mdl::Status::ok;
    good &= loop.binding->found() && loop.binding->asset() == "L1";
    good &= mdl::instant(loop.packet->event_time(), std::nullopt, loop.when) == mdl::Status::ok;
    good &= loop.when->instant() == now;
    return good;
}

} // namespace

int main(int argc, char** argv) {
    if (argc != 2) {
        std::fprintf(stderr, "usage: loop STORE\n");
        return 2;
    }
    mdl::Runtime runtime;
    mdl::Result<mdl::Nothing> problem;
    if (mdl::Runtime::open(argv[1], runtime, problem) != mdl::Status::ok) {
        std::fprintf(stderr, "the store doesn't open\n");
        return 1;
    }
    Loop loop;
    // The count counts: a request that grows allocates.
    const std::size_t before = allocations;
    CHECK(cycle(runtime, loop, 0));
    CHECK(allocations > before);
    // The cycle whose requests and results are the largest of those
    // below: the longer mode, a level and a tick of two bytes each.
    CHECK(cycle(runtime, loop, largest));
    const std::size_t grown = allocations;
    std::uint64_t ran = 0;
    for (std::uint64_t tick = 1; tick <= largest; tick++) {
        ran += cycle(runtime, loop, tick) ? 1u : 0u;
    }
    const std::size_t after = allocations;
    CHECK(ran == largest);
    CHECK(loop.level_seen == largest % 200);
    CHECK(after == grown);
    std::printf("loop: %zu cycles, %zu allocations once grown, %d failed\n",
                static_cast<std::size_t>(ran), after - grown, check::failures);
    return check::failures == 0 ? 0 : 1;
}
