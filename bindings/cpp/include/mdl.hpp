// MDL's runtime API (spec/api.md) in C++, over the C ABI (mdl.h).
//
// Header-only, C++20 or later, and usable with exceptions and RTTI turned
// off: nothing here throws, and every call returns a mdl::Status. A
// result is read through views into bytes the result object owns and
// reuses, so a caller frees nothing per message, and once its objects
// have grown to their working size this header allocates nothing.
//
// This header and the library come from one release of MDL.

#ifndef MDL_HPP
#define MDL_HPP

// MSVC says which standard it compiles in _MSVC_LANG, and leaves
// __cplusplus at C++98's value unless asked.
#if defined(_MSVC_LANG)
#if _MSVC_LANG < 202002L
#error "mdl.hpp needs C++20 or later"
#endif
#elif __cplusplus < 202002L
#error "mdl.hpp needs C++20 or later"
#endif

#include <bit>
#include <concepts>
#include <cstddef>
#include <cstdint>
#include <cstring>
#include <iterator>
#include <optional>
#include <ranges>
#include <span>
#include <string>
#include <string_view>
#include <type_traits>
#include <utility>
#include <vector>

#include "mdl.h"

namespace mdl {

// This header's release, which is the mdl.h's it's built with.
inline constexpr std::string_view version = "0.7.0";
static_assert(version == MDL_VERSION, "mdl.hpp and mdl.h are from different releases of MDL");

// What a call did (mdl.h's statuses).
enum class [[nodiscard]] Status : std::uint32_t {
    // The result is there to read.
    ok = MDL_OK,
    // MDL refused: the result's error() says why (spec/api.md section 4).
    error = MDL_ERROR,
    // The request wasn't one the call takes: the result's invalid() says
    // what was expected. A bug in the caller, or in this header.
    invalid = MDL_INVALID,
    // A bug in MDL, caught: the result's invalid() holds what it said.
    panic = MDL_PANIC,
};

// An instant: whole seconds since 1970-01-01T00:00:00Z, every day counted
// as 86,400 of them, and the nanoseconds past them.
struct Instant {
    std::int64_t seconds = 0;
    std::uint32_t nanos = 0;

    // The instant so many nanoseconds after (or before) the epoch.
    static constexpr Instant from_unix_nanos(std::int64_t nanos) noexcept {
        constexpr std::int64_t second = 1'000'000'000;
        std::int64_t whole = nanos / second;
        std::int64_t rest = nanos % second;
        if (rest < 0) {
            whole -= 1;
            rest += second;
        }
        return Instant{whole, static_cast<std::uint32_t>(rest)};
    }

    // Nanoseconds since the epoch, where 64 bits hold them (years 1677 to
    // 2262).
    constexpr std::optional<std::int64_t> unix_nanos() const noexcept {
        constexpr std::int64_t second = 1'000'000'000;
        constexpr std::int64_t most = INT64_MAX / second;
        const auto past = static_cast<std::int64_t>(nanos);
        // Nanoseconds are below a second in an instant; a struct filled
        // otherwise is none.
        if (past >= second || seconds > most || seconds < -most - 1) {
            return std::nullopt;
        }
        if (seconds == most && past > INT64_MAX % second) {
            return std::nullopt;
        }
        if (seconds == -most - 1) {
            // Counted back from the second after, which 64 bits hold.
            const std::int64_t back = past - second;
            if (back < INT64_MIN + most * second) {
                return std::nullopt;
            }
            return -most * second + back;
        }
        return seconds * second + past;
    }

    friend constexpr bool operator==(const Instant&, const Instant&) = default;
};

using Bytes = std::span<const std::uint8_t>;

// What a value is (spec/api.md section 1).
enum class Kind : std::uint8_t {
    absent,
    boolean,
    integer,
    number,
    text,
    bytes,
    instant,
    list,
    object,
    // Bytes that aren't a value. The library never gives these; a view of
    // a caller's own bytes can.
    malformed,
};

namespace detail {

// One CBOR data item's head.
struct Head {
    std::uint8_t major = 0;
    std::uint8_t info = 0;
    std::uint64_t argument = 0;
    // The head's own bytes; 0 when there aren't enough to hold one.
    std::size_t size = 0;
};

inline Head head(const std::uint8_t* at, const std::uint8_t* end) noexcept {
    if (at == nullptr || at >= end) {
        return Head{};
    }
    Head read;
    read.major = static_cast<std::uint8_t>(*at >> 5);
    read.info = static_cast<std::uint8_t>(*at & 0x1f);
    std::size_t extra = 0;
    if (read.info < 24) {
        read.argument = read.info;
    } else if (read.info <= 27) {
        extra = std::size_t{1} << (read.info - 24);
    } else if (read.major != 7) {
        return Head{};
    }
    if (static_cast<std::size_t>(end - at) < 1 + extra) {
        return Head{};
    }
    for (std::size_t byte = 0; byte < extra; byte++) {
        read.argument = (read.argument << 8) | at[1 + byte];
    }
    read.size = 1 + extra;
    return read;
}

inline constexpr std::uint64_t time_tag = 1001;

// Where the item at `at` ends, or null when it runs past `end` or isn't
// one. No recursion: `open` counts the items still to pass.
inline const std::uint8_t* skip(const std::uint8_t* at, const std::uint8_t* end) noexcept {
    std::uint64_t open = 1;
    while (open > 0) {
        const Head read = head(at, end);
        if (read.size == 0) {
            return nullptr;
        }
        at += read.size;
        open -= 1;
        const auto left = static_cast<std::uint64_t>(end - at);
        switch (read.major) {
        case 2:
        case 3:
            if (read.argument > left) {
                return nullptr;
            }
            at += read.argument;
            break;
        case 4:
            if (read.argument > left) {
                return nullptr;
            }
            open += read.argument;
            break;
        case 5:
            if (read.argument > left / 2) {
                return nullptr;
            }
            open += 2 * read.argument;
            break;
        case 6:
            open += 1;
            break;
        default:
            break;
        }
    }
    return at;
}

} // namespace detail

// One value, read in place from bytes that outlive the view: a result
// object's, until that object is next given to a call.
//
// Each accessor gives its value only when the value is of that kind, so
// reading the wrong kind is an empty optional and never a guess. A view
// of nothing is absent.
class View {
public:
    constexpr View() noexcept = default;

    // The value `bytes` holds; they must be one whole value's. No bytes
    // are no value: absent.
    explicit View(Bytes bytes) noexcept
        : at_(bytes.empty() ? nullptr : bytes.data()),
          end_(bytes.empty() ? nullptr : bytes.data() + bytes.size()) {}

    Kind kind() const noexcept {
        if (at_ == nullptr) {
            return Kind::absent;
        }
        const detail::Head read = detail::head(at_, end_);
        if (read.size == 0) {
            return Kind::malformed;
        }
        switch (read.major) {
        case 0:
        case 1:
            return Kind::integer;
        case 2:
            return Kind::bytes;
        case 3:
            return Kind::text;
        case 4:
            return Kind::list;
        case 5:
            return Kind::object;
        case 6:
            return read.argument == detail::time_tag ? Kind::instant : Kind::malformed;
        default:
            switch (read.info) {
            case 20:
            case 21:
                return Kind::boolean;
            case 22:
                return Kind::absent;
            case 25:
            case 26:
            case 27:
                return Kind::number;
            default:
                return Kind::malformed;
            }
        }
    }

