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
