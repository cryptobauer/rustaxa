"""Validate and compare version 1 storage conformance transcripts.

Both runners calculate their own values. Record order has no effect on comparison.
"""

import argparse
import json
import sys
from pathlib import Path


EXPECTED_V1_KEYS = {
    "dag_blocks_at_level_span_count",
    "dag_counters_nonzero",
    "dag_last_level",
    "dag_level_1_count",
    "dag_missing_block",
    "dag_missing_period",
    "dag_period_lookup_found",
    "dag_period_lookup_period",
    "dag_period_lookup_position",
    "dag_removed_batch_hash",
    "dag_saved_batch",
    "dag_saved_primary",
    "final_chain_block_len",
    "final_chain_blooms_len",
    "final_chain_hash_len",
    "final_chain_meta_len",
    "final_chain_number_by_hash",
    "final_chain_receipt_len",
    "final_chain_receipts_by_period_count",
    "genesis_present_before",
    "pbft_block_in_db_found",
    "pbft_block_in_db_missing",
    "pbft_head_after_save_len",
    "pbft_head_missing_len",
    "pbft_mgr_field_default_round",
    "pbft_mgr_field_round_after_save",
    "pbft_mgr_status_default_executed_block",
    "pbft_mgr_status_next_voted_soft_after_save",
    "pbft_period_lookup_found",
    "pbft_period_lookup_missing",
    "pbft_period_lookup_value",
    "period_data_raw_len",
    "period_lambda_closest_after_save",
    "period_lambda_exact_after_save",
    "period_lambda_missing",
    "period_system_hashes_count",
    "proposal_period_level_100_after_save",
    "proposal_period_missing",
    "rounds_count_dynamic_lambda_after_save",
    "rounds_count_dynamic_lambda_default",
    "status_default_executed_blk",
    "status_trx_count_after_save",
    "system_tx_lookup_nonempty",
    "tx_finalized_vector",
    "tx_hash_1_finalized_after",
    "tx_hash_1_finalized_before",
    "tx_hash_1_in_db",
    "tx_hash_1_location_present",
    "tx_hash_1_lookup_nonempty",
    "tx_hash_2_removed",
    "tx_nonfinalized_count",
    "tx_period_map_size",
}


def unique_object(fields: list[tuple[str, object]]) -> dict[str, object]:
    """Reject duplicate fields in a JSON object."""
    result = {}
    for key, value in fields:
        if key in result:
            raise ValueError(f"duplicate JSON field {key!r}")
        result[key] = value
    return result


def load_transcript(path: Path) -> dict[str, str]:
    """Read the complete version 1 observation set as a key-to-value map."""
    data = json.loads(path.read_text(encoding="utf-8"), object_pairs_hook=unique_object)
    if not isinstance(data, dict) or type(data.get("version")) is not int or data["version"] != 1:
        raise ValueError("expected transcript version 1")
    entries = data.get("entries")
    if not isinstance(entries, list):
        raise ValueError("expected an entries array")

    values = {}
    for index, entry in enumerate(entries, start=1):
        if (
            not isinstance(entry, dict)
            or set(entry) != {"key", "value"}
            or not isinstance(entry["key"], str)
            or not isinstance(entry["value"], str)
        ):
            raise ValueError(f"entry {index} must have a string key and value")
        key, value = entry["key"], entry["value"]
        if key not in EXPECTED_V1_KEYS:
            raise ValueError(f"unexpected observation key {key!r}")
        if key in values:
            raise ValueError(f"duplicate observation key {key!r}")
        values[key] = value

    missing = EXPECTED_V1_KEYS - values.keys()
    if missing:
        raise ValueError(f"missing observation keys {', '.join(sorted(missing))}")
    return values


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("cpp", type=Path)
    parser.add_argument("rust", type=Path)
    args = parser.parse_args()

    transcripts = []
    for path in (args.cpp, args.rust):
        try:
            transcripts.append(load_transcript(path))
        except (OSError, ValueError) as error:
            print(f"Invalid storage conformance transcript {path}. {error}", file=sys.stderr)
            return 1

    cpp, rust = transcripts
    if cpp != rust:
        print("Storage conformance mismatch detected.", file=sys.stderr)
        for key in sorted(EXPECTED_V1_KEYS):
            if cpp[key] != rust[key]:
                print(f"- {key}\n  C++ {cpp[key]!r}\n  Rust {rust[key]!r}", file=sys.stderr)
        return 1

    print("Storage conformance transcripts match.")
    return 0


if __name__ == "__main__":
    sys.exit(main())
