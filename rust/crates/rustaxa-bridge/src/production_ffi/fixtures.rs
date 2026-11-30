//! Fixture-only startup and publication operations.

use super::*;

#[cfg(feature = "production_integration_test")]
pub(super) fn production_fixture_disk_step(
    source: cxx::UniquePtr<rustaxa_config::NativeSelectedProductionConfig>,
    foreign_source: cxx::UniquePtr<rustaxa_config::NativeSelectedProductionConfig>,
    request: ffi::AppFixtureDiskRequest,
) -> Result<ffi::AppFixtureDiskReport> {
    use ffi::AppFixtureDiskStep;
    use rustaxa_execution::production_owner::publication_tests::*;
    let selected = rustaxa_config::bind_selected_production_config(source)?;
    anyhow::ensure!(
        request.step == AppFixtureDiskStep::CheckPublication || foreign_source.is_null(),
        "PRODUCTION_FIXTURE_UNEXPECTED_FOREIGN_SOURCE"
    );
    let mut report = ffi::AppFixtureDiskReport {
        message: String::new(),
        transactions: Vec::new(),
    };
    match request.step {
        AppFixtureDiskStep::DescribeSelectedConfig => {
            report.message = format!("{:#?}", selected.bootstrap());
        }
        AppFixtureDiskStep::Prepare | AppFixtureDiskStep::PrepareUnreadablePillarVotes => {
            report.message =
                rustaxa_consensus::production_bootstrap::prepare_disposable_native_fixture(
                    &selected,
                )?;
            if request.step == AppFixtureDiskStep::PrepareUnreadablePillarVotes {
                let path = std::path::PathBuf::from(&selected.bootstrap().storage_path);
                let storage = rustaxa_storage::Storage::new(rustaxa_storage::Config::new(path))?;
                // A period record must be an RLP list. Preserve the local-read error case
                // independently from the valid request for a period with no stored votes.
                storage.period().write(11, &[0x80])?;
            }
        }
        AppFixtureDiskStep::SeedPredecessor => seed_app_predecessor(
            *selected,
            request.secret,
            request.vrf_secret,
            request.stop != 0,
        )?,
        AppFixtureDiskStep::InterruptPublication => {
            report.transactions = interrupt_app_publication(
                *selected,
                request.secret,
                request.vrf_secret,
                request.stop,
            )?
            .into_iter()
            .map(|rlp| ffi::AppFixtureTransaction { rlp })
            .collect();
        }
        AppFixtureDiskStep::CheckRestartImages => {
            check_app_restart_images(&selected, request.after_restart)?
        }
        AppFixtureDiskStep::CheckPublication => {
            let foreign = if foreign_source.is_null() {
                None
            } else {
                Some(*rustaxa_config::bind_selected_production_config(
                    foreign_source,
                )?)
            };
            report.message = run_publication_fixture_checks(
                *selected,
                foreign,
                request.secret,
                request.vrf_secret,
                request.stop,
            )?;
        }
        _ => anyhow::bail!("PRODUCTION_FIXTURE_DISK_STEP_INVALID"),
    }
    Ok(report)
}

#[cfg(feature = "production_integration_test")]
pub(super) fn production_fixture_live_step(
    application: &BridgeConsensusApplication,
    source: cxx::UniquePtr<rustaxa_config::NativeSelectedProductionConfig>,
    request: ffi::AppFixtureLiveRequest,
) -> Result<String> {
    use ffi::AppFixtureLiveStep;
    use rustaxa_execution::production_owner::publication_tests::*;
    let selected = rustaxa_config::bind_selected_production_config(source)?;
    let owner = application.0.production()?;
    match request.step {
        AppFixtureLiveStep::CheckFixture => {
            rustaxa_execution::production_owner::integration_tests::run_native_fixture_checks(
                owner,
                &selected,
                request.secret,
                request.vrf_secret,
            )
        }
        AppFixtureLiveStep::CheckInterruptedRecovery => {
            check_app_interrupted_recovery(owner, &selected, request.second_open)?;
            Ok(String::new())
        }
        AppFixtureLiveStep::RetainCertificate | AppFixtureLiveStep::RetainNextVotes => {
            let transactions: Vec<_> = request.transactions.into_iter().map(|tx| tx.rlp).collect();
            retain_app_certificate(
                owner,
                &selected,
                &transactions,
                request.vrf_secret,
                request.step == AppFixtureLiveStep::RetainNextVotes,
                request.second_open,
            )?;
            Ok(String::new())
        }
        AppFixtureLiveStep::CheckReproposal | AppFixtureLiveStep::CheckScheduledPillarVote => {
            let found = if request.step == AppFixtureLiveStep::CheckReproposal {
                check_app_reproposal(owner)?
            } else {
                check_app_scheduled_pillar_vote(owner)?
            };
            Ok(if found { "verified" } else { "" }.into())
        }
        _ => anyhow::bail!("PRODUCTION_FIXTURE_LIVE_STEP_INVALID"),
    }
}
