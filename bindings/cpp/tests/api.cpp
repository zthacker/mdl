// The typed API on a store whose definitions this test knows
// (bindings/c/examples/cases.rs writes it): each operation, each kind of
// value in and out, the statuses, and what a result holds after each.
//
// Usage: api STORE

#include <algorithm>
#include <array>
#include <cstdio>
#include <filesystem>
#include <string>
#include <system_error>
#include <vector>

#include "check.hpp"
#include "mdl.hpp"

namespace {

// A command sent and received: its arguments, target and link value come
// back as they went, and the defaults say so.
void commands(const mdl::Runtime& runtime) {
    mdl::CommandRequest request("lab_v1", "lab.go");
    const std::array<std::uint8_t, 3> steps = {1, 2, 3};
    request.argument("level", 7)
        .argument("mode", "ON")
        .argument("steps", mdl::list(steps))
        .target(9)
        .link("seq", std::uint16_t{0x0102});
    mdl::Result<mdl::EncodedCommand> encoded;
    CHECK(runtime.encode("lab", request, encoded) == mdl::Status::ok);
    CHECK(encoded.ok());
    const std::array<std::uint8_t, 10> sent = {1, 9, 1, 2, 7, 1, 3, 1, 2, 3};
    const mdl::Bytes payload = encoded->payload();
    CHECK(payload.size() == sent.size() &&
          std::equal(payload.begin(), payload.end(), sent.begin()));
    CHECK(encoded->family() == "lab" && encoded->set() == "lab_v1");
    CHECK(encoded->packet() == "GO" && encoded->command() == "lab.go");
    CHECK(encoded->def_version().size() == 64);
    CHECK(encoded->defaulted().size() == 0);
    CHECK(!encoded->deprecated().has_value());
    CHECK(encoded->record()["level"].uint64() == 7u);

    mdl::Result<mdl::DecodedCommand> received;
    CHECK(runtime.decode_command("lab", "lab_v1", mdl::Message().payload(payload), received) ==
          mdl::Status::ok);
    CHECK(received->command() == "lab.go" && received->packet() == "GO");
    CHECK(received->argument("level").uint64() == 7u);
    CHECK(received->argument("mode").text() == "ON");
    CHECK(received->argument("steps").size() == 3);
    // A message's ground time takes no part in decoding a command: one
    // that has it decodes the same.
    mdl::Result<mdl::DecodedCommand> timed;
    CHECK(runtime.decode_command("lab", "lab_v1", mdl::Message(payload, mdl::Instant{5, 0}),
                                 timed) == mdl::Status::ok);
    CHECK(timed->command() == "lab.go" && timed->argument("level").uint64() == 7u);
    CHECK(received->argument("steps")[2].uint64() == 3u);
    CHECK(received->argument("nope").is_absent());
    CHECK(received->target().uint64() == 9u);
    CHECK(received->link()["seq"].uint64() == 0x0102u);
    CHECK(received->def_version() == encoded->def_version());

    // What's left out takes its default, and the result names it.
    request.clear().set("lab_v1").command("lab.go").argument("level", 0).target(1).link("seq", 0);
    CHECK(runtime.encode("lab", request, encoded) == mdl::Status::ok);
    CHECK(encoded->defaulted().size() == 2);
    CHECK(encoded->defaulted()[0].text() == "mode");
    CHECK(encoded->payload().size() == 7);

    // A list of lists is written through the writer.
    request.clear().set("lab_v1").command("lab.go").argument("level", 1).target(1).link("seq", 0);
    request.argument_with("steps", [](mdl::Writer& to) {
        to.list(2);
        to.integer(4);
        to.integer(5);
    });
    CHECK(runtime.encode("lab", request, encoded) == mdl::Status::ok);
    CHECK(encoded->record()["steps"].size() == 2);

    // MDL's refusals are errors with codes; the result then holds no
    // command, and the next call's result replaces the error.
    request.clear().set("lab_v1").command("lab.go").argument("level", 256).target(1);
    CHECK(runtime.encode("lab", request, encoded) == mdl::Status::error);
    CHECK(!encoded.ok() && !encoded);
    CHECK(encoded.error().code() == "out_of_range");
    CHECK(!encoded.error().message().empty());
    CHECK(encoded.error().problems().size() == 0);
    CHECK(encoded->payload().empty() && encoded->packet().empty());
    // The error isn't the result: a result that isn't ok holds no value.
    CHECK(encoded->view().is_absent() && !encoded.value().view().has("code"));
    CHECK(encoded.invalid().empty());
    request.clear().set("lab_v1").command("lab.go").argument("level", 1);
    CHECK(runtime.encode("lab", request, encoded) == mdl::Status::error);
    CHECK(encoded.error().code() == "missing_target");
    request.target("not a number");
    CHECK(runtime.encode("lab", request, encoded) == mdl::Status::error);
    CHECK(encoded.error().code() == "target_type");
    CHECK(runtime.encode("nope", request, encoded) == mdl::Status::error);
    CHECK(encoded.error().code() == "unknown_family");
    CHECK(runtime.decode_command("lab", "lab_v1", mdl::Message(), received) ==
          mdl::Status::error);
    CHECK(!received.error().code().empty());
    CHECK(received->command().empty());
}

// Telemetry sent and received: each kind of param value goes in as its
// C++ type and comes back in a sample, with the packet's clock.
void telemetry(const mdl::Runtime& runtime) {
    const mdl::Instant epoch{1'767'225'600, 0}; // 2026-01-01T00:00:00Z
    mdl::TelemetryRequest request("lab_v1", "HK", "L1");
    request.param("lab.level", std::uint8_t{42})
        .param("lab.mode", "ON")
        .param("lab.volts", 3.3)
        .param("lab.rate", mdl::Vec3{mdl::Frame::body, 0.5, -0.25, 2.0})
        .param("lab.att", mdl::Quat{mdl::Frame::body, 0.5, -0.5, 0.25, 1.0})
        .at(mdl::Instant{epoch.seconds + 100, 0});
    mdl::Result<mdl::EncodedTelemetry> packet;
    CHECK(runtime.encode_telemetry("lab", request, packet) == mdl::Status::ok);
    CHECK(packet->payload().size() == 36);
    CHECK(packet->family() == "lab" && packet->metadata().kind() == mdl::Kind::object);
    CHECK(packet->packet() == "HK" && packet->set() == "lab_v1");
    CHECK(packet->native_id().text() == "L1");
    CHECK(packet->record()["t"].uint64() == 100u);
    CHECK(packet->record()["volts"].uint64() == 3300u);
    CHECK(packet->event_time().kind() == mdl::EventTime::Kind::at);
    CHECK(packet->event_time().time() == mdl::Instant{epoch.seconds + 100, 0});
    CHECK(!packet->booted().has_value());

    const mdl::Instant ground{epoch.seconds + 101, 500};
    mdl::Result<mdl::Decoded> decoded;
    CHECK(runtime.decode("lab", mdl::Message(packet->payload(), ground), decoded) ==
          mdl::Status::ok);
    CHECK(decoded->family() == "lab" && decoded->packet() == "HK");
    CHECK(decoded->asset() == "L1" && decoded->stand_in());
    CHECK(decoded->native_id().text() == "L1");
    CHECK(decoded->set() == "lab_v1" && decoded->def_version() == packet->def_version());
    CHECK(decoded->event_time().kind() == mdl::EventTime::Kind::at);
    CHECK(decoded->event_time().time() == mdl::Instant{epoch.seconds + 100, 0});
    CHECK(decoded->samples().size() == 5);
    CHECK(!decoded->booted().has_value());
    std::size_t seen = 0;
    for (const mdl::Sample sample : decoded->samples()) {
        seen += 1;
        CHECK(sample.good() && sample.quality() == "good");
        CHECK(!sample.index().has_value() && !sample.time_offset_ns().has_value());
    }
    CHECK(seen == 5);
    const auto level = decoded->sample("lab.level");
    CHECK(level && level->value().uint64() == 42u && level->path() == "level");
    CHECK(level && !level->unit().has_value());
    const auto mode = decoded->sample("lab.mode");
    CHECK(mode && mode->value().text() == "ON");
    const auto volts = decoded->sample("lab.volts");
    CHECK(volts && volts->unit() == "V");
    // 3300 raw at 0.001 V a count.
    CHECK(volts && volts->value().number() == 3300 * 0.001);
    const auto rate = decoded->sample("lab.rate");
    CHECK(rate && rate->path() == "rx,ry,rz");
    const auto vector = rate ? rate->vec3() : std::nullopt;
    CHECK(vector && vector->frame == mdl::Frame::body);
    CHECK(vector && vector->x == 0.5 && vector->y == -0.25 && vector->z == 2.0);
    CHECK(rate && !rate->quat().has_value());
    // A quaternion is one, scalar first, and isn't read as a vector.
    const auto att = decoded->sample("lab.att");
    const auto turned = att ? att->quat() : std::nullopt;
    CHECK(turned && turned->frame == mdl::Frame::body && turned->w == 0.5);
    CHECK(turned && turned->x == -0.5 && turned->y == 0.25 && turned->z == 1.0);
    CHECK(att && !att->vec3().has_value());
    CHECK(!decoded->sample("lab.nope").has_value());
    CHECK(decoded->record()["level"].uint64() == 42u);
    CHECK(decoded->engineering().size() == 11);
    // The samples are a range the standard library takes.
    const std::vector<mdl::Sample> kept(decoded->samples().begin(), decoded->samples().end());
    CHECK(kept.size() == 5 && kept[0].param() == "lab.level");
    auto sample = decoded->samples().begin();
    CHECK((*sample++).param() == "lab.level" && (*sample).param() == kept[1].param());
    CHECK(kept[1].param() != "lab.level");

    // A message with no ground time can't be decoded as telemetry: the
    // caller's mistake, said as one, and never read as 1970.
    CHECK(runtime.decode("lab", mdl::Message().payload(packet->payload()), decoded) ==
          mdl::Status::invalid);
    CHECK(decoded.invalid().starts_with("a decode request is an object of"));
    CHECK(decoded->packet().empty() && decoded->samples().size() == 0);
    mdl::Message reused(packet->payload(), ground);
    reused.clear().payload(packet->payload());
    CHECK(runtime.decode("lab", reused, decoded) == mdl::Status::invalid);
    CHECK(runtime.decode("lab", reused.ground_time(ground), decoded) == mdl::Status::ok);

    // A value that isn't good is the raw one, and says so: mode 5 is no
    // state.
    std::vector<std::uint8_t> odd(packet->payload().begin(), packet->payload().end());
    odd[5] = 5;
    CHECK(runtime.decode("lab", mdl::Message(odd, ground), decoded) == mdl::Status::ok);
    const auto unknown = decoded->sample("lab.mode");
    CHECK(unknown && !unknown->good() && unknown->quality() == "unknown_state");
    CHECK(unknown && unknown->value().uint64() == 5u);
    CHECK(decoded->sample("lab.level")->good());
    // An ok result has no error to read.
    CHECK(decoded.error().code().empty() && decoded.error().problems().is_absent());

    // Raw values go in as a record holds them, and a request is reused.
    request.clear()
        .set("lab_v1")
        .packet("HK")
        .native_id("L1")
        .raw("t", 5)
        .raw("level", 1)
        .raw("mode", 0)
        .raw("volts", 0)
        .raw("rx", 1.5f)
        .raw("ry", 0.0)
        .raw("rz", 0.0)
        .raw("qw", 1.0)
        .raw("qx", 0.0)
        .raw("qy", 0.0)
        .raw("qz", 0.0);
    CHECK(runtime.encode_telemetry("lab", request, packet) == mdl::Status::ok);
    CHECK(packet->record()["rx"].number() == 1.5);
    CHECK(packet->event_time().time() == mdl::Instant{epoch.seconds + 5, 0});

    // Several messages, one of them cut short: each has its own outcome.
    const std::array<std::uint8_t, 36> whole = {0, 0, 0, 1, 7, 1};
    const std::array<mdl::Message, 3> messages = {
        mdl::Message(whole, ground),
        mdl::Message(mdl::Bytes(whole).first(3), ground),
        mdl::Message(packet->payload(), ground),
    };
    mdl::Result<mdl::DecodedMany> many;
    CHECK(runtime.decode_many("lab", messages, many) == mdl::Status::ok);
    CHECK(many->size() == 3);
    CHECK((*many)[0].ok() && (*many)[0].decoded().sample("lab.level")->value().uint64() == 7u);
    CHECK(!(*many)[1].ok() && !(*many)[1].error().code().empty());
    CHECK((*many)[1].decoded().packet().empty());
    CHECK((*many)[2].ok() && (*many)[2].decoded().packet() == "HK");
    CHECK((*many)[2].error().code().empty());
    // One message with no ground time makes the request the caller's
    // mistake, as for decode, whatever the others hold.
    const std::array<mdl::Message, 2> untimed = {
        mdl::Message(whole, ground),
        mdl::Message().payload(whole),
    };
    CHECK(runtime.decode_many("lab", untimed, many) == mdl::Status::invalid);
    CHECK(many.invalid().starts_with("a decode_many request is an object of"));
    CHECK(many->size() == 0);
    const std::array<mdl::Message, 1> alone = {mdl::Message().payload(whole)};
    CHECK(runtime.decode_many("lab", alone, many) == mdl::Status::invalid);
    CHECK(many.invalid().starts_with("a decode_many request is an object of"));
    // None at all is a request, with nothing in its result.
    CHECK(runtime.decode_many("lab", {}, many) == mdl::Status::ok && many->size() == 0);

    // A value of the wrong kind is MDL's to refuse.
    request.clear().set("lab_v1").packet("HK").native_id("L1").param("lab.level", "seven");
    CHECK(runtime.encode_telemetry("lab", request, packet) == mdl::Status::error);
    CHECK(!packet.error().code().empty());

    // A cleared request keeps nothing: not the sender, the params or the
    // time. A native id is text from a std::string as from a literal.
    const std::string sender = "L1";
    request.at(mdl::Instant{epoch.seconds + 50, 0}).booted(epoch);
    request.clear().set("lab_v1").packet("HK");
    CHECK(runtime.encode_telemetry("lab", request, packet) == mdl::Status::invalid);
    CHECK(packet.invalid().starts_with("a native id is"));
    // The level that was "seven" is gone, and the clock is the raw one
    // given now, not the time given before.
    request.native_id(sender)
        .raw("t", 9)
        .param("lab.level", 3)
        .param("lab.mode", "SAFE")
        .param("lab.volts", 1.0)
        .param("lab.rate", mdl::Vec3{})
        .param("lab.att", mdl::Quat{});
    CHECK(runtime.encode_telemetry("lab", request, packet) == mdl::Status::ok);
    CHECK(packet->native_id().text() == "L1" && packet->record()["level"].uint64() == 3u);
    CHECK(packet->event_time().time() == mdl::Instant{epoch.seconds + 9, 0});
}

// A clock that counts from boot reads the request's boot instant, a
// cleared request has none, and the correlation packet teaches it back.
void boot_clock(const mdl::Runtime& runtime) {
    const mdl::Instant boot{1'767'225'600 + 1000, 0}; // 1000 s into 2026
    const mdl::Instant later{boot.seconds + 2, 500'000'000};
    const mdl::Instant ground{boot.seconds + 3, 0};
    mdl::TelemetryRequest request("rig_v1", "TICK", "R1");
    request.param("lab.level", 4).at(later).booted(boot);
    mdl::Result<mdl::EncodedTelemetry> packet;
    CHECK(runtime.encode_telemetry("rig", request, packet) == mdl::Status::ok);
    const std::array<std::uint8_t, 6> tick = {1, 0, 0, 0x09, 0xc4, 4}; // 2500 ms up
    CHECK(packet->payload().size() == tick.size() &&
          std::equal(tick.begin(), tick.end(), packet->payload().begin()));
    CHECK(packet->event_time().kind() == mdl::EventTime::Kind::since_boot);
    CHECK(packet->event_time().value() == 2500u && packet->event_time().unit() == "ms");
    CHECK(!packet->event_time().time().has_value());
    // Only the correlation packet says when the asset booted.
    CHECK(!packet->booted().has_value());

    mdl::Result<mdl::Decoded> decoded;
    CHECK(runtime.decode("rig", mdl::Message(tick, ground), decoded) == mdl::Status::ok);
    CHECK(decoded->packet() == "TICK" && decoded->asset() == "R1");
    CHECK(decoded->event_time().kind() == mdl::EventTime::Kind::since_boot);
    CHECK(decoded->event_time().value() == 2500u && decoded->event_time().unit() == "ms");
    CHECK(!decoded->booted().has_value());
    CHECK(decoded->sample("lab.level") && decoded->sample("lab.level")->value().uint64() == 4u);

    // A cleared request keeps no boot instant: the same packet at the
    // same time has nothing to set its clock by, and is refused. With the
    // boot instant given again it's the packet it was.
    request.clear().set("rig_v1").packet("TICK").native_id("R1").param("lab.level", 4).at(later);
    CHECK(runtime.encode_telemetry("rig", request, packet) == mdl::Status::error);
    CHECK(packet.error().code() == "missing_value");
    CHECK(runtime.encode_telemetry("rig", request.booted(boot), packet) == mdl::Status::ok);
    CHECK(packet->record()["up"].uint64() == 2500u);
    // Nor an event time: with the boot instant alone the clock isn't set
    // either, and takes a value like any field.
    request.clear().set("rig_v1").packet("TICK").native_id("R1").param("lab.level", 4);
    request.booted(boot);
    CHECK(runtime.encode_telemetry("rig", request, packet) == mdl::Status::error);
    CHECK(packet.error().code() == "missing_value");
    CHECK(runtime.encode_telemetry("rig", request.raw("up", 7), packet) == mdl::Status::ok);
    CHECK(packet->record()["up"].uint64() == 7u);
    CHECK(packet->event_time().value() == 7u);

    // The correlation packet holds the clock and the time since boot
    // together, which is when the asset booted.
    const mdl::Instant synced{boot.seconds + 2, 0};
    request.clear().set("rig_v1").packet("SYNC").native_id("R1").at(synced).booted(boot);
    CHECK(runtime.encode_telemetry("rig", request, packet) == mdl::Status::ok);
    CHECK(packet->record()["clock"].uint64() == 1002u && packet->record()["up"].uint64() == 2000u);
    CHECK(packet->booted() == boot);
    CHECK(runtime.decode("rig", mdl::Message(packet->payload(), ground), decoded) ==
          mdl::Status::ok);
    CHECK(decoded->packet() == "SYNC" && decoded->booted() == boot);
    CHECK(decoded->samples().size() == 0);
    // Which makes the first packet's time since boot an instant.
    const mdl::Bytes sync = packet->payload();
    const std::array<mdl::Message, 2> both = {mdl::Message(sync, ground),
                                              mdl::Message(tick, ground)};
    mdl::Result<mdl::DecodedMany> many;
    CHECK(runtime.decode_many("rig", both, many) == mdl::Status::ok && many->size() == 2);
    CHECK((*many)[0].decoded().booted() == boot && !(*many)[1].decoded().booted().has_value());
    mdl::Result<mdl::MaybeInstant> when;
    CHECK(mdl::instant((*many)[1].decoded().event_time(), (*many)[0].decoded().booted(), when) ==
          mdl::Status::ok);
    CHECK(when->instant() == later);
}

// What isn't decoding or encoding: describing the build, bindings, the
// instant an event time is, and a runtime with other bindings.
void lookups(const mdl::Runtime& runtime) {
    mdl::Result<mdl::Description> description;
    CHECK(runtime.describe(description) == mdl::Status::ok);
    CHECK(description->sets().size() == 2 && description->families().size() == 2);
    CHECK(description->sets()[0]["name"].text() == "lab_v1");
    CHECK(description->catalog()["catalog"]["params"].has("lab.level"));
    CHECK(description->catalog()["digest"].text().value_or("").size() == 64);
    CHECK(description->format() == 1u);
    CHECK(description->view().kind() == mdl::Kind::object);

    const mdl::Instant during{1'780'272'000, 0}; // 2026-06-01
    const mdl::Instant before{1'748'736'000, 0}; // 2025-06-01
    mdl::Result<mdl::Binding> binding;
    CHECK(runtime.binding("lab", "L1", before, binding) == mdl::Status::ok);
    CHECK(binding->found() && binding->asset() == "L1" && binding->stand_in());
    CHECK(binding->native_id().text() == "L1" && binding->family() == "lab");
    CHECK(runtime.binding("lab", 7, before, binding) == mdl::Status::ok);
    CHECK(binding->found() && binding->native_id().uint64() == 7u);
    CHECK(runtime.binding("lab", -7, before, binding) == mdl::Status::ok);
    CHECK(binding->native_id().int64() == -7);
    CHECK(runtime.asset("lab", "", before, binding) == mdl::Status::ok);
    CHECK(!binding->found() && binding->asset().empty());

    mdl::Result<mdl::Problems> warnings;
    CHECK(runtime.warnings(warnings) == mdl::Status::ok && warnings->size() == 0);

    const std::string row = "mdl_version = \"2.0\"\n\n[[binding]]\nfamily = \"lab\"\n"
                            "native_id = \"L1\"\nasset = \"bench\"\n"
                            "effective_from = \"2026-01-01T00:00:00Z\"\nset = ";
    const std::string bindings = row + "\"lab_v1\"\n";
    // Bindings that name a set the build lacks open, with a warning.
    const std::string stale = row + "\"lab_v9\"\n";
    mdl::Runtime bound;
    mdl::Result<mdl::Nothing> problem;
    CHECK(runtime.with_bindings(stale, bound, problem) == mdl::Status::ok);
    CHECK(bound.warnings(warnings) == mdl::Status::ok && warnings->size() == 1);
    CHECK(!(*warnings)[0]["code"].text().value_or("").empty());
    CHECK((*warnings)[0]["code"].text() != "native_id");
    CHECK(runtime.with_bindings(bindings, bound, problem) == mdl::Status::ok);
    CHECK(static_cast<bool>(bound));
    // The set is there now. What's left is a warning of its own: GO
    // holds its target in a byte, and this native id is text.
    CHECK(bound.warnings(warnings) == mdl::Status::ok && warnings->size() == 1);
    CHECK((*warnings)[0]["code"].text() == "native_id");
    CHECK(!(*warnings)[0]["message"].text().value_or("").empty());
    CHECK(bound.binding("lab", "L1", during, binding) == mdl::Status::ok);
    CHECK(binding->found() && binding->asset() == "bench" && !binding->stand_in());
    CHECK(binding->set() == "lab_v1");
    CHECK(bound.binding("lab", "L1", before, binding) == mdl::Status::ok);
    CHECK(!binding->found());
    CHECK(bound.asset("lab", "bench", during, binding) == mdl::Status::ok);
    CHECK(binding->found() && binding->native_id().text() == "L1");
    // The first runtime is as it was, and a refused bindings file leaves
    // the runtime it was to replace alone.
    CHECK(runtime.warnings(warnings) == mdl::Status::ok && warnings->size() == 0);
    CHECK(runtime.with_bindings("not a bindings file", bound, problem) == mdl::Status::error);
    CHECK(problem.error().code() == "invalid_toml");
    CHECK(bound.binding("lab", "L1", during, binding) == mdl::Status::ok && binding->found());
    mdl::Runtime unbound;
    CHECK(bound.with_bindings(std::nullopt, unbound, problem) == mdl::Status::ok);
    CHECK(unbound.warnings(warnings) == mdl::Status::ok && warnings->size() == 0);
    // Bindings that are empty text are an empty file, which states no
    // version: not the same as none.
    for (const std::string_view empty : {std::string_view(), std::string_view("")}) {
        CHECK(runtime.with_bindings(empty, unbound, problem) == mdl::Status::error);
        CHECK(problem.error().code() == "missing_version");
    }
    // Bindings whose rows aren't valid are refused, each row's problem
    // listed with its place in the file.
    const std::string twice = bindings + bindings.substr(bindings.find("[[binding]]"));
    CHECK(runtime.with_bindings(twice, bound, problem) == mdl::Status::error);
    CHECK(problem.error().code() == "invalid_bindings" && problem.error().problems().size() == 1);
    CHECK(problem.error().problems()[0]["code"].text() == "duplicate_binding");
    CHECK(problem.error().problems()[0]["path"].text() == "/binding/1/effective_from");
    CHECK(problem.error().message().starts_with("the bindings have problems"));
    // A second row with a set the build lacks and an id the family never
    // reads makes three warnings, each at its own place in the file.
    const std::string two = stale + "\n[[binding]]\nfamily = \"lab\"\nnative_id = \"L2\"\n"
                                    "asset = \"spare\"\nset = \"lab_v8\"\n"
                                    "effective_from = \"2026-01-01T00:00:00Z\"\n";
    CHECK(runtime.with_bindings(two, bound, problem) == mdl::Status::ok);
    CHECK(bound.warnings(warnings) == mdl::Status::ok && warnings->size() == 3);
    CHECK((*warnings)[0]["path"].text() == "/binding/0/set");
    CHECK((*warnings)[1]["path"].text() == "/binding/1/native_id");
    CHECK((*warnings)[1]["code"].text() == "native_id");
    CHECK((*warnings)[2]["path"].text() == "/binding/1/set");
    CHECK((*warnings)[2]["code"].text() == (*warnings)[0]["code"].text());
    CHECK((*warnings)[3].is_absent());

    // An event time since boot is an instant once the boot instant is
    // known; a ground time never is.
    const std::array<std::uint8_t, 32> since_boot = {
        0xa3, 0x64, 'k', 'i', 'n', 'd', 0x6a, 's', 'i', 'n', 'c', 'e', '_', 'b', 'o', 'o', 't',
        0x65, 'v', 'a', 'l', 'u', 'e', 0x18, 0x64, 0x64, 'u', 'n', 'i', 't', 0x62, 'm'};
    std::vector<std::uint8_t> bytes(since_boot.begin(), since_boot.end());
    bytes.push_back('s');
    const mdl::EventTime event_time{mdl::View(mdl::Bytes(bytes))};
    CHECK(event_time.kind() == mdl::EventTime::Kind::since_boot);
    CHECK(event_time.value() == 100u && event_time.unit() == "ms");
    CHECK(!event_time.time().has_value());
    mdl::Result<mdl::MaybeInstant> when;
    CHECK(mdl::instant(event_time, std::nullopt, when) == mdl::Status::ok);
    CHECK(!when->instant().has_value());
    CHECK(mdl::instant(event_time, mdl::Instant{10, 0}, when) == mdl::Status::ok);
    CHECK(when->instant() == mdl::Instant{10, 100'000'000});
}

// A runtime and a result are moved, not copied, and an empty runtime
// refuses every call as the caller's mistake.
void ownership(const char* store) {
    mdl::Runtime runtime;
    mdl::Result<mdl::Nothing> problem;
    CHECK(!runtime);
    CHECK(mdl::Runtime::open("no/such/store", runtime, problem) == mdl::Status::error);
    CHECK(problem.error().code() == "store_unreadable" && !runtime);
    CHECK(mdl::Runtime::open(store, runtime, problem) == mdl::Status::ok);
    CHECK(problem.ok() && problem.error().code().empty());
    // A second open into a runtime that holds one closes the first.
    CHECK(mdl::Runtime::open(store, runtime, problem) == mdl::Status::ok);
    // A failed one leaves it open.
    CHECK(mdl::Runtime::open("no/such/store", runtime, problem) == mdl::Status::error);
    CHECK(static_cast<bool>(runtime));

    mdl::Runtime moved(std::move(runtime));
    mdl::Runtime assigned;
    assigned = std::move(moved);
    mdl::Result<mdl::Description> first;
    CHECK(assigned.describe(first) == mdl::Status::ok);
    mdl::Result<mdl::Description> second(std::move(first));
    CHECK(second.ok() && second->sets().size() == 2);
    // What was moved from is empty, and takes a call again.
    CHECK(assigned.describe(first) == mdl::Status::ok);
    CHECK(first.ok() && first->sets().size() == 2 && second->sets().size() == 2);
    // So does one an open is given to say why it failed.
    mdl::Result<mdl::Nothing> was(std::move(problem));
    CHECK(mdl::Runtime::open("no/such/store", assigned, problem) == mdl::Status::error);
    CHECK(!problem.error().code().empty() && problem.error().code() == was.error().code());
    mdl::Result<mdl::Description> third;
    third = std::move(second);
    CHECK(third.ok() && third->sets().size() == 2);
    CHECK(assigned.describe(third) == mdl::Status::ok);

    const mdl::Runtime closed;
    CHECK(closed.describe(third) == mdl::Status::invalid);
    CHECK(third.invalid() == "the operation needs an opened store");
    CHECK(third.error().code().empty() && third->sets().size() == 0);
    mdl::Result<mdl::Nothing> none;
    mdl::Runtime other;
    CHECK(closed.with_bindings(std::nullopt, other, none) == mdl::Status::invalid);
    CHECK(none.invalid() == "the runtime is null" && !other);

    // The same store from its files' bytes: the manifest's, and each
    // artifact's, in whatever order the directory gives them.
    std::vector<std::vector<std::uint8_t>> files;
    std::vector<std::uint8_t> manifest;
    std::error_code failed;
    for (std::filesystem::directory_iterator at(store, failed), end; !failed && at != end;
         at.increment(failed)) {
        const std::string path = at->path().string();
        std::vector<std::uint8_t> bytes;
        if (std::FILE* file = std::fopen(path.c_str(), "rb")) {
            for (int c = std::fgetc(file); c != EOF; c = std::fgetc(file)) {
                bytes.push_back(static_cast<std::uint8_t>(c));
            }
            std::fclose(file);
        }
        if (at->path().filename() == "manifest.json") {
            manifest = std::move(bytes);
        } else {
            files.push_back(std::move(bytes));
        }
    }
    CHECK(!failed && !manifest.empty() && files.size() == 5);
    const std::vector<mdl::Bytes> artifacts(files.begin(), files.end());
    mdl::Runtime from_bytes;
    CHECK(mdl::Runtime::open_bytes(manifest, artifacts, from_bytes, problem) == mdl::Status::ok);
    mdl::Result<mdl::Description> theirs;
    CHECK(from_bytes.describe(theirs) == mdl::Status::ok && assigned.describe(third) == mdl::Status::ok);
    const mdl::Bytes from_files = theirs->view().encoded();
    const mdl::Bytes from_dir = third->view().encoded();
    CHECK(from_files.size() == from_dir.size() &&
          std::equal(from_files.begin(), from_files.end(), from_dir.begin()));
    // Without its artifacts the store isn't one, and the runtime it was
    // to replace is left open.
    CHECK(mdl::Runtime::open_bytes(manifest, {}, from_bytes, problem) == mdl::Status::error);
    CHECK(problem.error().code() == "store_unreadable" && static_cast<bool>(from_bytes));
    // With bindings, as from a directory.
    const std::string_view no_version = "";
    CHECK(mdl::Runtime::open_bytes(manifest, artifacts, from_bytes, problem, no_version) ==
          mdl::Status::error);
    CHECK(problem.error().code() == "missing_version");
}

} // namespace

int main(int argc, char** argv) {
    if (argc != 2) {
        std::fprintf(stderr, "usage: api STORE\n");
        return 2;
    }
    ownership(argv[1]);
    mdl::Runtime runtime;
    mdl::Result<mdl::Nothing> problem;
    if (mdl::Runtime::open(argv[1], runtime, problem) != mdl::Status::ok) {
        std::fprintf(stderr, "the store doesn't open\n");
        return 1;
    }
    commands(runtime);
    telemetry(runtime);
    boot_clock(runtime);
    lookups(runtime);
    std::printf("api: %d failed\n", check::failures);
    return check::failures == 0 ? 0 : 1;
}
