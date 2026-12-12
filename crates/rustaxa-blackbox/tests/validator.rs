//! Linux integration tests for a separately built release validator.
//!
//! Each ignored test starts an isolated run. The tests use operator files,
//! process exits and public endpoints to check behavior across restarts.
#![cfg(target_os = "linux")]

#[path = "validator/blocks.rs"]
mod blocks;
#[path = "validator/cluster.rs"]
mod cluster;
#[path = "validator/operator.rs"]
mod operator;
#[path = "validator/support.rs"]
mod support;
#[path = "validator/websocket.rs"]
mod websocket;

use anyhow::{Context, Result};
use support::Run;

macro_rules! release_test {
    ($name:ident, $case:path) => {
        #[test]
        #[ignore = "requires a release validator and Linux user namespaces"]
        fn $name() -> Result<()> {
            Run::isolated(stringify!($name), $case).context(stringify!($name))
        }
    };
}

release_test!(finalized_roots_survive_restart, cluster::recovery);
release_test!(ethereum_contract_calls_and_filters, cluster::ethereum);
release_test!(operator_examples, operator::examples);
release_test!(operator_cli, operator::cli);
release_test!(operator_files, operator::files);
release_test!(operator_restart, operator::restart);
release_test!(operator_services, operator::services);
release_test!(operator_logging, operator::logging);
release_test!(operator_wallets, operator::wallets);

#[cfg(feature = "mixed-release")]
release_test!(
    mixed_release_publication,
    cluster::mixed_release::publication
);
