//! Restores and validates the durable vote families and reward cursor.

use super::*;

#[derive(Debug, Clone)]
struct RestoreVoteSource {
    vote_rlp: Vec<u8>,
}

pub(super) fn inspect_restored_weighted_vote(
    vote_rlp: &[u8],
) -> Result<PbftCanonicalVoteInspection> {
    let inspection = inspect_canonical_pbft_vote(vote_rlp)?;
    ensure!(
        inspection.status == PbftCanonicalVoteInspectionStatus::Valid && inspection.signature_valid,
        "stored verified vote is malformed or has an invalid signature"
    );
    ensure!(
        inspection.has_embedded_weight && inspection.embedded_weight > 0,
        "stored verified vote must contain a non-zero embedded weight"
    );
    Ok(inspection)
}

fn validate_restored_bundle_kind(
    kind: TwoTPlusOneVotedBlockType,
    vote: &PbftCanonicalVoteInspection,
) -> Result<()> {
    let valid = match kind {
        TwoTPlusOneVotedBlockType::SoftVotedBlock => {
            vote.vote_type == rustaxa_pbft_voting::PbftVoteType::Soft
        }
        TwoTPlusOneVotedBlockType::CertVotedBlock => {
            vote.vote_type == rustaxa_pbft_voting::PbftVoteType::Cert
        }
        TwoTPlusOneVotedBlockType::NextVotedBlock => {
            vote.vote_type == rustaxa_pbft_voting::PbftVoteType::Next && !vote.block_hash.is_zero()
        }
        TwoTPlusOneVotedBlockType::NextVotedNullBlock => {
            vote.vote_type == rustaxa_pbft_voting::PbftVoteType::Next && vote.block_hash.is_zero()
        }
    };
    ensure!(
        valid,
        "stored 2t+1 vote does not match bundle category {kind:?}"
    );
    Ok(())
}

pub(super) fn validate_own_vote_storage_record(
    record: PbftVoteStorageRecord,
) -> Result<PbftVoteStorageRecord> {
    let inspection = inspect_canonical_pbft_vote(record.vote_rlp.as_slice())?;
    anyhow::ensure!(
        inspection.status == PbftCanonicalVoteInspectionStatus::Valid
            && inspection.signature_valid
            && inspection.has_embedded_weight
            && inspection.embedded_weight > 0,
        "VERIFIED_VOTES_OWN_VOTE_PAYLOAD_INVALID"
    );
    anyhow::ensure!(
        inspection.vote_hash == record.hash,
        "VERIFIED_VOTES_OWN_VOTE_HASH_MISMATCH"
    );
    Ok(record)
}

fn decode_finalized_reward_cursor_bundle(
    votes_bundle_rlp: &[u8],
) -> Result<StoredFinalizedRewardVoteCursor> {
    let rlp = Rlp::new(votes_bundle_rlp);
    ensure!(
        rlp.is_list() && rlp.item_count()? > 0,
        "legacy finalized reward cert bundle must be a non-empty RLP list"
    );
    let mut coordinates = None;
    let mut records = Vec::new();
    for vote in rlp.iter() {
        let inspection = inspect_restored_weighted_vote(vote.as_raw())?;
        validate_restored_bundle_kind(TwoTPlusOneVotedBlockType::CertVotedBlock, &inspection)?;
        let current = (
            inspection.period,
            inspection.round,
            inspection.step,
            inspection.block_hash,
        );
        ensure!(
            coordinates.is_none() || coordinates == Some(current),
            "legacy finalized reward cert bundle contains inconsistent vote coordinates"
        );
        coordinates = Some(current);
        records.push(PbftVotePayloadRecord {
            hash: inspection.vote_hash,
            vote_rlp: vote.as_raw().to_vec(),
        });
    }
    ensure!(
        build_weighted_pbft_vote_bundle(&records)? == votes_bundle_rlp,
        "legacy finalized reward cert bundle is not canonically encoded"
    );
    let (period, round, step, block_hash) = coordinates.expect("non-empty bundle checked");
    Ok(StoredFinalizedRewardVoteCursor {
        period,
        round,
        step,
        block_hash,
        votes_bundle_rlp: votes_bundle_rlp.to_vec(),
    })
}

fn merge_restore_source(
    sources: &mut BTreeMap<H256, RestoreVoteSource>,
    vote_hash: H256,
    vote_rlp: Vec<u8>,
) -> Result<()> {
    if let Some(existing) = sources.get_mut(&vote_hash) {
        ensure!(
            existing.vote_rlp == vote_rlp,
            "stored verified vote hash has inconsistent weighted payloads"
        );
    } else {
        sources.insert(vote_hash, RestoreVoteSource { vote_rlp });
    }
    Ok(())
}

impl PbftVoteAdmissionRuntime {
    /// Imports the certified reward cursor before production takes its shared startup read.
    pub(crate) fn ensure_finalized_reward_cursor(storage: &Storage) -> Result<()> {
        let bundles = storage.pbft().two_t_plus_one_votes_bundles()?;
        Self::recover_finalized_reward_cursor(storage, &bundles, true)?;
        Ok(())
    }

