# Validator rewards

FinalChain records the PBFT author, DAG activity, transaction fees and reward
vote weights for each finalized period. The network configuration sets the
distribution interval. At an interval of one, distribution occurs every
period. At longer intervals, the validator retains each period's statistics
and processes them separately when distribution is due.
[Period processing](../crates/rustaxa-consensus/src/rewards_stats/processing.rs) ·
[Reward votes](GLOSSARY.md#cryptography-and-staking)

## Which activity counts

| Activity | Rule |
| --- | --- |
| DAG blocks before Aspen part one | Credit a block once if it is the first in finalized DAG order to include at least one finalized transaction. |
| DAG blocks from Aspen part one | Credit each finalized DAG block with the lowest difficulty in that period. |
| Transaction fees from Magnolia | Credit the proposer of the first block in finalized DAG order to include the transaction. Account for fees separately from minted rewards. |
| Voting | Use the weights of the reward votes for the preceding PBFT block. |

[Reward statistics](../crates/rustaxa-consensus/src/rewards_stats.rs)

## How the minted reward is divided

With zero vote weight, the entire block reward goes to the DAG pool.
Otherwise, reserve the configured DAG share and maximum PBFT author bonus.
The remaining amount forms the vote pool. Divide each pool in proportion to
the validator's share of credited blocks or vote weight. Round each share
down separately.

For example, [mainnet genesis](../crates/rustaxa-config/assets/genesis/mainnet.json)
sets the DAG share to 50% and the maximum author bonus to 5%. For a reward
of 100 units with votes, a validator with two of five DAG credits and three
of ten vote-weight units earns the following shares before commission.

| Pool | Calculation | Share |
| --- | --- | --- |
| DAG | 50 × 2 / 5 | 20 |
| Votes | 45 × 3 / 10 | 13 |

The author earns the full bonus at maximum weight. Below that maximum,
only weight above the quorum threshold earns a proportional bonus. With a
maximum weight of 10, the threshold is 7. The bonus is zero at 7 and
5 units at 10. An unused bonus does not increase the vote pool.

The [distribution calculation](../crates/rustaxa-consensus/src/final_chain/native_session/rewards/distribution.rs)
uses the supply and yield rules active at distribution and counts only
minted credits toward the minted total.