    bool is_absent() const noexcept { return kind() == Kind::absent; }

    std::optional<bool> boolean() const noexcept {
        if (kind() != Kind::boolean) {
            return std::nullopt;
        }
        return detail::head(at_, end_).info == 21;
    }

    // An integer that a signed 64-bit integer holds.
    std::optional<std::int64_t> int64() const noexcept {
        if (kind() != Kind::integer) {
            return std::nullopt;
        }
        const detail::Head read = detail::head(at_, end_);
        if (read.argument > static_cast<std::uint64_t>(INT64_MAX)) {
            return std::nullopt;
        }
        const auto magnitude = static_cast<std::int64_t>(read.argument);
        return read.major == 0 ? magnitude : -1 - magnitude;
    }

    // An integer that isn't negative.
    std::optional<std::uint64_t> uint64() const noexcept {
        if (kind() != Kind::integer) {
            return std::nullopt;
        }
        const detail::Head read = detail::head(at_, end_);
        if (read.major != 0) {
            return std::nullopt;
        }
        return read.argument;
    }

    // A float. An integer isn't one: its kind says so.
    std::optional<double> number() const noexcept {
        if (kind() != Kind::number) {
            return std::nullopt;
        }
        const detail::Head read = detail::head(at_, end_);
        if (read.info == 27) {
            return std::bit_cast<double>(read.argument);
        }
        if (read.info == 26) {
            return static_cast<double>(
                std::bit_cast<float>(static_cast<std::uint32_t>(read.argument)));
        }
        return half(static_cast<std::uint16_t>(read.argument));
    }

    // Text, when all of it is there.
    std::optional<std::string_view> text() const noexcept {
        if (kind() != Kind::text) {
            return std::nullopt;
        }
        const std::optional<Bytes> held = payload();
        if (!held) {
            return std::nullopt;
        }
        return std::string_view(reinterpret_cast<const char*>(held->data()), held->size());
    }

    // Bytes, when all of them are there.
    std::optional<Bytes> bytes() const noexcept {
        if (kind() != Kind::bytes) {
            return std::nullopt;
        }
        return payload();
    }

    std::optional<Instant> instant() const noexcept {
        if (kind() != Kind::instant) {
            return std::nullopt;
        }
        const detail::Head tag = detail::head(at_, end_);
        const View map(at_ + tag.size, end_);
        const detail::Head opened = detail::head(map.at_, map.end_);
        if (opened.size == 0 || opened.major != 5) {
            return std::nullopt;
        }
        Instant read;
        bool seconds = false;
        const std::uint8_t* at = map.at_ + opened.size;
        for (std::uint64_t entry = 0; entry < opened.argument; entry++) {
            const View key(at, end_);
            const std::uint8_t* value_at = detail::skip(at, end_);
            if (value_at == nullptr) {
                return std::nullopt;
            }
            const View value(value_at, end_);
            const std::optional<std::int64_t> named = key.int64();
            const std::optional<std::int64_t> given = value.int64();
            if (!named || !given) {
                return std::nullopt;
            }
            if (*named == 1) {
                read.seconds = *given;
                seconds = true;
            } else if (*named == -9 && *given >= 0 && *given < 1'000'000'000) {
                read.nanos = static_cast<std::uint32_t>(*given);
            } else {
                return std::nullopt;
            }
            at = detail::skip(value_at, end_);
            if (at == nullptr) {
                return std::nullopt;
            }
        }
        if (!seconds) {
            return std::nullopt;
        }
        return read;
    }

    // How many items a list has, or entries an object; 0 for anything
    // else, and for a count the bytes after it couldn't hold.
    std::size_t size() const noexcept {
        const Kind held = kind();
        if (held != Kind::list && held != Kind::object) {
            return 0;
        }
        const detail::Head opened = detail::head(at_, end_);
        const auto left = static_cast<std::uint64_t>(end_ - (at_ + opened.size));
        if (opened.argument > (held == Kind::list ? left : left / 2)) {
            return 0;
        }
        return static_cast<std::size_t>(opened.argument);
    }

    // A list's item at `index`; absent past its end, and for what isn't a
    // list.
    View operator[](std::size_t index) const noexcept {
        if (kind() != Kind::list || index >= size()) {
            return View();
        }
        const std::uint8_t* at = at_ + detail::head(at_, end_).size;
        for (std::size_t passed = 0; passed < index && at != nullptr; passed++) {
            at = detail::skip(at, end_);
        }
        return at == nullptr ? View() : View(at, end_);
    }

    // An object's value under `key`; absent when it has no such key, and
    // for what isn't an object. has() tells a key that's missing from one
    // whose value is absent. A key is text, never a null pointer: `[0]`
    // is an index.
    View operator[](std::string_view key) const noexcept {
        return find(key).value_or(View());
    }

    bool has(std::string_view key) const noexcept { return find(key).has_value(); }

    // One entry of an object.
    struct Entry;

    // A list's items, or an object's entries, in order: for range-for.
    class Items;
    class Entries;
    Items items() const noexcept;
    Entries entries() const noexcept;

    // The bytes of this value alone, as the library wrote them: a value
    // can be given back in a request by writing these.
    Bytes encoded() const noexcept {
        if (at_ == nullptr) {
            return Bytes();
        }
        const std::uint8_t* past = detail::skip(at_, end_);
        if (past == nullptr) {
            return Bytes();
        }
        return Bytes(at_, static_cast<std::size_t>(past - at_));
    }

private:
    friend class Items;
    friend class Entries;

    View(const std::uint8_t* at, const std::uint8_t* end) noexcept : at_(at), end_(end) {}

    // A text's or a byte string's content; none when it's cut short.
    std::optional<Bytes> payload() const noexcept {
        const detail::Head read = detail::head(at_, end_);
        const std::uint8_t* start = at_ + read.size;
        if (read.argument > static_cast<std::uint64_t>(end_ - start)) {
            return std::nullopt;
        }
        return Bytes(start, static_cast<std::size_t>(read.argument));
    }

    std::optional<View> find(std::string_view key) const noexcept {
        if (kind() != Kind::object || size() == 0) {
            return std::nullopt;
        }
        const detail::Head opened = detail::head(at_, end_);
        const std::uint8_t* at = at_ + opened.size;
        for (std::uint64_t entry = 0; entry < opened.argument; entry++) {
            const View name(at, end_);
            const std::uint8_t* value_at = detail::skip(at, end_);
            if (value_at == nullptr) {
                return std::nullopt;
            }
            if (name.text() == key) {
                return View(value_at, end_);
            }
            at = detail::skip(value_at, end_);
            if (at == nullptr) {
                return std::nullopt;
            }
        }
        return std::nullopt;
    }

    // The double a 16-bit float is, exactly.
    static double half(std::uint16_t bits) noexcept {
        const std::uint64_t sign = static_cast<std::uint64_t>(bits >> 15) << 63;
        const int exponent = (bits >> 10) & 0x1f;
        const std::uint64_t fraction = bits & 0x3ffu;
        if (exponent == 31) {
            return std::bit_cast<double>(sign | 0x7ff0'0000'0000'0000u | (fraction << 42));
        }
        // 2^power as a double's bits; every power here is a normal
        // double's exponent.
        const auto two_to = [](int power) {
            return std::bit_cast<double>(static_cast<std::uint64_t>(1023 + power) << 52);
        };
        const double magnitude = exponent == 0
            ? static_cast<double>(fraction) * two_to(-24)
            : static_cast<double>(fraction + 1024) * two_to(exponent - 25);
        return std::bit_cast<double>(std::bit_cast<std::uint64_t>(magnitude) | sign);
    }

    const std::uint8_t* at_ = nullptr;
    const std::uint8_t* end_ = nullptr;
};

struct View::Entry {
    std::string_view key;
    View value;
};

class View::Items {
public:
    class Iterator {
    public:
        using iterator_category = std::input_iterator_tag;
        using value_type = View;
        using difference_type = std::ptrdiff_t;
        using pointer = void;
        using reference = View;

