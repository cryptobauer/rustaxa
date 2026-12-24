mod read_benchmark;

use super::*;
use crate::application_control::{
    ApplicationConcreteState, CertifiedPublicationBinding, PBFT_CERTIFIED_INTENT_KEY,
    PublicationSignals,
};
use crate::{Column, Config, Storage};
use rustaxa_types::validator_signals::rpc::{PUBLICATION_PHASE, PublicationPhase};
use std::time::Duration;

fn slot(index: u64) -> ConcreteStorageSlot {
    let mut key = [0; 32];
    key[24..].copy_from_slice(&index.to_be_bytes());
    ConcreteStorageSlot {
        address: [3; 20],
        key,
    }
}

fn publish(
    state: &ApplicationConcreteState,
    storage: &Storage,
    owner: &crate::application_control::ApplicationOwner,
    catalog: &[ConcreteStorageSlot],
    stop: u8,
) -> anyhow::Result<ConcreteStateIdentity> {
    publish_delta(state, storage, owner, catalog, stop, Default::default())
}

fn publish_delta(
    state: &ApplicationConcreteState,
    storage: &Storage,
    owner: &crate::application_control::ApplicationOwner,
    catalog: &[ConcreteStorageSlot],
    stop: u8,
    delta: ConcreteObserverPhaseDelta,
) -> anyhow::Result<ConcreteStateIdentity> {
    let mut signals = PublicationSignals::new();
    let read = owner.try_read(Duration::ZERO)?;
    signals.start(PublicationPhase::Preparation);
    let prior = state.observation(&read)?;
    let period = prior.committed.period.checked_next().unwrap();
    let (_, marker) = marker(&prior, 0x91);
    let transition =
        state.with_preparation(&read, &prior, period, prior.committed, |mut builder, _| {
            builder.apply_phase(delta)?;
            Ok(builder.seal(&marker)?)
        })?;
    let mut primary = storage.create_write_batch();
    storage.batch_put_raw(
        &mut primary,
        Column::Status,
        b"period",
        &period.as_u64().to_le_bytes(),
    )?;
    let prepared = state.prepare_certified_state(
        &read,
        transition,
        [9; 32],
        encode_concrete_storage_catalog(catalog.iter().copied()),
        storage.prepare_certified_primary(&primary)?,
        CertifiedPublicationBinding::TrieRoots(vec![3]),
    )?;
    let (identity, continuation, _) =
        state.publish_certified_state_retaining_scope(read, prepared, stop, &mut signals)?;
    signals.complete();
    drop(continuation);
    Ok(identity)
}