    fn recover_finalized_reward_cursor(
        storage: &Storage,
        bundles: &[rustaxa_storage::StoredTwoTPlusOneVotesBundle],
        refresh_prior_head: bool,
    ) -> Result<Option<StoredFinalizedRewardVoteCursor>> {
        let cached = storage
            .pbft()
            .finalized_reward_vote_cursor()
            .context("VERIFIED_VOTES_RESTORE_REWARD_CURSOR_READ")?;
        if cached.is_some() && !refresh_prior_head {
            return Ok(cached);
        }
        let head = crate::pbft_chain::load_persisted_pbft_chain_head_identity(storage)?;
        if let Some(cursor) = &cached {
            match &head {
                None => return Ok(cached),
                Some(head) if cursor.period >= head.size => {
                    ensure!(
                        cursor.period == head.size
                            && cursor.block_hash == head.last_pbft_block_hash,
                        "cached reward cursor does not match finalized PBFT head"
                    );
                    return Ok(cached);
                }
                Some(_) => {}
            }
        }
        let Some(bundle) = bundles
            .iter()
            .find(|bundle| bundle.kind == u8::from(TwoTPlusOneVotedBlockType::CertVotedBlock))
        else {
            ensure!(
                head.is_none_or(|head| head.size == 0),
                "legacy reward cursor bootstrap is ambiguous: finalized PBFT head has no cert bundle"
            );
            return Ok(None);
        };
        let candidate = decode_finalized_reward_cursor_bundle(&bundle.votes_bundle_rlp)?;
        let head = head.ok_or_else(|| {
            anyhow!("legacy reward cursor bootstrap is ambiguous: PBFT head is missing")
        })?;
        ensure!(
            head.size != 0 && !head.last_pbft_block_hash.is_zero(),
            "legacy reward cursor bootstrap is ambiguous: PBFT head is empty"
        );
        ensure!(
            candidate.period == head.size
                && candidate.block_hash == head.last_pbft_block_hash
                && storage.period().by_pbft_hash(candidate.block_hash)? == Some(head.size),
            "legacy reward cursor bootstrap is ambiguous: cert bundle does not match finalized PBFT head"
        );
        let finalized_block =
            crate::pbft_chain::load_pbft_block_from_storage(storage, candidate.block_hash)?;
        ensure!(
            finalized_block.found && !finalized_block.block_rlp.is_empty(),
            "legacy reward cursor bootstrap is ambiguous: finalized PBFT block payload is missing"
        );
        let link = PbftBlockLink::try_from(SignedPbftBlockRlp::new(&finalized_block.block_rlp))
            .context("VERIFIED_VOTES_RESTORE_LEGACY_REWARD_CURSOR_BLOCK")?;
        ensure!(
            link.period == candidate.period,
            "legacy reward cursor bootstrap is ambiguous: finalized PBFT block embedded period mismatch"
        );
        let _guard = storage.lock_extra_reward_votes()?;
        let current = storage.pbft().finalized_reward_vote_cursor()?;
        if current.as_ref() != Some(&candidate) {
            ensure!(
                current == cached
                    && crate::pbft_chain::load_persisted_pbft_chain_head_identity(storage)?
                        == Some(head)
                    && storage
                        .get_raw(Column::LatestRoundTwoTPlusOneVotes, &[1])?
                        .as_deref()
                        == Some(candidate.votes_bundle_rlp.as_slice()),
                "legacy finalized reward cert bundle changed during cursor bootstrap"
            );
            let mut batch = storage.create_write_batch();
            storage
                .pbft()
                .write_finalized_reward_vote_cursor_in_batch(&mut batch, candidate.clone())?;
            storage.commit_write_batch_with_sync(batch, false)?;
        }
        Ok(Some(candidate))
    }

