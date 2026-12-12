//! Validator process and service lifecycle.
//!
//! Bind wallet keys to the selected identities before opening the application.
//! Start listeners against the restored application and forward commit events
//! to the public services. The supervisor coordinates worker shutdown.

mod arguments;
mod logging;
mod observation;
mod process;
mod services;

use anyhow::{Context, Result, ensure};
use rustaxa_config::{HostStartup, StartupVersion};
use rustaxa_execution::{ProductionApplication, production_owner::ProductionNodeKeys};
use serde_json::json;
use std::ffi::CString;
use std::io::{self, Write};
use std::mem::MaybeUninit;
use std::process::ExitCode;
use std::sync::Arc;
use std::time::{Duration, Instant};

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
        tracing::warn!(target: "rustaxa::storage", event = "disk_space_check_failed",
            error = %io::Error::last_os_error(), "Cannot check free disk space");
    }
    Ok(())
}

fn main() -> ExitCode {
    match run() {
        Ok(status) => {
            if status == ExitCode::SUCCESS {
                println!("Rustaxa node exited");
            }
            status
        }
        Err(error) => {
            eprintln!("{error:#}");
            ExitCode::FAILURE
        }
    }
}

fn run() -> Result<ExitCode> {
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
        return run_node(startup, &signals, &version);
    }
    Ok(ExitCode::SUCCESS)
}

fn run_node(
    mut startup: Box<HostStartup>,
    signals: &process::StopSignals,
    version: &serde_json::Value,
) -> Result<ExitCode> {
    rustaxa_types::validator_signals::configure_from_environment(
        !startup.host_settings().network.prometheus.is_empty(),
    );
    let reload = startup.take_logging_reload()?;
    let mut log = logging::Logging::start(&startup.host_settings().logging, reload)?;
    let result = run_logged_node(&mut startup, signals, version, &log);
    if let Err(error) = &result {
        let error_class = rustaxa_execution::production_owner::operator_error_class(error);
        let detail = error_class.map_or_else(
            || format!("{error:#}"),
            |class| format!("Validator stopped with an error ({class})"),
        );
        if tracing::event_enabled!(target: "rustaxa::validator", tracing::Level::ERROR) {
            tracing::error!(target: "rustaxa::validator", event = "validator_failed",
                error = %detail, error_class, "Validator stopped with an error");
        } else {
            log.fatal_on_stderr("validator_failed", &detail);
        }
    }
    if let Err(error) = log.shutdown() {
        log.fatal_on_stderr(
            "log_shutdown_failed",
            &format!("Cannot stop logging: {error:#}"),
        );
    }
    Ok(if result.is_ok() {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    })
}

fn run_logged_node(
    startup: &mut HostStartup,
    signals: &process::StopSignals,
    version: &serde_json::Value,
    log: &logging::Logging,
) -> Result<()> {
    if let Some(reason) = signals.wait(Duration::ZERO)? {
        shutdown_started(reason);
        shutdown_completed(reason, Instant::now());
        return Ok(());
    }
    let started = Instant::now();
    check_disk_space(&startup.host_settings().data_path)?;
    let selected_keys = startup.take_node_keys()?;
    let identities = &startup.host_settings().wallets;
    let keys = Arc::new(ProductionNodeKeys::bind(identities, selected_keys)?);
    for identity in identities {
        tracing::debug!(target: "rustaxa::validator", event = "wallet_selected",
            wallet_index = identity.wallet_index, node_public_key = %hex::encode(identity.node_public_key),
            address = %hex::encode(identity.address), vrf_public_key = %hex::encode(identity.vrf_public_key),
            "Selected validator wallet");
    }
    let phase_started = Instant::now();
    let metrics_enabled = !startup.host_settings().network.prometheus.is_empty();
    let owner = ProductionApplication::open_startup_with_metrics(
        *startup.take_production_startup()?,
        metrics_enabled,
    )?;
    let restored_period = owner
        .query_client()
        .consensus_live_status()?
        .finalized_chain_size;
    startup_phase("restore", phase_started);
    if let Some(reason) = signals.wait(Duration::ZERO)? {
        let stopping = Instant::now();
        shutdown_started(reason);
        drop(owner);
        shutdown_completed(reason, stopping);
        return Ok(());
    }

    let settings = startup.host_settings();
    let phase_started = Instant::now();
    let services = services::Services::start(
        &owner,
        settings,
        &keys,
        version,
        restored_period,
        log.drop_counter(),
    )?;
    startup_phase("bind_listeners", phase_started);
    let ready = || services.report_ready(settings.chain_id, restored_period, started);
    let (result, reason, stopping) = run_consensus(&owner, &keys, &services, signals, ready);
    services.shutdown();
    drop(owner);
    shutdown_completed(reason, stopping);
    result
}

