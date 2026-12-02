use anchor_lang::prelude::*;
use anchor_lang::system_program;

use crate::{
    constants::*,
    error::PerpetuaError,
    state::{LpPosition, Market, Vault},
};

/// Jadi bandar: siapa pun setor SOL ke kolam lawan-dagang satu pasar dan dapet saham kolam. Saham dihargai di
/// NILAI KOLAM yang adil (isi vault dikurangi klaim semua trader, termasuk untung/rugi yang belum ditutup), jadi
/// bandar baru nggak bisa numpang untung yang udah kejadian, dan nggak nanggung rugi yang udah kejadian.
#[derive(Accounts)]
pub struct DepositLiquidity<'info> {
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
        init_if_needed,
        payer = provider,
        space = 8 + LpPosition::INIT_SPACE,
        seeds = [LP_SEED, market.key().as_ref(), provider.key().as_ref()],
        bump
    )]
    pub lp_position: Account<'info, LpPosition>,
    pub system_program: Program<'info, System>,
}

pub fn handle_deposit_liquidity(ctx: Context<DepositLiquidity>, amount: u64) -> Result<()> {
    require!(amount > 0, PerpetuaError::ZeroAmount);
    let provider_key = ctx.accounts.provider.key();
    // Bandar luar baru boleh masuk kalau harga pasar udah dari Pyth. Selama pembuat pasar masih bisa ngetik
    // harga (override demo), duit orang lain di kolam bisa dia mainin, jadi cuma dia sendiri yang boleh setor.
    require!(
        provider_key == ctx.accounts.market.authority || ctx.accounts.market.last_oracle_ts > 0,
        PerpetuaError::CreatorPricedMarket
    );

    let now = Clock::get()?.unix_timestamp;
    // Prediksi yang udah jatuh tempo hasilnya udah ketebak (harga dunia nyata udah kejadian): tutup setoran.
    if ctx.accounts.market.market_kind == MARKET_KIND_PREDICTION {
        require!(!ctx.accounts.market.resolved, PerpetuaError::AlreadyResolved);
        require!(now < ctx.accounts.market.expiry_ts, PerpetuaError::MarketExpired);
    }
    // Funding sampai detik ini ikut keitung di nilai kolam.
    ctx.accounts.market.accrue_funding(now);

    // Nilai kolam SEBELUM setoran masuk.
    let vault_ai = ctx.accounts.vault.to_account_info();
    let rent_min = Rent::get()?.minimum_balance(vault_ai.data_len());
    let nav = ctx.accounts.market.pool_value(vault_ai.lamports(), rent_min)?;
    require!(nav > 0, PerpetuaError::PoolInsolvent);
    // Saham = setoran * total saham / nilai kolam, dibulatin ke bawah (pembulatan nguntungin kolam).
    let shares = (amount as u128)
        .checked_mul(ctx.accounts.market.total_shares as u128)
        .ok_or(PerpetuaError::MathOverflow)?
        / nav as u128;
    let shares = u64::try_from(shares).map_err(|_| PerpetuaError::MathOverflow)?;
    require!(shares > 0, PerpetuaError::ZeroShares);

    let cpi_accounts = system_program::Transfer {
        from: ctx.accounts.provider.to_account_info(),
        to: ctx.accounts.vault.to_account_info(),
    };
    let cpi_ctx = CpiContext::new(anchor_lang::system_program::ID, cpi_accounts);
    system_program::transfer(cpi_ctx, amount)?;

    let market_key = ctx.accounts.market.key();
    let lp = &mut ctx.accounts.lp_position;
    lp.owner = provider_key;
    lp.market = market_key;
    lp.bump = ctx.bumps.lp_position;
    lp.shares = lp.shares.checked_add(shares).ok_or(PerpetuaError::MathOverflow)?;
    lp.deposited = lp.deposited.checked_add(amount).ok_or(PerpetuaError::MathOverflow)?;

    let market = &mut ctx.accounts.market;
    market.total_shares = market
        .total_shares
        .checked_add(shares)
        .ok_or(PerpetuaError::MathOverflow)?;

    msg!(
        "Liquidity added: amount={} shares={} pool_value={} total_shares={}",
        amount,
        shares,
        nav,
        market.total_shares
    );
    Ok(())
}
