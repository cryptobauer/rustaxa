use super::*;
use std::sync::{Barrier, mpsc};

#[test]
fn test_concurrent_reservations_are_unique() {
    const THREADS: usize = 8;

    let arena = Arc::new(Arena::<TestValue>::new(THREADS).expect("arena should be created"));
    let barrier = Arc::new(Barrier::new(THREADS));
    let release = Arc::new(Barrier::new(THREADS));
    let mut handles = Vec::with_capacity(THREADS);

    for _ in 0..THREADS {
        let arena = Arc::clone(&arena);
        let barrier = Arc::clone(&barrier);
        let release = Arc::clone(&release);
        handles.push(thread::spawn(move || {
            barrier.wait();
            let reservation = arena
                .try_reserve()
                .expect("each thread should reserve one slot");
            let result = (reservation.index, reservation.generation);
            release.wait();
            result
        }));
    }

    let mut reservations = handles
        .into_iter()
        .map(|handle| handle.join().expect("reservation thread should not panic"))
        .collect::<Vec<_>>();

    reservations.sort_by_key(|reservation| reservation.0);
    assert_eq!(
        reservations
            .iter()
            .map(|reservation| reservation.0)
            .collect::<Vec<_>>(),
        (0..THREADS).collect::<Vec<_>>()
    );
    assert!(reservations.iter().all(|reservation| reservation.1 == 0));
    assert!(arena.try_reserve().is_ok());
}

#[test]
fn test_concurrent_producers_can_reserve_and_insert() {
    const THREADS: usize = 8;

    let arena = Arc::new(Arena::<TestValue>::new(THREADS).expect("arena should be created"));
    let barrier = Arc::new(Barrier::new(THREADS));
    let mut handles = Vec::with_capacity(THREADS);

    for thread_id in 0..THREADS {
        let arena = Arc::clone(&arena);
        let barrier = Arc::clone(&barrier);
        handles.push(thread::spawn(move || {
            barrier.wait();
            let reservation = arena.try_reserve().expect("slot should be reserved");
            arena
                .insert(reservation, TestValue::new(thread_id, 4))
                .expect("insert should succeed")
        }));
    }

    let keys = handles
        .into_iter()
        .map(|handle| handle.join().expect("producer thread should not panic"))
        .collect::<Vec<_>>();

    assert_eq!(keys.len(), THREADS);
    for key in keys {
        let value = arena
            .borrow(key)
            .expect("inserted value should be readable");
        assert_eq!(
            value.payload.as_slice(),
            vec![(value.sequence % 251) as u8; 4]
        );
    }
    assert!(matches!(
        arena.try_reserve(),
        Err(TryReserveError::AttemptsExceeded {
            attempts: RESERVER_ATTEMPTS
        })
    ));
}

#[test]
fn test_producer_consumer_wraparound_chase() {
    const CAPACITY: usize = 4;
    const PACKETS: usize = 64;

    let arena = Arc::new(Arena::<TestValue>::new(CAPACITY).expect("arena should be created"));
    let (tx, rx) = mpsc::sync_channel::<SlotId>(CAPACITY);

    let producer = {
        let arena = Arc::clone(&arena);
        thread::spawn(move || {
            for i in 0..PACKETS {
                let reservation = loop {
                    if let Ok(reservation) = arena.try_reserve() {
                        break reservation;
                    }
                    thread::yield_now();
                };
                let slot_id = arena
                    .insert(reservation, TestValue::new(i, 8))
                    .expect("insert should succeed");
                tx.send(slot_id).expect("consumer should receive slot id");
            }
        })
    };

    let consumer = {
        let arena = Arc::clone(&arena);
        thread::spawn(move || {
            let mut seen_generations = Vec::with_capacity(PACKETS);

            for i in 0..PACKETS {
                let slot_id = rx.recv().expect("producer should send slot id");
                let value = arena.borrow(slot_id).expect("value should be readable");
                assert_eq!(value.sequence, i);
                assert_eq!(value.payload.as_slice(), vec![(i % 251) as u8; 8]);
                seen_generations.push(slot_id.generation);
                drop(value);
                arena.remove(slot_id).expect("value should be removable");
            }

            seen_generations
        })
    };

    producer.join().expect("producer should not panic");
    let seen_generations = consumer.join().expect("consumer should not panic");

    assert!(
        seen_generations.iter().copied().max().unwrap_or_default() > 0,
        "test should force slot reuse after wrapping over capacity"
    );
    assert!(arena.try_reserve().is_ok());
}

#[test]
fn test_concurrent_retirement_preserves_next_generation() {
    let arena = Arena::new(1).unwrap();
    let key = arena.insert(arena.try_reserve().unwrap(), 1).unwrap();
    let reader = arena.borrow(key).unwrap();
    let ready = Barrier::new(3);

    thread::scope(|scope| {
        let retire = || {
            ready.wait();
            arena.retire(key)
        };
        let first = scope.spawn(retire);
        let second = scope.spawn(retire);
        ready.wait();
        assert_eq!(arena.remove(key), Err(BorrowError::Busy));
        assert_eq!(*reader, 1);
        drop(reader);

        let first = first.join().unwrap();
        let second = second.join().unwrap();
        assert_ne!(first, second);
        for result in [first, second] {
            assert!(result.is_ok() || result == Err(BorrowError::StaleHandle(key)));
        }
    });

    let current_key = arena.insert(arena.try_reserve().unwrap(), 2).unwrap();
    assert_eq!(current_key.generation, key.generation + 1);
    assert_eq!(arena.retire(key), Err(BorrowError::StaleHandle(key)));
    assert_eq!(*arena.borrow(current_key).unwrap(), 2);
}

#[test]
fn test_cross_thread_borrow_blocks_remove_until_guard_drops() {
    let arena = Arena::<TestValue>::new(1).expect("arena should be created");
    let reservation = arena.try_reserve().expect("slot should be reserved");
    let key = arena
        .insert(reservation, TestValue::new(1, 4))
        .expect("insert should succeed");
    let arena = Arc::new(arena);
    let borrowed = Arc::new(Barrier::new(2));
    let release = Arc::new(Barrier::new(2));

    let reader = {
        let arena = Arc::clone(&arena);
        let borrowed = Arc::clone(&borrowed);
        let release = Arc::clone(&release);
        thread::spawn(move || {
            let guard = arena.borrow(key).expect("reader should borrow value");
            borrowed.wait();
            release.wait();
            assert_eq!(guard.sequence, 1);
        })
    };

    borrowed.wait();
    assert!(matches!(arena.remove(key), Err(BorrowError::Busy)));
    release.wait();
    reader.join().expect("reader thread should not panic");

    assert!(
        arena
            .remove(key)
            .expect("remove should succeed after guard drop")
    );
}

#[test]
fn test_cross_thread_remove_allows_reuse_on_main_thread() {
    let arena = Arena::<TestValue>::new(1).expect("arena should be created");
    let first_reservation = arena.try_reserve().expect("slot should be reserved");
    let first_key = arena
        .insert(first_reservation, TestValue::new(1, 4))
        .expect("insert should succeed");
    let arena = Arc::new(arena);

    let remover = {
        let arena = Arc::clone(&arena);
        thread::spawn(move || arena.remove(first_key).expect("remove should succeed"))
    };

    assert!(remover.join().expect("remove thread should not panic"));

    let reused_reservation = arena.try_reserve().expect("slot should be reusable");
    assert_eq!(reused_reservation.index, first_key.index);
    assert_eq!(reused_reservation.generation, first_key.generation + 1);
}
