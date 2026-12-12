//! Check each successfully reconstructed DAG block with the standalone decoder.

#![no_main]

use libfuzzer_sys::fuzz_target;
use rustaxa_types::codec::rlp::dag::{DagBlockRlp, FinalizedDagBlockBundleRlp};
use rustaxa_types::dag::DagBlock;

const MAX_INPUT_BYTES: usize = 4096;

fuzz_target!(|data: &[u8]| {
    if data.len() > MAX_INPUT_BYTES {
        return;
    }
    let Ok(blocks) = FinalizedDagBlockBundleRlp::new(data).canonical_blocks() else {
        return;
    };
    // Each compact block consumes at least one byte in the bounded input.
    assert!(blocks.len() <= data.len());
    for block in blocks.flatten() {
        DagBlock::try_from(DagBlockRlp::new(&block))
            .expect("reconstructed block must pass standalone decoding");
    }
});
