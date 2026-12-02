//! Coherent PBFT round observations and local vote outcomes.

use std::fmt::Write;

use rustaxa_consensus::{ValidatorRoundStatus, ValidatorVoteOutcomes};

use super::exposition::{write_family, write_gauge};

pub(super) fn write_round(text: &mut String, status: ValidatorRoundStatus) {
    for (name, help, value) in [
        (
            "rustaxa_pbft_snapshot_period",
            "Period of the PBFT diagnostic snapshot",
            status.period,
        ),
        (
            "rustaxa_pbft_snapshot_round",
            "Round of the PBFT diagnostic snapshot",
            status.round,
        ),
        (
            "rustaxa_pbft_snapshot_step",
            "Step of the PBFT diagnostic snapshot",
            status.step,
        ),
    ] {
        write_gauge(text, name, help, value);
    }

    let phase = "rustaxa_pbft_snapshot_phase";
    write_family(
        text,
        phase,
        "Current PBFT phase in the diagnostic snapshot",
        "gauge",
    );
    writeln!(text, r#"{phase}{{phase="{}"}} 1"#, status.phase).unwrap();

    let quorum = [
        ("soft", Some(status.soft)),
        ("cert", Some(status.cert)),
        ("next_value", status.next_value),
        ("next_null", status.next_null),
    ];
    let max_weight = "rustaxa_pbft_quorum_max_verified_weight";
    write_family(
        text,
        max_weight,
        "Maximum verified vote weight for a single PBFT candidate or next-vote value",
        "gauge",
    );
    for (kind, status) in quorum {
        if let Some(status) = status {
            writeln!(text, r#"{max_weight}{{kind="{kind}"}} {}"#, status.weight).unwrap();
        }
    }
    let threshold = "rustaxa_pbft_quorum_threshold";
    if quorum
        .iter()
        .any(|(_, status)| status.is_some_and(|status| status.threshold.is_some()))
    {
        write_family(
            text,
            threshold,
            "Minimum PBFT quorum vote weight for the given vote kind",
            "gauge",
        );
        for (kind, status) in quorum {
            if let Some(weight) = status.and_then(|status| status.threshold) {
                writeln!(text, r#"{threshold}{{kind="{kind}"}} {weight}"#).unwrap();
            }
        }
    }
    let markers = [("soft", status.soft_marker), ("cert", status.cert_marker)];
    if markers.iter().any(|(_, value)| value.is_some()) {
        let family = "rustaxa_pbft_quorum_marker";
        write_family(
            text,
            family,
            "Recorded soft or certificate quorum marker kind",
            "gauge",
        );
        for (kind, value) in markers {
            if let Some(value) = value {
                writeln!(text, r#"{family}{{kind="{kind}",value="{value}"}} 1"#).unwrap();
            }
        }
    }
    if let Some(weight) = status.next_step_threshold {
        write_gauge(
            text,
            "rustaxa_pbft_next_step_threshold",
            "Minimum next-vote weight for the PBFT step advance marker",
            weight,
        );
    }

    if let Some(step) = status.network_next_step {
        write_gauge(
            text,
            "rustaxa_pbft_network_next_step",
            "Highest next-vote step marker recorded for the current PBFT round",
            step,
        );
    }
    if let Some(next_round) = status.next_round {
        for (name, help, value) in [
            (
                "rustaxa_pbft_next_round_target",
                "Round supported by the selected verified next-vote quorum",
                next_round.target_round,
            ),
            (
                "rustaxa_pbft_next_round_source_round",
                "Round of the selected verified next-vote quorum",
                next_round.source_round,
            ),
            (
                "rustaxa_pbft_next_round_source_step",
                "Step of the selected verified next-vote quorum",
                next_round.source_step,
            ),
        ] {
            write_gauge(text, name, help, value);
        }
        let source = "rustaxa_pbft_next_round_source";
        write_family(
            text,
            source,
            "Value kind of the selected verified next-vote quorum",
            "gauge",
        );
        writeln!(text, r#"{source}{{kind="{}"}} 1"#, next_round.source).unwrap();
    }
}

pub(super) fn write_vote_outcomes(text: &mut String, outcomes: ValidatorVoteOutcomes) {
    let selection = "rustaxa_validator_vote_selections_total";
    write_family(
        text,
        selection,
        "Completed local eligibility or sortition decisions for vote generation",
        "counter",
    );
    for (kind, counts) in ["propose", "soft", "cert", "next"]
        .into_iter()
        .zip(outcomes.selection)
    {
        for (outcome, count) in [
            "selected",
            "zero_weight",
            "zero_stake",
            "zero_total",
            "unavailable",
        ]
        .into_iter()
        .zip(counts)
        {
            writeln!(
                text,
                r#"{selection}{{kind="{kind}",outcome="{outcome}"}} {count}"#
            )
            .unwrap();
        }
    }

    let handoff = "rustaxa_validator_vote_handoffs_total";
    write_family(
        text,
        handoff,
        "Local vote transport handoff attempts by source and result",
        "counter",
    );
    for (source, counts) in ["new", "retained", "scheduled"]
        .into_iter()
        .zip(outcomes.handoff)
    {
        for (outcome, count) in ["accepted", "failed"].into_iter().zip(counts) {
            writeln!(
                text,
                r#"{handoff}{{source="{source}",outcome="{outcome}"}} {count}"#
            )
            .unwrap();
        }
    }
}
