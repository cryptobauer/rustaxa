// Install this test in taraxa/state/contracts/tests/dpos of taraxa-evm
// 6c7e5338b22d5e596cc2365a88d1f94840e1ee1b. Run from that module.
// ORACLE_OUTPUT=<empty-directory> RUSTAXA_INPUTS=<absolute-path-to-native_session_inputs.json> go test ./taraxa/state/contracts/tests/dpos -run '^TestRustaxaSlashing$' -count=1
// From the Rustaxa checkout, replay the generated snapshot with this command.
// RUSTAXA_DPOS_ORACLE=<ORACLE_OUTPUT> cargo test --locked --release -p rustaxa-execution --features production_integration_test --lib imported_dpos_transactions_match_go_oracle -- --ignored --nocapture
package dpos_tests

import (
	"encoding/hex"
	"encoding/json"
	"fmt"
	"math/big"
	"os"
	"path/filepath"
	"testing"

	"github.com/Taraxa-project/taraxa-evm/common"
	"github.com/Taraxa-project/taraxa-evm/rlp"
	"github.com/Taraxa-project/taraxa-evm/taraxa/state/chain_config"
	slashing "github.com/Taraxa-project/taraxa-evm/taraxa/state/contracts/slashing/precompiled"
	sol "github.com/Taraxa-project/taraxa-evm/taraxa/state/contracts/slashing/solidity"
	setup "github.com/Taraxa-project/taraxa-evm/taraxa/state/contracts/tests"
	"github.com/Taraxa-project/taraxa-evm/taraxa/util"
	"github.com/Taraxa-project/taraxa-evm/taraxa/util/keccak256"
	"github.com/btcsuite/btcd/btcec"
)

