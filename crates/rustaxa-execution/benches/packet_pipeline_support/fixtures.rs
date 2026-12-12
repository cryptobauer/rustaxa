//! Constructs packet inputs and signed test data for the scheduler benchmark.

use std::{
    fs,
    path::{Path, PathBuf},
    sync::OnceLock,
};

use anyhow::{Context, Result, ensure};
use ethereum_types::{H160, H256, U256};
use k256::ecdsa::{SigningKey, signature::hazmat::PrehashSigner};
use rlp::RlpStream;
use rustaxa_config::{ProductionStartup, StartupVersion, resolve_existing_node};
use rustaxa_consensus::{
    dag::{construct_dag_vdf_message, construct_dag_vrf_input},
    pbft_vote_generation::{PbftVoteGenerationInput, generate_pbft_vote},
    pbft_vote_payload::{PbftVotePayloadRecord, build_optimized_pbft_vote_bundle},
    verified_votes::PbftVoteType,
};
use rustaxa_execution::ProductionApplication;
use rustaxa_types::{DagBlock, codec::rlp::dag::encode_signed_dag_block, keccak256};
use rustaxa_vdf::{
    prover::CancellationToken,
    sortition::{
        LegacySortitionParams, LegacyVdfSortition, encode_legacy_vdf_sortition,
        prove_legacy_vdf_sortition,
    },
    vrf,
};
use serde_json::{Value, json};
use zeroize::Zeroizing;

const CHAIN_ID: u64 = 843;
const VOTE_COUNT: u64 = 100;
const STAKE: &str = "0x84595161401484a000000";

pub struct Fixture {
    genesis: PathBuf,
    config: PathBuf,
    wallet: PathBuf,
    key: SigningKey,
    vrf_key: [u8; 32],
    vrf_secret: Zeroizing<[u8; 64]>,
    pivot: H256,
    sortition: LegacySortitionParams,
    empty_dag_proof: OnceLock<Vec<u8>>,
    dag_proposers: Vec<(SigningKey, Zeroizing<[u8; 64]>)>,
}

pub struct VoteFixture {
    pub packet: Vec<u8>,
    pub vote_rlp: Vec<u8>,
    pub hash: H256,
}

pub struct DagFixture {
    pub packet: Vec<u8>,
    pub block_rlp: Vec<u8>,
    pub hash: H256,
}

impl Fixture {
    pub fn new(root: &Path) -> Result<Self> {
        Self::with_senders(root, 0, 0)
    }

    pub fn with_senders(root: &Path, measured: usize, warmup: usize) -> Result<Self> {
        Self::with_votes(root, measured, warmup, 0)
    }

    pub fn with_votes(
        root: &Path,
        measured: usize,
        warmup: usize,
        validators: usize,
    ) -> Result<Self> {
        Self::with_validators(root, measured, warmup, validators, 0)
    }

    pub fn with_dag_proposers(root: &Path, proposers: usize) -> Result<Self> {
        ensure!(
            (2..=8).contains(&proposers),
            "Expected two to eight DAG proposers"
        );
        Self::with_validators(root, 0, 0, 0, proposers - 1)
    }