        Iterator() noexcept = default;
        View operator*() const noexcept { return View(at_, end_); }
        Iterator& operator++() noexcept {
            at_ = left_ > 1 ? detail::skip(at_, end_) : nullptr;
            left_ = at_ == nullptr ? 0 : left_ - 1;
            return *this;
        }
        Iterator operator++(int) noexcept {
            const Iterator before = *this;
            ++*this;
            return before;
        }
        friend bool operator==(const Iterator& a, const Iterator& b) noexcept {
            return a.left_ == b.left_;
        }

    private:
        friend class Items;
        Iterator(const std::uint8_t* at, const std::uint8_t* end, std::uint64_t left) noexcept
            : at_(at), end_(end), left_(left) {}
        const std::uint8_t* at_ = nullptr;
        const std::uint8_t* end_ = nullptr;
        std::uint64_t left_ = 0;
    };

    Iterator begin() const noexcept { return Iterator(at_, end_, count_); }
    Iterator end() const noexcept { return Iterator(nullptr, end_, 0); }

private:
    friend class View;
    Items(const std::uint8_t* at, const std::uint8_t* end, std::uint64_t count) noexcept
        : at_(at), end_(end), count_(count) {}
    const std::uint8_t* at_;
    const std::uint8_t* end_;
    std::uint64_t count_;
};

class View::Entries {
public:
    class Iterator {
    public:
        using iterator_category = std::input_iterator_tag;
        using value_type = Entry;
        using difference_type = std::ptrdiff_t;
        using pointer = void;
        using reference = Entry;

        Iterator() noexcept = default;
        Entry operator*() const noexcept {
            const View key(at_, end_);
            const std::uint8_t* value_at = detail::skip(at_, end_);
            return Entry{key.text().value_or(std::string_view()),
                         value_at == nullptr ? View() : View(value_at, end_)};
        }
        Iterator& operator++() noexcept {
            const std::uint8_t* value_at = detail::skip(at_, end_);
            at_ = value_at != nullptr && left_ > 1 ? detail::skip(value_at, end_) : nullptr;
            left_ = at_ == nullptr ? 0 : left_ - 1;
            return *this;
        }
        Iterator operator++(int) noexcept {
            const Iterator before = *this;
            ++*this;
            return before;
        }
        friend bool operator==(const Iterator& a, const Iterator& b) noexcept {
            return a.left_ == b.left_;
        }

    private:
        friend class Entries;
        Iterator(const std::uint8_t* at, const std::uint8_t* end, std::uint64_t left) noexcept
            : at_(at), end_(end), left_(left) {}
        const std::uint8_t* at_ = nullptr;
        const std::uint8_t* end_ = nullptr;
        std::uint64_t left_ = 0;
    };

    Iterator begin() const noexcept { return Iterator(at_, end_, count_); }
    Iterator end() const noexcept { return Iterator(nullptr, end_, 0); }

private:
    friend class View;
    Entries(const std::uint8_t* at, const std::uint8_t* end, std::uint64_t count) noexcept
        : at_(at), end_(end), count_(count) {}
    const std::uint8_t* at_;
    const std::uint8_t* end_;
    std::uint64_t count_;
};

inline View::Items View::items() const noexcept {
    if (kind() != Kind::list || size() == 0) {
        return Items(nullptr, end_, 0);
    }
    const detail::Head opened = detail::head(at_, end_);
    return Items(at_ + opened.size, end_, opened.argument);
}

inline View::Entries View::entries() const noexcept {
    if (kind() != Kind::object || size() == 0) {
        return Entries(nullptr, end_, 0);
    }
    const detail::Head opened = detail::head(at_, end_);
    return Entries(at_ + opened.size, end_, opened.argument);
}


namespace detail {

// An integer type a value can be: not bool, and not a character type,
// whose values are letters. std::uint8_t and std::int8_t are integers.
template <typename T>
concept Integer = std::integral<T> && !std::same_as<T, bool> && !std::same_as<T, char> &&
                  !std::same_as<T, wchar_t> && !std::same_as<T, char8_t> &&
                  !std::same_as<T, char16_t> && !std::same_as<T, char32_t>;

// Text behind a pointer, which may be null: then no text.
inline constexpr std::string_view text_at(const char* text) noexcept {
    return text == nullptr ? std::string_view() : std::string_view(text);
}

} // namespace detail

// A native id: an integer, or text. It holds text by reference, so the
// text must last until the id is given to a request, which copies it.
class NativeId {
public:
    template <detail::Integer T>
    constexpr NativeId(T number) noexcept {
        if constexpr (std::is_signed_v<T>) {
            negative_ = number < 0;
            magnitude_ = negative_ ? static_cast<std::uint64_t>(-(number + 1))
                                   : static_cast<std::uint64_t>(number);
        } else {
            magnitude_ = number;
        }
    }
    constexpr NativeId(std::string_view text) noexcept : text_(text), is_text_(true) {}
    constexpr NativeId(const char* text) noexcept : text_(detail::text_at(text)), is_text_(true) {}
    NativeId(const std::string& text) noexcept : text_(text), is_text_(true) {}
    NativeId(std::nullptr_t) = delete;

private:
    friend class Writer;
    std::string_view text_;
    // For an integer: itself when it isn't negative, else -1 - itself, as
    // CBOR writes one.
    std::uint64_t magnitude_ = 0;
    bool negative_ = false;
    bool is_text_ = false;
};

// A frame a vector is in (spec/api.md section 3.1), by its name in
// results.
enum class Frame : std::uint8_t { ecef, eci_j2000, body, ned, enu, geodetic };

inline constexpr std::string_view frame_name(Frame frame) noexcept {
    switch (frame) {
    case Frame::ecef:
        return "ECEF";
    case Frame::eci_j2000:
        return "ECI_J2000";
    case Frame::body:
        return "BODY";
    case Frame::ned:
        return "NED";
    case Frame::enu:
        return "ENU";
    case Frame::geodetic:
        return "GEODETIC";
    }
    return "";
}

inline constexpr std::optional<Frame> frame_named(std::string_view name) noexcept {
    for (const Frame frame : {Frame::ecef, Frame::eci_j2000, Frame::body, Frame::ned,
                              Frame::enu, Frame::geodetic}) {
        if (frame_name(frame) == name) {
            return frame;
        }
    }
    return std::nullopt;
}

// A vec3 param's value, in a frame.
struct Vec3 {
    Frame frame = Frame::body;
    double x = 0.0;
    double y = 0.0;
    double z = 0.0;
};

// A quat param's value, scalar first, in a frame.
struct Quat {
    Frame frame = Frame::body;
    double w = 1.0;
    double x = 0.0;
    double y = 0.0;
    double z = 0.0;
};

// No value: a JSON array's element with no reading, in a raw value.
struct Absent {};

// A list of values: a list argument's, or those of a param the packet
// holds several times. Made with list(), and so told apart from bytes,
// which a span of std::uint8_t is.
template <typename T>
struct List {
    std::span<const T> items;
};

// The values of an array, a std::array, a std::vector or a span, as a
// list. They're read when the list is given to a request, so they must
// last until then.
template <std::ranges::contiguous_range R>
constexpr auto list(const R& values) noexcept {
    return List<std::ranges::range_value_t<R>>{std::span(values)};
}

// Writes values, one after another, onto the end of bytes. A list or an
// object is its head, then as many values (or keys and values) as the
// head says, written by the caller.
class Writer {
public:
    explicit Writer(std::vector<std::uint8_t>& out) noexcept : out_(&out) {}