#[test]
fn reopens_each_interruption_and_recovers_legacy_and_current_intents() {
    const DIR: &str = "RUSTAXA_TEST_PUBLICATION_INTERRUPTION_DIR";
    const STOP: &str = "RUSTAXA_TEST_PUBLICATION_INTERRUPTION_STOP";
    if let Some(dir) = std::env::var_os(DIR) {
        let dir = Path::new(&dir);
        let stop = std::env::var(STOP).unwrap().parse().unwrap();
        let primary = Arc::new(Storage::new(Config::new(dir.join("primary"))).unwrap());
        let owner = Arc::new(primary.claim_application_owner().unwrap());
        let lifecycle = ConcreteStateLifecycle::create_fresh_exclusive(
            dir.join("state"),
            [4; 32],
            Default::default(),
            vec![slot(0)],
        )
        .unwrap();
        let state = ApplicationConcreteState::new(Arc::clone(&owner), lifecycle).unwrap();
        let err = publish(&state, &primary, &owner, &[slot(0), slot(1)], stop).unwrap_err();
        let point = match stop {
            1 => "CERTIFIED_TEST_AFTER_INTENT",
            2 => "CERTIFIED_TEST_AFTER_CONCRETE_MARKER",
            3 => "CERTIFIED_TEST_AFTER_CONCRETE_COMMIT",
            4 => "CERTIFIED_TEST_AFTER_PRIMARY_COMMIT",
            _ => unreachable!(),
        };
        assert_eq!(err.to_string(), point);
        let completed = [1, 2, 2, 3, 4][usize::from(stop)];
        for phase in 0..5 {
            assert_eq!(
                PUBLICATION_PHASE.count(phase * 2),
                u64::from(phase < completed)
            );
            assert_eq!(
                PUBLICATION_PHASE.count(phase * 2 + 1),
                u64::from(stop == 2 && phase == PublicationPhase::ConcreteDurability as usize),
            );
        }
        // Terminate with both stores open. Recovery runs in the parent process.
        std::process::exit(61);
    }
    for (stop, legacy) in [
        (1, false),
        (2, false),
        (3, false),
        (4, false),
        (1, true),
        (2, true),
        (3, true),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let config = Config::new(dir.path().join("primary"));
        let path = dir.path().join("state");
        let prior_catalog = vec![slot(0)];
        let next_catalog = vec![slot(0), slot(1)];
        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .arg("--exact")
            .arg(std::thread::current().name().unwrap())
            .arg("--nocapture")
            .env(DIR, dir.path())
            .env(STOP, stop.to_string())
            .output()
            .unwrap();
        assert_eq!(output.status.code(), Some(61), "{output:?}");
        if legacy {
            let primary = Storage::open_existing(config.clone()).unwrap();
            let raw = primary
                .get_raw(Column::Status, PBFT_CERTIFIED_INTENT_KEY)
                .unwrap()
                .unwrap();
            let current = rlp::Rlp::new(&raw);
            let mut old = RlpStream::new_list(8);
            old.append(&1u8);
            for i in 1..6 {
                old.append_raw(current.at(i).unwrap().as_raw(), 1);
                if i == 2 {
                    old.append(&encode_concrete_storage_catalog(
                        prior_catalog.iter().copied(),
                    ));
                }
                if i == 4 {
                    old.append(&encode_concrete_storage_catalog(
                        next_catalog.iter().copied(),
                    ));
                }
            }
            let mut batch = primary.create_write_batch();
            primary
                .batch_put_raw(
                    &mut batch,
                    Column::Status,
                    PBFT_CERTIFIED_INTENT_KEY,
                    &old.out(),
                )
                .unwrap();
            primary.commit_write_batch_with_sync(batch, true).unwrap();
        }
        let primary = Arc::new(Storage::open_existing(config.clone()).unwrap());
        let owner = primary.claim_application_owner().unwrap();
        let observed = ConcreteStateLifecycle::inspect_existing(&path, [4; 32]).unwrap();
        let mut lifecycle =
            ConcreteStateLifecycle::open(&path, [4; 32], observed.committed).unwrap();
        let intent = primary.pending_certified_intent().unwrap();
        assert_eq!(intent.is_some(), stop != 4);
        if let Some(intent) = intent {
            let raw = primary
                .get_raw(Column::Status, PBFT_CERTIFIED_INTENT_KEY)
                .unwrap()
                .unwrap();
            assert_eq!(intent.encode(), raw);
            assert_eq!(
                rlp::Rlp::new(&raw).val_at::<u8>(0).unwrap(),
                if legacy { 1 } else { 2 }
            );
            assert!(!intent.has_logical_effects());
            let prior = intent.prior_committed();
            let reader = intent
                .recovery_reader_source(&lifecycle)
                .unwrap()
                .at_committed(prior)
                .unwrap();
            assert_eq!(reader.identity(), prior);
            assert_eq!(
                reader
                    .into_retained_checkpoint(prior)
                    .unwrap()
                    .account_at(prior, [0; 20])
                    .unwrap(),
                ConcreteRead::Absent,
            );
            owner
                .recover_certified_state(
                    owner.try_read(Duration::ZERO).unwrap(),
                    &mut lifecycle,
                    intent,
                )
                .unwrap();
        }
        drop((lifecycle, owner, primary));
        let primary = Storage::open_existing(config).unwrap();
        assert!(primary.pending_certified_intent().unwrap().is_none());
        assert_eq!(
            primary.get_raw(Column::Status, b"period").unwrap(),
            (stop >= 3).then(|| 1u64.to_le_bytes().to_vec())
        );
        let recovered = ConcreteStateLifecycle::inspect_existing(&path, [4; 32]).unwrap();
        assert!(recovered.pending_marker_rlp.is_empty());
        assert_eq!(recovered.committed.period.as_u64(), u64::from(stop >= 3));
        let expected = if stop >= 3 {
            next_catalog
        } else {
            prior_catalog
        };
        assert_eq!(
            recovered.catalog_rlp,
            encode_concrete_storage_catalog(expected.into_iter())
        );
    }
}