    fn with_validators(
        root: &Path,
        measured: usize,
        warmup: usize,
        validators: usize,
        extra_proposers: usize,
    ) -> Result<Self> {
        fs::create_dir_all(root)?;
        let reference =
            Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/fixtures/node_configuration");
        let config = reference.join("qualified_devnet.toml");
        let genesis = root.join("genesis.json");
        let wallet = root.join("wallet.json");
        let key = SigningKey::from_slice(&[0x77; 32])?;
        let digest = keccak256(&key.verifying_key().to_sec1_point(false).as_bytes()[1..]);
        let address = format!("0x{}", hex::encode(&digest.as_bytes()[12..]));
        let (vrf_key, vrf_secret) = vrf::keypair_from_seed(&[0x88; 32])?;
        let mut genesis_data: Value =
            serde_json::from_slice(&fs::read(reference.join("qualified_devnet_genesis.json"))?)?;
        genesis_data["chain_id"] = json!(CHAIN_ID);
        genesis_data["initial_balances"][&address] = json!("0x9000000000000000000000");
        for (phase, senders) in [
            (SenderPhase::Measured, measured),
            (SenderPhase::Warmup, warmup),
        ] {
            for sender in 0..senders {
                let key = fixture_sender(phase, sender)?;
                let digest = keccak256(&key.verifying_key().to_sec1_point(false).as_bytes()[1..]);
                let address = format!("0x{}", hex::encode(&digest.as_bytes()[12..]));
                genesis_data["initial_balances"][&address] = json!("0xde0b6b3a7640000");
            }
        }
        let delegations = json!({ &address: STAKE });
        genesis_data["dpos"]["initial_validators"] = json!([{
            "address": address,
            "owner": address,
            "commission": "0x0",
            "description": "Packet benchmark validator",
            "endpoint": "",
            "vrf_key": format!("0x{}", hex::encode(vrf_key)),
            "delegations": delegations,
        }]);
        if validators > 0 {
            genesis_data["pbft"]["committee_size"] = json!("0x100000");
        }
        let mut dag_proposers = Vec::with_capacity(extra_proposers);
        let vote_stake = genesis_data["dpos"]["eligibility_balance_threshold"].clone();
        for index in 0..validators + extra_proposers {
            let (signer, public_key, secret) = vote_keys(index)?;
            let address = format!("{:#x}", signer_address(&signer));
            let (balance, stake) = if index < validators {
                (vote_stake.clone(), vote_stake.clone())
            } else {
                dag_proposers.push((signer, secret));
                (json!("0x9000000000000000000000"), json!(STAKE))
            };
            genesis_data["initial_balances"][&address] = balance;
            genesis_data["dpos"]["initial_validators"]
                .as_array_mut()
                .context("Missing genesis validators")?
                .push(json!({
                    "address": address,
                    "owner": address,
                    "commission": "0x0",
                    "description": "Packet benchmark validator",
                    "endpoint": "",
                    "vrf_key": format!("0x{}", hex::encode(public_key)),
                    "delegations": { &address: stake },
                }));
        }
        fs::write(&genesis, serde_json::to_vec(&genesis_data)?)?;
        fs::write(
            &wallet,
            serde_json::to_vec(&json!({
                "node_secret": hex::encode(key.to_bytes()),
                "vrf_secret": hex::encode(vrf_secret.as_slice()),
            }))?,
        )?;
        let (selected, _, _) = startup(root, &config, &genesis, &wallet)?.into_parts();
        let bootstrap = selected.bootstrap();
        let pivot = H256(bootstrap.dag_genesis);
        let sortition = &bootstrap.sortition_config;
        Ok(Self {
            genesis,
            config,
            wallet,
            key,
            vrf_key,
            vrf_secret,
            pivot,
            empty_dag_proof: OnceLock::new(),
            dag_proposers,
            sortition: LegacySortitionParams {
                vrf_threshold_upper: sortition.threshold_upper,
                vdf_difficulty_min: sortition.difficulty_min,
                vdf_difficulty_max: sortition.difficulty_max,
                vdf_difficulty_stale: sortition.difficulty_stale,
                vdf_lambda_bound: sortition.lambda_bound,
            },
        })
    }

    pub fn open(&self, root: &Path) -> Result<ProductionApplication> {
        fs::create_dir_all(root)?;
        ProductionApplication::open_startup(startup(
            root,
            &self.config,
            &self.genesis,
            &self.wallet,
        )?)
    }

    pub fn transaction(&self, nonce: u64) -> Result<Vec<u8>> {
        sign_transfer(&self.key, nonce, 1)
    }

    pub fn transaction_from(
        &self,
        phase: SenderPhase,
        sender: usize,
        nonce: u64,
    ) -> Result<Vec<u8>> {
        self.transaction_with_value(phase, sender, nonce, 1)
    }