    void absent() { out_->push_back(0xf6); }
    void boolean(bool value) { out_->push_back(value ? 0xf5 : 0xf4); }

    template <detail::Integer T>
    void integer(T number) {
        if constexpr (std::is_signed_v<T>) {
            if (number < 0) {
                head(1, static_cast<std::uint64_t>(-(number + 1)));
                return;
            }
        }
        head(0, static_cast<std::uint64_t>(number));
    }

    void number(double value) {
        out_->push_back(0xfb);
        fixed(std::bit_cast<std::uint64_t>(value), 8);
    }

    void text(std::string_view value) {
        head(3, value.size());
        out_->insert(out_->end(), value.begin(), value.end());
    }

    void bytes(Bytes value) {
        head(2, value.size());
        out_->insert(out_->end(), value.begin(), value.end());
    }

    void instant(Instant at) {
        head(6, detail::time_tag);
        head(5, 2);
        integer(1);
        integer(at.seconds);
        integer(-9);
        integer(at.nanos);
    }

    void native_id(const NativeId& id) {
        if (id.is_text_) {
            text(id.text_);
        } else {
            head(id.negative_ ? 1 : 0, id.magnitude_);
        }
    }

    void vec3(const Vec3& value) {
        head(5, 4);
        text("frame");
        text(frame_name(value.frame));
        component("x", value.x);
        component("y", value.y);
        component("z", value.z);
    }

    void quat(const Quat& value) {
        head(5, 5);
        text("frame");
        text(frame_name(value.frame));
        component("w", value.w);
        component("x", value.x);
        component("y", value.y);
        component("z", value.z);
    }

    // A list's head: `count` values follow.
    void list(std::size_t count) { head(4, count); }
    // An object's head: `count` keys, each a text, each followed by its
    // value.
    void object(std::size_t count) { head(5, count); }

    // A value as a view holds it: what a result gave, given back.
    void value(View view) {
        const Bytes encoded = view.encoded();
        if (encoded.empty()) {
            absent();
        } else {
            out_->insert(out_->end(), encoded.begin(), encoded.end());
        }
    }

    // Bytes that are already values, appended as they are.
    void encoded(Bytes values) { out_->insert(out_->end(), values.begin(), values.end()); }

private:
    void component(std::string_view name, double value) {
        text(name);
        number(value);
    }

    void head(std::uint8_t major, std::uint64_t argument) {
        const auto first = static_cast<std::uint8_t>(major << 5);
        if (argument < 24) {
            out_->push_back(static_cast<std::uint8_t>(first | argument));
        } else if (argument <= 0xff) {
            out_->push_back(first | 24);
            fixed(argument, 1);
        } else if (argument <= 0xffff) {
            out_->push_back(first | 25);
            fixed(argument, 2);
        } else if (argument <= 0xffff'ffff) {
            out_->push_back(first | 26);
            fixed(argument, 4);
        } else {
            out_->push_back(first | 27);
            fixed(argument, 8);
        }
    }

    // The low `size` bytes of `value`, most significant first.
    void fixed(std::uint64_t value, int size) {
        for (int byte = size - 1; byte >= 0; byte--) {
            out_->push_back(static_cast<std::uint8_t>(value >> (8 * byte)));
        }
    }

    std::vector<std::uint8_t>* out_;
};

namespace detail {

// What a request takes as a value: a boolean, an integer, a float, text,
// bytes (a span of std::uint8_t), an instant, a vector, a quaternion, a
// view of a value a result gave, Absent, or a list() of any of these.
// A template, so only a bool is one: a pointer, an array or a plain enum
// converts to bool, and none of them is a boolean.
template <std::same_as<bool> T>
void put(Writer& to, T value) {
    to.boolean(value);
}
template <detail::Integer T>
void put(Writer& to, T value) {
    to.integer(value);
}
template <std::floating_point T>
void put(Writer& to, T value) {
    to.number(static_cast<double>(value));
}
inline void put(Writer& to, std::string_view value) { to.text(value); }
// Text behind a null pointer is no value.
inline void put(Writer& to, const char* value) {
    if (value == nullptr) {
        to.absent();
    } else {
        to.text(value);
    }
}
void put(Writer&, std::nullptr_t) = delete;
inline void put(Writer& to, const std::string& value) { to.text(value); }
inline void put(Writer& to, Bytes value) { to.bytes(value); }
inline void put(Writer& to, Instant value) { to.instant(value); }
inline void put(Writer& to, const Vec3& value) { to.vec3(value); }
inline void put(Writer& to, const Quat& value) { to.quat(value); }
inline void put(Writer& to, View value) { to.value(value); }
inline void put(Writer& to, Absent) { to.absent(); }
// Whether a list can hold a type: a value that isn't a list, or a list of
// what one can hold.
template <typename T>
inline constexpr bool listed = requires(Writer& to, const T& value) { put(to, value); };
template <typename T>
inline constexpr bool listed<List<T>> = listed<T>;

template <typename T>
    requires listed<T>
void put(Writer& to, const List<T>& values) {
    to.list(values.items.size());
    for (const T& value : values.items) {
        put(to, value);
    }
}

template <typename T>
concept Value = requires(Writer& to, const T& value) { put(to, value); };

// Named values, written as they're given, and how many: an object's
// entries without its head, kept in bytes that are reused.
class Entries {
public:
    void clear() noexcept {
        bytes_.clear();
        count_ = 0;
    }

    template <Value T>
    void add(std::string_view name, const T& value) {
        Writer to(bytes_);
        to.text(name);
        put(to, value);
        count_ += 1;
    }

    // An entry whose value `write` writes: exactly one value.
    template <std::invocable<Writer&> F>
    void add_with(std::string_view name, F&& write) {
        Writer to(bytes_);
        to.text(name);
        std::forward<F>(write)(to);
        count_ += 1;
    }

    void write(Writer& to) const {
        to.object(count_);
        to.encoded(bytes_);
    }

    std::size_t count() const noexcept { return count_; }

private:
    std::vector<std::uint8_t> bytes_;
    std::size_t count_ = 0;
};

} // namespace detail

// A message to decode (spec/api.md section 2.2): its payload, the
// metadata its link gave with it, and when the ground received it, which
// decoding telemetry needs and decoding a command doesn't take. The
// payload is held by reference and must last until the call that's given
// the message returns; the rest is copied.
class Message {
public:
    Message() = default;
    Message(Bytes payload, Instant ground_time) noexcept
        : payload_(payload), ground_time_(ground_time) {}

