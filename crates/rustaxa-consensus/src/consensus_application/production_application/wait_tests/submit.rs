use super::*;

#[test]
fn submission_reports_owner_error_before_decode_error() -> Result<()> {
    let fixture = fixture()?;
    let app = &fixture.application;
    let submit = || app.submit_public_transaction_from_native_state(vec![0xc0]);
    let action = app.source.read()?;
    let error = submit().expect_err("cannot mutate inside a read");
    assert_eq!(
        error.downcast_ref::<rustaxa_storage::StorageCoordinationError>(),
        Some(&rustaxa_storage::StorageCoordinationError::MutationDuringRead)
    );
    drop(action);
    assert_eq!(
        submit().expect_err("malformed transaction").to_string(),
        "PUBLIC_TRANSACTION_DECODE_FAILED"
    );
    Ok(())
}
