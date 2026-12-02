# CW20 Stake

[![cw20-stake on crates.io](https://img.shields.io/crates/v/cw20-stake.svg?logo=rust)](https://crates.io/crates/cw20-stake)
[![docs.rs](https://img.shields.io/docsrs/cw20-stake?logo=docsdotrs)](https://docs.rs/cw20-stake/latest/cw20_stake/)

This is a basic implementation of a cw20 staking contract. Staked
tokens can be unbonded with a configurable unbonding period. Staked
balances can be queried at any arbitrary height by external contracts.

## Migrating

Use `from_v1 {}` for a v1 contract and `from_compatible {}` for a v2 or
later contract. Both paths also:

- store the virtual share offset used against share inflation, read
  from the token's decimals.
- return a reward balance left in an empty pool. earlier versions
  accepted `fund` while nothing was staked, so a pool could hold a
  reward balance with no shares, and the first staker would collect
  all of it. if nothing is staked and the pool's reward balance is
  above zero, the migration sends that balance to the contract's
  owner (the DAO, for staking contracts created by
  `dao-voting-cw20-staked`) and resets it to zero. the response
  records `unstaked_balance_returned` (the amount) and
  `unstaked_balance_recipient` (the owner). if the contract has no
  owner the balance is left in place and recorded as
  `unstaked_balance_kept`.
- start the total staked and reward balance at zero if they were
  never written. v1 only wrote them on first use, and without them a
  v1 pool that nobody had staked into could not be staked into after
  migrating.

pools with anything staked keep their balance. tokens owed to pending
claims are never part of the reward balance, so they stay in the
contract and remain claimable.
