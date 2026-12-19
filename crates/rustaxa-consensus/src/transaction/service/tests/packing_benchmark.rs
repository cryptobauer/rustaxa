use super::*;

#[test]
#[ignore = "release proposer packing benchmark with signed inputs"]
fn proposer_pack_no_effect_release() -> Result<()> {
    use rustaxa_types::validator_signals::rpc::thread_cpu_ns;
    use std::time::Instant;

    let population = std::env::var("RUSTAXA_T27_POP")
        .ok()
        .map(|value| value.parse::<usize>())
        .transpose()?
        .unwrap_or(6_353);
    ensure!(
        [1_499, 6_353, 12_000, 20_000].contains(&population),
        "unsupported proposer packing population"
    );
    let known = std::env::var("RUSTAXA_T27_KNOWN")
        .ok()
        .map(|value| value.parse::<usize>())
        .transpose()?
        .unwrap_or(population);
    ensure!(
        known >= population
            && (known == population || [20_000, 60_000, 200_000, 400_000].contains(&known)),
        "unsupported proposer packing known depth"
    );
    let repeats = std::env::var("RUSTAXA_T27_REPS")
        .ok()
        .map(|value| value.parse::<usize>())
        .transpose()?
        .unwrap_or(32);
    ensure!((1..=128).contains(&repeats), "unsupported repeat count");
    let shape = std::env::var("RUSTAXA_T27_SHAPE").unwrap_or_else(|_| "uniform".into());
    ensure!(
        matches!(shape.as_str(), "uniform" | "skew"),
        "unsupported sender shape"
    );

    let (service, temp_dir) = build_service_with_defaults(
        None,
        200_000,
        GasPricerConfig {
            percentile: 50,
            minimum_price: U256::one(),
            history_blocks: 0,
            is_light_node: false,
            blocks_gas_pricer: false,
        },
    )?;
    let signers = (1..=128)
        .map(|index| SigningKey::from_slice(&[index as u8; 32]))
        .collect::<Result<Vec<_>, _>>()?;
    let mut nonces = [0_u64; 128];
    let mut input_hash = Keccak::v256();
    input_hash.update(&(known as u64).to_le_bytes());
    {
        let mut state = service.lock()?;
        for index in 0..known - population {
            let historical = H256::from_low_u64_be(0x8000_0000_0000_0000 + index as u64);
            ensure!(
                state.queue.mark_transaction_known(historical),
                "known fixture insert"
            );
        }
        for index in 0..population {
            let sender_index = if shape == "skew" && index.is_multiple_of(4) {
                (index / 4) % 8
            } else if shape == "skew" {
                8 + (index - index / 4 - 1) % 120
            } else {
                index % 128
            };
            let nonce = nonces[sender_index];
            nonces[sender_index] += 1;
            let rlp = signed_legacy_transaction_rlp_with_fields(
                &signers[sender_index],
                U256::from(nonce),
                U256::from(2 + sender_index % 7),
                21_000,
                U256::from(3),
            );
            input_hash.update(&rlp);
            let envelope = LegacyTransactionEnvelope::decode(&rlp)?;
            ensure!(
                state
                    .queue
                    .insert(
                        TransactionQueueEntry {
                            hash: envelope.hash,
                            sender: envelope.sender.context("signed transaction sender")?,
                            nonce: envelope.nonce,
                            gas_price: envelope.gas_price,
                            gas: envelope.gas,
                            data_size: envelope.data.len() as u64,
                            rlp,
                            last_block_number: 0,
                        },
                        true,
                    )?
                    .status
                    == TransactionQueueInsertStatus::Inserted,
                "proposer packing fixture insert"
            );
        }
    }
    let mut input_digest = [0_u8; 32];
    input_hash.finalize(&mut input_digest);
    let params = crate::dag::service::DagProposerPackParameters {
        weight_limit: 31_500_000,
        ..pack_parameters()
    };
    let expected_queue = service
        .lock()?
        .queue
        .ordered_transactions(1_499)
        .into_iter()
        .map(|entry| entry.hash)
        .collect::<Vec<_>>();
    let mut output_hash = Keccak::v256();
    let mut expected_selection = None;
    let mut cpu_ns = 0_u64;
    let mut wall_ns = 0_u128;
    let mut payload_bytes = 0_usize;
    let profile_allocations = std::env::var_os("RUSTAXA_T27_ALLOC").is_some();
    for index in 0..=repeats {
        if profile_allocations {
            println!("STAGE t27_pack_begin ");
        }
        let cpu_start = thread_cpu_ns().context("thread CPU clock")?;
        let start = Instant::now();
        let prepared = service.lock()?.prepare_proposer_pack(
            TransactionPackingOwner::DagProposer(index as u64 + 1),
            params,
            21_000,
            200_000,
            10,
        )?;
        let elapsed = start.elapsed().as_nanos();
        let cpu = thread_cpu_ns().context("thread CPU clock")? - cpu_start;
        if profile_allocations {
            println!("STAGE t27_pack_end ");
        }
        ensure!(
            prepared.request_estimates.is_empty() && prepared.selected_transactions.len() == 1_499,
            "proposer packing fixture selection"
        );
        ensure!(
            prepared
                .selected_transactions
                .iter()
                .map(|selected| selected.hash)
                .eq(expected_queue.iter().copied()),
            "proposer packing fixture order"
        );
        let mut selection_hash = Keccak::v256();
        for selected in &prepared.selected_transactions {
            selection_hash.update(&selected.hash.0);
            selection_hash.update(&selected.gas_used.to_le_bytes());
            selection_hash.update(&selected.transaction_rlp);
        }
        let mut selection_digest = [0_u8; 32];
        selection_hash.finalize(&mut selection_digest);
        if let Some(expected) = expected_selection {
            ensure!(selection_digest == expected, "fixture selection changed");
        } else {
            expected_selection = Some(selection_digest);
        }
        if index != 0 {
            cpu_ns += cpu;
            wall_ns += elapsed;
            payload_bytes += prepared
                .selected_transactions
                .iter()
                .map(|selected| selected.transaction_rlp.len())
                .sum::<usize>();
            output_hash.update(&selection_digest);
        }
    }
    let mut output_digest = [0_u8; 32];
    output_hash.finalize(&mut output_digest);
    ensure!(service.queue_size()? == population, "fixture queue changed");
    if known != population {
        ensure!(
            service
                .lock()?
                .queue
                .is_transaction_known(H256::from_low_u64_be(0x8000_0000_0000_0000)),
            "fixture historical hash lost"
        );
    }
    let actual_queue = service
        .lock()?
        .queue
        .ordered_transactions(1_499)
        .into_iter()
        .map(|entry| entry.hash)
        .collect::<Vec<_>>();
    ensure!(
        actual_queue == expected_queue,
        "fixture queue order changed"
    );
    println!(
        "T27_PACK shape={shape} population={population} known={known} repeats={repeats} selected=1499 input={:x} output={:x} payload_bytes={payload_bytes} cpu_ns={cpu_ns} wall_ns={wall_ns}",
        H256::from(input_digest),
        H256::from(output_digest),
    );
    std::fs::remove_dir_all(temp_dir)?;
    Ok(())
}
