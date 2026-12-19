// Statuses that are dropped: this file must not compile with warnings as
// errors, since mdl::Status is [[nodiscard]] and every call returns one.
// With MDL_TEST_KEPT defined each status is read, and it must compile, so
// that the first build fails for the dropped statuses and nothing else
// (check.sh builds both).

#include <optional>

#include "mdl.hpp"

#if defined(MDL_TEST_KEPT)
#define DROPPED(call) static_cast<void>((call) == mdl::Status::ok)
#else
#define DROPPED(call) call
#endif

int main() {
    mdl::Runtime runtime;
    mdl::Runtime other;
    mdl::Result<mdl::Nothing> problem;
    mdl::Result<mdl::Decoded> decoded;
    mdl::Result<mdl::EncodedCommand> encoded;
    mdl::Result<mdl::EncodedTelemetry> packet;
    mdl::Result<mdl::MaybeInstant> when;
    DROPPED(mdl::Runtime::open("store", runtime, problem));
    DROPPED(runtime.decode("lab", mdl::Message(), decoded));
    DROPPED(runtime.encode("lab", mdl::CommandRequest(), encoded));
    DROPPED(runtime.encode_telemetry("lab", mdl::TelemetryRequest(), packet));
    DROPPED(runtime.with_bindings(std::nullopt, other, problem));
    DROPPED(mdl::instant(mdl::EventTime(mdl::View()), std::nullopt, when));
    return 0;
}