    Message& clear() noexcept {
        payload_ = Bytes();
        ground_time_.reset();
        metadata_.clear();
        return *this;
    }
    Message& payload(Bytes bytes) noexcept {
        payload_ = bytes;
        return *this;
    }
    Message& ground_time(Instant at) noexcept {
        ground_time_ = at;
        return *this;
    }
    // A metadata value: an integer, or text.
    template <detail::Integer T>
    Message& metadata(std::string_view name, T value) {
        metadata_.add(name, value);
        return *this;
    }
    Message& metadata(std::string_view name, std::string_view value) {
        metadata_.add(name, value);
        return *this;
    }

private:
    friend class Runtime;

    // How many entries write() writes.
    std::size_t entries(bool timed) const noexcept { return timed && ground_time_ ? 3 : 2; }

    // The message's entries, `timed` with its ground time if it has one.
    // One without is left for the library to refuse, as a message that
    // can't be decoded.
    void write(Writer& to, bool timed) const {
        to.text("payload");
        to.bytes(payload_);
        if (timed && ground_time_) {
            to.text("ground_time");
            to.instant(*ground_time_);
        }
        to.text("metadata");
        metadata_.write(to);
    }

    Bytes payload_;
    std::optional<Instant> ground_time_;
    detail::Entries metadata_;
};

// A command to encode (spec/api.md section 2.4). Everything given is
// copied; clear() empties it for the next request and keeps its room.
class CommandRequest {
public:
    CommandRequest() = default;
    CommandRequest(std::string_view set, std::string_view command)
        : set_(set), command_(command) {}

    CommandRequest& clear() noexcept {
        set_.clear();
        command_.clear();
        arguments_.clear();
        link_.clear();
        target_.clear();
        return *this;
    }
    CommandRequest& set(std::string_view name) {
        set_ = name;
        return *this;
    }
    CommandRequest& command(std::string_view name) {
        command_ = name;
        return *this;
    }
    // An argument's value: a scalar, or a list() of them for a list
    // argument.
    template <detail::Value T>
    CommandRequest& argument(std::string_view name, const T& value) {
        arguments_.add(name, value);
        return *this;
    }
    // An argument whose value `write` writes, as one value: a list of
    // lists, say.
    template <std::invocable<Writer&> F>
    CommandRequest& argument_with(std::string_view name, F&& write) {
        arguments_.add_with(name, std::forward<F>(write));
        return *this;
    }
    // The asset the command is sent to, for a packet that carries it.
    CommandRequest& target(const NativeId& id) {
        target_.clear();
        Writer(target_).native_id(id);
        return *this;
    }
    // A raw value the link supplies, by the name the family declares.
    template <detail::Value T>
    CommandRequest& link(std::string_view name, const T& raw) {
        link_.add(name, raw);
        return *this;
    }
    // A link value that `write` writes, as one value.
    template <std::invocable<Writer&> F>
    CommandRequest& link_with(std::string_view name, F&& write) {
        link_.add_with(name, std::forward<F>(write));
        return *this;
    }

private:
    friend class Runtime;

    void write(Writer& to, std::string_view family) const {
        to.object(target_.empty() ? 5 : 6);
        to.text("family");
        to.text(family);
        to.text("set");
        to.text(set_);
        to.text("command");
        to.text(command_);
        to.text("arguments");
        arguments_.write(to);
        to.text("link");
        link_.write(to);
        if (!target_.empty()) {
            to.text("native_id");
            to.encoded(target_);
        }
    }

    std::string set_;
    std::string command_;
    detail::Entries arguments_;
    detail::Entries link_;
    std::vector<std::uint8_t> target_;
};

// A telemetry packet to encode (spec/api.md section 2.9), as an asset
// sends it. Everything given is copied; clear() empties it for the next
// packet and keeps its room.
class TelemetryRequest {
public:
    TelemetryRequest() = default;
    TelemetryRequest(std::string_view set, std::string_view packet, const NativeId& sender)
        : set_(set), packet_(packet) {
        native_id(sender);
    }

    TelemetryRequest& clear() noexcept {
        set_.clear();
        packet_.clear();
        sender_.clear();
        params_.clear();
        raw_.clear();
        at_.reset();
        booted_.reset();
        return *this;
    }
    TelemetryRequest& set(std::string_view name) {
        set_ = name;
        return *this;
    }
    TelemetryRequest& packet(std::string_view name) {
        packet_ = name;
        return *this;
    }
    // The native id of the asset that sends the packet.
    TelemetryRequest& native_id(const NativeId& id) {
        sender_.clear();
        Writer(sender_).native_id(id);
        return *this;
    }
    // A param's value, in its unit, for a param the packet holds once; or
    // a list() of its values, in record order, for one it holds several
    // times.
    template <detail::Value T>
    TelemetryRequest& param(std::string_view name, const T& value) {
        params_.add(name, value);
        return *this;
    }
    // A param's values that `write` writes, as one value: a list of
    // values of different kinds, say.
    template <std::invocable<Writer&> F>
    TelemetryRequest& param_with(std::string_view name, F&& write) {
        params_.add_with(name, std::forward<F>(write));
        return *this;
    }
    // An entry's raw value, as a decoded message's record holds it.
    template <detail::Value T>
    TelemetryRequest& raw(std::string_view name, const T& value) {
        raw_.add(name, value);
        return *this;
    }
    // An entry's raw value that `write` writes, as one value: a struct's
    // object, say.
    template <std::invocable<Writer&> F>
    TelemetryRequest& raw_with(std::string_view name, F&& write) {
        raw_.add_with(name, std::forward<F>(write));
        return *this;
    }
    // When the packet's values were taken, which its clocks read.
    TelemetryRequest& at(Instant instant) noexcept {
        at_ = instant;
        return *this;
    }
    // When the asset booted, for clocks that count from then.
    TelemetryRequest& booted(Instant instant) noexcept {
        booted_ = instant;
        return *this;
    }

private:
    friend class Runtime;

    void write(Writer& to, std::string_view family) const {
        to.object(6 + (at_ ? 1u : 0u) + (booted_ ? 1u : 0u));
        to.text("family");
        to.text(family);
        to.text("set");
        to.text(set_);
        to.text("packet");
        to.text(packet_);
        to.text("native_id");
        if (sender_.empty()) {
            to.absent();
        } else {
            to.encoded(sender_);
        }
        to.text("params");
        params_.write(to);
        to.text("raw");
        raw_.write(to);
        if (at_) {
            to.text("at");
            to.instant(*at_);
        }
        if (booted_) {
            to.text("booted");
            to.instant(*booted_);
        }
    }

    std::string set_;
    std::string packet_;
    std::vector<std::uint8_t> sender_;
    detail::Entries params_;
    detail::Entries raw_;
    std::optional<Instant> at_;
    std::optional<Instant> booted_;
};


// MDL's error (spec/api.md section 4), read in place.
class Error {
public:
    Error() noexcept = default;
    explicit Error(View value) noexcept : value_(value) {}

    // The stable name of what went wrong: "out_of_range", "unknown_set".
    std::string_view code() const noexcept { return text("code"); }
    // What went wrong, for people; its wording may change.
    std::string_view message() const noexcept { return text("message"); }
    // Each problem an error stands for, as an object of code, message and
    // path; a list, empty for most errors.
    View problems() const noexcept { return value_["problems"]; }

private:
    std::string_view text(std::string_view key) const noexcept {
        return value_[key].text().value_or(std::string_view());
    }
    View value_;
};

// When a message's values were taken (spec/api.md section 3.1).
class EventTime {
public:
    enum class Kind : std::uint8_t { ground, at, since_boot, unknown };

    EventTime() noexcept = default;
    explicit EventTime(View value) noexcept : value_(value) {}

