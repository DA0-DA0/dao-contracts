use std::convert::TryInto;

use cosmwasm_std::{Uint128, Uint512};

/// The largest number of token decimals the virtual offset scales
/// with. The offset is `10^min(decimals, MAX_VIRTUAL_OFFSET_DECIMALS)`.
pub(crate) const MAX_VIRTUAL_OFFSET_DECIMALS: u8 = 6;

/// Returns the virtual offset for a token with `decimals` decimals:
/// `10^min(decimals, 6)`. A 0-decimal token gets 1, and tokens with 6
/// or more decimals get 10^6.
///
/// The offset is the number of virtual shares and virtual tokens added
/// to the pool when converting between tokens and shares once
/// something is staked. This is the ERC-4626 "virtual shares and
/// assets" defence against first-depositor share inflation. Without
/// it, an attacker holding the only share of a nearly empty pool can
/// donate tokens with `Fund` so that later deposits round down to zero
/// (or very few) shares, then redeem those deposits with their own
/// share. With the offset, the virtual shares own part of every
/// donation: pushing the share price to `p` costs the attacker about
/// `p * offset` tokens, which the virtual shares keep. That is far more
/// than rounding can take from victims, so the attack loses money,
/// even across many victims.
///
/// The virtual shares' value must never be withdrawable, or the
/// attacker could recover it. When the last staker unstakes,
/// `execute_unstake` resets BALANCE to zero, leaving that value locked
/// in the contract and out of the next staker's reach.
///
/// Shares and tokens use the same offset, so a pool without rewards
/// still mints shares 1:1 with tokens and voting power is unchanged.
/// In a pool with rewards, the virtual shares keep about
/// `offset / (staked_total + offset)` of each reward, which is
/// negligible once a pool holds more than a few whole tokens. The
/// offset scales with decimals so that one whole token is always worth
/// at least as much as the virtual shares, and 0 or low-decimal tokens
/// don't lose a large cut of their rewards to them.
pub(crate) fn virtual_offset_for_decimals(decimals: u8) -> Uint128 {
    Uint128::new(10u128.pow(decimals.min(MAX_VIRTUAL_OFFSET_DECIMALS) as u32))
}

