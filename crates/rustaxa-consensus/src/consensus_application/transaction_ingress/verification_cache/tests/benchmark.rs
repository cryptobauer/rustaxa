use super::*;
use rustaxa_types::{keccak256, validator_signals::rpc::thread_cpu_ns};
use std::time::Instant;

fn signed_members(count: usize) -> Result<Vec<LegacyTransactionEnvelope>> {
    let signers = (1..=128)
        .map(|n| LegacyTransactionSigner::new(&[n; 32]))
        .collect::<Result<Vec<_>>>()?;
    (0..count)
        .map(|i| {
            let signer = &signers[i % signers.len()];
            let input = transaction_input((i / signers.len()) as u64 + 1);
            let rlp = signer.sign(&input)?;
            Ok(LegacyTransactionEnvelope {
                hash: keccak256(&rlp),
                rlp,
                nonce: input.nonce,
                gas_price: input.gas_price,
                gas: input.gas,
                receiver: input.receiver,
                value: input.value,
                data: input.data,
                chain_id: input.chain_id,
                sender: Some(signer.address()),
                signature_valid: true,
                intrinsic_gas_covered: true,
            })
        })
        .collect()
}

fn measure<T>(
    operation: &str,
    members: &[LegacyTransactionEnvelope],
    rounds: usize,
    decode: impl Fn(&[u8]) -> T,
) -> Vec<T> {
    let width = members.len();
    let units = width * rounds;
    let mut outputs = Vec::with_capacity(units);
    let cpu = thread_cpu_ns().expect("thread CPU clock");
    let start = Instant::now();
    for _ in 0..rounds {
        for member in members {
            outputs.push(decode(&member.rlp));
        }
    }
    let wall_ns = start.elapsed().as_nanos();
    let cpu_ns = thread_cpu_ns().expect("thread CPU clock") - cpu;
    println!("STAGE verify_{operation} width_{width} {units} {wall_ns} {cpu_ns}");
    outputs
}

fn check_outputs(
    outputs: Vec<Result<LegacyTransactionEnvelope>>,
    members: &[LegacyTransactionEnvelope],
) -> Result<()> {
    for (output, expected) in outputs.into_iter().zip(members.iter().cycle()) {
        assert_eq!(&output?, expected);
    }
    Ok(())
}

fn check_rejections(valid: &LegacyTransactionEnvelope) -> Result<()> {
    let cache = TransactionVerificationCache::default();
    let fields = Rlp::new(&valid.rlp);
    let mut invalid = RlpStream::new_list(9);
    for index in 0..7 {
        invalid.append_raw(fields.at(index)?.as_raw(), 1);
    }
    invalid.append(&0u8).append(&1u8);
    let invalid = invalid.out();
    let truncated = &valid.rlp[..valid.rlp.len() - 1];
    for _ in 0..2 {
        for bytes in [&[2, 0xc0][..], truncated] {
            let error = cache.decode(bytes).unwrap_err();
            assert_eq!(error.to_string(), "legacy transaction RLP shape");
        }
        let rejected = cache.decode(&invalid)?;
        assert!(!rejected.signature_valid);
        assert!(rejected.sender.is_none());
    }
    assert_eq!(cache.stats().misses, 6);
    assert_eq!(cache.stats().retained_entries, 0);
    assert_eq!(&cache.decode(&valid.rlp)?, valid);
    assert_eq!(&cache.decode(&valid.rlp)?, valid);
    assert_eq!(cache.stats().hits, 1);
    Ok(())
}

// Keep the signed inputs fixed. A random hash seed can place more than four
// members in one set, which would mix signature recovery into the hit case.
fn cache_for_hits(members: &[LegacyTransactionEnvelope]) -> TransactionVerificationCache {
    (0..256)
        .map(|_| TransactionVerificationCache::default())
        .find(|cache| {
            let mut counts = [0; SET_COUNT];
            members.iter().all(|member| {
                let index = cache.set_index(&member.rlp);
                counts[index] += 1;
                counts[index] <= WAYS
            })
        })
        .expect("a cache that can retain the full batch")
}

#[test]
#[ignore = "release signed transaction verification benchmark"]
fn stage_transaction_verification() -> Result<()> {
    let fixtures = signed_members(500 + WAYS * SET_COUNT + 1)?;
    check_rejections(&fixtures[0])?;
    for width in [1, 8, 65, 104, 128, 500] {
        let members = &fixtures[..width];
        let cache = cache_for_hits(members);
        let cold = measure("miss", members, 1, |bytes| cache.decode(bytes));
        check_outputs(cold, members)?;
        assert_eq!(cache.stats().misses, width as u64);
        assert_eq!(cache.stats().retained_entries, width);
        assert_eq!(cache.stats().evictions, 0);

        let rounds = 8192_usize.div_ceil(width);
        let hits = measure("hit", members, rounds, |bytes| cache.decode(bytes));
        check_outputs(hits, members)?;
        assert_eq!(cache.stats().hits, (width * rounds) as u64);
        assert_eq!(cache.stats().misses, width as u64);

        let decoded = measure("decode", members, 1, LegacyTransactionEnvelope::decode);
        check_outputs(decoded, members)?;
        // System decoding uses the same field parser and transaction hash,
        // but assigns a fixed sender without computing the signature digest.
        let parsed = measure(
            "system_decode",
            members,
            1024_usize.div_ceil(width),
            LegacyTransactionEnvelope::decode_system,
        );
        for (result, expected) in parsed.into_iter().zip(members.iter().cycle()) {
            let mut system = expected.clone();
            system.sender = Some(H160::from(rustaxa_types::SYSTEM_ACCOUNT));
            assert_eq!(result?, system);
        }
        let hashes = measure("hash", members, rounds, keccak256);
        for (hash, expected) in hashes.into_iter().zip(members.iter().cycle()) {
            assert_eq!(hash, expected.hash);
        }

        if width == 500 {
            let later = &fixtures[width..];
            let pressure = measure("pressure", later, 1, |bytes| cache.decode(bytes));
            check_outputs(pressure, later)?;
            let before = cache.stats();
            assert_eq!(before.misses, fixtures.len() as u64);
            assert!(before.evictions > 0);
            assert_eq!(
                before.retained_entries + before.evictions as usize,
                fixtures.len()
            );

            let replay = measure("replay", members, 1, |bytes| cache.decode(bytes));
            check_outputs(replay, members)?;
            let after = cache.stats();
            let hits = after.hits - before.hits;
            let misses = after.misses - before.misses;
            assert_eq!(hits + misses, width as u64);
            assert_eq!(
                after.retained_entries as u64 + after.evictions,
                after.misses
            );
            let evictions = before.evictions;
            let retained = before.retained_bytes;
            println!("VERIFY_PRESSURE evictions={evictions} retained_bytes={retained}");
            println!("VERIFY_REPLAY hits={hits} misses={misses}");
        }
    }
    Ok(())
}
