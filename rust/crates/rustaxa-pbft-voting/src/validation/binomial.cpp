#include <boost/math/distributions/binomial.hpp>
#include <boost/multiprecision/cpp_int.hpp>
#include <boost/multiprecision/mpfr.hpp>
#include <boost/version.hpp>
#include <cstdint>
#include <limits>

static_assert(BOOST_VERSION == 108700, "PBFT sortition uses the node's Boost 1.87.0 numeric routines");

// Use the same conversions as VrfPbftSortition::getBinominalDistribution,
// including MPFR rounding before conversion to double.
extern "C" double rustaxa_pbft_hash_ratio(const uint8_t* bytes) noexcept {
  using boost::multiprecision::mpfr_float;
  using boost::multiprecision::uint256_t;
  try {
    static const auto denominator = std::numeric_limits<uint256_t>::max().convert_to<mpfr_float>();
    uint256_t hash;
    import_bits(hash, bytes, bytes + 32, 8, true);
    const auto numerator = hash.convert_to<mpfr_float>();
    return (numerator / denominator).convert_to<double>();
  } catch (...) {
    return std::numeric_limits<double>::quiet_NaN();
  }
}

extern "C" double rustaxa_pbft_binomial_cdf(double trials, double probability, double successes) noexcept {
  try {
    return boost::math::cdf(boost::math::binomial_distribution<double>(trials, probability), successes);
  } catch (...) {
    return std::numeric_limits<double>::quiet_NaN();
  }
}
