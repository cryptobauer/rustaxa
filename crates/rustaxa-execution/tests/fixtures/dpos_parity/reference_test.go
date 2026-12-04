package dpos_tests

import (
	"encoding/json"
	"fmt"
	"math/big"
	"os"
	"path/filepath"
	"testing"

	"github.com/Taraxa-project/taraxa-evm/common"
	"github.com/Taraxa-project/taraxa-evm/core/vm"
	"github.com/Taraxa-project/taraxa-evm/rlp"
	dpos "github.com/Taraxa-project/taraxa-evm/taraxa/state/contracts/dpos/precompiled"
	sol "github.com/Taraxa-project/taraxa-evm/taraxa/state/contracts/dpos/solidity"
	setup "github.com/Taraxa-project/taraxa-evm/taraxa/state/contracts/tests"
	"github.com/Taraxa-project/taraxa-evm/taraxa/state/state_db"
	"github.com/Taraxa-project/taraxa-evm/taraxa/util"
	"github.com/Taraxa-project/taraxa-evm/taraxa/util/keccak256"
	"github.com/btcsuite/btcd/btcec"
)

func TestRustaxaReference(t *testing.T) {
	generateReference(t, os.Getenv("ORACLE_OUTPUT"), false)
}

func TestRustaxaHistorical(t *testing.T) {
	generateReference(t, os.Getenv("RUSTAXA_HISTORICAL_ORACLE_OUTPUT"), true)
}

