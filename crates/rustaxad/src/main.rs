//! Cargo entry point for the Taraxa validator.

mod arguments;
mod logging;
mod observation;
mod process;
mod services;

use anyhow::{Context, Result, ensure};
use rustaxa_config::{HostStartup, LogLevel, StartupVersion};
use rustaxa_execution::{ProductionApplication, production_owner::ProductionNodeKeys};
use serde_json::json;
use std::ffi::CString;
use std::io::{self, Write};
use std::mem::MaybeUninit;
use std::process::ExitCode;
use std::sync::Arc;
use std::time::Duration;

const VERSION: StartupVersion = StartupVersion {
    schema_major: 1,
    schema_minor: 2,
    major: 1,
    minor: 14,
    patch: 1,
    network: 6,
};

fn version_json() -> serde_json::Value {
    json!({
        "version": env!("CARGO_PKG_VERSION"),
        "git_branch": env!("RUSTAXAD_GIT_BRANCH"),
        "git_commit_hash": env!("RUSTAXAD_GIT_COMMIT_HASH"),
        "git_commit_date": env!("RUSTAXAD_GIT_COMMIT_DATE"),
        "git_description": env!("RUSTAXAD_GIT_DESCRIPTION"),
    })
}

fn check_disk_space(path: &str) -> Result<()> {
    std::fs::create_dir_all(path)
        .with_context(|| format!("Cannot create data directory {path}"))?;
    let c_path = CString::new(path)?;
    let mut info = MaybeUninit::<libc::statvfs>::uninit();
    // SAFETY: c_path is NUL-terminated and statvfs initializes info on success.
    if unsafe { libc::statvfs(c_path.as_ptr(), info.as_mut_ptr()) } == 0 {
        // SAFETY: statvfs returned success.
        let info = unsafe { info.assume_init() };
        ensure!(
            (info.f_bavail as u128) * (info.f_frsize as u128) >= 512 * 1024 * 1024,
            "Insufficient disk space at {path}"
        );
    } else {
        eprintln!("Filesystem error: {}", io::Error::last_os_error());
    }
    Ok(())
}

fn main() -> ExitCode {
    match run() {
        Ok(()) => {
            println!("Taraxa Node exited ...");
            ExitCode::SUCCESS
        }
        Err(error) => {
            eprintln!("{error:#}");
            ExitCode::FAILURE
        }
    }
}

fn run() -> Result<()> {
    let signals = process::StopSignals::block()?;
    let version = version_json();
    let threads = std::thread::available_parallelism()
        .map(|count| count.get() as u32)
        .unwrap_or_default();
    let version_output = serde_json::to_string_pretty(&version)?;
    // SAFETY: The main thread resolves argv before any service starts and no
    // other code reads those arguments during resolution.
    let startup = unsafe {
        arguments::with_arguments(|arguments| {
            rustaxa_config::resolve_process_arguments(arguments, &version_output, threads, VERSION)
        })
    }?;
    if let Some(startup) = startup {
        run_node(startup, &signals, &version)?;
    }
    Ok(())
}

fn run_node(
    mut startup: Box<HostStartup>,
    signals: &process::StopSignals,
    version: &serde_json::Value,
) -> Result<()> {
    if signals.wait(Duration::ZERO)? {
        return Ok(());
    }
    check_disk_space(&startup.host_settings().data_path)?;
    let selected_keys = startup.take_node_keys()?;
    let identities = &startup.host_settings().wallets;
    let keys = Arc::new(ProductionNodeKeys::bind(identities, selected_keys)?);
    let node = identities.first().context("No validator wallet")?.address;
    let owner = ProductionApplication::open_startup(*startup.take_production_startup()?)?;
    if signals.wait(Duration::ZERO)? {
        return Ok(());
    }

    let reload = startup.take_logging_reload()?;
    let settings = startup.host_settings();
    let mut log = logging::Logging::start(&settings.logging, reload, node)?;
    let logger = log.writer();
    let wallet_fields = |field: fn(&rustaxa_config::SigningIdentity) -> String| {
        settings
            .wallets
            .iter()
            .map(field)
            .collect::<Vec<_>>()
            .join(" ")
    };
    report_log_error(logger.write(
        LogLevel::Silent,
        "FULLND",
        format_args!(
            "Node public keys: [{} ]\nNode addresses: [{} ]\nNode VRF public keys: [{} ]",
            wallet_fields(|wallet| hex::encode(wallet.node_public_key)),
            wallet_fields(|wallet| hex::encode(wallet.address)),
            wallet_fields(|wallet| hex::encode(wallet.vrf_public_key)),
        ),
    ));
    let services = services::Services::start(&owner, settings, &keys, version)?;
    let run_result = (|| {
        report_log_error(services.log_start(settings, &logger));
        if signals.wait(Duration::ZERO)? {
            return Ok(());
        }
        run_consensus(&owner, &keys, &services, &logger, signals)
    })();
    let service_result = services.shutdown(&logger);
    report_log_error(service_result);
    report_log_error(log.write(LogLevel::Info, "SUMMARY", "Node stopped"));
    report_log_error(log.shutdown());
    run_result
}

fn run_consensus(
    owner: &ProductionApplication,
    keys: &ProductionNodeKeys,
    services: &services::Services,
    logger: &logging::LogWriter,
    signals: &process::StopSignals,
) -> Result<()> {
    use rustaxa_consensus::{ConsensusObservationRequest, ConsensusRunReason};

    let process = process::Process::new();
    report_log_error(logger.write(LogLevel::Info, "SUMMARY", "Node started ... "));
    std::thread::scope(|scope| -> Result<()> {
        let worker = std::thread::Builder::new()
            .name("taraxa-consensus".into())
            .spawn_scoped(scope, || {
                let observer = observation::Observer(|request: &ConsensusObservationRequest| {
                    services.publish_commit(request);
                });
                owner.run(
                    &process,
                    |request| keys.sign_digest(request),
                    services.host(),
                    &observer,
                )
            })?;
        let monitor_result = (|| -> Result<()> {
            let _stop = StopWorkers {
                process: &process,
                services,
            };
            writeln!(io::stdout(), "Taraxa node started")?;
            while !worker.is_finished() && !signals.wait(Duration::from_millis(20))? {
                ensure!(
                    services.host().is_running(),
                    "Native network worker stopped"
                );
                report_log_error(services.poll(logger));
            }
            Ok(())
        })();

        let report = worker
            .join()
            .map_err(|_| anyhow::anyhow!("Native consensus worker panicked"))?
            .context("Native consensus worker failed")?;
        monitor_result?;
        match report.reason {
            ConsensusRunReason::Stopped | ConsensusRunReason::Completed => Ok(()),
        }
    })
}

fn report_log_error(result: Result<()>) {
    if let Err(error) = result {
        eprintln!("Cannot write service log: {error:#}");
    }
}

/// Wakes both timer waits and peer I/O before the supervisor joins consensus.
struct StopWorkers<'a> {
    process: &'a process::Process,
    services: &'a services::Services,
}

impl Drop for StopWorkers<'_> {
    fn drop(&mut self) {
        self.process.stop();
        self.services.close_websocket_admission();
        self.services.host().request_stop();
    }
}
