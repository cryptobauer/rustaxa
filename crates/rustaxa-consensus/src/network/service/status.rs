//! Encodes and decodes status packets and selects initial and follow-up actions.

use super::*;

/// Immutable protocol identity copied into the native network service once at
/// application bootstrap. Status ingress and egress can therefore neither
/// spoof nor accidentally drift chain, genesis, version, or history policy.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct NetworkNodeIdentity {
    pub chain_id: u64,
    pub genesis_hash: [u8; 32],
    pub node_major_version: u32,
    pub node_minor_version: u32,
    pub node_patch_version: u32,
    pub is_light_node: bool,
    pub light_node_history: u64,
}

/// Canonical status-packet ingress plus the local facts needed for native
/// follow-up policy. The peer payload crosses the bridge exactly once and is
/// decoded strictly in Rust; immutable node identity is service-owned.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct NetworkStatusPacketRequest<'a> {
    pub peer_id: [u8; 64],
    pub peer_session_id: u64,
    pub packet_rlp: &'a [u8],
    pub source_peer_ready: bool,
    pub local_pbft_synced_period: u64,
    pub local_pbft_period: u64,
    pub local_pbft_round: u64,
    pub peer_dag_synced: bool,
}

/// Typed peer-bookkeeping and follow-up report for one canonical status packet.
/// Malformed packets never mutate debounce state and are marked malicious.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct NetworkStatusPacketReport {
    pub status: u8,
    pub error_code: String,
    pub malicious: bool,
    pub initial: bool,
    pub accept_peer: bool,
    pub disconnect_peer: bool,
    pub peer_pbft_chain_size: u64,
    pub peer_pbft_period: u64,
    pub peer_pbft_round: u64,
    pub peer_dag_level: u64,
    pub peer_syncing: bool,
    pub peer_is_light_node: bool,
    pub peer_light_node_history: u64,
    pub node_major_version: u32,
    pub node_minor_version: u32,
    pub node_patch_version: u32,
    pub request_pbft_sync: bool,
    pub request_pending_dag_blocks: bool,
    pub request_next_votes: bool,
    pub next_votes_period: u64,
    pub next_votes_round: u64,
    /// Exact canonical payload for `GetNextVotesSyncPacket`, present only when requested.
    pub next_votes_request_rlp: Vec<u8>,
    pub sync_generation: u64,
}

/// Mutable local status facts used to build one exact canonical wire payload.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct NetworkStatusPacketBuildRequest {
    pub initial: bool,
    pub local_pbft_chain_size: u64,
    pub local_pbft_round: u64,
    pub local_dag_level: u64,
}

/// Terminal status-packet build result. Successful output is ready for direct
/// tarcap packet wrapping and must not be re-encoded by the caller.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct NetworkStatusPacketBuildOutcome {
    pub status: u8,
    pub error_code: String,
    pub packet_rlp: Vec<u8>,
}

/// Status packet facts needed for application-owned follow-up decisions.
///
/// The service retains the previous chain-size advertisement per session, so the
/// one-block-behind debounce no longer relies on a handler-local sidecar. The
/// returned decision is computed and the new advertisement is recorded under
/// the same network-service lock.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(super) struct NetworkStatusFollowupRequest {
    pub peer_id: [u8; 64],
    pub peer_session_id: u64,
    pub local_pbft_synced_period: u64,
    pub local_pbft_period: u64,
    pub local_pbft_round: u64,
    pub peer_pbft_chain_size: u64,
    pub peer_pbft_period: u64,
    pub peer_pbft_round: u64,
    pub peer_dag_synced: bool,
}

