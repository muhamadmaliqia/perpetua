# Perpetua: the market never closes

**Spin up a leveraged market on *any* number in ~10 seconds. Permissionless.**

Perpetua turns any [Pyth](https://pyth.network) price feed into a live, leveraged,
on-chain market: no orderbook, no listing committee, no waiting. It unifies
**perps and prediction markets into one primitive**: if a number has a feed, you can
trade leverage on it, right now.

Built on Solana (Anchor) for the *Perps & Prediction Markets* hackathon.

---

## The wedge

Every perps DEX ships the same 10 markets (SOL, BTC, ETH…). The hard part was never
*trading* a market. It's **creating** one. Perpetua makes market creation itself
permissionless and instant:

- **Anyone** calls `create_market(feed)` and a leveraged market exists ~10s later.
- The counterparty is an **automated liquidity pool** (a simple vAMM): no orderbook,
  no matching engine, no market makers to court.
- Each market's oracle identity is a **Pyth** feed. The program reads Pyth's on-chain
  `PriceUpdateV2` accounts itself (owner, full Wormhole verification, feed id, confidence,
  freshness). Anyone can push a verified price, and every action settles on-chain.
- **Prediction markets are the same engine with an expiry**: a round starts from the Pyth price the contract reads
  itself, and when it expires, *anyone* can resolve it and the contract locks a verified Pyth price published within
  two hours after expiry. Nobody types the start or the result in, not even the market's creator.
- **Anyone can be the house.** Every market's pool is owned through shares. Add SOL to any pool and you earn
  what its traders lose (and pay what they win); withdraw whenever the pool isn't backing open positions.
  Shares are priced at the pool's fair value, open positions included, so nobody can buy in cheap before a
  loss lands or cash out early before a payout.

Perps on predictions already exists. *Permissionless, instant, any-feed market
**creation***, with liquidity anyone can provide, is the wedge.

---

## Built during the hackathon

Perpetua started before this hackathon opened: the engine (permissionless markets on any Pyth feed, skew-priced
perps, funding, liquidation, prediction rounds resolved from Pyth) was built in September and October 2026, and its
commits are dated that way. **What we added during the hackathon (December 2026) is the house pool:**

- `deposit_liquidity` / `withdraw_liquidity` and an `LpPosition` account per (market, provider). Before this, a
  pool's liquidity came only from the market's creator and was locked forever: SOL left the vault only as trader
  payouts and liquidation bounties.
- A fair pool value (`Market::pool_value`): vault balance minus what both sides of open positions could take out
  right now, each side valued at its skew-adjusted exit price, PnL and funding included, never below zero for a
  bankrupt side. It is computed from per-side aggregates kept by every open / close / liquidate, so it costs the
  same with 1 or 10,000 positions.
- Safety rules: the market creator's seed becomes the first shares (minus 0.001 SOL of permanently locked shares,
  so the share price can't be inflated to skim later deposits); withdrawals must leave a reserve equal to the net
  open interest; a prediction round takes no new liquidity after expiry and holds withdrawals until Pyth resolves
  it; and **outside liquidity is only accepted once a market runs on a Pyth price**, since until then its creator
  can still set a demo price.
- Prediction rounds now **start from a Pyth price the program reads itself** (`create_market` takes the feed's
  `PriceUpdateV2` account, at most 2 hours old). Before, the creator typed a round's starting price, and the outcome
  is measured against it. A round is therefore Pyth-priced from birth, so anyone can join its pool right away. A perp
  can start the same way, which retires the creator override from the first second.
- The **BE THE HOUSE** panel in the app (pool value, return since ignite, your share and PnL, add / withdraw with
  the exact amount the program will pay), 8 new program tests, and `app/e2e-lp.mjs`, which checks every pool
  number the UI shows against the chain to the lamport.

---

## How it works

```
            ┌─────────────┐   create_market(feed)     ┌──────────────────────┐
   anyone ─▶│  Perpetua    │──────────────────────────▶│ Market PDA (per feed)│
            │  program     │                            │  mark_price, OI …    │
            │  (Anchor)    │   open / close / liquidate ├──────────────────────┤
   trader ─▶│              │◀──────────────────────────▶│ Position PDA (/user) │
            │              │   deposit / withdraw       ├──────────────────────┤
  the house▶│              │◀──────────────────────────▶│ LpPosition PDA (/user)│
            └──────┬───────┘                            ├──────────────────────┤
                   │  SOL in/out                        │ Vault PDA (liquidity)│
                   ▼                                     └──────────────────────┘
   Pyth PriceUpdateV2 ──▶ update_mark_from_pyth (anyone) ──▶ mark_price
                     └──▶ resolve_market (anyone, after expiry) ──▶ resolution_price (locked)
   set_mark_price (market creator, perps with no Pyth price yet) ── demo pump/crash ──▶ mark_price
```

**On-chain accounts (PDAs)**
| Account | Seeds | Holds |
|---|---|---|
| `Market` | `["market", feed, expiry]` | authority, oracle feed, mark price, open interest, skew/funding, kind + expiry, resolution price, last Pyth publish time. A perp uses expiry 0 (one perp per feed); every prediction round has its own expiry, so a feed can host new rounds forever |
| `Position` | `["position", market, owner]` | side, size, collateral, entry price |
| `Vault` | `["vault", market]` | the liquidity pool (native SOL) |
| `LpPosition` | `["lp", market, owner]` | one provider's pool shares, plus lifetime SOL deposited and withdrawn |

**Instructions**
| Instruction | What it does |
|---|---|
| `create_market` | Ignite a perp (expiry 0) *or* a new prediction round (with expiry) for a feed + seed at least 0.01 SOL of liquidity, which becomes the pool's first shares, *permissionless*. A prediction round always starts from the Pyth price the program reads from the feed's account (≤ 2 h old); a perp may too, or start from a creator-set price for the demo controls |
| `deposit_liquidity` | **Be the house:** add SOL to a market's pool for shares at the pool's fair value. Anyone, once the market runs on a Pyth price; before that only its creator |
| `withdraw_liquidity` | Redeem shares for SOL at the pool's fair value, keeping a reserve equal to the net open interest; prediction rounds wait for the Pyth resolution after expiry |
| `open_position` | Long/short with leverage at a skew-adjusted fill (your size moves your price); collateral locked into the vault |
| `close_position` | Settle at the skew-adjusted exit price (same rule as the fill, so an instant round trip is flat) or at the locked resolution price; payout = `max(0, equity)` |
| `liquidate_position` | **Permissionless** force-close when equity, valued at the exit price, is ≤ 5% of notional; liquidator earns a 1% bounty |
| `update_mark_from_pyth` | **Permissionless.** Pushes a Pyth price the program verifies itself: owner = Pyth Receiver, full verification, matching feed, ≤ 120 s old, confidence ≤ 1%, never older than the last one |
| `resolve_market` | **Permissionless**, after expiry, locks a verified Pyth price published in `[expiry, expiry + 2h]` as the result |
| `set_mark_price` | Market-creator override that drives the demo pump/crash controls: **perps only, and only until the market's first Pyth price**, after which it is retired for good. Always rejected on prediction markets. Never used to resolve; the UI labels it "Creator-set" |

Pyth accounts are decoded by hand in `programs/perpetua/src/pyth.rs` (layout mirrored from
`pyth-solana-receiver-sdk` 2.0.0 and checked against a real devnet account in the tests);
the SDK pulls in the monolithic `solana-program` crate, which clashes with Agave 4.x.

The app's trading math (fill and exit price with skew premium, funding accrual, equity after funding,
liquidation price, pool value and shares) lives in `app/src/engine.ts`, a line-for-line mirror of the program
(same integer rounding). `app/e2e-engine.mjs` and `app/e2e-lp.mjs` check it against the chain to the lamport.

