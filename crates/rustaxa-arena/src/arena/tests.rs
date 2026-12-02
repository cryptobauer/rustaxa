use super::*;
use std::sync::Arc;
use std::thread;

mod concurrent;

#[derive(Debug, Default, Clone, PartialEq, Eq)]
struct TestValue {
    sequence: usize,
    payload: Vec<u8>,
}

impl TestValue {
    fn new(sequence: usize, len: usize) -> Self {
        Self {
            sequence,
            payload: vec![(sequence % 251) as u8; len],
        }
    }
}

#[test]
fn test_arena_creation() {
    let arena = Arena::<TestValue>::new(1024).expect("power-of-two arena size should be valid");
    assert_eq!(arena.size(), 1024);
    assert_eq!(arena.cursor.next.load(Ordering::Relaxed), 0);
    assert!(
        arena
            .slots
            .iter()
            .all(|slot| slot.state.load(Ordering::Relaxed) == SlotState::Free.as_u8())
    );
}

#[test]
fn test_arena_rejects_non_power_of_two_size() {
    assert!(Arena::<TestValue>::new(0).is_err());
    assert!(Arena::<TestValue>::new(6).is_err());
}

#[test]
fn test_reserve_scans_forward_and_reports_full() {
    let arena = Arena::<TestValue>::new(2).expect("arena should be created");

    let reservation1 = arena.try_reserve().expect("first slot should be reserved");
    let reservation2 = arena.try_reserve().expect("second slot should be reserved");

    assert_eq!(reservation1.index, 0);
    assert_eq!(reservation2.index, 1);
    assert!(matches!(
        arena.try_reserve(),
        Err(TryReserveError::AttemptsExceeded {
            attempts: RESERVER_ATTEMPTS
        })
    ));
}

#[test]
fn test_reserve_scans_within_probe_limit() {
    let arena = Arena::<TestValue>::new(32).expect("arena should be created");
    let mut keys = Vec::with_capacity(32);

    for i in 0..32 {
        let reservation = arena.try_reserve().expect("slot should be reserved");
        keys.push(
            arena
                .insert(reservation, TestValue::new(i, 4))
                .expect("insert should succeed"),
        );
    }

    arena
        .remove(keys[8])
        .expect("value within probe limit should be removed");

    let reservation = arena
        .try_reserve()
        .expect("forward scan should find the free slot within the probe limit");
    assert_eq!(reservation.index, 8);
}

#[test]
fn test_arena_insert_and_borrow() {
    let arena = Arena::<TestValue>::new(4).expect("arena should be created");
    let value = TestValue::new(7, 4);
    let reservation = arena.try_reserve().expect("slot should be reserved");

    let slot_id = arena
        .insert(reservation, value.clone())
        .expect("insert should succeed");

    assert_eq!(arena.size(), 4);
    let retrieved = arena.borrow(slot_id).expect("value should be present");
    assert_eq!(*retrieved, value);
}

#[test]
fn test_insert_rejects_cross_arena_reservation() {
    let arena_a = Arena::<TestValue>::new(1).expect("first arena should be created");
    let arena_b = Arena::<TestValue>::new(1).expect("second arena should be created");
    let reservation = arena_a.try_reserve().expect("slot should be reserved");

    assert!(matches!(
        arena_b.insert(reservation, TestValue::new(0, 4)),
        Err(InsertError::InvalidReservation)
    ));
}