#[test]
fn publishes_unchanged_large_catalog_then_adds_one_slot() {
    let dir = tempfile::tempdir().unwrap();
    let primary = Arc::new(Storage::new(Config::new(dir.path().join("primary"))).unwrap());
    let owner = Arc::new(primary.claim_application_owner().unwrap());
    let mut catalog: Vec<_> = (0..310_000).map(slot).collect();
    let path = dir.path().join("state");
    let lifecycle = ConcreteStateLifecycle::create_fresh_exclusive(
        &path,
        [4; 32],
        Default::default(),
        catalog.clone(),
    )
    .unwrap();
    let state = ApplicationConcreteState::new(Arc::clone(&owner), lifecycle).unwrap();
    assert_eq!(
        publish(&state, &primary, &owner, &catalog, 0)
            .unwrap()
            .period
            .as_u64(),
        1
    );
    catalog.push(slot(310_000));
    assert_eq!(
        publish(&state, &primary, &owner, &catalog, 0)
            .unwrap()
            .period
            .as_u64(),
        2
    );
    drop(state);
    let reopened = ConcreteStateLifecycle::inspect_existing(&path, [4; 32]).unwrap();
    assert_eq!(
        reopened.catalog_rlp,
        encode_concrete_storage_catalog(catalog.into_iter())
    );
    assert_eq!(
        primary.get_raw(Column::Status, b"period").unwrap(),
        Some(2u64.to_le_bytes().to_vec())
    );
}

#[test]
fn prepared_primary_requires_its_original_owner_and_generation() -> anyhow::Result<()> {
    for change in ["before", "after", "foreign"] {
        let dir = tempfile::tempdir()?;
        let create = |name: &str| -> anyhow::Result<_> {
            let storage = Arc::new(Storage::new(Config::new(dir.path().join(name)))?);
            let owner = Arc::new(storage.claim_application_owner()?);
            let lifecycle = ConcreteStateLifecycle::create_fresh_exclusive(
                dir.path().join(format!("{name}-state")),
                [4; 32],
                Default::default(),
                vec![slot(0)],
            )?;
            let state = ApplicationConcreteState::new(Arc::clone(&owner), lifecycle)?;
            Ok((storage, owner, state))
        };
        let (storage, owner, state) = create("primary")?;
        let mut batch = storage.create_write_batch();
        storage.batch_put_raw(&mut batch, Column::Status, b"period", b"next")?;
        let primary = storage.prepare_certified_primary(&batch)?;
        let change_row = || -> anyhow::Result<()> {
            let mut changed = storage.create_write_batch();
            storage.batch_put_raw(&mut changed, Column::Status, b"period", b"changed")?;
            storage.commit_write_batch_with_sync(changed, true)?;
            Ok(())
        };
        if change == "before" {
            change_row()?;
        }
        let scope = owner.try_read(Duration::ZERO)?;
        let generation = scope.generation();
        let prior = state.observation(&scope)?;
        let period = prior.committed.period.checked_next().unwrap();
        let (_, marker) = marker(&prior, 0x91);
        let transition =
            state.with_preparation(&scope, &prior, period, prior.committed, |mut builder, _| {
                builder.apply_phase(Default::default())?;
                Ok(builder.seal(&marker)?)
            })?;
        let prepared = state.prepare_certified_state(
            &scope,
            transition,
            [9; 32],
            encode_concrete_storage_catalog([slot(0)].into_iter()),
            primary,
            CertifiedPublicationBinding::TrieRoots(vec![3]),
        );
        if change == "before" {
            let error = prepared.err().expect("the captured predecessor changed");
            assert_eq!(error.to_string(), "CERTIFIED_PRIMARY_PREDECESSOR_CHANGED");
            assert_eq!(state.observation(&scope)?, prior);
            assert!(storage.pending_certified_intent()?.is_none());
            assert_eq!(
                storage.get_raw(Column::Status, b"period")?,
                Some(b"changed".to_vec())
            );
            continue;
        }
        let prepared = prepared?;
        drop(scope);
        let foreign = change == "foreign";

        let (storage, owner, state) = if foreign {
            create("other")?
        } else {
            change_row()?;
            (storage, owner, state)
        };
        let scope = owner.try_read(Duration::ZERO)?;
        assert_eq!(scope.generation() == generation, foreign);
        let before = state.observation(&scope)?;
        let value = storage.get_raw(Column::Status, b"period")?;
        let error = state
            .publish_certified_state_retaining_scope(
                scope,
                prepared,
                0,
                &mut PublicationSignals::new(),
            )
            .expect_err("a changed owner or generation must invalidate the plan");
        assert_eq!(error.to_string(), "CERTIFIED_STATE_STALE_OWNER");
        assert!(storage.pending_certified_intent()?.is_none());
        assert_eq!(storage.get_raw(Column::Status, b"period")?, value);
        assert_eq!(state.observation(&owner.try_read(Duration::ZERO)?)?, before);
    }
    Ok(())
}

