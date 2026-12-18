// What the tests share: a check that says where it failed and counts it,
// with no exceptions to throw.

#ifndef MDL_TESTS_CHECK_HPP
#define MDL_TESTS_CHECK_HPP

#include <cstdio>

namespace check {

inline int failures = 0;

inline void that(bool held, const char* what, const char* file, int line) {
    if (!held) {
        failures += 1;
        std::fprintf(stderr, "%s:%d: %s\n", file, line, what);
    }
}

} // namespace check

// Variadic, so a braced value with commas is one condition.
#define CHECK(...) check::that(static_cast<bool>(__VA_ARGS__), #__VA_ARGS__, __FILE__, __LINE__)

#endif // MDL_TESTS_CHECK_HPP
