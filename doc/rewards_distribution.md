# Validator rewards

FinalChain records the PBFT author, DAG activity, transaction fees, and certificate vote weights for each finalized period. The network configuration determines when it distributes the accumulated rewards. At a frequency of one, each period distributes its own rewards. At a longer interval, the validator retains statistics between distribution boundaries. [Period processing](../rust/crates/rustaxa-consensus/src/rewards_stats/processing.rs)

## Which activity counts

Before Aspen part one, a DAG block earns one credit if it first includes at least one finalized transaction. From Aspen part one, each block at the lowest difficulty among the finalized DAG blocks earns one credit. Fee rewards activate at Magnolia. First inclusion in finalized DAG order determines the fee recipient when a transaction appears in several blocks. [Reward statistics](../rust/crates/rustaxa-consensus/src/rewards_stats.rs)

## How the minted reward is divided

With nonzero vote weight, the configured DAG percentage goes to DAG proposers in proportion to their credited DAG counts. The vote pool is the remainder after reserving the maximum PBFT author bonus. Voters share that pool in proportion to their vote weights. With zero vote weight, the DAG pool receives the full block reward.

For example, the mainnet genesis sets the DAG share to 50% and the maximum author share to 5%. For a block reward of 100 units with votes, the DAG pool receives 50 and the vote pool receives 45. If a validator contributed two of five credited DAG blocks and three of ten vote-weight units, its two shares are 20 and 13 units after integer division. [Genesis parameters](../rust/crates/rustaxa-config/assets/genesis/mainnet.json)

The author gets the full bonus at maximum vote weight. For partial participation, the bonus scales with the weight above the quorum threshold. If the maximum weight is 10, the threshold is 7. At weight 7 the bonus is zero, and at weight 10 it is the full 5 units in this example. The implementation accounts for transaction fees separately from minted tokens and applies the supply and yield rules active at the distribution period. [Distribution calculation](../rust/crates/rustaxa-consensus/src/final_chain/native_session/rewards/distribution.rs)
