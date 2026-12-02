use cosmwasm_schema::cw_serde;
use cosmwasm_std::{Addr, StdResult, Storage, Uint128};
use cw_controllers::Claims;
use cw_hooks::Hooks;
use cw_storage_plus::{Item, SnapshotItem, SnapshotMap, Strategy};
use cw_utils::Duration;

#[cw_serde]
pub struct Config {
    pub token_address: Addr,
    pub unstaking_duration: Option<Duration>,
}

// `"config"` key stores v1 configuration.
pub const CONFIG: Item<Config> = Item::new("config_v2");

pub const STAKED_BALANCES: SnapshotMap<&Addr, Uint128> = SnapshotMap::new(
    "staked_balances",
    "staked_balance__checkpoints",
    "staked_balance__changelog",
    Strategy::EveryBlock,
);

pub const STAKED_TOTAL: SnapshotItem<Uint128> = SnapshotItem::new(
    "total_staked",
    "total_staked__checkpoints",
    "total_staked__changelog",
    Strategy::EveryBlock,
);

/// The maximum number of claims that may be outstanding.
pub const MAX_CLAIMS: u64 = 100;

pub const CLAIMS: Claims = Claims::new("claims");

pub const BALANCE: Item<Uint128> = Item::new("balance");

/// The virtual offset used against share inflation, set from the
/// token's decimals at instantiate and migrate. See
/// `math::virtual_offset_for_decimals`. Kept out of `Config` so the
/// config query response doesn't change.
pub const VIRTUAL_OFFSET: Item<Uint128> = Item::new("virtual_offset");

/// Loads the virtual offset. Contracts that have not been migrated to
/// a version that stores it use an offset of 1.
pub fn load_virtual_offset(storage: &dyn Storage) -> StdResult<Uint128> {
    Ok(VIRTUAL_OFFSET
        .may_load(storage)?
        .unwrap_or_else(Uint128::one))
}

// Hooks to contracts that will receive staking and unstaking messages
pub const HOOKS: Hooks = Hooks::new("hooks");