func generateReference(t *testing.T, dir string, historical bool) {
	t.Helper()
	if dir == "" {
		t.Skip("set an oracle output directory")
	}
	cfg := CopyDefaultChainConfig()
	if historical {
		cfg.Hardforks.MagnoliaHf.BlockNum = 12
		cfg.Hardforks.AspenHf.BlockNumPartOne = 14
		cfg.Hardforks.AspenHf.BlockNumPartTwo = 17
		cfg.Hardforks.FixClaimAllBlockNum = 16
		cfg.Hardforks.FicusHf.BlockNum = 18
		cfg.Hardforks.PhalaenopsisHfBlockNum = 20
		cfg.Hardforks.CornusHf.BlockNum = 22
		cfg.Hardforks.CactiHf.BlockNum = 24

	} else {
		cfg.Hardforks.CornusHf.BlockNum = 0
		cfg.Hardforks.CactiHf.BlockNum = 0
	}
	cfg.DPOS.CommissionChangeDelta = 1000
	key := func(i byte) *btcec.PrivateKey {
		b := make([]byte, 32)
		b[31] = i
		k, _ := btcec.PrivKeyFromBytes(btcec.S256(), b)
		return k
	}
	address := func(i byte) common.Address {
		return common.BytesToAddress(keccak256.Hash(key(i).PubKey().SerializeUncompressed()[1:]).Bytes()[12:])
	}
	cfg.GenesisBalances = make(GenesisBalances)
	for _, i := range []byte{1, 2, 3} {
		cfg.GenesisBalances[address(i)] = DefaultBalance
	}
	_, c := setup.Init_test(dpos.ContractAddress(), sol.TaraxaDposClientMetaData, t, cfg)
	defer c.End()
	root := func() string { return c.Statedb.GetLatestState().GetCommittedDescriptor().StateRoot.Hex() }
	genesis := root()
	calls := []map[string]interface{}{}
	transact := func(sender byte, target *common.Address, value *big.Int, method string, input []byte, expected util.ErrorString) common.Address {
		from := address(sender)
		nonce := uint64(1)
		c.SUT.ReadBlock(uint64(len(calls))).GetAccount(&from, func(account state_db.Account) { nonce = account.Nonce.Uint64() + 1 })
		c.St.BeginBlock(&vm.BlockInfo{})
		// Taraxa normalizes the proof recovery byte in its calldata buffer.
		r := c.St.ExecuteTransaction(&vm.Transaction{From: from, To: target, Value: value,
			Input: append([]byte(nil), input...), Gas: 1000000, GasPrice: big.NewInt(0), Nonce: new(big.Int).SetUint64(nonce)})
		c.St.EndBlock()
		c.St.Commit()
		if r.ExecutionErr != expected || r.ConsensusErr != "" {
			t.Fatalf("%s failed: %+v", method, r)
		}
		logs := []map[string]interface{}{}
		for _, l := range r.Logs {
			topics := []string{}
			for _, v := range l.Topics {
				topics = append(topics, v.Hex())
			}
			logs = append(logs, map[string]interface{}{"address": l.Address.Hex(), "topics": topics, "data": fmt.Sprintf("0x%x", l.Data)})
		}
		var to []byte
		if target != nil {
			to = target.Bytes()
		}
		fields := []interface{}{nonce, uint64(0), uint64(1000000), to, value, input}
		digest := keccak256.Hash(rlp.MustEncodeToBytes(append(fields, uint64(841), uint64(0), uint64(0))))
		sig, e := sign(digest.Bytes(), key(sender).ToECDSA())
		if e != nil {
			t.Fatal(e)
		}
		raw := rlp.MustEncodeToBytes(append(fields, uint64(35+2*841)+uint64(sig[64]-27), new(big.Int).SetBytes(sig[:32]), new(big.Int).SetBytes(sig[32:64])))
		calls = append(calls, map[string]interface{}{
			"period": len(calls) + 1, "method": method,
			"from": from.Hex(), "to": fmt.Sprintf("0x%x", to),
			"value": value.String(), "data": fmt.Sprintf("0x%x", input),
			"nonce": nonce, "gas": 1000000, "price": "0", "raw": fmt.Sprintf("0x%x", raw),
			"root": root(), "result": fmt.Sprintf("0x%x", r.CodeRetval),
			"gasUsed": r.GasUsed, "error": r.ExecutionErr, "logs": logs,
		})
		return r.NewContractAddr
	}
	call := func(sender byte, value *big.Int, method string, input []byte, expected util.ErrorString) {
		transact(sender, dpos.ContractAddress(), value, method, input, expected)

	}
	run := func(expected util.ErrorString, sender byte, value *big.Int, method string, args ...interface{}) {
		call(sender, value, method, c.Pack(method, args...), expected)
	}
	execute := func(sender byte, value *big.Int, method string, args ...interface{}) {
		run("", sender, value, method, args...)
	}
	unit := new(big.Int).Mul(big.NewInt(1000), TaraPrecision)
	mul := func(n int64) *big.Int { return new(big.Int).Mul(unit, big.NewInt(n)) }
	a, b := address(11), address(12)
	z := big.NewInt(0)
	for _, v := range []struct{ s, v byte }{{1, 11}, {2, 12}} {
		val := address(v.v)
		proof, err := sign(keccak256.Hash(val.Bytes()).Bytes(), key(v.v).ToECDSA())
		if err != nil {
			t.Fatal(err)
		}
		execute(v.s, mul(1100), "registerValidator", val, proof, DefaultVrfKey, uint16(100), "reference", "endpoint")
	}
	execute(3, mul(40), "delegate", a)
	if historical {
		legacy := func(sender byte, batch uint32, expected util.ErrorString) {
			data := append(common.FromHex("0x09b72e00"), common.LeftPadBytes(new(big.Int).SetUint64(uint64(batch)).Bytes(), 32)...)
			call(sender, big.NewInt(0), "claimAllRewards(uint32)", data, expected)
		}
		legacy(3, 0, "")
		legacy(3, 1, "")
		call(3, z, "malformed legacy claimAllRewards", common.FromHex("0x09b72e00"), "abi: cannot marshal in to go type: length insufficient 0 require 32")
		execute(3, z, "claimRewards", a)
		execute(3, z, "reDelegate", a, b, mul(10))
		execute(3, z, "undelegate", a, mul(3))
		execute(3, z, "cancelUndelegate", a)
		execute(1, z, "setCommission", a, uint16(120))
		execute(3, z, "getValidator", a)
		legacy(3, 0, "")
		legacy(3, 1, "")
		execute(3, z, "claimAllRewards")
		legacy(3, 0, "no method with id: 0x09b72e00")
		execute(1, z, "claimCommissionRewards", a)
		execute(3, z, "undelegate", a, mul(3))
		call(3, z, "pre-Phalaenopsis escrow", common.FromHex("0x44df8e70"), "no method with id: 0x44df8e70")
		call(3, big.NewInt(1), "Phalaenopsis escrow", common.FromHex("0x44df8e70"), "")
		call(3, z, "pre-Cornus undelegateV2", c.Pack("undelegateV2", b, mul(2)), "Method not supported")
		execute(3, z, "undelegateV2", b, mul(2))
		call(1, big.NewInt(1), "nonpayable claimCommissionRewards", c.Pack("claimCommissionRewards", a), "Method is not payable")
		execute(3, z, "getUndelegationsV2", address(3), uint32(0))
		execute(3, z, "confirmUndelegate", a)
		execute(3, z, "cancelUndelegateV2", b, uint64(1))
		execute(3, z, "claimAllRewards")

	} else {
		execute(1, z, "setValidatorInfo", a, "updated", "new endpoint")
		execute(1, z, "setCommission", a, uint16(120))
		execute(3, z, "reDelegate", a, b, mul(10))
		execute(3, z, "claimRewards", a)
		execute(3, z, "claimAllRewards")
		execute(1, z, "claimCommissionRewards", a)
		execute(3, z, "undelegate", a, mul(3))
		execute(3, z, "undelegateV2", b, mul(2))
		execute(3, z, "getUndelegations", address(3), uint32(0))
		execute(3, z, "getUndelegationsV2", address(3), uint32(0))
		execute(3, z, "getUndelegationV2", address(3), b, uint64(1))
		execute(3, z, "cancelUndelegate", a)
		execute(3, z, "cancelUndelegateV2", b, uint64(1))
		execute(3, z, "undelegate", a, mul(3))
		execute(3, z, "undelegateV2", b, mul(2))
		execute(3, z, "getValidator", a)
		execute(3, z, "getValidators", uint32(0))
		execute(3, z, "getValidatorsFor", address(1), uint32(0))
		execute(3, z, "getTotalDelegation", address(3))
		execute(3, z, "getDelegations", address(3), uint32(0))
		execute(3, z, "isValidatorEligible", a)
		execute(3, z, "getTotalEligibleVotesCount")
		execute(3, z, "getValidatorEligibleVotesCount", a)
		execute(3, z, "confirmUndelegate", a)
		execute(3, z, "confirmUndelegateV2", b, uint64(2))
		run(dpos.ErrNonExistentValidator, 3, mul(1), "delegate", address(13))
		run(dpos.ErrInsufficientDelegation, 3, z, "reDelegate", a, b, mul(1000))
		run(dpos.ErrNonExistentUndelegation, 3, z, "cancelUndelegate", a)
		run(dpos.ErrNonExistentUndelegation, 3, z, "confirmUndelegateV2", b, uint64(2))
		run(dpos.ErrNonExistentUndelegation, 3, z, "getUndelegationV2", address(3), b, uint64(99))
		for _, frame := range []struct {
			name   string
			opcode byte
		}{{"CALLCODE", 0xf2}, {"DELEGATECALL", 0xf4}, {"CALL", 0xf1}} {
			// Copy calldata and forward it to the DPoS contract. Return the success
			// word followed by the complete return data.
			code := []byte{0x36, 0x60, 0, 0x60, 0, 0x37, 0x60, 0, 0x60, 0, 0x36, 0x60, 0}
			switch frame.opcode {
			case 0xf2:
				code = append(code, 0x60, 0)
			case 0xf1:
				code = append(code, 0x34) // forward CALLVALUE
			}
			code = append(code, 0x60, 0xfe, 0x5a, frame.opcode, 0x60, 0, 0x52, 0x3d, 0x60, 0, 0x60, 0x20, 0x3e, 0x3d, 0x60, 0x20, 0x01, 0x60, 0, 0xf3)
			size := byte(len(code))
			init := append([]byte{0x60, size, 0x60, 12, 0x60, 0, 0x39, 0x60, size, 0x60, 0, 0xf3}, code...)
			wrapper := transact(1, nil, z, frame.name+" deployment", init, "")
			if frame.opcode == 0xf1 {
				validator := address(13)
				proof, err := sign(keccak256.Hash(validator.Bytes()).Bytes(), key(13).ToECDSA())
				if err != nil {
					t.Fatal(err)
				}
				data := c.Pack("registerValidator", validator, proof, DefaultVrfKey, uint16(100), "forwarded", "endpoint")
				transact(3, &wrapper, mul(1100), "CALL registerValidator", data, "")
				execute(1, z, "getValidator", validator)
				continue
			}
			transact(1, &wrapper, z, frame.name+" getTotalEligibleVotesCount", c.Pack("getTotalEligibleVotesCount"), "")
			transact(1, &wrapper, z, frame.name+" setValidatorInfo", c.Pack("setValidatorInfo", a, "frame", "endpoint"), "")
		}

	}
	if err := c.Statedb.Snapshot(filepath.Join(dir, "state_db"), 0); err != nil {
		t.Fatal(err)
	}
	raw, err := json.MarshalIndent(map[string]interface{}{"genesis": genesis, "calls": calls, "config": cfg}, "", "  ")
	if err != nil {
		t.Fatal(err)
	}
	if e := os.WriteFile(filepath.Join(dir, "vectors.json"), raw, 0644); e != nil {
		t.Fatal(e)
	}
}