    /// Restores the authoritative vote runtime directly from native Rust storage.
    ///
    /// The restore reads own votes, extra reward votes, and each typed latest-round
    /// `2t+1` slot. Weighted payloads are decoded and signature-checked, overlaps
    /// are deduplicated by canonical vote hash, and contradictory bytes for one
    /// hash are rejected. Typed bundles must contain votes with identical
    /// coordinates and a vote type/block-nullness matching their storage key.
    ///
    /// Runtime metadata, payload retention, uniqueness indexes, `2t+1`
    /// mappings, and the reward cursor are reconstructed before return. A
    /// legacy database with no dedicated cursor bootstraps it once from the
    /// validated latest cert bundle under the reward-storage lock. Databases
    /// with neither record restore a `None` cursor; malformed or contradictory
    /// durable state fails without exposing a partial runtime.
    pub fn restore_from_storage(storage: &Storage) -> Result<Self> {
        let own_votes = storage
            .pbft()
            .own_verified_vote_records()
            .context("VERIFIED_VOTES_RESTORE_OWN_READ")?;
        let reward_votes = storage
            .pbft()
            .extra_reward_vote_records()
            .context("VERIFIED_VOTES_RESTORE_REWARD_READ")?;
        let mut bundles = storage
            .pbft()
            .two_t_plus_one_votes_bundles()
            .context("VERIFIED_VOTES_RESTORE_TWO_T_PLUS_ONE_READ")?;
        let reward_record = Self::recover_finalized_reward_cursor(storage, &bundles, false)?;
        let reward_cursor = reward_record.as_ref().map(|cursor| RewardVoteCursor {
            period: cursor.period,
            round: cursor.round,
            step: cursor.step,
            block_hash: cursor.block_hash,
        });
        if let Some(record) = &reward_record
            && !bundles.iter().any(|bundle| {
                bundle.kind == u8::from(TwoTPlusOneVotedBlockType::CertVotedBlock)
                    && bundle.votes_bundle_rlp == record.votes_bundle_rlp
            })
        {
            bundles.push(rustaxa_storage::StoredTwoTPlusOneVotesBundle {
                kind: u8::from(TwoTPlusOneVotedBlockType::CertVotedBlock),
                votes_bundle_rlp: record.votes_bundle_rlp.clone(),
            });
        }

        let mut sources = BTreeMap::<H256, RestoreVoteSource>::new();
        let mut bundle_mappings = Vec::new();

        for bundle in bundles {
            let kind = TwoTPlusOneVotedBlockType::try_from(bundle.kind)?;
            let rlp = Rlp::new(&bundle.votes_bundle_rlp);
            ensure!(
                rlp.is_list() && rlp.item_count()? > 0,
                "stored 2t+1 vote bundle {kind:?} must be a non-empty RLP list"
            );
            let mut coordinates = None;
            for vote in rlp.iter() {
                let vote_rlp = vote.as_raw().to_vec();
                let inspection = inspect_restored_weighted_vote(&vote_rlp)?;
                validate_restored_bundle_kind(kind, &inspection)?;
                let current = (
                    inspection.period,
                    inspection.round,
                    inspection.step,
                    inspection.block_hash,
                );
                if let Some(expected) = coordinates {
                    ensure!(
                        expected == current,
                        "stored 2t+1 vote bundle {kind:?} contains inconsistent vote coordinates"
                    );
                } else {
                    coordinates = Some(current);
                }
                merge_restore_source(&mut sources, inspection.vote_hash, vote_rlp)?;
            }
            let (period, round, step, block_hash) = coordinates.expect("non-empty bundle checked");
            bundle_mappings.push((kind, period, round, step, block_hash));
        }

        for record in own_votes {
            let inspection = inspect_restored_weighted_vote(&record.vote_rlp)?;
            ensure!(
                inspection.vote_hash == record.vote_hash,
                "stored own verified vote hash does not match its storage key"
            );
            merge_restore_source(&mut sources, inspection.vote_hash, record.vote_rlp)?;
        }
        for record in reward_votes {
            let inspection = inspect_restored_weighted_vote(&record.vote_rlp)?;
            ensure!(
                inspection.vote_hash == record.vote_hash,
                "stored extra reward vote hash does not match its storage key"
            );
            merge_restore_source(&mut sources, inspection.vote_hash, record.vote_rlp)?;
        }

        let mut runtime = Self::new();
        for (vote_hash, source) in &sources {
            let inspection = inspect_restored_weighted_vote(&source.vote_rlp)?;
            ensure!(
                inspection.vote_hash == *vote_hash,
                "restored vote hash changed during decode"
            );
            let vote = VerifiedVote::new(
                inspection.vote_hash,
                inspection.block_hash,
                inspection.recovered_voter,
                inspection.period,
                inspection.round,
                inspection.step,
                inspection.vote_type,
                inspection.embedded_weight,
            )?;
            let outcome = runtime.verified_votes.add_verified_vote(vote, None)?;
            ensure!(
                outcome.inserted,
                "stored verified vote conflicts with restored uniqueness index"
            );
            let slashing = build_slashing_pbft_vote_payload(&source.vote_rlp)?;
            runtime.payloads.insert(
                *vote_hash,
                PbftVoteRuntimePayload {
                    slashing,
                    weighted: PbftVotePayloadRecord {
                        hash: *vote_hash,
                        vote_rlp: source.vote_rlp.clone(),
                    },
                },
            );
            runtime.replay_insert(*vote_hash);
        }

        for (kind, period, round, step, block_hash) in bundle_mappings {
            let outcome = runtime
                .verified_votes
                .insert_two_t_plus_one_voted_block(period, round, kind, block_hash, step);
            ensure!(
                outcome.round_found && outcome.inserted,
                "stored 2t+1 mapping could not be restored for {kind:?}"
            );
        }

        if let Some(cursor) = reward_cursor {
            ensure!(
                runtime
                    .verified_votes
                    .get_two_t_plus_one_voted_block(
                        cursor.period,
                        cursor.round,
                        TwoTPlusOneVotedBlockType::CertVotedBlock,
                    )
                    .map(|mapping| (mapping.step, mapping.hash))
                    == Some((cursor.step, cursor.block_hash)),
                "stored finalized reward cursor does not match its durable cert bundle"
            );
        }

        runtime.reward_vote_cursor = reward_cursor;
        runtime.reward_vote_cursor_reset_generation = 0;
        Ok(runtime)
    }
}