    Kind kind() const noexcept {
        const std::string_view named = value_["kind"].text().value_or(std::string_view());
        if (named == "ground") {
            return Kind::ground;
        }
        if (named == "at") {
            return Kind::at;
        }
        return named == "since_boot" ? Kind::since_boot : Kind::unknown;
    }
    // The ground time, or the instant the time source gives; none for
    // time since boot, and for a packet not yet received.
    std::optional<Instant> time() const noexcept { return value_["time"].instant(); }
    // Time since the asset booted, in unit().
    std::optional<std::uint64_t> value() const noexcept { return value_["value"].uint64(); }
    // "s", "ms", "us" or "ns", for time since boot.
    std::string_view unit() const noexcept {
        return value_["unit"].text().value_or(std::string_view());
    }
    // The event time as it is, to give to instant().
    View view() const noexcept { return value_; }

private:
    View value_;
};

// One catalog value of a decoded message (spec/api.md section 3.1).
class Sample {
public:
    explicit Sample(View value) noexcept : value_(value) {}

    std::string_view param() const noexcept { return text("param"); }
    // The value: check quality() before using it, since any quality but
    // "good" leaves the raw value here.
    View value() const noexcept { return value_["value"]; }
    bool good() const noexcept { return quality() == "good"; }
    std::string_view quality() const noexcept { return text("quality"); }
    std::optional<std::string_view> unit() const noexcept { return value_["unit"].text(); }
    std::string_view path() const noexcept { return text("path"); }
    std::optional<std::uint64_t> index() const noexcept { return value_["index"].uint64(); }
    std::optional<std::int64_t> time_offset_ns() const noexcept {
        return value_["time_offset_ns"].int64();
    }
    // A vec3 or quat param's value, where it is one.
    std::optional<Vec3> vec3() const noexcept {
        const View held = value();
        const auto frame = frame_named(held["frame"].text().value_or(std::string_view()));
        const auto x = held["x"].number();
        const auto y = held["y"].number();
        const auto z = held["z"].number();
        if (!frame || !x || !y || !z || held.has("w")) {
            return std::nullopt;
        }
        return Vec3{*frame, *x, *y, *z};
    }
    std::optional<Quat> quat() const noexcept {
        const View held = value();
        const auto frame = frame_named(held["frame"].text().value_or(std::string_view()));
        const auto w = held["w"].number();
        const auto x = held["x"].number();
        const auto y = held["y"].number();
        const auto z = held["z"].number();
        if (!frame || !w || !x || !y || !z) {
            return std::nullopt;
        }
        return Quat{*frame, *w, *x, *y, *z};
    }

private:
    std::string_view text(std::string_view key) const noexcept {
        return value_[key].text().value_or(std::string_view());
    }
    View value_;
};

namespace detail {

// What every typed result is: a view of its object, with its text keys
// read as text.
class Object {
public:
    Object() noexcept = default;
    explicit Object(View value) noexcept : value_(value) {}

    // The result as the value it is, for what this header gives no
    // accessor.
    View view() const noexcept { return value_; }

protected:
    std::string_view text(std::string_view key) const noexcept {
        return value_[key].text().value_or(std::string_view());
    }
    View value_;
};

} // namespace detail

// A decoded message (spec/api.md section 3.1).
class Decoded : public detail::Object {
public:
    using Object::Object;

    std::string_view family() const noexcept { return text("family"); }
    // An integer or text.
    View native_id() const noexcept { return value_["native_id"]; }
    std::string_view asset() const noexcept { return text("asset"); }
    bool stand_in() const noexcept { return value_["stand_in"].boolean().value_or(false); }
    std::string_view set() const noexcept { return text("set"); }
    std::string_view def_version() const noexcept { return text("def_version"); }
    std::string_view packet() const noexcept { return text("packet"); }
    EventTime event_time() const noexcept { return EventTime(value_["event_time"]); }
    std::optional<Instant> booted() const noexcept { return value_["booted"].instant(); }
    // The samples, in order: `for (mdl::Sample sample : decoded.samples())`.
    class Samples;
    Samples samples() const noexcept;
    // The first sample of a param, if the message has one.
    std::optional<Sample> sample(std::string_view param) const noexcept;
    // The raw record: an object of each entry's raw value.
    View record() const noexcept { return value_["record"]; }
    // A list of objects of path, value and quality.
    View engineering() const noexcept { return value_["engineering"]; }
};

class Decoded::Samples {
public:
    class Iterator {
    public:
        using iterator_category = std::input_iterator_tag;
        using value_type = Sample;
        using difference_type = std::ptrdiff_t;
        using pointer = void;
        using reference = Sample;

        Iterator() noexcept = default;
        Sample operator*() const noexcept { return Sample(*at_); }
        Iterator& operator++() noexcept {
            ++at_;
            return *this;
        }
        Iterator operator++(int) noexcept {
            const Iterator before = *this;
            ++*this;
            return before;
        }
        friend bool operator==(const Iterator& a, const Iterator& b) noexcept {
            return a.at_ == b.at_;
        }

    private:
        friend class Samples;
        explicit Iterator(View::Items::Iterator at) noexcept : at_(at) {}
        View::Items::Iterator at_;
    };

    Iterator begin() const noexcept { return Iterator(items_.begin()); }
    Iterator end() const noexcept { return Iterator(items_.end()); }
    std::size_t size() const noexcept { return size_; }

private:
    friend class Decoded;
    explicit Samples(View list) noexcept : items_(list.items()), size_(list.size()) {}
    View::Items items_;
    std::size_t size_;
};

inline Decoded::Samples Decoded::samples() const noexcept { return Samples(value_["samples"]); }

inline std::optional<Sample> Decoded::sample(std::string_view param) const noexcept {
    for (const Sample sample : samples()) {
        if (sample.param() == param) {
            return sample;
        }
    }
    return std::nullopt;
}

// An encoded command (spec/api.md section 3.2).
class EncodedCommand : public detail::Object {
public:
    using Object::Object;

    std::string_view family() const noexcept { return text("family"); }
    std::string_view set() const noexcept { return text("set"); }
    std::string_view def_version() const noexcept { return text("def_version"); }
    std::string_view packet() const noexcept { return text("packet"); }
    std::string_view command() const noexcept { return text("command"); }
    // What the link sends.
    Bytes payload() const noexcept { return value_["payload"].bytes().value_or(Bytes()); }
    // An object of what the link frames the payload with.
    View metadata() const noexcept { return value_["metadata"]; }
    // A list of the arguments that took their defaults.
    View defaulted() const noexcept { return value_["defaulted"]; }
    std::optional<std::string_view> deprecated() const noexcept {
        return value_["deprecated"].text();
    }
    View significance() const noexcept { return value_["significance"]; }
    View verifiers() const noexcept { return value_["verifiers"]; }
    View record() const noexcept { return value_["record"]; }
};

// A decoded command (spec/api.md section 3.5).
class DecodedCommand : public detail::Object {
public:
    using Object::Object;