/// Computes the amount to add to an address' staked balance when
/// staking.
///
/// When something is staked this is
/// `floor(sent * (staked_total + offset) / (balance + offset))`. The
/// result may be zero, in which case the caller must reject the stake.
///
/// # Arguments
///
/// * `staked_total` - The number of tokens that have been staked.
/// * `balance` - The number of tokens the contract has (staked_total + rewards).
/// * `sent` - The number of tokens the user has sent to be staked.
/// * `offset` - The virtual offset (see `virtual_offset_for_decimals`).
pub(crate) fn amount_to_stake(
    staked_total: Uint128,
    balance: Uint128,
    sent: Uint128,
    offset: Uint128,
) -> Uint128 {
    if staked_total.is_zero() {
        // nothing is staked, so mint shares 1:1. `Fund` is rejected
        // while nothing is staked, and unstaking the last share resets
        // BALANCE to zero, so balance is zero here unless the pool was
        // funded while empty before those checks existed. in that case
        // the first staker of `x` into a balance of `B` can claim
        // floor(x * (B + x + offset) / (x + offset)) on exit, not all
        // of it: the virtual shares own part of `B`, and that part is
        // locked when the pool empties again.
        sent
    } else {
        let offset = Uint512::from(offset);
        ((Uint512::from(sent) * (Uint512::from(staked_total) + offset))
            / (Uint512::from(balance) + offset))
            .try_into()
            .unwrap()
        // no overflow: sent, staked_total, balance and offset are each
        // below 2^128, so the product is below 2^128 * 2^129 = 2^257,
        // which fits in 512 bits. the divisor is at least offset >= 1.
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
/// This is `floor(ask * (balance + offset) / (staked_total + offset))`.
///
/// # Arguments
///
/// * `staked_total` - The number of tokens that have been staked.
/// * `balance` - The number of tokens the contract has (staked_total + rewards).
/// * `ask` - The number of tokens being claimed.
/// * `offset` - The virtual offset (see `virtual_offset_for_decimals`).
///
/// # Invariants
///
/// These must be checked by the caller. If checked, this function is
/// guarenteed not to panic.
///
/// 1. ask <= staked_total
/// 2. offset >= 1
///
/// For information on the panic conditions for math, see:
/// <https://rust-lang.github.io/rfcs/0560-integer-overflow.html>
pub(crate) fn amount_to_claim(
    staked_total: Uint128,
    balance: Uint128,
    ask: Uint128,
    offset: Uint128,
) -> Uint128 {
    // we know that:
    //
    // 1. staked_total + offset >= 1 (invariant two), so we never
    //    divide by zero
    // 2. ask <= staked_total (invariant one)
    // 3. 2 => ask / (staked_total + offset) < 1
    // 4. 3 => ask * (balance + offset) / (staked_total + offset) <
    //    balance + offset
    //
    // the intermediate ask * (balance + offset) < 2^128 * 2^129 fits
    // into 512 bits, so the multiplication can not overflow.
    //
    // as balance := staked_total + rewards >= staked_total, and
    // claim <= ask * (balance + offset) / (staked_total + offset),
    // after the claim balance - claim >= staked_total - ask still
    // holds (this rearranges to (balance - staked_total) *
    // (staked_total + offset - ask) >= 0). so the result is never more
    // than `balance`, fits into a u128, and the caller can subtract it
    // from the balance.
    let offset = Uint512::from(offset);
    ((Uint512::from(ask) * (Uint512::from(balance) + offset))
        / (Uint512::from(staked_total) + offset))
        .try_into()
        .unwrap()
}

#[cfg(test)]
mod tests {
    use super::*;

    const ONE: Uint128 = Uint128::new(1);
    /// The offset for tokens with 6 or more decimals.
    const MAX_OFFSET: Uint128 = Uint128::new(1_000_000);

    #[test]
    fn test_virtual_offset_for_decimals() {
        assert_eq!(virtual_offset_for_decimals(0), Uint128::new(1));
        assert_eq!(virtual_offset_for_decimals(2), Uint128::new(100));
        assert_eq!(virtual_offset_for_decimals(6), MAX_OFFSET);
        assert_eq!(virtual_offset_for_decimals(18), MAX_OFFSET);
        assert_eq!(virtual_offset_for_decimals(u8::MAX), MAX_OFFSET);
    }

    #[test]
    fn test_amount_to_stake_no_overflow() {
        let sent = Uint128::new(2);
        let balance = Uint128::MAX - sent;

        let overflows_naively = sent.checked_mul(balance).is_err();
        assert!(overflows_naively);

        for offset in [ONE, MAX_OFFSET] {
            // will panic and fail the test if we've done this wrong.
            assert_eq!(amount_to_stake(balance, balance, sent, offset), sent);
            // the largest values with the largest offset.
            let max = Uint128::MAX;
            assert_eq!(amount_to_stake(max, max, max, offset), max);
        }
    }

    #[test]
    fn test_amount_to_stake_with_zeros() {
        let sent = Uint128::new(42);
        let balance = Uint128::zero();
        for offset in [ONE, MAX_OFFSET] {
            let amount = amount_to_stake(balance, balance, sent, offset);
            assert_eq!(amount, sent);
        }
    }

    #[test]
    fn test_amount_to_claim_no_overflow() {
        let ask = Uint128::new(2);
        let balance = Uint128::MAX - ask;

        let overflows_naively = ask.checked_mul(balance).is_err();
        assert!(overflows_naively);

        for offset in [ONE, MAX_OFFSET] {
            assert_eq!(amount_to_claim(balance, balance, ask, offset), ask);
        }
    }

    #[test]
    fn test_amount_to_claim_max_values() {
        let max = Uint128::MAX;
        for offset in [ONE, MAX_OFFSET] {
            // ask == staked_total == balance == u128::MAX returns
            // everything. with offset 10^6, ask * (balance + offset)
            // is above 2^256, which needs the 512 bit intermediate.
            assert_eq!(amount_to_claim(max, max, max, offset), max);
        }
        // a full claim with huge rewards does not overflow. the single
        // virtual share owns half of the pool here, so the claim is
        // floor((2^128 - 1 + 1) / 2) = 2^127.
        assert_eq!(
            amount_to_claim(ONE, max, ONE, ONE),
            Uint128::new(1u128 << 127)
        );
        // with 10^6 virtual shares, one real share owns 1 / (10^6 + 1)
        // of the pool: floor((2^128 - 1 + 10^6) / (10^6 + 1)).
        let expected =
            (Uint512::from(max) + Uint512::from(MAX_OFFSET)) / Uint512::from(MAX_OFFSET + ONE);
        assert_eq!(
            Uint512::from(amount_to_claim(ONE, max, ONE, MAX_OFFSET)),
            expected
        );
    }

    #[test]
    fn test_amount_to_claim_nothing_staked() {
        // the virtual offset means this no longer divides by zero.
        // callers still reject unstaking when nothing is staked.
        let zero = Uint128::zero();
        for offset in [ONE, MAX_OFFSET] {
            assert_eq!(amount_to_claim(zero, zero, zero, offset), zero);
            assert_eq!(amount_to_claim(zero, Uint128::new(10), zero, offset), zero);
        }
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

        amount_to_claim(staked_total, balance, ask, ONE);
    }

    #[test]
    fn test_round_trip_without_rewards_is_one_to_one() {
        for offset in [ONE, MAX_OFFSET] {
            for (staked_total, sent) in [(1u128, 1u128), (100, 100), (100, 7), (1_000_000, 123_456)]
            {
                let staked_total = Uint128::new(staked_total);
                let sent = Uint128::new(sent);
                // balance == staked_total when there are no rewards.
                let shares = amount_to_stake(staked_total, staked_total, sent, offset);
                assert_eq!(shares, sent);
                let new_total = staked_total + shares;
                assert_eq!(amount_to_claim(new_total, new_total, shares, offset), sent);
            }
        }
    }

    #[test]
    fn test_amount_to_stake_with_rewards() {
        // offset 1 (a 0-decimal token). 100 staked, 100 rewards: 100
        // tokens buy floor(100 * 101 / 201) = 50 shares.
        let shares = amount_to_stake(Uint128::new(100), Uint128::new(200), Uint128::new(100), ONE);
        assert_eq!(shares, Uint128::new(50));
        // and those shares redeem floor(50 * 301 / 151) = 99 tokens.
        let claimed = amount_to_claim(Uint128::new(150), Uint128::new(300), shares, ONE);
        assert_eq!(claimed, Uint128::new(99));

        // offset 10^6 (a 6-decimal token) with realistic amounts: 100
        // whole tokens staked and 100 whole tokens of rewards, so the
        // share price is about 2. the virtual shares only dilute it by
        // about 10^6 / 10^8 = 1%.
        let staked = Uint128::new(100_000_000);
        let balance = Uint128::new(200_000_000);
        let sent = Uint128::new(100_000_000);
        // floor(10^8 * 101_000_000 / 201_000_000) = 50_248_756
        let shares = amount_to_stake(staked, balance, sent, MAX_OFFSET);
        assert_eq!(shares, Uint128::new(50_248_756));
        // the stake keeps its value, up to rounding.
        let claimed = amount_to_claim(staked + shares, balance + sent, shares, MAX_OFFSET);
        assert_eq!(claimed, Uint128::new(99_999_999));
        // and the original staker's 100 tokens plus 100 tokens of
        // rewards are worth about 199 tokens, not 200: the virtual
        // shares keep about 1% of the rewards (0.5% of the pool).
        let original = amount_to_claim(staked + shares, balance + sent, staked, MAX_OFFSET);
        assert_eq!(original, Uint128::new(199_009_901));
    }

    #[test]
    fn test_inflation_attack_zero_shares() {
        // attacker stakes 1 and donates S. without an offset any
        // deposit D <= S minted 0 shares. with offset 10^6 the share
        // price is only about 2, so D = S mints S / 2 shares, and
        // only deposits of a single token unit mint 0, which the
        // caller rejects.
        let s = 1_000_000u128;
        let staked_total = Uint128::new(1);
        let balance = Uint128::new(s + 1);
        assert_eq!(
            amount_to_stake(staked_total, balance, Uint128::new(s), MAX_OFFSET),
            Uint128::new(500_000)
        );
        assert_eq!(
            amount_to_stake(staked_total, balance, Uint128::new(1), MAX_OFFSET),
            Uint128::zero()
        );
        // offset 1 still mints a share for D = S, but none for smaller
        // deposits.
        assert_eq!(
            amount_to_stake(staked_total, balance, Uint128::new(s), ONE),
            Uint128::new(1)
        );
        assert_eq!(
            amount_to_stake(staked_total, balance, Uint128::new(s / 2), ONE),
            Uint128::zero()
        );
    }

    #[test]
    fn test_inflation_attack_rounding() {
        // D = 1.9S minted floor(1.9S / (S + 1)) = 1 share without an
        // offset, so the attacker's share redeemed ~1.45S after
        // depositing S + 1. with offset 10^6 the victim gets 950,000
        // shares and keeps all but 1 unit of their deposit, while the
        // attacker's share is worth 1 unit.
        let s = 1_000_000u128;
        let d = s * 19 / 10;
        let shares = amount_to_stake(
            Uint128::new(1),
            Uint128::new(s + 1),
            Uint128::new(d),
            MAX_OFFSET,
        );
        assert_eq!(shares, Uint128::new(950_000));

        let staked_total = Uint128::new(1) + shares;
        let balance = Uint128::new(s + 1 + d);
        let attacker_claim = amount_to_claim(staked_total, balance, ONE, MAX_OFFSET);
        assert_eq!(attacker_claim, ONE);
        let victim_claim = amount_to_claim(staked_total, balance, shares, MAX_OFFSET);
        assert_eq!(victim_claim, Uint128::new(d - 1));
    }

    #[test]
    fn test_virtual_shares_hold_lone_donation() {
        // a lone staker of 1 who donates S can only claim
        // floor((S + 1 + k) / (1 + k)) of it. with k = 1 that is about
        // half. with k = 10^6 it is 1 unit: the virtual shares keep the
        // rest, and it is locked when the pool empties (see
        // `execute_unstake`).
        let s = 1_000_000u128;
        let claim = amount_to_claim(ONE, Uint128::new(s + 1), ONE, ONE);
        assert_eq!(claim, Uint128::new((s + 2) / 2));
        let claim = amount_to_claim(ONE, Uint128::new(s + 1), ONE, MAX_OFFSET);
        assert_eq!(claim, Uint128::new(1));
    }

    #[test]
    fn test_first_staker_into_pre_funded_empty_pool() {
        // a pool funded while empty (only possible before `Fund` was
        // rejected for empty pools) holds B = 100 with nothing staked.
        // the first staker is minted 1:1, but the virtual shares own
        // part of B, so on exit they claim
        // floor(x * (B + x + k) / (x + k)) rather than B + x.
        let b = Uint128::new(100);
        let x = Uint128::new(1);
        assert_eq!(amount_to_stake(Uint128::zero(), b, x, ONE), x);
        // floor(1 * 102 / 2) = 51
        assert_eq!(amount_to_claim(x, b + x, x, ONE), Uint128::new(51));

        let x = Uint128::new(100);
        assert_eq!(amount_to_stake(Uint128::zero(), b, x, ONE), x);
        // floor(100 * 201 / 101) = 199
        assert_eq!(amount_to_claim(x, b + x, x, ONE), Uint128::new(199));

        // with k = 10^6 the first staker gets almost nothing of B:
        // floor(100 * 1_000_200 / 1_000_100) = 100
        assert_eq!(amount_to_claim(x, b + x, x, MAX_OFFSET), Uint128::new(100));
    }

    /// Models a long run of victims who each deposit the most that
    /// still mints a given number of shares (the worst rounding
    /// boundary), while the attacker holds their stake. With k = 1 the
    /// attacker's stake grows past what they put in. With k = 10^6 it
    /// never does.
    fn worst_boundary_run(
        offset: Uint128,
        attacker_stake: u128,
        donation: u128,
        victims: usize,
    ) -> (Uint128, Uint128) {
        let attacker_stake = Uint128::new(attacker_stake);
        let cost = attacker_stake + Uint128::new(donation);
        let mut staked = attacker_stake;
        let mut balance = cost;
        let mut best = Uint128::zero();
        for i in 0..victims {
            let target = Uint128::new(1 + (i as u128 % 7));
            // the largest deposit that mints `target` shares:
            // ceil((target + 1) * (B + k) / (T + k)) - 1.
            let num = (target + ONE).full_mul(balance + offset);
            let den = cosmwasm_std::Uint256::from(staked + offset);
            let deposit: Uint128 = ((num + den - cosmwasm_std::Uint256::one()) / den
                - cosmwasm_std::Uint256::one())
            .try_into()
            .unwrap();
            let shares = amount_to_stake(staked, balance, deposit, offset);
            assert_eq!(shares, target);
            staked += shares;
            balance += deposit;
            best = best.max(amount_to_claim(staked, balance, attacker_stake, offset));
        }
        (cost, best)
    }

    #[test]
    fn test_worst_boundary_victims_with_small_offset_profit_attacker() {
        // documents why the offset scales with decimals: with k = 1
        // the attacker profits from a long run of worst-case victims.
        let (cost, best) = worst_boundary_run(ONE, 1, 1_000_000, 50);
        assert!(best > cost, "expected profit, cost {} best {}", cost, best);
    }

    #[test]
    fn test_worst_boundary_victims_are_unprofitable() {
        for attacker_stake in [1u128, 1_000, 1_000_000, 10_000_000] {
            for donation in [1_000_000u128, 1_000_000_000, 1_000_000_000_000] {
                let (cost, best) = worst_boundary_run(MAX_OFFSET, attacker_stake, donation, 500);
                assert!(
                    best < cost,
                    "attacker staking {} and donating {} reached {} from a cost of {}",
                    attacker_stake,
                    donation,
                    best,
                    cost,
                );
            }
        }
    }
}
