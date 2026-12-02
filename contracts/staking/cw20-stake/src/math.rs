use std::{convert::TryInto, ops::Div};

use cosmwasm_std::{Uint128, Uint256};

/// The number of virtual shares and virtual tokens added to the pool
/// when converting between tokens and shares once something is staked.
///
/// This is the ERC-4626 "virtual shares and assets" defence against
/// first-depositor share inflation. Without it, an attacker holding
/// the only share of a nearly empty pool can donate tokens with
/// `Fund` so that later deposits round down to zero (or very few)
/// shares, then redeem those deposits with their own share. With the
/// offset, the virtual share owns part of every donation, so the
/// attacker loses at least as much to the virtual share as rounding
/// can take from a victim, and the attack is unprofitable. victims can
/// still lose up to about one inflated share's price to rounding, so
/// the attack remains possible as griefing, but not as theft.
///
/// The virtual share's value must never be withdrawable, or the
/// attacker could recover it. When the last staker unstakes,
/// `execute_unstake` resets BALANCE to zero, leaving that value locked
/// in the contract and out of the next staker's reach.
///
/// Shares and tokens use the same offset so a pool without rewards
/// still mints shares 1:1 with tokens. Because it is applied in the
/// maths rather than stored, contracts that already hold large
/// balances get the defence on migration with no state changes, and
/// their share price moves by at most a rounding-sized amount.
pub(crate) const VIRTUAL_OFFSET: u128 = 1;

/// Computes the amount to add to an address' staked balance when
/// staking.
///
/// When something is staked this is
/// `floor(sent * (staked_total + VIRTUAL_OFFSET) / (balance + VIRTUAL_OFFSET))`.
/// The result may be zero, in which case the caller must reject the
/// stake.
///
/// # Arguments
///
/// * `staked_total` - The number of tokens that have been staked.
/// * `balance` - The number of tokens the contract has (staked_total + rewards).
/// * `sent` - The number of tokens the user has sent to be staked.
pub(crate) fn amount_to_stake(staked_total: Uint128, balance: Uint128, sent: Uint128) -> Uint128 {
    if staked_total.is_zero() {
        // nothing is staked, so mint shares 1:1. `Fund` is rejected
        // while nothing is staked, and unstaking the last share resets
        // BALANCE to zero, so balance is zero here unless the pool was
        // funded while empty before those checks existed. in that case
        // the first staker of `x` into a balance of `B` can claim
        // floor(x * (B + x + 1) / (x + 1)) on exit, not all of it: the
        // virtual share owns part of `B` (half of it when x = 1), and
        // that part is locked when the pool empties again.
        sent
    } else {
        let offset = Uint256::from(VIRTUAL_OFFSET);
        (sent.full_mul(staked_total) + Uint256::from(sent) * offset)
            .div(Uint256::from(balance) + offset)
            .try_into()
            .unwrap()
        // no 256 bit overflow: sent, staked_total and balance are each
        // at most 2^128 - 1, so sent * (staked_total + offset) <=
        // (2^128 - 1) * 2^128 < 2^256 and balance + offset <= 2^128.
        //
        // balance := staked_total + rewards
        // => balance >= staked_total
        // => (staked_total + offset) / (balance + offset) <= 1
        // => sent * (staked_total + offset) / (balance + offset) <= sent
        // => we can safely unwrap here as sent fits into a u128 by construction.
    }
}

