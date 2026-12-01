//! Adapt the legacy C++ daemon and its fixtures to the startup resolver.

#[cfg(feature = "production_integration_test")]
use crate::ffi;
#[cfg(feature = "production_integration_test")]
use crate::ffi::BorrowedVrfKey;
use crate::ffi::ProcessArgument;
use crate::host_startup::resolve_arguments;
use crate::services::LocalLight;
use crate::{HostStartup, ProductionStartup, StartupVersion};
#[cfg(feature = "production_integration_test")]
use crate::{NativeSelectedProductionConfig, SelectedProductionConfig};
#[cfg(feature = "production_integration_test")]
use anyhow::ensure;
use anyhow::{Context, Result};
#[cfg(feature = "production_integration_test")]
use zeroize::Zeroizing;

// SAFETY: This is the opaque Rust type declared as rustaxa::ProductionStartup
// by the rustaxa-config bridge. The application bridge consumes the same Box.
unsafe impl cxx::ExternType for ProductionStartup {
    type Id = cxx::type_id!("rustaxa::ProductionStartup");
    type Kind = cxx::kind::Opaque;
}

/// Result of daemon dispatch. Only a node invocation owns startup inputs.
pub(crate) struct NodeCommand(Option<Box<HostStartup>>);

impl NodeCommand {
    pub(crate) fn starts_node(&self) -> bool {
        self.0.is_some()
    }

    pub(crate) fn take_startup(&mut self) -> Result<Box<HostStartup>> {
        self.0.take().context("command has no pending node startup")
    }
}

pub(crate) fn run_process_command(
    arguments: &mut [ProcessArgument<'_>],
    version_json: &str,
    hardware_threads: u32,
    version: StartupVersion,
) -> Result<Box<NodeCommand>> {
    resolve_arguments(
        arguments,
        version_json,
        hardware_threads,
        version,
        LocalLight::LegacyPlugin,
    )
    .map(|startup| Box::new(NodeCommand(startup)))
}

impl AsMut<[u8]> for ProcessArgument<'_> {
    fn as_mut(&mut self) -> &mut [u8] {
        self.bytes
    }
}

/// Consumes the native source and transfers its startup data to Rust.
///
/// A null source or a zero schema major version returns an error. On success,
/// the snapshot owns the same configuration and transaction policy as the source.
#[cfg(feature = "production_integration_test")]
pub fn bind_selected_production_config(
    source: cxx::UniquePtr<ffi::NativeSelectedProductionConfig>,
) -> Result<Box<SelectedProductionConfig>> {
    let config = source
        .as_ref()
        .ok_or_else(|| anyhow::anyhow!("PRODUCTION_SELECTED_CONFIG_SOURCE_UNAVAILABLE"))?;
    ensure!(
        config.native_bootstrap().schema_major != 0,
        "PRODUCTION_SELECTED_SCHEMA_MAJOR_ZERO"
    );
    let transaction_max_gas = config.native_transaction_max_gas();
    let transaction_min_gas_price = config.native_transaction_min_gas_price();
    Ok(Box::new(SelectedProductionConfig {
        bootstrap: ffi::take_native_bootstrap(source),
        transaction_max_gas,
        transaction_min_gas_price,
    }))
}

#[cfg(feature = "production_integration_test")]
pub(crate) fn import_fixture_startup(
    source: cxx::UniquePtr<NativeSelectedProductionConfig>,
    concrete_path: String,
    keys: &[BorrowedVrfKey<'_>],
) -> Result<Box<ProductionStartup>> {
    let selected = bind_selected_production_config(source)?;
    let vrf_keys = keys
        .iter()
        .map(|key| {
            let mut bytes = Zeroizing::new([0; 64]);
            ensure!(
                key.bytes.len() == bytes.len(),
                "invalid native VRF key length"
            );
            bytes.copy_from_slice(key.bytes);
            Ok(bytes)
        })
        .collect::<Result<_>>()?;
    Ok(Box::new(ProductionStartup {
        selected,
        concrete_path: concrete_path.into(),
        vrf_keys,
    }))
}

#[cfg(all(test, feature = "production_integration_test"))]
mod tests {
    use super::*;

    #[test]
    fn absent_native_source_is_refused() {
        let result = bind_selected_production_config(cxx::UniquePtr::null());
        let error = result.err().expect("null source must fail");
        assert!(
            error
                .to_string()
                .contains("PRODUCTION_SELECTED_CONFIG_SOURCE_UNAVAILABLE")
        );
    }
}