    std::string_view family() const noexcept { return text("family"); }
    std::string_view set() const noexcept { return text("set"); }
    std::string_view def_version() const noexcept { return text("def_version"); }
    std::string_view packet() const noexcept { return text("packet"); }
    // The catalog command.
    std::string_view command() const noexcept { return text("command"); }
    // An object of every argument by name.
    View arguments() const noexcept { return value_["arguments"]; }
    // One argument's value; absent when the command has none of the name.
    View argument(std::string_view name) const noexcept { return arguments()[name]; }
    // A list of the arguments the payload doesn't hold, which have their
    // defaults: those the set doesn't encode, and those whose optional
    // member is missing. A request made from arguments() leaves these out
    // to encode to the same payload.
    View defaulted() const noexcept { return value_["defaulted"]; }
    // The target's native id, an integer or text; absent for a packet
    // that holds none.
    View target() const noexcept { return value_["target"]; }
    // An object of the raw value each link field holds.
    View link() const noexcept { return value_["link"]; }
    View record() const noexcept { return value_["record"]; }
};

// An encoded telemetry packet (spec/api.md section 3.6).
class EncodedTelemetry : public detail::Object {
public:
    using Object::Object;

    std::string_view family() const noexcept { return text("family"); }
    std::string_view set() const noexcept { return text("set"); }
    std::string_view def_version() const noexcept { return text("def_version"); }
    std::string_view packet() const noexcept { return text("packet"); }
    View native_id() const noexcept { return value_["native_id"]; }
    // What the link sends.
    Bytes payload() const noexcept { return value_["payload"].bytes().value_or(Bytes()); }
    // An object of what the link frames the payload with.
    View metadata() const noexcept { return value_["metadata"]; }
    View record() const noexcept { return value_["record"]; }
    EventTime event_time() const noexcept { return EventTime(value_["event_time"]); }
    std::optional<Instant> booted() const noexcept { return value_["booted"].instant(); }
};

// What a native id is at an instant (spec/api.md section 3.4), or none.
class Binding : public detail::Object {
public:
    using Object::Object;

    // Whether there is one: a native id that's no asset then has none.
    bool found() const noexcept { return value_.kind() == Kind::object; }
    std::string_view family() const noexcept { return text("family"); }
    View native_id() const noexcept { return value_["native_id"]; }
    std::string_view asset() const noexcept { return text("asset"); }
    // The set that decodes the asset's messages; none when the family's
    // version locator chooses.
    std::optional<std::string_view> set() const noexcept { return value_["set"].text(); }
    bool stand_in() const noexcept { return value_["stand_in"].boolean().value_or(false); }
};

// A build, described (spec/api.md section 3.3): read through view().
class Description : public detail::Object {
public:
    using Object::Object;

    // The result format's version.
    std::optional<std::uint64_t> format() const noexcept { return value_["format"].uint64(); }
    // An object of the catalog artifact's digest and, under "catalog",
    // the catalog as the IR writes it.
    View catalog() const noexcept { return value_["catalog"]; }
    View families() const noexcept { return value_["families"]; }
    View sets() const noexcept { return value_["sets"]; }
};

// One message's outcome among decode_many's.
class DecodedOrError {
public:
    explicit DecodedOrError(View value) noexcept : value_(value) {}

    bool ok() const noexcept { return value_.has("decoded"); }
    Decoded decoded() const noexcept { return Decoded(value_["decoded"]); }
    Error error() const noexcept { return Error(value_["error"]); }

private:
    View value_;
};

// decode_many's results, one for each message, in order.
class DecodedMany : public detail::Object {
public:
    using Object::Object;

    std::size_t size() const noexcept { return value_.size(); }
    DecodedOrError operator[](std::size_t index) const noexcept {
        return DecodedOrError(value_[index]);
    }
};

// A list of problems: an open's warnings, each an object of code, message
// and path.
class Problems : public detail::Object {
public:
    using Object::Object;

    std::size_t size() const noexcept { return value_.size(); }
    View operator[](std::size_t index) const noexcept { return value_[index]; }
};

// An instant, or none: what instant() gives.
class MaybeInstant : public detail::Object {
public:
    using Object::Object;

    std::optional<Instant> instant() const noexcept { return value_.instant(); }
};

// Nothing to read on success: what an open is given to say why it failed.
class Nothing : public detail::Object {
public:
    using Object::Object;
};

// What a call gives: its status, and behind it the typed result, MDL's
// error or what the request should have been. It owns the bytes those
// are read from, and one serves call after call: each call replaces what
// it held, and every view read from it before then is no longer valid.
//
// Not for two threads at once.
template <typename T>
class Result {
public:
    Result() : buffer_(mdl_buffer_new()) {}
    ~Result() { mdl_buffer_free(buffer_); }
    Result(const Result&) = delete;
    Result& operator=(const Result&) = delete;
    Result(Result&& other) noexcept
        : buffer_(std::exchange(other.buffer_, nullptr)),
          request_(std::move(other.request_)),
          status_(other.status_) {}
    Result& operator=(Result&& other) noexcept {
        if (this != &other) {
            mdl_buffer_free(buffer_);
            buffer_ = std::exchange(other.buffer_, nullptr);
            request_ = std::move(other.request_);
            status_ = other.status_;
        }
        return *this;
    }

    Status status() const noexcept { return status_; }
    bool ok() const noexcept { return status_ == Status::ok; }
    explicit operator bool() const noexcept { return ok(); }

    // The result. Meaningful only when ok(); otherwise every accessor
    // gives nothing.
    T value() const noexcept { return T(ok() ? held() : View()); }
    T operator*() const noexcept { return value(); }

    // For `result->payload()`.
    class Arrow {
    public:
        explicit Arrow(T value) noexcept : value_(value) {}
        const T* operator->() const noexcept { return &value_; }

    private:
        T value_;
    };
    Arrow operator->() const noexcept { return Arrow(value()); }

    // MDL's error, when status() is Status::error.
    Error error() const noexcept {
        return Error(status_ == Status::error ? held() : View());
    }

    // What the request should have been, or what a panic said, when
    // status() is Status::invalid or Status::panic.
    std::string_view invalid() const noexcept {
        const bool said = status_ == Status::invalid || status_ == Status::panic;
        return said ? held().text().value_or(std::string_view()) : std::string_view();
    }

private:
    friend class Runtime;

    View held() const noexcept {
        std::size_t len = 0;
        const std::uint8_t* data = mdl_buffer_data(buffer_, &len);
        return len == 0 ? View() : View(Bytes(data, len));
    }

    // The buffer a call writes into: a result that was moved from has
    // none, and gets one again here.
    mdl_buffer* buffer() {
        if (buffer_ == nullptr) {
            buffer_ = mdl_buffer_new();
        }
        return buffer_;
    }

    mdl_buffer* buffer_;
    // The request's bytes, kept for their room.
    std::vector<std::uint8_t> request_;
    Status status_ = Status::invalid;
};

// An opened store (spec/api.md section 2.1). Immutable once opened: any
// number of threads may call one at once, each with results of its own.
class Runtime {
public:
    // No store: every call on it is Status::invalid.
    Runtime() noexcept = default;
    ~Runtime() { mdl_runtime_free(handle_); }
    Runtime(const Runtime&) = delete;
    Runtime& operator=(const Runtime&) = delete;
    Runtime(Runtime&& other) noexcept : handle_(std::exchange(other.handle_, nullptr)) {}
    Runtime& operator=(Runtime&& other) noexcept {
        if (this != &other) {
            mdl_runtime_free(handle_);
            handle_ = std::exchange(other.handle_, nullptr);
        }
        return *this;
    }

    // Whether a store is open.
    explicit operator bool() const noexcept { return handle_ != nullptr; }