/// Computes the number of tokens to return to an address when
/// claiming.
///
/// This is `floor(ask * (balance + VIRTUAL_OFFSET) / (staked_total + VIRTUAL_OFFSET))`.
///
/// # Arguments
///
/// * `staked_total` - The number of tokens that have been staked.
/// * `balance` - The number of tokens the contract has (staked_total + rewards).
/// * `ask` - The number of tokens being claimed.
///
/// # Invariants
///
/// These must be checked by the caller. If checked, this function is
/// guarenteed not to panic.
///
/// 1. ask <= staked_total
///
/// For information on the panic conditions for math, see:
/// <https://rust-lang.github.io/rfcs/0560-integer-overflow.html>
pub(crate) fn amount_to_claim(staked_total: Uint128, balance: Uint128, ask: Uint128) -> Uint128 {
    // we know that:
    //
    // 1. staked_total + offset >= 1, so we never divide by zero
    // 2. balance + offset <= 2^128, as balance < 2^128 and offset is 1
    // 3. ask <= staked_total (invariant one)
    // 4. 3 => ask / (staked_total + offset) < 1
    // 5. 2 + 4 => ask * (balance + offset) / (staked_total + offset) < 2^128
    //
    // which proves that the result fits into a 128 bit integer. the
    // intermediate ask * (balance + offset) <= (2^128 - 1) * 2^128
    // fits into 256 bits.
    //
    // additionally, as balance := staked_total + rewards >=
    // staked_total, (balance + offset) / (staked_total + offset) <=
    // balance / staked_total, so the result is never more than
    // `balance` and the caller can subtract it from the balance.
    let offset = Uint256::from(VIRTUAL_OFFSET);
    (Uint256::from(ask) * (Uint256::from(balance) + offset))
        .div(Uint256::from(staked_total) + offset)
        .try_into()
        .unwrap()
}

/// The smallest share of a stake's value, in percent, that the
/// minted shares must be worth right after staking.
///
/// The virtual offset makes a single inflation attack against one
/// victim unprofitable, but while the share price is inflated every
/// stake still rounds down by up to one share's price, and that loss
/// goes to the existing shares. An attacker holding the only share can
/// collect it from many victims in a row and come out ahead. Rejecting
/// any stake that would lose more than 1% to rounding bounds what each
/// victim can lose, and keeps the attack unprofitable.
///
/// In a pool without rewards (or a new pool) shares are worth exactly
/// what was staked, so this never triggers. In a pool with rewards it
/// rejects stakes smaller than about 100 share prices, which only
/// matters for tokens with almost no decimals.
pub(crate) const MIN_STAKE_VALUE_PERCENT: u128 = 99;

