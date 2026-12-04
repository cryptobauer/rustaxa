# C++ finalized DAG bundle vector

The C++ reference is Taraxa commit
`52dc668debd1a48216857afae0e1dd123b12b542`, built with
`RUSTAXA_ENABLE=OFF`, `RUSTAXA_ENABLE_STORAGE=OFF`, and
`RUSTAXA_ENABLE_VDF=OFF`. Build `final_chain_test` in that checkout. In the
build's `tests` directory use its `CMakeFiles/final_chain_test.dir/flags.make`
C++ defines, includes, and flags to compile `generate.cpp` with Clang.
Use its `link.txt` command with the test object replaced by the generator
object and with the output set to the generator executable. Remove the
old linker dependency-file argument. Run `./generate <existing-directory>`
to emit the four RLP files.

`bundle.rlp` comes from `encodeDAGBlocksBundleRlp`. Each `block-*.rlp`
comes independently from `rlp(true)` on the original C++ object.

The compact hash table has entries A, B, C in order. The three block
index lists are [0, 1], [1, 0, 2], and []. Inserting or sorting indexes,
swapping blocks, or mishandling the empty transaction list changes the
expected bytes. The blocks are codec fixtures. Their signatures and
proofs do not establish consensus validity.
