// Values on their own, with no store: what a view reads from bytes, what
// a writer writes, and that a view of bytes that aren't a value, cut
// short or random, reads nothing past them.
//
// Usage: values

#include <array>
#include <cstdio>
#include <ranges>
#include <string>
#include <type_traits>
#include <vector>

#include "check.hpp"
#include "mdl.hpp"

namespace {

using Buffer = std::vector<std::uint8_t>;

// What a request takes as a value, and what it mustn't: a pointer, an
// array or a plain enum converts to bool, and none of them is one; a
// character is a letter, not a number.
enum PlainEnum { plain_zero, plain_one };
enum class ScopedEnum { zero };
using mdl::detail::Value;
static_assert(Value<bool> && Value<int> && Value<std::uint8_t> && Value<std::int64_t>);
static_assert(Value<float> && Value<double>);
static_assert(Value<std::string_view> && Value<const char*> && Value<std::string>);
static_assert(Value<mdl::Bytes> && Value<std::array<std::uint8_t, 4>> && Value<Buffer>);
static_assert(Value<mdl::Instant> && Value<mdl::Vec3> && Value<mdl::Quat>);
static_assert(Value<mdl::View> && Value<mdl::Absent> && Value<mdl::List<int>>);
static_assert(!Value<void*> && !Value<const std::uint8_t*> && !Value<std::nullptr_t>);
static_assert(!Value<int[3]> && !Value<int (*)()>);
static_assert(!Value<PlainEnum> && !Value<ScopedEnum>);
static_assert(!Value<char> && !Value<wchar_t> && !Value<char8_t> && !Value<char32_t>);
static_assert(!Value<std::vector<int>> && !Value<std::optional<int>>);
// A list is a value when its items are.
static_assert(Value<mdl::List<mdl::List<int>>> && Value<mdl::List<std::string>>);
static_assert(!Value<mdl::List<char>> && !Value<mdl::List<void*>>);
static_assert(!Value<mdl::List<mdl::List<char>>>);
// Items, entries and samples are ranges.
static_assert(std::ranges::input_range<mdl::View::Items> &&
              std::ranges::input_range<mdl::View::Entries> &&
              std::ranges::input_range<mdl::Decoded::Samples>);
static_assert(std::is_constructible_v<mdl::NativeId, int> &&
              std::is_constructible_v<mdl::NativeId, std::string> &&
              std::is_constructible_v<mdl::NativeId, const char*>);
static_assert(!std::is_constructible_v<mdl::NativeId, bool> &&
              !std::is_constructible_v<mdl::NativeId, char> &&
              !std::is_constructible_v<mdl::NativeId, std::nullptr_t>);

mdl::View view(const Buffer& bytes) { return mdl::View(mdl::Bytes(bytes)); }

bool same(const Buffer& bytes, std::initializer_list<int> wanted) {
    if (bytes.size() != wanted.size()) {
        return false;
    }
    std::size_t at = 0;
    for (const int byte : wanted) {
        if (bytes[at++] != byte) {
            return false;
        }
    }
    return true;
}

// RFC 8949's own examples (appendix A), written and read back.
void scalars() {
    Buffer bytes;
    const auto written = [&](auto&& write) -> const Buffer& {
        bytes.clear();
        mdl::Writer to(bytes);
        write(to);
        return bytes;
    };
    CHECK(same(written([](mdl::Writer& to) { to.integer(0); }), {0x00}));
    CHECK(same(written([](mdl::Writer& to) { to.integer(23); }), {0x17}));
    CHECK(same(written([](mdl::Writer& to) { to.integer(24); }), {0x18, 0x18}));
    CHECK(same(written([](mdl::Writer& to) { to.integer(1000); }), {0x19, 0x03, 0xe8}));
    CHECK(same(written([](mdl::Writer& to) { to.integer(1'000'000); }),
               {0x1a, 0x00, 0x0f, 0x42, 0x40}));
    CHECK(same(written([](mdl::Writer& to) { to.integer(UINT64_MAX); }),
               {0x1b, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff}));
    CHECK(view(bytes).uint64() == UINT64_MAX && !view(bytes).int64().has_value());
    CHECK(same(written([](mdl::Writer& to) { to.integer(-1); }), {0x20}));
    CHECK(same(written([](mdl::Writer& to) { to.integer(-1000); }), {0x39, 0x03, 0xe7}));
    CHECK(view(bytes).int64() == -1000 && !view(bytes).uint64().has_value());
    CHECK(same(written([](mdl::Writer& to) { to.integer(INT64_MIN); }),
               {0x3b, 0x7f, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff}));
    CHECK(view(bytes).int64() == INT64_MIN);
    CHECK(same(written([](mdl::Writer& to) { to.integer(std::int8_t{-128}); }), {0x38, 0x7f}));
    CHECK(same(written([](mdl::Writer& to) { to.number(1.1); }),
               {0xfb, 0x3f, 0xf1, 0x99, 0x99, 0x99, 0x99, 0x99, 0x9a}));
    CHECK(view(bytes).number() == 1.1 && view(bytes).kind() == mdl::Kind::number);
    CHECK(!view(bytes).int64().has_value() && !view(bytes).text().has_value());
    CHECK(same(written([](mdl::Writer& to) { to.boolean(true); }), {0xf5}));
    CHECK(view(bytes).boolean() == true);
    CHECK(same(written([](mdl::Writer& to) { to.boolean(false); }), {0xf4}));
    CHECK(view(bytes).boolean() == false);
    CHECK(same(written([](mdl::Writer& to) { to.absent(); }), {0xf6}));
    CHECK(view(bytes).is_absent() && !view(bytes).boolean().has_value());
    CHECK(same(written([](mdl::Writer& to) { to.text("IETF"); }), {0x64, 'I', 'E', 'T', 'F'}));
    CHECK(view(bytes).text() == "IETF" && !view(bytes).bytes().has_value());
    CHECK(same(written([](mdl::Writer& to) { to.text(""); }), {0x60}));
    CHECK(view(bytes).text() == "");
    const std::array<std::uint8_t, 4> four = {1, 2, 3, 4};
    CHECK(same(written([&](mdl::Writer& to) { to.bytes(four); }), {0x44, 1, 2, 3, 4}));
    CHECK(view(bytes).bytes()->size() == 4 && (*view(bytes).bytes())[3] == 4);
    CHECK(!view(bytes).text().has_value());

    // An instant is RFC 9581's tag 1001 over seconds and nanoseconds.
    const mdl::Instant at{1'700'000'000, 123'456'789};
    CHECK(same(written([&](mdl::Writer& to) { to.instant(at); }),
               {0xd9, 0x03, 0xe9, 0xa2, 0x01, 0x1a, 0x65, 0x53, 0xf1, 0x00, 0x28, 0x1a, 0x07,
                0x5b, 0xcd, 0x15}));
    CHECK(view(bytes).instant() == at && view(bytes).kind() == mdl::Kind::instant);
    CHECK(!view(bytes).int64().has_value() && view(bytes).size() == 0);
    const mdl::Instant before{-1, 999'999'999};
    written([&](mdl::Writer& to) { to.instant(before); });
    CHECK(view(bytes).instant() == before);
    // Whole seconds alone, and the keys in either order.
    CHECK(view({0xd9, 0x03, 0xe9, 0xa1, 0x01, 0x05}).instant() == mdl::Instant{5, 0});
    CHECK(view({0xd9, 0x03, 0xe9, 0xa2, 0x28, 0x07, 0x01, 0x05}).instant() ==
          mdl::Instant{5, 7});
    // No seconds, another key, a billion nanoseconds, another tag.
    CHECK(!view({0xd9, 0x03, 0xe9, 0xa1, 0x28, 0x07}).instant().has_value());
    CHECK(!view({0xd9, 0x03, 0xe9, 0xa1, 0x02, 0x05}).instant().has_value());
    CHECK(!view({0xd9, 0x03, 0xe9, 0xa2, 0x01, 0x05, 0x28, 0x1a, 0x3b, 0x9a, 0xca, 0x00})
               .instant()
               .has_value());
    CHECK(view({0xc1, 0x05}).kind() == mdl::Kind::malformed);

    // Floats of 16 and 32 bits are read as the doubles they are.
    CHECK(view({0xf9, 0x3c, 0x00}).number() == 1.0);
    CHECK(view({0xf9, 0x00, 0x01}).number() == 5.960464477539063e-8);
    CHECK(view({0xf9, 0xc4, 0x00}).number() == -4.0);
    CHECK(view({0xf9, 0x7b, 0xff}).number() == 65504.0);
    CHECK(view({0xfa, 0x47, 0xc3, 0x50, 0x00}).number() == 100000.0);
    const double nan = *view({0xf9, 0x7e, 0x00}).number();
    CHECK(nan != nan);

    // Instants and nanoseconds.
    CHECK(mdl::Instant::from_unix_nanos(-1) == mdl::Instant{-1, 999'999'999});
    CHECK(mdl::Instant::from_unix_nanos(1'500'000'000) == mdl::Instant{1, 500'000'000});
    CHECK(mdl::Instant::from_unix_nanos(INT64_MIN).unix_nanos() == INT64_MIN);
    CHECK(mdl::Instant::from_unix_nanos(INT64_MAX).unix_nanos() == INT64_MAX);
    // One nanosecond past either end of 64 bits is none.
    CHECK(!(mdl::Instant{9'223'372'036, 854'775'808}).unix_nanos().has_value());
    CHECK(!(mdl::Instant{-9'223'372'037, 145'224'191}).unix_nanos().has_value());
    CHECK((mdl::Instant{-9'223'372'037, 145'224'192}).unix_nanos() == INT64_MIN);
    CHECK(!(mdl::Instant{INT64_MAX, 0}).unix_nanos().has_value());
    CHECK(!(mdl::Instant{INT64_MIN, 0}).unix_nanos().has_value());
    // Nanoseconds a second or more aren't an instant's.
    CHECK(!(mdl::Instant{5, 1'000'000'000}).unix_nanos().has_value());
    CHECK(!(mdl::Instant{9'223'372'035, UINT32_MAX}).unix_nanos().has_value());
    CHECK((mdl::Instant{5, 999'999'999}).unix_nanos() == 5'999'999'999);
    CHECK(mdl::frame_named("ECI_J2000") == mdl::Frame::eci_j2000);
    CHECK(!mdl::frame_named("eci_j2000").has_value());
}

// Lists and objects: items and entries in order, by index and by key.
void containers() {
    Buffer bytes;
    mdl::Writer to(bytes);
    to.object(3);
    to.text("a");
    to.integer(1);
    to.text("b");
    to.list(3);
    to.integer(2);
    to.list(0);
    to.object(1);
    to.text("c");
    to.absent();
    to.text("d");
    to.vec3(mdl::Vec3{mdl::Frame::ned, 1.0, 2.0, 3.0});
    const mdl::View object = view(bytes);
    CHECK(object.kind() == mdl::Kind::object && object.size() == 3);
    CHECK(object["a"].int64() == 1 && object.has("a"));
    CHECK(!object.has("z") && object["z"].is_absent());
    CHECK(object["b"].size() == 3 && object["b"][0].uint64() == 2u);
    CHECK(object["b"][1].kind() == mdl::Kind::list && object["b"][1].size() == 0);
    CHECK(object["b"][2]["c"].is_absent() && object["b"][2].has("c"));
    CHECK(object["b"][3].is_absent() && object[0].is_absent());
    CHECK(object["d"]["frame"].text() == "NED" && object["d"]["z"].number() == 3.0);
    std::size_t count = 0;
    for (const mdl::View item : object["b"].items()) {
        count += 1;
        CHECK(item.kind() != mdl::Kind::malformed);
    }
    CHECK(count == 3);
    std::string keys;
    for (const mdl::View::Entry entry : object.entries()) {
        keys += entry.key;
    }
    CHECK(keys == "abd");
    for (const mdl::View item : object["b"][1].items()) {
        CHECK(item.is_absent() && false);
    }
    for (const mdl::View::Entry entry : object["a"].entries()) {
        CHECK(entry.key.empty() && false);
    }
    // A value's own bytes, given back whole.
    Buffer copy;
    mdl::Writer(copy).value(object["b"]);
    CHECK(view(copy).size() == 3 && view(copy)[2].has("c"));
    CHECK(object.encoded().size() == bytes.size());
    Buffer nothing;
    mdl::Writer(nothing).value(mdl::View());
    CHECK(same(nothing, {0xf6}));

    // A list, apart from bytes: the same eight-bit values, written each
    // way, a C array of them among the bytes; and each other kind a
    // request takes, as itself.
    const std::array<std::uint8_t, 2> two = {7, 8};
    const std::uint8_t raw[2] = {7, 8};
    const char* no_text = nullptr;
    Buffer written;
    mdl::detail::Entries entries;
    entries.add("l", mdl::list(two));
    entries.add("b", mdl::Bytes(two));
    entries.add("array", two);
    entries.add("raw", raw);
    entries.add("flag", true);
    entries.add("text", std::string("abc"));
    entries.add("no_text", no_text);
    entries.add("none", mdl::Absent{});
    entries.add("float", 1.5f);
    entries.add("small", std::int8_t{-3});
    entries.add("again", object["b"]);
    const std::array<mdl::List<std::uint8_t>, 2> rows = {mdl::list(two), mdl::list(raw)};
    entries.add("rows", mdl::list(rows));
    CHECK(entries.count() == 12);
    mdl::Writer to_entries(written);
    entries.write(to_entries);
    const mdl::View given = view(written);
    CHECK(given.size() == 12);
    CHECK(given["rows"].size() == 2 && given["rows"][1][0].uint64() == 7u);
    CHECK(given["l"].kind() == mdl::Kind::list && given["l"][1].uint64() == 8u);
    for (const char* key : {"b", "array", "raw"}) {
        CHECK(given[key].kind() == mdl::Kind::bytes && given[key].bytes()->size() == 2);
    }
    CHECK(given["flag"].boolean() == true && given["text"].text() == "abc");
    CHECK(given["no_text"].is_absent() && given.has("no_text"));
    CHECK(given["none"].is_absent() && given["float"].number() == 1.5);
    CHECK(given["small"].int64() == -3 && given["again"].size() == 3);
    entries.clear();
    CHECK(entries.count() == 0);

    // Items and entries are iterators the standard library takes.
    const std::vector<mdl::View> items(object["b"].items().begin(), object["b"].items().end());
    CHECK(items.size() == 3 && items[0].uint64() == 2u);
    auto at = object.entries().begin();
    CHECK((*at++).key == "a" && (*at).key == "b");
    CHECK(std::ranges::distance(object["b"].items()) == 3);
    CHECK(std::ranges::distance(object.entries()) == 3);
    // An iterator made from nothing is the end.
    CHECK(mdl::View::Items::Iterator() == object["b"].items().end());
    CHECK(mdl::View::Entries::Iterator() == object.entries().end());
    auto item = object["b"].items().begin();
    CHECK((*item++).uint64() == 2u && (*item).kind() == mdl::Kind::list);

    // A native id that is text behind a null pointer is empty text, and
    // not the number 0.
    Buffer id;
    mdl::Writer(id).native_id(mdl::NativeId(no_text));
    CHECK(same(id, {0x60}));
}

// Bytes that aren't a value: nothing is read past them, whatever they
// claim, and every accessor gives nothing.
void hostile() {
    CHECK(mdl::View().is_absent() && mdl::View().size() == 0);
    // No bytes are no value, wherever they'd have been.
    const std::array<std::uint8_t, 1> one = {0x01};
    CHECK(view({}).is_absent());
    CHECK(mdl::View(mdl::Bytes(one).first(0)).is_absent());
    for (const Buffer& cut :
         {Buffer{0x18}, Buffer{0x19, 0x01}, Buffer{0xfb, 0, 0}, Buffer{0x62, 'a'},
          Buffer{0x82, 0x01}, Buffer{0xa1, 0x61, 'a'}, Buffer{0xd9, 0x03, 0xe9},
          Buffer{0x9b, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0x01},
          Buffer{0xbb, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0x61, 'k', 0x01},
          Buffer{0x5b, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0x01},
          Buffer{0x1c}, Buffer{0x9f, 0x01, 0xff}, Buffer{0xf7}}) {
        const mdl::View value = view(cut);
        // Text and bytes that are cut short aren't read as shorter ones,
        // and a count the bytes couldn't hold is no size to loop to.
        CHECK(!value.text().has_value() && !value.bytes().has_value());
        CHECK(value.size() <= cut.size());
        CHECK(value.encoded().size() <= cut.size());
        std::size_t walked = 0;
        for (const mdl::View item : value.items()) {
            walked += item.encoded().size();
        }
        for (const mdl::View::Entry entry : value.entries()) {
            walked += entry.key.size() + entry.value.encoded().size();
        }
        CHECK(walked <= 2 * cut.size());
        CHECK(value["k"].encoded().size() <= cut.size());
        CHECK(value[5].is_absent() || value[5].encoded().size() <= cut.size());
        CHECK(!value.instant().has_value());
    }

    // A count of more than the bytes could hold is no size, and nothing to
    // walk: a list's items are a byte each at least, an object's entries
    // two.
    const Buffer three_items = {0x83, 0x01, 0x02};
    const Buffer two_entries = {0xa2, 0x61, 'a', 0x01};
    CHECK(view(three_items).size() == 0 && view(two_entries).size() == 0);
    CHECK(view(three_items).items().begin() == view(three_items).items().end());
    CHECK(view(two_entries).entries().begin() == view(two_entries).entries().end());
    CHECK(view({0xa2, 0x61, 'a', 0x01, 0x61}).size() == 2);
    CHECK(!view(two_entries).has("a") && view(two_entries)["a"].is_absent());

    // Random bytes, read every way a view can be: under the sanitizers,
    // a read past the end fails the run.
    std::uint64_t state = 0x9e3779b97f4a7c15u;
    const auto next = [&]() {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        return state;
    };
    std::size_t read = 0;
    for (int round = 0; round < 200'000; round++) {
        Buffer bytes(next() % 24);
        for (std::uint8_t& byte : bytes) {
            // Mostly the heads of lists, objects, text and tags.
            const std::uint64_t drawn = next();
            byte = static_cast<std::uint8_t>(drawn % 4 == 0 ? drawn >> 8
                                                           : 0x60 + (drawn >> 8) % 0x80);
        }
        const mdl::View value = view(bytes);
        read += value.encoded().size() + value.size() % 7;
        read += value.text().value_or("").size() + value.bytes().value_or(mdl::Bytes()).size();
        read += value.instant().has_value() ? 1u : 0u;
        read += value["a"].encoded().size() + value[1].encoded().size();
        std::size_t limit = 64;
        for (const mdl::View item : value.items()) {
            read += item.encoded().size() + static_cast<std::size_t>(item.kind());
            if (--limit == 0) {
                break;
            }
        }
        limit = 64;
        for (const mdl::View::Entry entry : value.entries()) {
            read += entry.key.size() + entry.value.encoded().size();
            if (--limit == 0) {
                break;
            }
        }
    }
    CHECK(read > 0);
}

} // namespace

int main() {
    scalars();
    containers();
    hostile();
    std::printf("values: %d failed\n", check::failures);
    return check::failures == 0 ? 0 : 1;
}