fn run_consensus(
    owner: &ProductionApplication,
    keys: &ProductionNodeKeys,
    services: &services::Services,
    signals: &process::StopSignals,
    ready: impl FnOnce(),
) -> (Result<()>, &'static str, Instant) {
    use rustaxa_consensus::{ConsensusObservationRequest, ConsensusRunReason};

    let process = process::Process::new();
    let mut reason = "consensus_finished";
    let mut stopping = Instant::now();
    let mut announced_stop = false;
    let result = std::thread::scope(|scope| -> Result<()> {
        let phase_started = Instant::now();
        let worker = std::thread::Builder::new()
            .name("rustaxa-consensus".into())
            .spawn_scoped(scope, || {
                let observer = observation::Observer(
                    |request: &ConsensusObservationRequest,
                     dag: Option<&rustaxa_consensus::DagBlockView>| {
                        services.publish_commit(request, dag);
                    },
                );
                owner.run(
                    &process,
                    |request| keys.sign_digest(request),
                    services.host(),
                    &observer,
                )
            })?;
        let stop = StopWorkers {
            process: &process,
            services,
        };
        let monitor_result = (|| -> Result<()> {
            let mut on_ready = Some(ready);
            loop {
                if let Some(signal) = signals.wait(Duration::from_millis(20))? {
                    reason = signal;
                    break;
                }
                if worker.is_finished() {
                    break;
                }
                ensure!(
                    services.host().is_running(),
                    "Native network worker stopped"
                );
                if process.is_ready()
                    && let Some(ready) = on_ready.take()
                {
                    startup_phase("start_consensus", phase_started);
                    ready();
                    writeln!(io::stdout(), "Rustaxa node started")?;
                }
                services.poll();
            }
            Ok(())
        })();

        if monitor_result.is_err() {
            reason = "service_failed";
        }
        if reason != "consensus_finished" {
            stopping = Instant::now();
            shutdown_started(reason);
            announced_stop = true;
        }
        drop(stop);

        let report = worker
            .join()
            .map_err(|_| anyhow::anyhow!("Native consensus worker panicked"))?
            .context("Native consensus worker failed")?;
        monitor_result?;
        match report.reason {
            ConsensusRunReason::Stopped | ConsensusRunReason::Completed => Ok(()),
        }
    });
    if !announced_stop {
        if result.is_err() {
            reason = "consensus_failed";
        }
        stopping = Instant::now();
        shutdown_started(reason);
    }
    (result, reason, stopping)
}

fn startup_phase(phase: &'static str, started: Instant) {
    tracing::debug!(target: "rustaxa::validator", event = "startup_phase_completed",
        phase, elapsed_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX), "Startup phase completed");
}

fn shutdown_started(reason: &'static str) {
    tracing::info!(target: "rustaxa::validator", event = "validator_shutdown_started",
        reason, "Stopping validator");
}

fn shutdown_completed(reason: &'static str, started: Instant) {
    tracing::info!(target: "rustaxa::validator", event = "validator_shutdown_completed",
        reason, elapsed_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX), "Validator shutdown completed");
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
