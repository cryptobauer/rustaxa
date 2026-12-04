#include "dag/dag_block.hpp"
#include "dag/dag_block_bundle_rlp.hpp"

#include <filesystem>
#include <fstream>
#include <memory>
#include <string>
#include <utility>
#include <vector>

using namespace taraxa;

void write_bytes(const std::filesystem::path& path, const dev::bytes& bytes) {
  std::ofstream output(path, std::ios::binary);
  output.exceptions(std::ios::badbit | std::ios::failbit);
  output.write(reinterpret_cast<const char*>(bytes.data()), bytes.size());
  output.close();
}

int main(int argc, char** argv) {
  if (argc != 2) return 2;
  const std::filesystem::path output(argv[1]);
  const trx_hash_t a(0xa1), b(0xb2), c(0xc3);
  const auto block = [](unsigned n, vec_trx_t transactions) {
    return std::make_shared<DagBlock>(blk_hash_t(0x10 + n), 20 + n,
                                      vec_blk_t{blk_hash_t(0x30 + n)}, std::move(transactions),
                                      1000 + n, taraxa::sig_t(0x40 + n), blk_hash_t{}, addr_t{});
  };
  const std::vector<std::shared_ptr<DagBlock>> blocks{
      block(1, {a, b}), block(2, {b, a, c}), block(3, {})};
  write_bytes(output / "bundle.rlp", encodeDAGBlocksBundleRlp(blocks));
  for (std::size_t index = 0; index < blocks.size(); ++index) {
    write_bytes(output / ("block-" + std::to_string(index) + ".rlp"), blocks[index]->rlp(true));
  }
}