    pub fn transaction_with_value(
        &self,
        phase: SenderPhase,
        sender: usize,
        nonce: u64,
        value: u64,
    ) -> Result<Vec<u8>> {
        sign_transfer(&fixture_sender(phase, sender)?, nonce, value)
    }

    pub fn vote(&self, round: u64) -> Result<VoteFixture> {
        let vote_rlp = self.cert_vote(1, round, H256::repeat_byte(0x21))?;
        Ok(vote_fixture(vote_rlp))
    }

    pub fn validator_vote(index: usize, round: u64) -> Result<VoteFixture> {
        let (node_key, vrf_key, vrf_secret) = vote_keys(index)?;
        let signed = generate_pbft_vote(PbftVoteGenerationInput {
            block_hash: H256::repeat_byte(0x21),
            vote_type: PbftVoteType::Cert,
            period: 1,
            round,
            step: 3,
            node_secret: node_key.to_bytes().into(),
            vrf_secret: *vrf_secret,
            expected_voter: signer_address(&node_key),
            expected_vrf_public_key: vrf_key,
        })?;
        Ok(vote_fixture(signed.vote_rlp))
    }

    fn cert_vote(&self, period: u64, round: u64, block_hash: H256) -> Result<Vec<u8>> {
        let node_secret = self.key.to_bytes().into();
        let digest = keccak256(&self.key.verifying_key().to_sec1_point(false).as_bytes()[1..]);
        Ok(generate_pbft_vote(PbftVoteGenerationInput {
            block_hash,
            vote_type: PbftVoteType::Cert,
            period,
            round,
            step: 3,
            node_secret,
            vrf_secret: *self.vrf_secret,
            expected_voter: H160::from_slice(&digest.as_bytes()[12..]),
            expected_vrf_public_key: self.vrf_key,
        })?
        .vote_rlp)
    }

    pub fn dag(&self, timestamp: u64) -> Result<DagFixture> {
        self.dag_with_transactions(timestamp, &[])
    }

    pub fn dag_with_transactions(
        &self,
        timestamp: u64,
        transactions: &[Vec<u8>],
    ) -> Result<DagFixture> {
        self.dag_with_references(
            self.pivot,
            1,
            timestamp,
            Vec::new(),
            transactions,
            transactions.len(),
        )
    }

    pub fn genesis_pivot(&self) -> H256 {
        self.pivot
    }

    pub fn dag_proposer_count(&self) -> usize {
        self.dag_proposers.len() + 1
    }

    pub fn dag_proposer_address(&self, proposer: usize) -> H160 {
        let (key, _) = self.dag_proposer_keys(proposer);
        signer_address(key)
    }

    fn dag_proposer_keys(&self, proposer: usize) -> (&SigningKey, &[u8; 64]) {
        if proposer == 0 {
            (&self.key, &self.vrf_secret)
        } else {
            let (key, secret) = &self.dag_proposers[proposer - 1];
            (key, secret)
        }
    }

    pub fn dag_with_references(
        &self,
        pivot: H256,
        level: u64,
        timestamp: u64,
        tips: Vec<H256>,
        transactions: &[Vec<u8>],
        attached: usize,
    ) -> Result<DagFixture> {
        self.dag_with_proposer(0, (pivot, level, tips), timestamp, transactions, attached)
    }

