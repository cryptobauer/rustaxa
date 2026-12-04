use rustaxa_types::codec::rlp::dag::FinalizedDagBlockBundleRlp;

const REFERENCE: &[u8] = include_bytes!(
    "../../../crates/rustaxa-types/src/codec/rlp/fixtures/dag_bundle_cpp/bundle.rlp"
);
const BLOCKS: [&[u8]; 3] = [
    include_bytes!(
        "../../../crates/rustaxa-types/src/codec/rlp/fixtures/dag_bundle_cpp/block-0.rlp"
    ),
    include_bytes!(
        "../../../crates/rustaxa-types/src/codec/rlp/fixtures/dag_bundle_cpp/block-1.rlp"
    ),
    include_bytes!(
        "../../../crates/rustaxa-types/src/codec/rlp/fixtures/dag_bundle_cpp/block-2.rlp"
    ),
];

#[test]
fn reference_seed_reconstructs_every_cpp_block_in_order() {
    let blocks = FinalizedDagBlockBundleRlp::new(REFERENCE)
        .canonical_blocks()
        .unwrap()
        .collect::<Result<Vec<_>, _>>()
        .unwrap();
    assert_eq!(blocks, BLOCKS);
}

#[test]
fn count_mismatch_seed_rejects_bundle_before_iteration() {
    let seed = include_bytes!("../fixtures/finalized_dag_bundle/count-mismatch.rlp");
    let error = FinalizedDagBlockBundleRlp::new(seed)
        .canonical_blocks()
        .err()
        .unwrap();
    assert_eq!(
        error.to_string(),
        "finalized DAG block bundle index and block counts differ"
    );
}

#[test]
fn invalid_index_seed_rejects_only_the_selected_block() {
    let seed = include_bytes!("../fixtures/finalized_dag_bundle/invalid-index.rlp");
    let mut blocks = FinalizedDagBlockBundleRlp::new(seed)
        .canonical_blocks()
        .unwrap();
    assert_eq!(blocks.next().unwrap().unwrap(), BLOCKS[0]);
    assert_eq!(
        blocks.next().unwrap().unwrap_err().to_string(),
        "finalized DAG block transaction index out of range"
    );
    assert_eq!(blocks.next().unwrap().unwrap(), BLOCKS[2]);
    assert!(blocks.next().is_none());
}