func TestRustaxaSlashing(t *testing.T) {
	dir := os.Getenv("ORACLE_OUTPUT")
	if dir == "" {
		t.Skip("Set ORACLE_OUTPUT to generate the slashing fixture")
	}
	raw, err := os.ReadFile(os.Getenv("RUSTAXA_INPUTS"))
	if err != nil {
		t.Fatal(err)
	}
	var inputs struct {
		Periods []struct {
			Transactions []struct{ Name, Input string }
		}
	}
	if err = json.Unmarshal(raw, &inputs); err != nil {
		t.Fatal(err)
	}
	var proof []byte
	for _, p := range inputs.Periods {
		for _, tx := range p.Transactions {
			if tx.Name == "slash_a" {
				proof, err = hex.DecodeString(tx.Input)
				if err != nil {
					t.Fatal(err)
				}
			}
		}
	}
	if len(proof) == 0 {
		t.Fatal("Missing slash_a input")
	}
	private := make([]byte, 32)
	private[31] = 1
	key, _ := btcec.PrivKeyFromBytes(btcec.S256(), private)
	sender := common.BytesToAddress(keccak256.Hash(key.PubKey().SerializeUncompressed()[1:]).Bytes()[12:])
	offender := common.HexToAddress("58da990a8f4a3a6ca7cb6315d68a140105917352")
	cfg := CopyDefaultChainConfig()
	cfg.Hardforks.MagnoliaHf.BlockNum = 2
	cfg.Hardforks.MagnoliaHf.JailTime = 40
	cfg.Hardforks.CactiHf.BlockNum = 5
	cfg.Hardforks.CactiHf.JailTime = 20
	cfg.Hardforks.CornusHf.BlockNum = 0
	cfg.GenesisBalances = GenesisBalances{sender: DefaultBalance}
	for _, validator := range []common.Address{offender, sender} {
		cfg.DPOS.InitialValidators = append(cfg.DPOS.InitialValidators, chain_config.GenesisValidator{
			Address: validator, Owner: sender, VrfKey: DefaultVrfKey,
			Delegations: map[common.Address]*big.Int{sender: DefaultValidatorMaximumStake},
		})
	}
	_, c := setup.Init_test(slashing.ContractAddress(), sol.TaraxaSlashingClientMetaData, t, cfg)
	defer c.End()
	root := func() string { return c.Statedb.GetLatestState().GetCommittedDescriptor().StateRoot.Hex() }
	genesis := root()
	var calls []map[string]interface{}
	execute := func(method string, input []byte, want util.ErrorString) {
		nonce := c.GetNonce(sender).Uint64() + 1
		result := c.ExecuteAndCheck(sender, big.NewInt(0), input, want, "")
		to := *slashing.ContractAddress()
		fields := []interface{}{nonce, uint64(0), uint64(1_000_000), to, big.NewInt(0), input}
		digest := keccak256.Hash(rlp.MustEncodeToBytes(append(fields, uint64(841), uint64(0), uint64(0))))
		sig, e := sign(digest.Bytes(), key.ToECDSA())
		if e != nil {
			t.Fatal(e)
		}
		signed := rlp.MustEncodeToBytes(append(fields, uint64(35+2*841)+uint64(sig[64]-27), new(big.Int).SetBytes(sig[:32]), new(big.Int).SetBytes(sig[32:64])))
		logs := []map[string]interface{}{}
		for _, event := range result.Logs {
			var topics []string
			for _, topic := range event.Topics {
				topics = append(topics, topic.Hex())
			}
			logs = append(logs, map[string]interface{}{"address": event.Address.Hex(), "topics": topics, "data": fmt.Sprintf("0x%x", event.Data)})
		}
		calls = append(calls, map[string]interface{}{"period": c.BlockNumber(), "method": method, "data": fmt.Sprintf("0x%x", input), "from": sender.Hex(), "to": to.Hex(), "gas": 1000000, "raw": fmt.Sprintf("0x%x", signed), "result": fmt.Sprintf("0x%x", result.CodeRetval), "gasUsed": result.GasUsed, "error": result.ExecutionErr, "logs": logs, "root": root()})
	}
	execute("beforeMagnolia", proof, "")
	execute("commitDoubleVotingProof", proof, "")
	execute("getJailBlock", c.Pack("getJailBlock", offender), "")
	execute("getJailedValidators", c.Pack("getJailedValidators"), "")
	execute("existingProof", proof, slashing.ErrExistingDoubleVotingProof)
	execute("getJailBlock", c.Pack("getJailBlock", offender), "")
	execute("getJailedValidators", c.Pack("getJailedValidators"), "")
	vote := func(block byte) []byte {
		record := slashing.Vote{
			BlockHash:         common.Hash{block},
			VrfSortitionBytes: rlp.MustEncodeToBytes(slashing.VrfPbftSortition{Period: 7, Round: 2, Step: 4}),
		}
		sig, err := sign(record.GetHash().Bytes(), key.ToECDSA())
		if err != nil {
			t.Fatal(err)
		}
		sig[64] -= 27
		copy(record.Signature[:], sig)
		return rlp.MustEncodeToBytes(record)
	}
	a, b := vote(1), vote(2)
	execute("cactiProof", c.Pack("commitDoubleVotingProof", a, b), "")
	execute("reversedProof", c.Pack("commitDoubleVotingProof", b, a), slashing.ErrExistingDoubleVotingProof)
	execute("identicalVotes", c.Pack("commitDoubleVotingProof", a, a), slashing.ErrIdenticalVotes)
	execute("getJailBlock", c.Pack("getJailBlock", sender), "")
	execute("getJailedValidators", c.Pack("getJailedValidators"), "")
	execute("shortSelector", []byte{1, 2}, "data too short ( 10ytes) for abi method lookup")
	execute("missingProofOffset", proof[:8], "abi: cannot marshal in to go type: length insufficient 4 require 32")
	execute("proofOffsetPastEnd", proof[:36], "abi: cannot marshal in to go slice: offset 96 would go over slice boundary (len=32)")
	execute("unknownMethod", []byte{0xde, 0xad, 0xbe, 0xef}, "no method with id: 0xdeadbeef")
	if err := c.Statedb.Snapshot(filepath.Join(dir, "state_db"), 0); err != nil {
		t.Fatal(err)
	}
	raw, err = json.MarshalIndent(map[string]interface{}{"genesis": genesis, "config": cfg, "calls": calls}, "", "  ")
	if err != nil {
		t.Fatal(err)
	}
	if err = os.WriteFile(filepath.Join(dir, "vectors.json"), raw, 0644); err != nil {
		t.Fatal(err)
	}
}