    pub fn dag_with_proposer(
        &self,
        proposer: usize,
        parents: (H256, u64, Vec<H256>),
        timestamp: u64,
        transactions: &[Vec<u8>],
        attached: usize,
    ) -> Result<DagFixture> {
        let (pivot, level, tips) = parents;
        let (key, vrf_secret) = self.dag_proposer_keys(proposer);
        let transaction_hashes = transactions
            .iter()
            .map(|rlp| keccak256(rlp))
            .collect::<Vec<_>>();
        let vdf = if proposer == 0
            && pivot == self.pivot
            && level == 1
            && transaction_hashes.is_empty()
        {
            if self.empty_dag_proof.get().is_none() {
                let proof = self.dag_proof(vrf_secret, pivot, level, &transaction_hashes)?;
                let _ = self.empty_dag_proof.set(proof);
            }
            self.empty_dag_proof.get().unwrap().clone()
        } else {
            self.dag_proof(vrf_secret, pivot, level, &transaction_hashes)?
        };
        let mut block = DagBlock {
            pivot,
            level,
            timestamp,
            vdf,
            tips,
            gas_estimation: 21_000 * transaction_hashes.len() as u64,
            transactions: transaction_hashes,
            signature: [0; 65],
        };
        block.signature = sign(key, block.signing_hash())?;
        let block_rlp = encode_signed_dag_block(&block);
        let hash = keccak256(&block_rlp);
        Ok(DagFixture {
            packet: dag_packet(&block_rlp, &transactions[..attached]),
            block_rlp,
            hash,
        })
    }

    fn dag_proof(
        &self,
        vrf_secret: &[u8; 64],
        pivot: H256,
        level: u64,
        transaction_hashes: &[H256],
    ) -> Result<Vec<u8>> {
        let proof = prove_legacy_vdf_sortition(
            self.sortition,
            vrf_secret,
            &construct_dag_vrf_input(level, H256::zero()),
            &construct_dag_vdf_message(pivot, transaction_hashes),
            VOTE_COUNT,
            VOTE_COUNT,
            &CancellationToken::new(),
        )?;
        ensure!(proof.ok, "DAG proof generation failed");
        Ok(encode_legacy_vdf_sortition(&LegacyVdfSortition {
            vrf_proof: proof.vrf_proof,
            vdf_proof: proof.vdf_proof,
            vdf_output: proof.vdf_output,
            difficulty: proof.difficulty,
        }))
    }

