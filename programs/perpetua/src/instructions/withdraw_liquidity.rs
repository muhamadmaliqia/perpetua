use anchor_lang::prelude::*;

use crate::{
    constants::*,
    error::PerpetuaError,
    state::{LpPosition, Market, Vault},
};

/// Bandar tarik bagiannya: tukar saham jadi SOL di nilai kolam yang adil (untung/rugi posisi yang masih kebuka
/// udah keitung). Kolam wajib nyisain cadangan buat posisi yang lagi kebuka (Market::pool_reserve).
#[derive(Accounts)]
pub struct WithdrawLiquidity<'info> {
    #[account(mut)]
    pub provider: Signer<'info>,
    #[account(
        mut,
        seeds = [MARKET_SEED, market.oracle_feed.as_ref(), market.expiry_ts.to_le_bytes().as_ref()],
        bump = market.bump,
    )]
    pub market: Account<'info, Market>,
    #[account(
        mut,
        seeds = [VAULT_SEED, market.key().as_ref()],
        bump = market.vault_bump,
    )]
    pub vault: Account<'info, Vault>,
    #[account(
        mut,
        seeds = [LP_SEED, market.key().as_ref(), provider.key().as_ref()],
        bump = lp_position.bump,
        constraint = lp_position.owner == provider.key() @ PerpetuaError::Unauthorized,
    )]
    pub lp_position: Account<'info, LpPosition>,
}

pub fn handle_withdraw_liquidity(ctx: Context<WithdrawLiquidity>, shares: u64) -> Result<()> {
    require!(shares > 0, PerpetuaError::ZeroAmount);
    require!(
        ctx.accounts.lp_position.shares >= shares,
        PerpetuaError::InsufficientShares
    );

    let now = Clock::get()?.unix_timestamp;
    // Prediksi lewat jatuh tempo tapi belum diputus: hasilnya udah kejadian di dunia nyata, jadi narik sekarang
    // = kabur sebelum kolam bayar pemenang. Tunggu putusan Pyth. Lewat jendela resolusi tanpa putusan = boleh lagi
    // (biar duit bandar nggak nyangkut selamanya).
    if ctx.accounts.market.market_kind == MARKET_KIND_PREDICTION && !ctx.accounts.market.resolved {
        let expiry = ctx.accounts.market.expiry_ts;
        require!(
            now < expiry || now > expiry.saturating_add(RESOLVE_WINDOW_SECONDS),
            PerpetuaError::AwaitingResolution
        );
    }
    // Prediksi yang udah resolve: funding beku di jatuh tempo, jangan diakru lagi.
    if !ctx.accounts.market.is_settled() {
        ctx.accounts.market.accrue_funding(now);
    }

    let vault_ai = ctx.accounts.vault.to_account_info();
    let rent_min = Rent::get()?.minimum_balance(vault_ai.data_len());
    let vault_lamports = vault_ai.lamports();
    let nav = ctx.accounts.market.pool_value(vault_lamports, rent_min)?;
    require!(nav > 0, PerpetuaError::PoolInsolvent);
    // Bagian = saham * nilai kolam / total saham, dibulatin ke bawah (pembulatan nguntungin kolam).
    let amount = (shares as u128)
        .checked_mul(nav as u128)
        .ok_or(PerpetuaError::MathOverflow)?
        / ctx.accounts.market.total_shares as u128;
    let amount = u64::try_from(amount).map_err(|_| PerpetuaError::MathOverflow)?;
    require!(amount > 0, PerpetuaError::ZeroShares);

    // Cadangan: sisa nilai kolam harus tetep nutup exposure bersih posisi yang lagi kebuka.
    let reserve = ctx.accounts.market.pool_reserve();
    require!(
        nav - amount as i128 >= reserve as i128,
        PerpetuaError::LiquidityLocked
    );
    require!(
        vault_lamports.saturating_sub(amount) >= rent_min,
        PerpetuaError::InsufficientLiquidity
    );

    **vault_ai.try_borrow_mut_lamports()? = vault_lamports
        .checked_sub(amount)
        .ok_or(PerpetuaError::MathOverflow)?;
    let provider_ai = ctx.accounts.provider.to_account_info();
    let provider_lamports = provider_ai.lamports();
    **provider_ai.try_borrow_mut_lamports()? = provider_lamports
        .checked_add(amount)
        .ok_or(PerpetuaError::MathOverflow)?;

    let lp = &mut ctx.accounts.lp_position;
    lp.shares -= shares;
    lp.withdrawn = lp.withdrawn.checked_add(amount).ok_or(PerpetuaError::MathOverflow)?;

    let market = &mut ctx.accounts.market;
    market.total_shares = market.total_shares.saturating_sub(shares);

    msg!(
        "Liquidity withdrawn: shares={} amount={} pool_value={} reserve={} total_shares={}",
        shares,
        amount,
        nav,
        reserve,
        market.total_shares
    );
    Ok(())
}
