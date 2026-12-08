//! Exercises the native packet pipeline from decoded payload to memory writer.

#[path = "packet_pipeline_support/checks.rs"]
mod checks;
#[path = "packet_pipeline_support/fixtures.rs"]
mod fixtures;
#[path = "packet_pipeline_support/results.rs"]
mod results;
#[path = "packet_pipeline_support/workload.rs"]
mod workload;

fn main() -> anyhow::Result<()> {
    rustaxa_types::validator_signals::configure_from_environment(true);
    let Some(options) = workload::Options::parse(std::env::args().skip(1))? else {
        return Ok(());
    };
    for trial in 1..=options.trials {
        let result = workload::run(&options, trial)?;
        results::write(&result)?;
    }
    Ok(())
}