    // Opens the store in a directory that `morphc build` wrote, with a
    // bindings file's text if any. On Status::ok, `out` is the runtime,
    // and whatever it held is closed; otherwise `out` is left as it was
    // and `problem` says why.
    static Status open(std::string_view dir, Runtime& out, Result<Nothing>& problem,
                       std::optional<std::string_view> bindings = std::nullopt) {
        mdl_runtime* opened = nullptr;
        const mdl_status status = mdl_open(
            bytes(dir), dir.size(), bindings ? bytes(*bindings) : nullptr,
            bindings ? bindings->size() : 0, &opened, problem.buffer());
        return adopt(status, opened, out, problem);
    }

    // Opens a store from its files' bytes: the manifest's, and each
    // artifact's, in any order.
    static Status open_bytes(Bytes manifest, std::span<const Bytes> artifacts, Runtime& out,
                             Result<Nothing>& problem,
                             std::optional<std::string_view> bindings = std::nullopt) {
        std::vector<mdl_bytes> listed;
        listed.reserve(artifacts.size());
        for (const Bytes artifact : artifacts) {
            listed.push_back(mdl_bytes{artifact.data(), artifact.size()});
        }
        mdl_runtime* opened = nullptr;
        const mdl_status status = mdl_open_bytes(
            manifest.data(), manifest.size(), listed.data(), listed.size(),
            bindings ? bytes(*bindings) : nullptr, bindings ? bindings->size() : 0, &opened,
            problem.buffer());
        return adopt(status, opened, out, problem);
    }

    // A runtime of this build with other bindings, or with none, sharing
    // the build.
    Status with_bindings(std::optional<std::string_view> bindings, Runtime& out,
                         Result<Nothing>& problem) const {
        mdl_runtime* opened = nullptr;
        const mdl_status status = mdl_with_bindings(
            handle_, bindings ? bytes(*bindings) : nullptr, bindings ? bindings->size() : 0,
            &opened, problem.buffer());
        return adopt(status, opened, out, problem);
    }

    // Decodes a message `family` sent (spec/api.md section 2.2).
    Status decode(std::string_view family, const Message& message,
                  Result<Decoded>& result) const {
        Writer to = begin(result);
        to.object(1 + message.entries(true));
        to.text("family");
        to.text(family);
        message.write(to, true);
        return call(MDL_OP_DECODE, result);
    }

    // Decodes each message, one's error not stopping the others
    // (spec/api.md section 2.3).
    Status decode_many(std::string_view family, std::span<const Message> messages,
                       Result<DecodedMany>& result) const {
        Writer to = begin(result);
        to.object(2);
        to.text("family");
        to.text(family);
        to.text("messages");
        to.list(messages.size());
        for (const Message& message : messages) {
            to.object(message.entries(true));
            message.write(to, true);
        }
        return call(MDL_OP_DECODE_MANY, result);
    }

    // Encodes a command with one of `family`'s sets (spec/api.md section
    // 2.4).
    Status encode(std::string_view family, const CommandRequest& request,
                  Result<EncodedCommand>& result) const {
        Writer to = begin(result);
        request.write(to, family);
        return call(MDL_OP_ENCODE, result);
    }

    // Decodes a command payload with `family`'s set `set`, as an asset
    // does with what it receives (spec/api.md section 2.7). The message's
    // ground time takes no part.
    Status decode_command(std::string_view family, std::string_view set, const Message& message,
                          Result<DecodedCommand>& result) const {
        Writer to = begin(result);
        to.object(2 + message.entries(false));
        to.text("family");
        to.text(family);
        to.text("set");
        to.text(set);
        message.write(to, false);
        return call(MDL_OP_DECODE_COMMAND, result);
    }

    // Encodes a telemetry packet, as an asset sends it (spec/api.md
    // section 2.9).
    Status encode_telemetry(std::string_view family, const TelemetryRequest& request,
                            Result<EncodedTelemetry>& result) const {
        Writer to = begin(result);
        request.write(to, family);
        return call(MDL_OP_ENCODE_TELEMETRY, result);
    }

    // Describes the build (spec/api.md section 2.5).
    Status describe(Result<Description>& result) const {
        begin(result);
        return call(MDL_OP_DESCRIBE, result);
    }

    // What `native_id` of `family` is at `at` (spec/api.md section 2.6).
    Status binding(std::string_view family, const NativeId& native_id, Instant at,
                   Result<Binding>& result) const {
        Writer to = begin(result);
        to.object(3);
        to.text("family");
        to.text(family);
        to.text("native_id");
        to.native_id(native_id);
        to.text("at");
        to.instant(at);
        return call(MDL_OP_BINDING, result);
    }

    // The native id that is `asset` in `family` at `at`, with its binding
    // (spec/api.md section 2.6).
    Status asset(std::string_view family, std::string_view asset, Instant at,
                 Result<Binding>& result) const {
        Writer to = begin(result);
        to.object(3);
        to.text("family");
        to.text(family);
        to.text("asset");
        to.text(asset);
        to.text("at");
        to.instant(at);
        return call(MDL_OP_ASSET, result);
    }

    // What the bindings the store was opened with say that the build
    // doesn't fit (spec/api.md section 2.1).
    Status warnings(Result<Problems>& result) const {
        begin(result);
        return call(MDL_OP_WARNINGS, result);
    }

    // The instant an event time is, after the boot instant the caller
    // keeps for its asset (spec/api.md section 2.8): none for ground time
    // only, and for time since boot without a boot instant. Needs no
    // store, so it's also the free function mdl::instant.
    static Status instant(const EventTime& event_time, std::optional<Instant> booted,
                          Result<MaybeInstant>& result) {
        Writer to = begin(result);
        to.object(booted ? 2 : 1);
        to.text("event_time");
        to.value(event_time.view());
        if (booted) {
            to.text("booted");
            to.instant(*booted);
        }
        return finish(nullptr, MDL_OP_INSTANT, result);
    }

private:
    // Where text's bytes are. Text with none still has a place, so that
    // bindings given as empty text are an empty file and not "none".
    static const std::uint8_t* bytes(std::string_view text) noexcept {
        static constexpr std::uint8_t none = 0;
        return text.data() == nullptr ? &none
                                      : reinterpret_cast<const std::uint8_t*>(text.data());
    }

    static Status adopt(mdl_status status, mdl_runtime* opened, Runtime& out,
                        Result<Nothing>& problem) noexcept {
        problem.status_ = static_cast<Status>(status);
        if (status == MDL_OK) {
            mdl_runtime_free(out.handle_);
            out.handle_ = opened;
        }
        return problem.status_;
    }

    // A writer onto a result's request bytes, emptied.
    template <typename T>
    static Writer begin(Result<T>& result) {
        result.request_.clear();
        return Writer(result.request_);
    }

    template <typename T>
    Status call(mdl_op op, Result<T>& result) const {
        return finish(handle_, op, result);
    }

    template <typename T>
    static Status finish(const mdl_runtime* handle, mdl_op op, Result<T>& result) {
        result.status_ = static_cast<Status>(mdl_call(
            handle, op, result.request_.data(), result.request_.size(), result.buffer()));
        return result.status_;
    }

    mdl_runtime* handle_ = nullptr;
};

// The instant an event time is, after the boot instant the caller keeps
// for its asset (spec/api.md section 2.8). Needs no store.
inline Status instant(const EventTime& event_time, std::optional<Instant> booted,
                      Result<MaybeInstant>& result) {
    return Runtime::instant(event_time, booted, result);
}

} // namespace mdl

#endif // MDL_HPP
