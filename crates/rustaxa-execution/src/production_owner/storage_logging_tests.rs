use super::test_capture::{Value, events};
use super::*;
use rustaxa_storage::ConcreteStateReader;
use rustaxa_types::concrete_state::{ConcreteReadError, ConcreteStateIdentity};

#[test]
fn publication_reports_read_failure_without_database_detail() {
    let path = tempfile::tempdir().unwrap();
    let missing = path.path().join("private-storage-marker");
    let identity = ConcreteStateIdentity {
        period: 0.into(),
        state_root: [0; 32],
    };
    let metrics = ExecutionMetrics::new(std::time::Duration::ZERO, 0);
    let records = events(|| {
        let error = log_publication(1, Some(&metrics), || {
            Ok(ConcreteStateReader::open_read_only(&missing, identity)?)
        })
        .err()
        .unwrap();
        assert!(matches!(
            error.downcast_ref::<ConcreteReadError>(),
            Some(ConcreteReadError::Io(message)) if message.contains("private-storage-marker")
        ));
    });

    assert_eq!(records.len(), 1);
    let event = &records[0];
    assert_eq!(event.level, tracing::Level::ERROR);
    assert_eq!(event.target, "rustaxa::storage");
    assert_eq!(
        event.fields["event"],
        Value::Text("storage_operation_failed".into())
    );
    assert_eq!(
        event.fields["operation"],
        Value::Text("publish_commit".into())
    );
    assert_eq!(
        event.fields["storage_operation"],
        Value::Text("list_cf".into())
    );
    assert_eq!(event.fields["error_class"], Value::Text("io".into()));
    assert_eq!(event.fields["period"], Value::Number(1));
    assert!(!format!("{:?}", event.fields).contains("private-storage-marker"));
    let snapshot = metrics.snapshot();
    assert_eq!(snapshot.storage_failed, 1);
    assert_eq!(snapshot.storage_commit.count(), 1);
}

#[test]
fn publication_ignores_stale_scheduled_certificate() {
    let metrics = ExecutionMetrics::new(std::time::Duration::ZERO, 0);
    let records = events(|| {
        let error =
            log_publication::<()>(1, Some(&metrics), || Err(ScheduledCertificateStale.into()))
                .unwrap_err();
        assert!(error.is::<ScheduledCertificateStale>());
    });
    assert!(records.is_empty());
    let snapshot = metrics.snapshot();
    assert_eq!(snapshot.storage_stale, 1);
    assert_eq!(snapshot.storage_failed, 0);
    assert_eq!(snapshot.storage_committed, 0);
    assert_eq!(snapshot.storage_commit.count(), 0);
}

#[test]
fn publication_classifies_simulation_failures_without_state_details() {
    use crate::production_dag_gas::FinalizedSimulationError;
    use rustaxa_evm::{
        driver::ExecutionDriverError, host::HostError, journal::JournalError,
        simulation::SimulationError,
    };

    let failures = [
        JournalError::State(ConcreteReadError::Io("private-storage-marker".into())),
        JournalError::ReferencedCodeMissing {
            address: [111; 20],
            code_hash: [222; 32],
        },
    ];
    for failure in failures {
        let simulation =
            SimulationError::Execution(ExecutionDriverError::Host(HostError::Journal(failure)));
        let expected = format!("PRODUCTION_FINALIZED_EVM_SIMULATION: {simulation:?}");
        let records = events(|| {
            let error = log_publication::<()>(1, None, || {
                Err(FinalizedSimulationError::new(simulation).into())
            })
            .unwrap_err();
            assert_eq!(error.to_string(), expected);
            assert_eq!(format!("{error:#}"), expected);
            assert_eq!(
                operator_error_class(&error.context("Native consensus worker failed")),
                Some("evm_simulation")
            );
        });
        assert_eq!(records.len(), 1);
        let fields = &records[0].fields;
        assert_eq!(fields["error_class"], Value::Text("evm_simulation".into()));
        assert_eq!(
            fields["event"],
            Value::Text("storage_operation_failed".into())
        );
        let rendered = format!("{fields:?}");
        assert!(!rendered.contains("private-storage-marker"));
        assert!(!rendered.contains("111, 111"));
        assert!(!rendered.contains("222, 222"));
    }
}

#[test]
fn bridge_system_read_preserves_simulation_error_class_and_text() {
    use crate::production_dag_gas::FinalizedSimulationError;
    use rustaxa_evm::{journal::JournalError, simulation::SimulationError};

    let simulation = SimulationError::Sender(JournalError::State(ConcreteReadError::Io(
        "private-storage-marker".into(),
    )));
    let expected = format!(
        "PRODUCTION_BRIDGE_SYSTEM_READ: PRODUCTION_FINALIZED_EVM_SIMULATION: {simulation:?}"
    );
    let error =
        anyhow::Error::from(FinalizedSimulationError::new(simulation).during_bridge_system_read());
    assert_eq!(error.to_string(), expected);
    assert_eq!(format!("{error:#}"), expected);
    assert_eq!(
        operator_error_class(&error.context("Native consensus worker failed")),
        Some("evm_simulation")
    );
}
