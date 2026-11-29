#pragma once
#include <cstdint>
#include <memory>

namespace rustaxa {
struct ConsensusApplicationBootstrapConfig;

// Owned input from the C++ parity fixture. The Rust fixture consumes this object once.
class NativeSelectedProductionConfig final {
 public:
  NativeSelectedProductionConfig(ConsensusApplicationBootstrapConfig bootstrap, std::uint64_t transaction_max_gas,
                                 std::uint64_t transaction_min_gas_price);
  ~NativeSelectedProductionConfig();
  NativeSelectedProductionConfig(const NativeSelectedProductionConfig&) = delete;
  NativeSelectedProductionConfig& operator=(const NativeSelectedProductionConfig&) = delete;
  const ConsensusApplicationBootstrapConfig& native_bootstrap() const noexcept;
  std::uint64_t native_transaction_max_gas() const noexcept;
  std::uint64_t native_transaction_min_gas_price() const noexcept;

 private:
  friend ConsensusApplicationBootstrapConfig take_native_bootstrap(
      std::unique_ptr<NativeSelectedProductionConfig> source) noexcept;
  const std::unique_ptr<ConsensusApplicationBootstrapConfig> bootstrap_;
  const std::uint64_t transaction_max_gas_;
  const std::uint64_t transaction_min_gas_price_;
};

// Transfers the bootstrap data and destroys the native source. A null source
// returns an empty configuration.
ConsensusApplicationBootstrapConfig take_native_bootstrap(
    std::unique_ptr<NativeSelectedProductionConfig> source) noexcept;
}  // namespace rustaxa