The pool is valued at the market's current mark, the same price trades open and close at. Anyone can refresh the
mark from Pyth (`update_mark_from_pyth`) before acting.

Collateral is **native SOL** (no SPL setup) for a fast, frictionless demo.

---

## Status

| Piece | State |
|---|---|
| On-chain program (9 instructions) | ✅ `cargo test` **22 passing**: trade loop, +25% close, liquidation, skew fill, flat instant round trip (skew-adjusted exit), funding, prediction resolve from Pyth, creator can't fake the result (override rejected on predictions and retired after the first Pyth price), bad-oracle rejections, permissionless Pyth push, parser vs real devnet Pyth bytes, many prediction rounds per feed; house pool: creator's seed as first shares, outside liquidity only on Pyth-priced markets, fair value with open PnL, the house earning a liquidated trader's collateral, the reserve, prediction rounds waiting for resolution, pool value steady across open and close; markets starting from a Pyth price the program reads (required for rounds; wrong feed or a price older than 2 h rejected; the creator's number ignored) |
| Client wiring, end-to-end | ✅ `bash e2e-local.sh` **5/5** on a local validator: perp loop; prediction vs a real Pyth account cloned from devnet (correctly waits); prediction vs a synthetic test fixture (resolves, settles); engine check: the numbers the UI shows (fill, funding, payout, liquidation) equal the chain's to the lamport; house pool: pool value, shares, withdrawals and the reserve equal the chain's to the lamport |
| Frontend (React) | ✅ builds clean; markets start at the latest Pyth price read from Pyth's on-chain accounts; perp + prediction rounds (countdown, resolve from Pyth, locked price, start a new round any time), live skew + funding strip, estimated fill and price impact before you trade, equity net of funding, honest price-source label, **BE THE HOUSE** panel (pool value, return since ignite, your share and PnL, add / withdraw), deep links (`?feed=SOL/USD&view=prediction`, `?rail=house`) |
| Fresh Pyth prices on localnet | ⏳ needs a Pyth Hermes key (signed updates are key-gated). Without one, Pyth's sponsored accounts on devnet/mainnet update about hourly |
| Devnet deployment | ✅ live: program [`GTaf7icvPHNzDMfd1gt8eN5p3fKERRwPaenfWKjGhaGP`](https://explorer.solana.com/address/GTaf7icvPHNzDMfd1gt8eN5p3fKERRwPaenfWKjGhaGP?cluster=devnet) (deployed from this repo's October code; the upgrade with per-round prediction markets and the house pool is pending) |

**Proof on devnet: a prediction market decided by Pyth, not by a person** (JUP/USD, 1-minute expiry, Oct 22 2026):
the market's creator tried to set the price → rejected on-chain (`CreatorPriceOnPrediction`); a resolve right at
expiry → rejected (`OraclePriceBeforeExpiry`: Pyth hadn't published since expiry); Pyth published 99 s after expiry →
[resolve](https://explorer.solana.com/tx/2hPm1mM83JTATKgM9kBwyn1RXZXuvmkaXtLNVJ1AupZg3XoKyEVXieDBjAEBxzBLg7W4uK65fRE4YKkzWefMVark?cluster=devnet)
locked **$0.311346** from the real Pyth account →
[close](https://explorer.solana.com/tx/2QTL3suEK1hZxHQtbwHNAMwKykVea7AvPQnM5vUmUWieEubjuWQ138geDH66AVXHzL2BEjoMsR41yn4bwfFzac1k?cluster=devnet)
settled the position at exactly that price.

---

## Run it

**Prerequisites:** Rust + Solana CLI (Agave 4.x) + Anchor 1.2 + Node 20+.

```bash
# 1. Program: build + test
anchor build
cargo test -p perpetua              # 22 passing
bash e2e-local.sh                   # optional: full client E2E on a local validator (needs internet)

# 2. Deploy (devnet)
solana airdrop 2                    # fund the wallet (or use faucet.solana.com)
anchor deploy --provider.cluster devnet

# 3. Frontend
cd app
npm install
npm run dev                         # http://localhost:5173  (connect a devnet wallet)
```

### Or run the whole thing locally (no faucet needed)

Everything is verified on a local validator, so you can drive the full product without
any devnet SOL:

```bash
bash demo-local.sh                  # starts a validator, deploys, funds; leave it running
# in another terminal:
cd app && npm run dev
```

Open **http://localhost:5173?rpc=http://localhost:8899**. On localnet the app spins up an
auto-funded burner wallet, so there's **no wallet popup and no faucet**. Just hit
**IGNITE MARKET** and trade.

---

## Demo flow (the 60 seconds that matter)

1. Pick a Pyth feed (gold, S&P 500, SOL, BTC, ETH) → **IGNITE MARKET**. It starts at the latest Pyth price, live in ~10s.
2. Open a **5× long**. The fill is skew-adjusted (your size moves your price), funding starts drifting, and PnL
   **ticks live** from on-chain state. Close right away and you get your collateral back: the premium returns on exit.
3. Close a winner → **payout on-chain**, straight to the wallet.
4. Price drops → margin breaches → **anyone** can liquidate it (and earn the bounty).
5. **BE THE HOUSE**: the pool that took the other side kept the liquidated collateral. Its value and your share's
   PnL update live, and **withdraw** sends your part back to your wallet.
6. Switch to **PREDICTION**, start a 1-minute round, and let **Pyth** decide it after expiry. Positions settle at the
   locked price, and the feed is ready for the next round.

---

## Why Solana

Sub-second finality + cheap transactions make **live-ticking, per-second PnL** feel
real instead of laggy, and **Pyth** provides first-party, high-frequency price feeds
native to the chain: exactly what a "market on any number, updating constantly"
needs. On a slower or pricier chain, the core experience simply doesn't land.

---

## Roadmap (post-hackathon)

- Post fresh Pyth updates from the app (Hermes pull) so prediction markets resolve seconds after expiry
- Pin resolution to the first Pyth update after expiry (`prev_publish_time < expiry <= publish_time`),
  so exactly one price can settle a market instead of any verified price in the 2h window
- Free-form event markets (the full "market on anything" vision)
- Pool shares as an SPL token, so a stake in a market's house is transferable and composable
- Trading fees to the house, on top of traders' losses and funding