#[test]
fn test_insert_rejects_stale_reservation_after_slot_reuse() {
    let arena = Arena::<TestValue>::new(1).expect("arena should be created");
    let reservation = arena.try_reserve().expect("slot should be reserved");
    let key = arena
        .insert(reservation, TestValue::new(1, 4))
        .expect("insert should succeed");
    arena.remove(key).expect("value should be removed");

    let current_reservation = arena.try_reserve().expect("slot should be reusable");
    assert_eq!(current_reservation.generation, 1);
    let current_key = arena
        .insert(current_reservation, TestValue::new(2, 4))
        .expect("insert should succeed");

    let stale_reservation = SlotReservationGuard {
        slot: Some(&arena.slots[0]),
        arena_id: arena.id,
        index: 0,
        generation: 0,
    };

    assert!(matches!(
        arena.insert(stale_reservation, TestValue::new(3, 4)),
        Err(InsertError::InvalidReservation)
    ));
    assert_eq!(arena.borrow(current_key).unwrap().sequence, 2);
}

#[test]
fn default_handle_cannot_retire_a_published_slot() {
    let mut arena = Arena::new(1).unwrap();
    // Use the first process-local arena ID regardless of test order.
    arena.id = 0;
    let id = arena.insert(arena.try_reserve().unwrap(), 7).unwrap();
    let default = SlotId::default();
    assert_eq!(
        arena.retire(default),
        Err(BorrowError::InvalidHandle(default))
    );
    assert_eq!(*arena.borrow(id).unwrap(), 7);
}

#[test]
fn test_borrow_and_remove_reject_out_of_range_handle() {
    let arena = Arena::<TestValue>::new(1).expect("arena should be created");
    let invalid = SlotId {
        arena_id: 0,
        index: 99,
        generation: 0,
    };

    assert!(matches!(
        arena.borrow(invalid),
        Err(BorrowError::InvalidHandle(handle)) if handle == invalid
    ));
    assert!(matches!(
        arena.remove(invalid),
        Err(BorrowError::InvalidHandle(handle)) if handle == invalid
    ));
}

#[test]
fn test_borrow_and_remove_reject_free_and_reserved_slots() {
    let arena = Arena::<TestValue>::new(2).expect("arena should be created");
    let free_handle = SlotId {
        arena_id: arena.id,
        index: 0,
        generation: 0,
    };

    assert!(matches!(
        arena.borrow(free_handle),
        Err(BorrowError::StaleHandle(_))
    ));
    assert!(matches!(
        arena.remove(free_handle),
        Err(BorrowError::StaleHandle(_))
    ));

    let reservation = arena.try_reserve().expect("slot should be reserved");
    let writing_handle = SlotId {
        arena_id: arena.id,
        index: reservation.index,
        generation: reservation.generation,
    };

    assert!(matches!(
        arena.borrow(writing_handle),
        Err(BorrowError::StaleHandle(_))
    ));
    assert!(matches!(
        arena.remove(writing_handle),
        Err(BorrowError::StaleHandle(_))
    ));
}

#[test]
fn test_dropped_reservation_frees_slot() {
    let arena = Arena::<TestValue>::new(1).expect("arena should be created");

    {
        let reservation = arena.try_reserve().expect("slot should be reserved");
        assert_eq!(reservation.index, 0);
        assert!(matches!(
            arena.try_reserve(),
            Err(TryReserveError::AttemptsExceeded {
                attempts: RESERVER_ATTEMPTS
            })
        ));
    }

    let reservation = arena
        .try_reserve()
        .expect("dropped reservation should free the slot");
    assert_eq!(reservation.index, 0);
}

#[test]
fn test_arena_insert_multiple_and_borrow() {
    let arena = Arena::<TestValue>::new(4).expect("arena should be created");

    let reservation1 = arena.try_reserve().expect("first slot should be reserved");
    let key1 = arena
        .insert(reservation1, TestValue::new(1, 4))
        .expect("insert should succeed");
    let reservation2 = arena.try_reserve().expect("second slot should be reserved");
    let key2 = arena
        .insert(reservation2, TestValue::new(2, 8))
        .expect("insert should succeed");
    let reservation3 = arena.try_reserve().expect("third slot should be reserved");
    let key3 = arena
        .insert(reservation3, TestValue::new(3, 16))
        .expect("insert should succeed");

    assert_eq!(arena.size(), 4);
    assert_eq!(arena.borrow(key1).unwrap().payload.len(), 4);
    assert_eq!(arena.borrow(key2).unwrap().payload.len(), 8);
    assert_eq!(arena.borrow(key3).unwrap().payload.len(), 16);
}

