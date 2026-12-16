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

#[test]
fn hash_reads_share_only_another_threads_preparation() -> Result<()> {
    let fixture = fixture()?;
    let app = &fixture.application;
    let action = app.source.read()?;
    let reads = app.share_preparation_head(&action)?;
    assert!(app.preparation_reader().is_none());
    std::thread::scope(|scope| {
        scope
            .spawn(|| -> Result<()> {
                assert!(app.preparation_reader().is_some());
                assert!(!app.query_transaction_by_hash([3; 32])?.found);
                assert!(!app.query_transaction_receipt_by_hash([3; 32])?.found);
                Ok(())
            })
            .join()
            .unwrap()
    })?;
    drop(reads);
    assert!(std::thread::scope(|scope| scope
        .spawn(|| app.preparation_reader().is_none())
        .join()
        .unwrap()));
    Ok(())
}

#[test]
fn preparation_closes_before_waiting_for_a_reader() -> Result<()> {
    let fixture = fixture()?;
    let app = &fixture.application;
    let action = app.source.read()?;
    let reads = app.share_preparation_head(&action)?;
    let (ready, waiting) = std::sync::mpsc::channel();
    std::thread::scope(|scope| {
        let reader = scope.spawn(move || {
            let guard = app.preparation_reader().expect("open");
            ready.send(()).unwrap();
            let start = std::time::Instant::now();
            while app
                .preparation_open
                .load(std::sync::atomic::Ordering::Acquire)
            {
                assert!(start.elapsed() < std::time::Duration::from_secs(5));
                std::thread::yield_now();
            }
            assert!(app.preparation_reader().is_none());
            assert!(guard.is_some());
        });
        waiting.recv().unwrap();
        drop(reads);
        reader.join().unwrap();
    });
    assert!(app.preparing_thread.read().unwrap().is_none());
    Ok(())
}
