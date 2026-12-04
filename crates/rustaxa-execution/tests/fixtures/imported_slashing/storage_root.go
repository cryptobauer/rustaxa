// From taraxa-evm 6c7e5338b22d5e596cc2365a88d1f94840e1ee1b run
// go run /path/to/storage_root.go /path/to/rustaxa/crates/rustaxa-consensus/tests/fixtures/native_session_inputs.json
// This runs the signed slash_a call on the upstream contract and commits both
// the transaction and cleanup rows with the upstream storage trie writer.
package main

import (
	"encoding/hex"
	"encoding/json"
	"fmt"
	"github.com/Taraxa-project/taraxa-evm/common"
	"github.com/Taraxa-project/taraxa-evm/core/vm"
	"github.com/Taraxa-project/taraxa-evm/params"
	"github.com/Taraxa-project/taraxa-evm/taraxa/state/chain_config"
	c "github.com/Taraxa-project/taraxa-evm/taraxa/state/contracts/slashing/precompiled"
	storage "github.com/Taraxa-project/taraxa-evm/taraxa/state/contracts/storage"
	"github.com/Taraxa-project/taraxa-evm/taraxa/state/state_db"
	"github.com/Taraxa-project/taraxa-evm/taraxa/trie"
	"github.com/Taraxa-project/taraxa-evm/taraxa/util/keccak256"
	"math/big"
	"os"
)

type live struct {
	slots map[common.Hash][]byte
	nonce big.Int
}

func (l *live) GetAccountStorage(a *common.Address, k *common.Hash, cb func([]byte)) {
	if b, ok := l.slots[*k]; ok {
		cb(b)
	}
}
func (l *live) Put(a *common.Address, k *common.Hash, b []byte) {
	l.slots[*k] = common.CopyBytes(b)
	fmt.Printf("row %x %x\n", k[:], b)
}
func (l *live) GetNonce(*common.Address) *big.Int         { return &l.nonce }
func (l *live) IncrementNonce(*common.Address)            { l.nonce.Add(&l.nonce, big.NewInt(1)) }
func (l *live) AddBalance(*common.Address, *big.Int)      {}
func (l *live) SubBalance(*common.Address, *big.Int) bool { return true }
func (l *live) IsValidator(a *common.Address) bool {
	return *a == common.HexToAddress("58da990a8f4a3a6ca7cb6315d68a140105917352")
}

type events struct{ vm.State }

func (events) AddLog(l vm.LogRecord) { fmt.Printf("log %x %v %x\n", l.Address[:], l.Topics, l.Data) }

type db struct{ trie.IO }

func (db) PutNode(*common.Hash, []byte)  {}
func (db) PutValue(*common.Hash, []byte) {}
func root(slots map[common.Hash][]byte) {
	t := new(trie.Writer).Init(state_db.AccountTrieSchema{}, nil, trie.WriterOpts{})
	for k, v := range slots {
		t.Put(db{}, keccak256.Hash(k[:]), state_db.NewAccStorageTrieValue(v))
	}
	fmt.Printf("storage_root %x\n", t.Commit(db{})[:])
}
func main() {
	b, err := os.ReadFile(os.Args[1])
	if err != nil {
		panic(err)
	}
	var in struct {
		Periods []struct {
			Transactions []struct{ Name, Input string }
		}
	}
	if err = json.Unmarshal(b, &in); err != nil {
		panic(err)
	}
	var input []byte
	for _, p := range in.Periods {
		for _, t := range p.Transactions {
			if t.Name == "slash_a" {
				input, err = hex.DecodeString(t.Input)
				if err != nil {
					panic(err)
				}
			}
		}
	}
	current := &live{slots: make(map[common.Hash][]byte)}
	prior := &live{slots: make(map[common.Hash][]byte)}
	cfg := chain_config.ChainConfig{}
	evm := new(vm.EVM).Init(nil, events{}, vm.Opts{}, params.ChainConfig{}, vm.Config{})
	evm.SetBlock(&vm.Block{Number: 10}, vm.Rules{IsMagnolia: true})
	r := new(c.Reader).Init(&cfg, 9, prior, func(uint64) storage.StorageReader { return prior })
	contract := new(c.Contract).Init(cfg, current, *r, evm)
	call := vm.CallFrame{Input: input}
	fmt.Println("gas", contract.RequiredGas(call, evm))
	_, err = contract.Run(call, evm)
	if err != nil {
		panic(err)
	}
	root(current.slots)
	fmt.Println("nonce", current.nonce.String())
	// A reverted first-use frame removes the ordinary account. The Go
	// contract object keeps the proof marker in its cache until CommitCall.
	committed := current.slots
	current.slots = make(map[common.Hash][]byte)
	_, err = contract.Run(call, evm)
	fmt.Println("duplicate with no journal row", err)
	if err != c.ErrExistingDoubleVotingProof {
		panic("missing cached proof")
	}
	current.slots = committed
	contract.CleanupJailedValidators(10)
	root(current.slots)
}