#[test]
fn test_borrow_and_remove_reject_cross_arena_handle() {
    let arena_a = Arena::<TestValue>::new(1).expect("first arena should be created");
    let arena_b = Arena::<TestValue>::new(1).expect("second arena should be created");

    let reservation_a = arena_a
        .try_reserve()
        .expect("first slot should be reserved");
    let key_a = arena_a
        .insert(reservation_a, TestValue::new(1, 4))
        .expect("insert should succeed");
    let reservation_b = arena_b
        .try_reserve()
        .expect("second slot should be reserved");
    let key_b = arena_b
        .insert(reservation_b, TestValue::new(2, 4))
        .expect("insert should succeed");

    let cross_arena = SlotId {
        arena_id: key_b.arena_id,
        index: key_a.index,
        generation: key_a.generation,
    };

    assert!(matches!(
        arena_a.borrow(cross_arena),
        Err(BorrowError::StaleHandle(handle)) if handle == cross_arena
    ));
    assert!(matches!(
        arena_a.remove(cross_arena),
        Err(BorrowError::StaleHandle(handle)) if handle == cross_arena
    ));
}

#[test]
fn test_arena_remove() {
    let arena = Arena::<TestValue>::new(4).expect("arena should be created");
    let value = TestValue::new(1, 4);
    let reservation = arena.try_reserve().expect("slot should be reserved");
    let key = arena
        .insert(reservation, value.clone())
        .expect("insert should succeed");

    assert_eq!(arena.size(), 4);
    assert_eq!(*arena.borrow(key).unwrap(), value);
    assert!(arena.remove(key).unwrap());
    assert_eq!(arena.size(), 4);
    assert!(matches!(
        arena.borrow(key),
        Err(BorrowError::StaleHandle(_))
    ));
}

#[test]
fn test_borrow_guard_blocks_other_borrowers_until_drop() {
    let arena = Arena::<TestValue>::new(4).expect("arena should be created");
    let value = TestValue::new(1, 4);
    let reservation = arena.try_reserve().expect("slot should be reserved");
    let key = arena
        .insert(reservation, value.clone())
        .expect("insert should succeed");

    let guard = arena.borrow(key).expect("value should be borrowed");

    assert!(matches!(arena.borrow(key), Err(BorrowError::Busy)));
    assert!(matches!(arena.remove(key), Err(BorrowError::Busy)));

    drop(guard);

    assert_eq!(*arena.borrow(key).unwrap(), value);
}

#[test]
fn test_remove_frees_slot_for_new_generation() {
    let arena = Arena::<TestValue>::new(2).expect("arena should be created");

    let first_reservation = arena.try_reserve().expect("first slot should be reserved");
    assert_eq!(first_reservation.index, 0);
    let first_key = arena
        .insert(first_reservation, TestValue::new(1, 4))
        .expect("insert should succeed");

    let second_reservation = arena.try_reserve().expect("second slot should be reserved");
    assert_eq!(second_reservation.index, 1);
    let second_key = arena
        .insert(second_reservation, TestValue::new(2, 8))
        .expect("insert should succeed");

    arena
        .remove(first_key)
        .expect("first value should be removed");

    let reused_reservation = arena.try_reserve().expect("freed slot should be reserved");
    assert_eq!(reused_reservation.index, first_key.index);
    assert_eq!(reused_reservation.generation, first_key.generation + 1);

    let reused_key = arena
        .insert(reused_reservation, TestValue::new(3, 16))
        .expect("insert should succeed");
    assert_eq!(reused_key.index, first_key.index);
    assert_eq!(reused_key.generation, first_key.generation + 1);
    assert_ne!(reused_key, first_key);

    assert!(matches!(
        arena.borrow(first_key),
        Err(BorrowError::StaleHandle(_))
    ));
    assert_eq!(arena.borrow(reused_key).unwrap().sequence, 3);
    assert_eq!(arena.borrow(second_key).unwrap().sequence, 2);
}