/// Application-owned work selected after one accepted periodic status packet.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub(super) struct NetworkStatusFollowupOutcome {
    pub request_pbft_sync: bool,
    pub request_pending_dag_blocks: bool,
    pub request_next_votes: bool,
    pub next_votes_period: u64,
    pub next_votes_round: u64,
    pub sync_generation: u64,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(super) struct DecodedStatusPacket {
    pub(super) peer_pbft_chain_size: u64,
    pub(super) peer_pbft_round: u64,
    pub(super) peer_dag_level: u64,
    pub(super) peer_syncing: bool,
    pub(super) initial_data: Option<DecodedStatusInitialData>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(super) struct DecodedStatusInitialData {
    pub(super) chain_id: u64,
    pub(super) genesis_hash: [u8; 32],
    pub(super) node_major_version: u32,
    pub(super) node_minor_version: u32,
    pub(super) node_patch_version: u32,
    pub(super) is_light_node: bool,
    pub(super) light_node_history: u64,
}

pub(super) fn decode_status_packet(bytes: &[u8]) -> Result<DecodedStatusPacket> {
    let rlp = Rlp::new(bytes);
    ensure!(
        rlp.item_count()? == 5,
        "NETWORK_STATUS_PACKET_INVALID_FIELD_COUNT"
    );
    let initial = rlp.at(4)?;
    let initial_data = if initial.is_empty() {
        ensure!(
            !initial.is_list(),
            "NETWORK_STATUS_PACKET_INVALID_INITIAL_DATA"
        );
        None
    } else {
        ensure!(
            initial.item_count()? == 7,
            "NETWORK_STATUS_PACKET_INVALID_INITIAL_FIELD_COUNT"
        );
        Some(DecodedStatusInitialData {
            chain_id: initial.val_at(0)?,
            genesis_hash: initial.val_at::<H256>(1)?.into(),
            node_major_version: initial.val_at(2)?,
            node_minor_version: initial.val_at(3)?,
            node_patch_version: initial.val_at(4)?,
            is_light_node: initial.val_at(5)?,
            light_node_history: initial.val_at(6)?,
        })
    };
    let decoded = DecodedStatusPacket {
        peer_pbft_chain_size: rlp.val_at(0)?,
        peer_pbft_round: rlp.val_at(1)?,
        peer_dag_level: rlp.val_at(2)?,
        peer_syncing: rlp.val_at(3)?,
        initial_data,
    };
    let request = NetworkStatusPacketBuildRequest {
        initial: decoded.initial_data.is_some(),
        local_pbft_chain_size: decoded.peer_pbft_chain_size,
        local_pbft_round: decoded.peer_pbft_round,
        local_dag_level: decoded.peer_dag_level,
    };
    let identity = decoded
        .initial_data
        .as_ref()
        .map(|initial| NetworkNodeIdentity {
            chain_id: initial.chain_id,
            genesis_hash: initial.genesis_hash,
            node_major_version: initial.node_major_version,
            node_minor_version: initial.node_minor_version,
            node_patch_version: initial.node_patch_version,
            is_light_node: initial.is_light_node,
            light_node_history: initial.light_node_history,
        });
    ensure!(
        encode_status_packet(request, decoded.peer_syncing, identity.as_ref()) == bytes,
        "NETWORK_STATUS_PACKET_NON_CANONICAL_RLP"
    );
    Ok(decoded)
}

pub(super) fn encode_status_packet(
    request: NetworkStatusPacketBuildRequest,
    syncing: bool,
    identity: Option<&NetworkNodeIdentity>,
) -> Vec<u8> {
    let mut stream = RlpStream::new_list(5);
    stream.append(&request.local_pbft_chain_size);
    stream.append(&request.local_pbft_round);
    stream.append(&request.local_dag_level);
    stream.append(&syncing);
    if let Some(identity) = identity {
        stream.begin_list(7);
        stream.append(&identity.chain_id);
        stream.append(&identity.genesis_hash.as_slice());
        stream.append(&identity.node_major_version);
        stream.append(&identity.node_minor_version);
        stream.append(&identity.node_patch_version);
        stream.append(&identity.is_light_node);
        stream.append(&identity.light_node_history);
    } else {
        stream.append(&0_u8);
    }
    stream.out().to_vec()
}

fn malformed_status_packet_report() -> NetworkStatusPacketReport {
    NetworkStatusPacketReport {
        status: NETWORK_INGRESS_STATUS_MALFORMED_PACKET,
        error_code: "NETWORK_STATUS_PACKET_MALFORMED_RLP".to_owned(),
        malicious: true,
        initial: false,
        accept_peer: false,
        disconnect_peer: true,
        peer_pbft_chain_size: 0,
        peer_pbft_period: 0,
        peer_pbft_round: 0,
        peer_dag_level: 0,
        peer_syncing: false,
        peer_is_light_node: false,
        peer_light_node_history: 0,
        node_major_version: 0,
        node_minor_version: 0,
        node_patch_version: 0,
        request_pbft_sync: false,
        request_pending_dag_blocks: false,
        request_next_votes: false,
        next_votes_period: 0,
        next_votes_round: 0,
        next_votes_request_rlp: Vec::new(),
        sync_generation: 0,
    }
}

impl ConsensusNetworkService {
    /// Strictly decodes one legacy status payload, validates immutable initial
    /// identity, and atomically records periodic debounce state with its
    /// follow-up decision. No network lock is held while decoding.
    pub fn ingest_status_packet(
        &self,
        request: NetworkStatusPacketRequest<'_>,
    ) -> Result<NetworkStatusPacketReport> {
        let packet = match decode_status_packet(request.packet_rlp) {
            Ok(packet) => packet,
            Err(_) => return Ok(malformed_status_packet_report()),
        };
        let Some(peer_pbft_period) = packet.peer_pbft_chain_size.checked_add(1) else {
            return Ok(malformed_status_packet_report());
        };
        let mut report = NetworkStatusPacketReport {
            status: NETWORK_STATUS_PLAN_STATUS_OK,
            error_code: ERROR_NONE.to_owned(),
            malicious: false,
            initial: packet.initial_data.is_some(),
            accept_peer: true,
            disconnect_peer: false,
            peer_pbft_chain_size: packet.peer_pbft_chain_size,
            peer_pbft_period,
            peer_pbft_round: packet.peer_pbft_round,
            peer_dag_level: packet.peer_dag_level,
            peer_syncing: packet.peer_syncing,
            peer_is_light_node: false,
            peer_light_node_history: 0,
            node_major_version: 0,
            node_minor_version: 0,
            node_patch_version: 0,
            request_pbft_sync: false,
            request_pending_dag_blocks: false,
            request_next_votes: false,
            next_votes_period: 0,
            next_votes_round: 0,
            next_votes_request_rlp: Vec::new(),
            sync_generation: 0,
        };
        if let Some(initial) = packet.initial_data {
            report.peer_is_light_node = initial.is_light_node;
            report.peer_light_node_history = initial.light_node_history;
            report.node_major_version = initial.node_major_version;
            report.node_minor_version = initial.node_minor_version;
            report.node_patch_version = initial.node_patch_version;
            let plan = plan_initial_status(NetworkInitialStatusFacts {
                local_chain_id: self.node_identity.chain_id,
                peer_chain_id: initial.chain_id,
                expected_genesis_hash: self.node_identity.genesis_hash,
                peer_genesis_hash: initial.genesis_hash,
                local_pbft_synced_period: request.local_pbft_synced_period,
                peer_pbft_chain_size: packet.peer_pbft_chain_size,
                peer_is_light_node: initial.is_light_node,
                peer_light_node_history: initial.light_node_history,
            });
            report.status = plan.status;
            report.error_code = plan.error_code;
            report.accept_peer = plan.accept_peer;
            report.disconnect_peer = plan.disconnect_peer;
            return Ok(report);
        }

        if !request.source_peer_ready {
            report.status = NETWORK_STATUS_PLAN_STATUS_PENDING_PEER_PERIODIC;
            report.error_code = "NETWORK_STATUS_PERIODIC_FROM_PENDING_PEER".to_owned();
            report.accept_peer = false;
            report.disconnect_peer = true;
            return Ok(report);
        }

        let followup = self
            .lock_api()?
            .process_status_followup(NetworkStatusFollowupRequest {
                peer_id: request.peer_id,
                peer_session_id: request.peer_session_id,
                local_pbft_synced_period: request.local_pbft_synced_period,
                local_pbft_period: request.local_pbft_period,
                local_pbft_round: request.local_pbft_round,
                peer_pbft_chain_size: packet.peer_pbft_chain_size,
                peer_pbft_period,
                peer_pbft_round: packet.peer_pbft_round,
                peer_dag_synced: request.peer_dag_synced,
            });
        report.request_pbft_sync = followup.request_pbft_sync;
        report.request_pending_dag_blocks = followup.request_pending_dag_blocks;
        report.request_next_votes = followup.request_next_votes;
        report.next_votes_period = followup.next_votes_period;
        report.next_votes_round = followup.next_votes_round;
        report.next_votes_request_rlp = if followup.request_next_votes {
            encode_get_next_votes_packet(followup.next_votes_period, followup.next_votes_round)
        } else {
            Vec::new()
        };
        report.sync_generation = followup.sync_generation;
        Ok(report)
    }

    /// Builds one canonical legacy status payload using bootstrap-owned node
    /// identity and the lock-coherent native sync mode.
    pub fn build_status_packet(
        &self,
        request: NetworkStatusPacketBuildRequest,
    ) -> Result<NetworkStatusPacketBuildOutcome> {
        let api = self.lock_api()?;
        let syncing = if request.initial {
            api.pbft_sync.active
        } else {
            api.pbft_sync.deep_syncing
        };
        Ok(NetworkStatusPacketBuildOutcome {
            status: NETWORK_STATUS_PLAN_STATUS_OK,
            error_code: ERROR_NONE.to_owned(),
            packet_rlp: encode_status_packet(
                request,
                syncing,
                request.initial.then_some(&self.node_identity),
            ),
        })
    }
}

impl ConsensusNetworkApi {
    /// Applies periodic status follow-up policy and advances native debounce state.
    #[must_use]
    pub(super) fn process_status_followup(
        &mut self,
        request: NetworkStatusFollowupRequest,
    ) -> NetworkStatusFollowupOutcome {
        let previous = self
            .pbft_sync
            .peer_last_status_chain_size
            .get(&request.peer_id);
        if previous.is_some_and(|(session, _)| *session > request.peer_session_id) {
            return NetworkStatusFollowupOutcome {
                sync_generation: self.pbft_sync.generation,
                ..NetworkStatusFollowupOutcome::default()
            };
        }
        let previous_chain_size = previous
            .filter(|(session, _)| *session == request.peer_session_id)
            .map_or(0, |(_, chain_size)| *chain_size);
        self.pbft_sync.peer_last_status_chain_size.insert(
            request.peer_id,
            (request.peer_session_id, request.peer_pbft_chain_size),
        );
        let plan = plan_status_sync(NetworkStatusSyncFacts {
            local_pbft_syncing: self.pbft_sync.active,
            local_pbft_synced_period: request.local_pbft_synced_period,
            local_pbft_period: request.local_pbft_period,
            local_pbft_round: request.local_pbft_round,
            peer_pbft_chain_size: request.peer_pbft_chain_size,
            peer_pbft_period: request.peer_pbft_period,
            peer_pbft_round: request.peer_pbft_round,
            peer_dag_synced: request.peer_dag_synced,
            peer_last_status_pbft_chain_size: previous_chain_size,
        });
        NetworkStatusFollowupOutcome {
            request_pbft_sync: plan.request_pbft_sync,
            request_pending_dag_blocks: plan.request_pending_dag_blocks,
            request_next_votes: plan.request_next_votes,
            next_votes_period: plan.next_votes_period,
            next_votes_round: plan.next_votes_round,
            sync_generation: self.pbft_sync.generation,
        }
    }
}
