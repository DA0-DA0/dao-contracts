# Pre-Propose Base

This provides a base package that may be used to implement [pre-propose
modules](https://github.com/DA0-DA0/dao-contracts/wiki/DAO-DAO-Contracts-Design#pre-propose-modules).
It is modeled after the
[cw721-base](https://github.com/CosmWasm/cw-nfts/tree/27ffdc6c24c2d173be6c677d04bec1420191184d/contracts/cw721-base)
contract for implementing NFT contracts.

See the [pre-propose-single](../../contracts/pre-propose/dao-pre-propose-single)
contract for an example of using this package to implement a proposal
module with deposits.

Our wiki has more info on [pre-propose module design](https://github.com/DA0-DA0/dao-contracts/wiki/Pre-propose-module-design).

## Migration

The base `MigrateMsg` supports two upgrade paths:

- `from_under_v250` migrates a v2.4.x contract to the current state layout and
  can set a new submission policy.
- `from_compatible` upgrades a contract from v2.5.0 or later within the same
  major version. The base state is kept as is and the contract version is
  updated. Downgrades, other major versions and versions before v2.5.0 are
  refused. Contracts whose own state changed since v2.5.0 migrate it too:
  `dao-pre-propose-approval-single` adds the `approver` field to proposals
  stored before v2.6.0.