#[test]
fn test_remove_rejects_stale_handle_after_reuse() {
    let arena = Arena::<TestValue>::new(1).expect("arena should be created");

    let first_reservation = arena.try_reserve().expect("slot should be reserved");
    let first_key = arena
        .insert(first_reservation, TestValue::new(1, 4))
        .expect("insert should succeed");
    arena.remove(first_key).expect("value should be removed");

    let reused_reservation = arena.try_reserve().expect("slot should be reusable");
    let reused_key = arena
        .insert(reused_reservation, TestValue::new(2, 4))
        .expect("insert should succeed");

    assert!(matches!(
        arena.remove(first_key),
        Err(BorrowError::StaleHandle(stale)) if stale == first_key
    ));
    assert_eq!(arena.borrow(reused_key).unwrap().sequence, 2);
}

#[test]
fn test_remove_drops_payload_before_return() {
    let arena = Arena::new(1).unwrap();
    let payload: Arc<[u8]> = Arc::from(vec![0; 4096]);
    let weak_payload = Arc::downgrade(&payload);
    let key = arena.insert(arena.try_reserve().unwrap(), payload).unwrap();

    assert!(arena.remove(key).unwrap());
    assert!(weak_payload.upgrade().is_none());
    assert!(arena.try_reserve().is_ok());
}

#[test]
fn test_borrow_reports_poisoned_mutex() {
    let arena = Arc::new(Arena::<TestValue>::new(1).expect("arena should be created"));
    let reservation = arena.try_reserve().expect("slot should be reserved");
    let key = arena
        .insert(reservation, TestValue::new(1, 4))
        .expect("insert should succeed");

    let poisoner = {
        let arena = Arc::clone(&arena);
        thread::spawn(move || {
            let _guard = arena.data[key.index].lock().unwrap();
            panic!("poison slot mutex");
        })
    };
    assert!(poisoner.join().is_err());

    assert!(matches!(arena.borrow(key), Err(BorrowError::Poisoned)));
    assert!(matches!(arena.remove(key), Err(BorrowError::Poisoned)));
}

#[test]
fn test_retire_releases_slot_after_reader_panic() {
    let arena = Arena::new(1).unwrap();
    let payload: Arc<[u8]> = Arc::from(vec![0; 4096]);
    let weak_payload = Arc::downgrade(&payload);
    let key = arena.insert(arena.try_reserve().unwrap(), payload).unwrap();

    thread::scope(|scope| {
        let reader = scope.spawn(|| {
            let _guard = arena.borrow(key).unwrap();
            panic!("reader failed while holding slot");
        });
        assert!(reader.join().is_err());
    });

    arena.retire(key).unwrap();
    assert!(weak_payload.upgrade().is_none());

    let new_key = arena
        .insert(arena.try_reserve().unwrap(), Arc::from([1]))
        .unwrap();
    assert_eq!(&**arena.borrow(new_key).unwrap(), &[1]);
}

#[test]
fn test_insert_reports_poisoned_mutex() {
    let arena = Arc::new(Arena::<TestValue>::new(1).expect("arena should be created"));

    let poisoner = {
        let arena = Arc::clone(&arena);
        thread::spawn(move || {
            let _guard = arena.data[0].lock().unwrap();
            panic!("poison slot mutex");
        })
    };
    assert!(poisoner.join().is_err());

    let reservation = arena.try_reserve().expect("slot should be reserved");
    assert!(matches!(
        arena.insert(reservation, TestValue::new(1, 4)),
        Err(InsertError::Poisoned)
    ));
}