#[test]
fn predecessor_reuse_requires_the_same_owner_and_generation() -> anyhow::Result<()> {
    use crate::application_control::CertifiedPrimaryPlan;

    for case in ["current", "foreign", "stale", "decoded"] {
        let dir = tempfile::tempdir()?;
        let storage = Arc::new(Storage::new(Config::new(dir.path().join("primary")))?);
        let owner = storage.claim_application_owner()?;
        let cursor = crate::StoredFinalizedRewardVoteCursor {
            period: 1,
            round: 1,
            step: 3,
            block_hash: ethereum_types::H256::repeat_byte(9),
            votes_bundle_rlp: vec![0xc1, 0x07],
        };
        let mut batch = storage.create_write_batch();
        storage.batch_put_raw(&mut batch, Column::Status, b"period", b"next")?;
        storage
            .pbft()
            .replace_cert_votes_in_batch(&mut batch, &cursor.votes_bundle_rlp)?;
        storage
            .pbft()
            .write_finalized_reward_vote_cursor_in_batch(&mut batch, cursor.clone())?;
        let scope = owner.try_read(Duration::ZERO)?;
        let generation = scope.generation();
        let mut plan = owner.prepare_certified_primary_with_reward_reset(&scope, &batch, cursor)?;
        drop(scope);
        if case == "decoded" {
            plan = CertifiedPrimaryPlan::decode(&plan.encode())?;
        }
        if matches!(case, "decoded" | "stale") {
            let key: &[u8] = if case == "decoded" {
                b"period"
            } else {
                b"unrelated"
            };
            let mut changed = storage.create_write_batch();
            storage.batch_put_raw(&mut changed, Column::Status, key, b"changed")?;
            storage.commit_write_batch_with_sync(changed, true)?;
        }
        let (storage, owner) = if case == "foreign" {
            let other = Arc::new(Storage::new(Config::new(dir.path().join("other")))?);
            let owner = other.claim_application_owner()?;
            (other, owner)
        } else {
            (storage, owner)
        };
        let lifecycle = ConcreteStateLifecycle::create_fresh_exclusive(
            dir.path().join("state"),
            [4; 32],
            Default::default(),
            vec![slot(0)],
        )?;
        let owner = Arc::new(owner);
        let state = ApplicationConcreteState::new(Arc::clone(&owner), lifecycle)?;
        let scope = owner.try_read(Duration::ZERO)?;
        assert_eq!(
            scope.generation() == generation,
            matches!(case, "current" | "foreign")
        );
        let prior = state.observation(&scope)?;
        let period = prior.committed.period.checked_next().unwrap();
        let (_, marker) = marker(&prior, 0x91);
        let transition =
            state.with_preparation(&scope, &prior, period, prior.committed, |mut builder, _| {
                builder.apply_phase(Default::default())?;
                Ok(builder.seal(&marker)?)
            })?;
        let result = state.prepare_certified_state(
            &scope,
            transition,
            [9; 32],
            encode_concrete_storage_catalog([slot(0)].into_iter()),
            plan,
            CertifiedPublicationBinding::TrieRoots(vec![3]),
        );
        match case {
            "current" => {
                result?;
            }
            "decoded" => assert_eq!(
                result.err().expect("changed row").to_string(),
                "CERTIFIED_PRIMARY_PREDECESSOR_CHANGED"
            ),
            _ => assert_eq!(
                result.err().expect("stale plan").to_string(),
                "CERTIFIED_REWARD_RESET_STALE_PLAN"
            ),
        }
        assert_eq!(state.observation(&scope)?, prior);
        assert!(storage.pending_certified_intent()?.is_none());
    }
    Ok(())
}