    pub fn sync_response(&self, final_chain_hash: H256) -> Result<(Vec<u8>, H256)> {
        let append_fields = |stream: &mut RlpStream| {
            stream
                .append(&H256::zero())
                .append(&H256::zero())
                .append(&H256::zero());
            stream
                .append(&final_chain_hash)
                .append(&1u64)
                .append(&1_700_000_000u64);
            stream.begin_list(0);
        };
        let mut unsigned = RlpStream::new_list(7);
        append_fields(&mut unsigned);
        let mut block = RlpStream::new_list(8);
        append_fields(&mut block);
        let signature = sign(&self.key, keccak256(&unsigned.out()))?;
        block.append(&signature.as_slice());
        let block_rlp = block.out();
        let block_hash = keccak256(&block_rlp);
        let vote_rlp = self.cert_vote(1, 1, block_hash)?;
        let bundle = build_optimized_pbft_vote_bundle(
            &[PbftVotePayloadRecord {
                hash: keccak256(&vote_rlp),
                vote_rlp,
            }],
            block_hash,
            1,
            1,
            3,
        )?;
        let mut period_data = RlpStream::new_list(4);
        period_data
            .append_raw(&block_rlp, 1)
            .append_empty_data()
            .append_empty_data();
        period_data.begin_list(0);
        let mut packet = RlpStream::new_list(3);
        packet
            .append(&true)
            .append_raw(&period_data.out(), 1)
            .append_raw(&bundle.bundle_rlp, 1);
        Ok((packet.out().to_vec(), block_hash))
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SenderPhase {
    Measured,
    Warmup,
}

fn fixture_sender(phase: SenderPhase, index: usize) -> Result<SigningKey> {
    let mut seed = [0; 9];
    seed[0] = match phase {
        SenderPhase::Measured => 1,
        SenderPhase::Warmup => 2,
    };
    seed[1..].copy_from_slice(&(index as u64).to_le_bytes());
    Ok(SigningKey::from_slice(keccak256(&seed).as_bytes())?)
}

fn sign_transfer(key: &SigningKey, nonce: u64, value: u64) -> Result<Vec<u8>> {
    let mut unsigned = RlpStream::new_list(9);
    append_transfer(&mut unsigned, nonce, value);
    unsigned.append(&CHAIN_ID).append(&0u8).append(&0u8);
    let (signature, recovery) = key.sign_prehash(keccak256(&unsigned.out()).as_bytes())?;
    let signature = signature.to_bytes();
    let mut signed = RlpStream::new_list(9);
    append_transfer(&mut signed, nonce, value);
    signed.append(&(CHAIN_ID * 2 + 35 + u64::from(recovery.to_byte())));
    signed.append(&U256::from_big_endian(&signature[..32]));
    signed.append(&U256::from_big_endian(&signature[32..]));
    Ok(signed.out().to_vec())
}

fn startup(root: &Path, config: &Path, genesis: &Path, wallet: &Path) -> Result<ProductionStartup> {
    let mut args = [
        format!("--config={}", config.display()),
        format!("--genesis={}", genesis.display()),
        format!("--data-dir={}", root.join("data").display()),
        format!("--wallet={}", wallet.display()),
    ];
    let mut resolved = resolve_existing_node(
        &mut args,
        root.to_str().context("Fixture path must use UTF-8")?,
        4,
        StartupVersion {
            schema_major: 1,
            schema_minor: 2,
            major: 1,
            minor: 14,
            patch: 1,
            network: 6,
        },
    )?
    .context("Could not resolve the benchmark startup")?;
    Ok(*resolved
        .take_production_startup()
        .context("Missing benchmark startup")?)
}

fn sign(key: &SigningKey, digest: H256) -> Result<[u8; 65]> {
    let (signature, recovery) = key.sign_prehash(digest.as_bytes())?;
    let mut result = [0; 65];
    result[..64].copy_from_slice(&signature.to_bytes());
    result[64] = recovery.to_byte();
    Ok(result)
}

fn append_transfer(stream: &mut RlpStream, nonce: u64, value: u64) {
    stream
        .append(&nonce)
        .append(&1_000_000_000u64)
        .append(&21_000u64);
    stream
        .append(&H160::repeat_byte(0x79))
        .append(&value)
        .append_empty_data();
}

pub fn dag_packet(block_rlp: &[u8], transactions: &[Vec<u8>]) -> Vec<u8> {
    let mut packet = RlpStream::new_list(2);
    append_transactions(&mut packet, transactions);
    packet.append_raw(block_rlp, 1);
    packet.out().to_vec()
}

fn append_transactions(stream: &mut RlpStream, transactions: &[Vec<u8>]) {
    stream.begin_list(transactions.len());
    for transaction in transactions {
        stream.append_raw(transaction, 1);
    }
}

pub fn transaction_packet(transactions: &[Vec<u8>], hashes: &[H256]) -> Vec<u8> {
    let mut packet = RlpStream::new_list(2);
    append_transactions(&mut packet, transactions);
    packet.append_list(hashes);
    packet.out().to_vec()
}

fn signer_address(key: &SigningKey) -> H160 {
    let digest = keccak256(&key.verifying_key().to_sec1_point(false).as_bytes()[1..]);
    H160::from_slice(&digest.as_bytes()[12..])
}

fn vote_keys(index: usize) -> Result<(SigningKey, [u8; 32], Zeroizing<[u8; 64]>)> {
    let index = u64::try_from(index)?.to_be_bytes();
    let mut seed = [0x71; 32];
    seed[..8].copy_from_slice(&index);
    let signer = SigningKey::from_slice(keccak256(&seed).as_bytes())?;
    seed[8] = 0x72;
    let (public, secret) = vrf::keypair_from_seed(keccak256(&seed).as_fixed_bytes())?;
    Ok((signer, public, secret))
}

fn vote_fixture(vote_rlp: Vec<u8>) -> VoteFixture {
    let hash = keccak256(&vote_rlp);
    let mut packet = RlpStream::new_list(2);
    packet.append_raw(&vote_rlp, 1).append(&0u8);
    VoteFixture {
        packet: packet.out().to_vec(),
        vote_rlp,
        hash,
    }
}
