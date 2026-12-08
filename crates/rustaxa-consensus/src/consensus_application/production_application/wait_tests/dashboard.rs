use super::*;

#[test]
fn dashboard_genesis_balance_has_an_authenticated_after_side_and_no_predecessor() -> Result<()> {
    use rustaxa_types::dashboard::{DetailRequest, DetailStatus};
    let fixture = fixture()?;
    let address = [0xa5; 20];
    let (status, data) = fixture
        .application
        .query_dashboard_detail(DetailRequest::Balance { period: 0, address })?;
    assert_eq!(status, DetailStatus::Available);
    assert_eq!(data["before"], serde_json::json!({"status": "unavailable"}));
    assert_eq!(
        data["after"],
        serde_json::json!({"status": "absent", "balance_wei": "0"})
    );
    assert!(data["net_change_wei"].is_null());
    let (status, data) = fixture
        .application
        .query_dashboard_detail(DetailRequest::Balance { period: 1, address })?;
    assert_eq!(status, DetailStatus::Pending);
    assert!(data.is_null());
    Ok(())
}

#[test]
fn dashboard_returns_busy_when_the_publication_scope_is_reserved() -> Result<()> {
    use rustaxa_types::dashboard::{DetailRequest, DetailStatus};
    let fixture = fixture()?;
    let _action = fixture.owner.try_read(Duration::ZERO)?;
    assert_eq!(
        fixture
            .application
            .query_dashboard_detail(DetailRequest::Period {
                period: 1,
                target: None,
            })?,
        (DetailStatus::Busy, serde_json::Value::Null),
    );
    Ok(())
}

#[test]
fn dashboard_reports_missing_historical_headers_as_unavailable() -> Result<()> {
    use rustaxa_types::dashboard::{DetailRequest, DetailStatus};
    let fixture = fixture()?;
    let header = fixture.storage.final_chain().block_header_raw(0)?.unwrap();
    // The primary has a later head but retains neither requested header.
    fixture
        .storage
        .final_chain()
        .write_block_header(3, H256::repeat_byte(3), &header, &[0xc0])?;
    let (status, data) = fixture
        .application
        .query_dashboard_detail(DetailRequest::Balance {
            period: 2,
            address: [0xa5; 20],
        })?;
    assert_eq!(status, DetailStatus::Unavailable);
    assert_eq!(data["previous_period"], "1");
    for side in ["before", "after"] {
        assert_eq!(data[side], serde_json::json!({"status": "unavailable"}));
    }
    assert!(data["net_change_wei"].is_null());
    Ok(())
}

#[test]
fn finalized_reads_report_reservation_conflict_then_recover_the_same_block() -> Result<()> {
    use rustaxa_types::validator_signals::rpc::{GATE_WAIT, RECEIPT_READ};
    let fixture = fixture()?;
    let application = &fixture.application;
    let head = application.query_final_chain_last_block_number()?;
    let committed = application.query_final_chain_block_by_number(head)?;
    assert!(committed.found);
    let unavailable = [
        GateClass::FinalizedHead,
        GateClass::HistoricalBlock,
        GateClass::Receipt,
    ]
    .map(|class| class as usize * 3 + 1);
    let before = unavailable.map(|index| GATE_WAIT.count(index));
    let receipt_errors = RECEIPT_READ.get(1);

    let hold = fixture
        .owner
        .try_read_class(Duration::ZERO, GateClass::Publication)?;
    let errors = [
        application
            .query_final_chain_last_block_number()
            .unwrap_err(),
        application
            .query_final_chain_block_by_number(head)
            .unwrap_err(),
        application
            .query_transaction_receipt_by_hash([0x73; 32])
            .unwrap_err(),
    ];
    for error in errors {
        assert_eq!(
            error.downcast_ref::<rustaxa_storage::StorageCoordinationError>(),
            Some(&rustaxa_storage::StorageCoordinationError::ReadUnavailable)
        );
    }
    for (index, before) in unavailable.into_iter().zip(before) {
        assert!(GATE_WAIT.count(index) > before);
    }
    assert!(RECEIPT_READ.get(1) > receipt_errors);

    drop(hold);
    assert_eq!(application.query_final_chain_last_block_number()?, head);
    assert_eq!(
        application.query_final_chain_block_by_number(head)?,
        committed
    );
    assert!(
        !application
            .query_final_chain_block_by_number(head + 1)?
            .found
    );
    assert!(
        !application
            .query_transaction_receipt_by_hash([0x73; 32])?
            .found
    );
    Ok(())
}
