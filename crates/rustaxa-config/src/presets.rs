//! Built-in node and genesis settings selected by network name or chain ID.

use anyhow::{Context, Result};
use serde_json::Value;

pub(crate) const MAINNET: u64 = 841;

struct Preset {
    node: &'static str,
    genesis: &'static str,
}

macro_rules! preset {
    ($name:literal) => {
        Preset {
            node: concat!(
                include_str!(concat!("node_profiles/", $name, ".toml")),
                include_str!("node_profiles/logging.toml")
            ),
            genesis: include_str!(concat!("../assets/genesis/", $name, ".json")),
        }
    };
}

const NETWORKS: &[(u64, &str, Preset)] = &[
    (MAINNET, "mainnet", preset!("mainnet")),
    (842, "testnet", preset!("testnet")),
    (843, "devnet", preset!("devnet")),
];
const DEFAULT: Preset = preset!("default");

fn for_chain(chain: u64) -> &'static Preset {
    NETWORKS
        .iter()
        .find(|(id, _, _)| *id == chain)
        .map_or(&DEFAULT, |(_, _, preset)| preset)
}

pub(crate) fn named_chain(name: &str) -> Result<u64> {
    NETWORKS
        .iter()
        .find(|(_, network, _)| network.eq_ignore_ascii_case(name))
        .map(|(id, _, _)| *id)
        .context("--chain requires mainnet, testnet, or devnet")
}

pub(crate) fn node_template(chain: u64) -> &'static str {
    for_chain(chain).node
}

pub(crate) fn genesis(chain: u64) -> Result<Value> {
    let mut selected: Value =
        serde_json::from_str(for_chain(chain).genesis).context("invalid embedded genesis")?;
    selected["chain_id"] = chain.into();
    Ok(selected)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::Value;

    #[test]
    fn generated_toml_matches_the_reference_operator_settings() {
        const DIRECTORY: &str = "tests/fixtures/operator";
        for (chain, name) in [
            (841, "mainnet"),
            (842, "testnet"),
            (843, "devnet"),
            (7777, "default"),
        ] {
            let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .join(DIRECTORY)
                .join(format!("{name}.json"));
            let mut expected: Value =
                serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap();
            // Light activation is a plugin setting. It is off by default.
            assert_eq!(
                expected.as_object_mut().unwrap().remove("is_light_node"),
                Some(false.into())
            );
            // Apply the tracing migration to the reference profiles. The other
            // profile and output settings, including rotation, come from the fixture.
            let profiles = expected["logging"]["configurations"]
                .as_array_mut()
                .unwrap();
            let [standard, network, debug] = profiles.as_mut_slice() else {
                panic!("expected standard, network and debug profiles");
            };
            for (profile, channels) in [
                (
                    standard,
                    serde_json::json!([{ "name": "rustaxa", "verbosity": "INFO" }]),
                ),
                (
                    network,
                    serde_json::json!([
                        { "name": "rustaxa::network", "verbosity": "DEBUG" },
                        { "name": "rustaxa::sync", "verbosity": "DEBUG" }
                    ]),
                ),
                (
                    debug,
                    serde_json::json!([{ "name": "rustaxa", "verbosity": "DEBUG" }]),
                ),
            ] {
                profile["verbosity"] = "WARN".into();
                profile["channels"] = channels;
                for output in profile["outputs"].as_array_mut().unwrap() {
                    output["format"] = "compact".into();
                }
            }
            let actual: Value = toml_edit::de::from_str(node_template(chain)).unwrap();
            assert_eq!(actual, expected, "{name}");
        }
    }

    #[test]
    fn generated_networks_validate_with_small_and_large_cpu_counts() {
        use crate::{arguments::StartArgs, node_settings::NodeSettings};

        let directory = tempfile::tempdir().unwrap();
        let file = directory.path().join("config.toml");
        let args = [
            format!("--config={}", file.display()),
            "--genesis=g".into(),
            "--wallet=w".into(),
        ];
        for (chain, peers) in [(841, 9), (842, 3), (843, 3), (7777, 0)] {
            std::fs::write(&file, node_template(chain)).unwrap();
            for (cpus, packets, workers) in [(2, 3, 1), (8, 8, 4), (32, 14, 16)] {
                let (settings, _) =
                    NodeSettings::load(&StartArgs::parse(&args).unwrap(), directory.path(), cpus)
                        .unwrap();
                assert_eq!(settings.network.boot_nodes.len(), peers);
                assert_eq!(settings.network.packets_processing_threads, packets);
                assert_eq!(settings.network.worker_threads, workers);
            }
        }
    }
}
