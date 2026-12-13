//! Check the height read boundary while the owner still excludes other actions.

use super::*;

#[test]
fn preparation_head_access_ends_before_the_action_on_unwind() -> Result<()> {
    let fixture = fixture()?;
    let app = &fixture.application;
    let action = app.source.read()?;
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let _reads = app.share_preparation_head(&action).unwrap();
        assert!(app.preparing_thread.read().unwrap().is_some());
        panic!("interrupt preparation");
    }));
    assert_eq!(
        result.unwrap_err().downcast_ref::<&str>(),
        Some(&"interrupt preparation")
    );
    assert!(app.preparing_thread.read().unwrap().is_none());
    let error = std::thread::scope(|scope| {
        scope
            .spawn(|| app.query_final_chain_last_block_number())
            .join()
            .unwrap()
    })
    .unwrap_err();
    assert!(matches!(
        error.downcast_ref::<rustaxa_storage::StorageCoordinationError>(),
        Some(rustaxa_storage::StorageCoordinationError::ReadUnavailable)
    ));
    drop(action);
    assert_eq!(app.query_final_chain_last_block_number()?, 0);
    Ok(())
}