/// Returns whether `shares` minted for `sent` tokens are worth at least
/// `MIN_STAKE_VALUE_PERCENT` of `sent` once the stake is applied.
///
/// # Arguments
///
/// * `staked_total` - The number of shares staked before this stake.
/// * `new_balance` - The contract's balance including `sent`.
/// * `sent` - The number of tokens being staked.
/// * `shares` - The shares minted for `sent`, from `amount_to_stake`.
///
/// This can not panic or overflow. `shares <= sent` and
/// `staked_total <= balance`, so the post-stake share total is at most
/// `new_balance` and fits in a u128. The new shares are part of that
/// total, so `amount_to_claim`'s invariant holds, and the products are
/// compared in 256 bits.
pub(crate) fn stake_keeps_value(
    staked_total: Uint128,
    new_balance: Uint128,
    sent: Uint128,
    shares: Uint128,
) -> bool {
    let value = amount_to_claim(staked_total + shares, new_balance, shares);
    value.full_mul(100u128) >= sent.full_mul(MIN_STAKE_VALUE_PERCENT)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_amount_to_stake_no_overflow() {
        let sent = Uint128::new(2);
        let balance = Uint128::MAX - sent;

        let overflows_naively = sent.checked_mul(balance).is_err();
        assert!(overflows_naively);

        // will panic and fail the test if we've done this wrong.
        amount_to_stake(balance, balance, sent);
    }

    #[test]
    fn test_amount_to_stake_with_zeros() {
        let sent = Uint128::new(42);
        let balance = Uint128::zero();
        let amount = amount_to_stake(balance, balance, sent);
        assert_eq!(amount, sent);
    }

    #[test]
    fn test_amount_to_claim_no_overflow() {
        let ask = Uint128::new(2);
        let balance = Uint128::MAX - ask;

        let overflows_naively = ask.checked_mul(balance).is_err();
        assert!(overflows_naively);

        amount_to_claim(balance, balance, ask);
    }

    // check that our invariants are indeed invariants.

    #[test]
    fn test_amount_to_claim_max_values() {
        // ask == staked_total == balance == u128::MAX returns everything.
        let max = Uint128::MAX;
        assert_eq!(amount_to_claim(max, max, max), max);
        // a full claim with huge rewards does not overflow. the single
        // virtual share owns half of the pool here, so the claim is
        // floor((2^128 - 1 + 1) / 2) = 2^127.
        assert_eq!(
            amount_to_claim(Uint128::new(1), max, Uint128::new(1)),
            Uint128::new(1u128 << 127)
        );
    }

    #[test]
    fn test_amount_to_claim_nothing_staked() {
        // the virtual offset means this no longer divides by zero.
        // callers still reject unstaking when nothing is staked.
        let zero = Uint128::zero();
        assert_eq!(amount_to_claim(zero, zero, zero), zero);
        assert_eq!(amount_to_claim(zero, Uint128::new(10), zero), zero);
    }

    #[test]
    #[should_panic(expected = "ConversionOverflowError")]
    fn test_amount_to_claim_invariant_one() {
        // Could end up in a situation like this if there are a lot of
        // rewards, but very few staked tokens, and the caller does not
        // check that ask <= staked_total.
        let ask = Uint128::new(2);
        let balance = Uint128::MAX;
        let staked_total = Uint128::new(1);

        amount_to_claim(staked_total, balance, ask);
    }

    #[test]
    fn test_round_trip_without_rewards_is_one_to_one() {
        for (staked_total, sent) in [(1u128, 1u128), (100, 100), (100, 7), (1_000_000, 123_456)] {
            let staked_total = Uint128::new(staked_total);
            let sent = Uint128::new(sent);
            // balance == staked_total when there are no rewards.
            let shares = amount_to_stake(staked_total, staked_total, sent);
            assert_eq!(shares, sent);
            let new_total = staked_total + shares;
            assert_eq!(amount_to_claim(new_total, new_total, shares), sent);
        }
    }

    #[test]
    fn test_amount_to_stake_with_rewards() {
        // 100 staked, 100 rewards: 100 tokens buy
        // floor(100 * 101 / 201) = 50 shares, as before the offset.
        let shares = amount_to_stake(Uint128::new(100), Uint128::new(200), Uint128::new(100));
        assert_eq!(shares, Uint128::new(50));
        // and those shares redeem floor(50 * 301 / 151) = 99 tokens.
        let claimed = amount_to_claim(Uint128::new(150), Uint128::new(300), shares);
        assert_eq!(claimed, Uint128::new(99));
    }

    #[test]
    fn test_inflation_attack_zero_shares() {
        // attacker stakes 1 and donates S. without the offset any
        // deposit D <= S minted 0 shares. with it, D = S mints a share
        // and smaller deposits mint 0, which the caller rejects.
        let s = 1_000_000u128;
        let staked_total = Uint128::new(1);
        let balance = Uint128::new(s + 1);
        assert_eq!(
            amount_to_stake(staked_total, balance, Uint128::new(s)),
            Uint128::new(1)
        );
        assert_eq!(
            amount_to_stake(staked_total, balance, Uint128::new(s / 2)),
            Uint128::zero()
        );
    }

    #[test]
    fn test_inflation_attack_rounding() {
        // D = 1.9S minted floor(1.9S / (S + 1)) = 1 share without the
        // offset, so the attacker's share redeemed ~1.45S after
        // depositing S + 1. with the offset the victim gets 3 shares
        // and the attacker's share redeems less than the attacker put in.
        let s = 1_000_000u128;
        let d = s * 19 / 10;
        let shares = amount_to_stake(Uint128::new(1), Uint128::new(s + 1), Uint128::new(d));
        assert_eq!(shares, Uint128::new(3));

        let staked_total = Uint128::new(1) + shares;
        let balance = Uint128::new(s + 1 + d);
        let attacker_claim = amount_to_claim(staked_total, balance, Uint128::new(1));
        assert!(attacker_claim < Uint128::new(s + 1));
        // the victim keeps most of their deposit.
        let victim_claim = amount_to_claim(staked_total, balance, shares);
        assert!(victim_claim > Uint128::new(d / 2));
        assert!(attacker_claim + victim_claim <= balance);
    }

    #[test]
    fn test_virtual_share_holds_half_of_lone_donation() {
        // a lone staker of 1 who donates S can only claim about half
        // of it. the rest belongs to the virtual share, and is locked
        // when the pool empties (see `execute_unstake`).
        let s = 1_000_000u128;
        let claim = amount_to_claim(Uint128::new(1), Uint128::new(s + 1), Uint128::new(1));
        assert_eq!(claim, Uint128::new((s + 2) / 2));
    }

    #[test]
    fn test_first_staker_into_pre_funded_empty_pool() {
        // a pool funded while empty (only possible before `Fund` was
        // rejected for empty pools) holds B = 100 with nothing staked.
        // the first staker is minted 1:1, but the virtual share owns
        // part of B, so on exit they claim
        // floor(x * (B + x + 1) / (x + 1)) rather than B + x.
        let b = Uint128::new(100);
        let x = Uint128::new(1);
        assert_eq!(amount_to_stake(Uint128::zero(), b, x), x);
        // floor(1 * 102 / 2) = 51
        assert_eq!(amount_to_claim(x, b + x, x), Uint128::new(51));

        let x = Uint128::new(100);
        assert_eq!(amount_to_stake(Uint128::zero(), b, x), x);
        // floor(100 * 201 / 101) = 199
        assert_eq!(amount_to_claim(x, b + x, x), Uint128::new(199));
    }

    #[test]
    fn test_stake_keeps_value_without_rewards() {
        // a new pool, and a pool without rewards, always keep 100%.
        let sent = Uint128::new(7);
        assert!(stake_keeps_value(Uint128::zero(), sent, sent, sent));
        let total = Uint128::new(1_000);
        let shares = amount_to_stake(total, total, sent);
        assert!(stake_keeps_value(total, total + sent, sent, shares));
        // the largest values do not overflow.
        let half = Uint128::new(u128::MAX / 2);
        assert!(stake_keeps_value(half, half + half, half, half));
    }

    #[test]
    fn test_stake_keeps_value_with_rewards() {
        // 100 staked, 100 rewards (share price about 2).
        let total = Uint128::new(100);
        let balance = Uint128::new(200);
        // 100 tokens mint 50 shares worth floor(50 * 301 / 151) = 99:
        // exactly 99%, so it is accepted.
        let sent = Uint128::new(100);
        let shares = amount_to_stake(total, balance, sent);
        assert_eq!(shares, Uint128::new(50));
        assert!(stake_keeps_value(total, balance + sent, sent, shares));
        // 3 tokens mint 1 share worth floor(1 * 204 / 102) = 2: a 33%
        // loss, so it is rejected.
        let sent = Uint128::new(3);
        let shares = amount_to_stake(total, balance, sent);
        assert_eq!(shares, Uint128::new(1));
        assert!(!stake_keeps_value(total, balance + sent, sent, shares));
    }

    #[test]
    fn test_stake_keeps_value_inflated_pool() {
        // attacker stakes 1 and funds S. a victim deposit of S + 1
        // mints 1 share worth about 2/3 of it, and is rejected.
        let s = 1_000_000u128;
        let total = Uint128::new(1);
        let balance = Uint128::new(s + 1);
        let sent = Uint128::new(s + 1);
        let shares = amount_to_stake(total, balance, sent);
        assert_eq!(shares, Uint128::new(1));
        assert!(!stake_keeps_value(total, balance + sent, sent, shares));
    }
}
