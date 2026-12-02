// E2E KOLAM BANDAR lawan validator lokal (fitur Des 2026): siapa aja setor ke kolam lawan-dagang, dapet saham di
// nilai kolam yang adil, lalu narik lagi. Angka on-chain (log program + saldo vault) harus SAMA PERSIS (ke lamport)
// sama src/engine.ts, file yang SAMA yang dipakai App.tsx buat panel kolam.
//   [L1] pasar harga-pembuat: pembuat = bandar pertama, bandar luar DITOLAK (CreatorPricedMarket)
//   [L2] pembuat setor 1 SOL · trader LONG 0.5 SOL 5x · narik semua DITOLAK (LiquidityLocked) · narik MAX lolos
//   [L3] crash -25% · likuidasi · pembuat narik semua: keluar lebih banyak dari setorannya
//   [L4] pasar ber-harga Pyth (akun SINTETIS e2e, bukan data asli): bandar luar setor & narik di nilai yang adil
//   node e2e-lp.mjs <akun Pyth ETH sintetis>
import { readFileSync } from 'fs'
import { homedir } from 'os'
import ts from 'typescript'
import anchor from '@coral-xyz/anchor'
const { AnchorProvider, Program, BN, Wallet } = anchor
import { Connection, PublicKey, Keypair, SystemProgram, LAMPORTS_PER_SOL } from '@solana/web3.js'

const engineSrc = readFileSync(new URL('./src/engine.ts', import.meta.url), 'utf8')
const engineJs = ts.transpileModule(engineSrc, {
  compilerOptions: { module: ts.ModuleKind.ESNext, target: ts.ScriptTarget.ES2022 },
}).outputText
const E = await import('data:text/javascript;base64,' + Buffer.from(engineJs).toString('base64'))

const [ethPyth] = process.argv.slice(2)
if (!ethPyth) {
  console.log('pakai: node e2e-lp.mjs <akun Pyth ETH sintetis>')
  process.exit(1)
}

const RPC = 'http://127.0.0.1:8899'
const SOL = BigInt(LAMPORTS_PER_SOL)
const HALF = SOL / 2n
const ETH = 'ff61491a931112ddf1bd8147cd1b641375f79f5825126d665480874634fd0ace'
const SKEW_SCALE = new BN(25).mul(new BN(LAMPORTS_PER_SOL)) // = anchor.ts SKEW_SCALE (depth demo)
const DEAD_SHARES = 1_000_000n

const idl = JSON.parse(readFileSync(new URL('./src/idl/perpetua.json', import.meta.url)))
const kp = Keypair.fromSecretKey(Uint8Array.from(JSON.parse(readFileSync(homedir() + '/.config/solana/id.json'))))
const conn = new Connection(RPC, 'confirmed')
const programFor = (signer) => new Program(idl, new AnchorProvider(conn, new Wallet(signer), { commitment: 'confirmed' }))
const program = programFor(kp)
const PID = new PublicKey(idl.address)
const pda = (seeds) => PublicKey.findProgramAddressSync(seeds, PID)[0]
const marketOf = (feed) => {
  const market = pda([Buffer.from('market'), feed.toBuffer(), Buffer.alloc(8)])
  return { feed, market, vault: pda([Buffer.from('vault'), market.toBuffer()]) }
}
const positionOf = (market, owner) => pda([Buffer.from('position'), market.toBuffer(), owner.toBuffer()])
const lpOf = (market, owner) => pda([Buffer.from('lp'), market.toBuffer(), owner.toBuffer()])

const big = (v) => BigInt(v.toString())
const fail = (msg) => {
  console.log('E2E GAGAL:', msg)
  process.exit(1)
}
const same = (what, chain, engine) => {
  if (chain !== engine) fail(`${what}: on-chain ${chain} != engine ${engine}`)
  console.log(`    = ${what}: ${chain} (engine == on-chain)`)
}
const expectErr = async (what, code, fn) => {
  try {
    await fn()
  } catch (e) {
    const msg = e?.message ?? String(e)
    if (!msg.includes(code)) fail(`${what}: mau ${code}, dapet ${msg}`)
    console.log(`    = ${what}: DITOLAK ${code}`)
    return
  }
  fail(`${what}: mestinya DITOLAK ${code}, malah sukses`)
}
const readPool = async (market) => {
  const m = await program.account.market.fetch(market)
  return {
    markPrice: big(m.markPrice), totalLong: big(m.totalLong), totalShort: big(m.totalShort), skewScale: big(m.skewScale),
    cumulativeFunding: big(m.cumulativeFunding), fundingRate: big(m.fundingRate), lastFundingTs: big(m.lastFundingTs),
    totalShares: big(m.totalShares), longCollateral: big(m.longCollateral), shortCollateral: big(m.shortCollateral),
    longUnits: big(m.longUnits), shortUnits: big(m.shortUnits),
    longFundingBasis: big(m.longFundingBasis), shortFundingBasis: big(m.shortFundingBasis),
    settled: m.marketKind === 1 && m.resolved, resolutionPrice: big(m.resolutionPrice),
  }
}
const lpShares = async (m, owner) => big((await program.account.lpPosition.fetch(lpOf(m.market, owner))).shares)
const vaultBalance = async (m) => BigInt(await conn.getBalance(m.vault))
const chainNow = async () => BigInt(await conn.getBlockTime(await conn.getSlot('confirmed')))
const programLog = async (sig, marker) => {
  const tx = await conn.getTransaction(sig, { commitment: 'confirmed', maxSupportedTransactionVersion: 0 })
  const line = tx?.meta?.logMessages?.find((l) => l.includes(marker))
  if (!line) fail(`log "${marker}" nggak ketemu: ${JSON.stringify(tx?.meta?.logMessages)}`)
  return line
}
const logNum = (line, key) => BigInt(line.match(new RegExp(key + '=(-?\\d+)'))[1])

const create = (m, price6) =>
  program.methods
    .createMarket(m.feed, new BN(price6.toString()), new BN((2n * SOL).toString()), SKEW_SCALE, 0, new BN(0))
    .accountsPartial({ authority: kp.publicKey, market: m.market, vault: m.vault, priceUpdate: null, systemProgram: SystemProgram.programId })
    .rpc()
const deposit = (m, signer, amount) =>
  programFor(signer).methods
    .depositLiquidity(new BN(amount.toString()))
    .accountsPartial({ provider: signer.publicKey, market: m.market, vault: m.vault, lpPosition: lpOf(m.market, signer.publicKey), systemProgram: SystemProgram.programId })
    .rpc()
const withdraw = (m, signer, shares) =>
  programFor(signer).methods
    .withdrawLiquidity(new BN(shares.toString()))
    .accountsPartial({ provider: signer.publicKey, market: m.market, vault: m.vault, lpPosition: lpOf(m.market, signer.publicKey) })
    .rpc()

// Satu aksi bandar: nilai kolam yang dipakai program (di log) == engine.poolValue(state sebelum tx, funding diakru
// sampai jam tx, saldo vault sebelum tx). Saham/SOL yang keluar juga dicek ke engine.
let rentMin = 0n
const lpAction = async (m, signer, kind, arg) => {
  const pre = await readPool(m.market)
  const vaultPre = await vaultBalance(m)
  const sig = kind === 'deposit' ? await deposit(m, signer, arg) : await withdraw(m, signer, arg)
  const post = await readPool(m.market)
  const line = await programLog(sig, kind === 'deposit' ? 'Liquidity added:' : 'Liquidity withdrawn:')
  const valued = pre.settled ? pre : { ...pre, ...E.accrueFunding(pre, post.lastFundingTs) }
  const nav = E.poolValue(valued, vaultPre, rentMin)
  same(`nilai kolam yang dipakai ${kind}`, logNum(line, 'pool_value'), nav)
  if (kind === 'deposit') {
    same(`saham buat setoran ${arg}`, logNum(line, 'shares'), E.sharesForDeposit(valued, arg, nav))
  } else {
    const amount = E.lamportsForShares(valued, arg, nav)
    same(`SOL buat ${arg} saham`, logNum(line, 'amount'), amount)
    same('vault berkurang segitu', vaultPre - (await vaultBalance(m)), amount)
  }
  return { valued, nav, line }
}

const outsider = Keypair.generate()
const trader = Keypair.generate()
for (const k of [outsider, trader]) await conn.confirmTransaction(await conn.requestAirdrop(k.publicKey, 10 * LAMPORTS_PER_SOL), 'confirmed')

// ━━ L1 ━━ feed acak = pasar baru yang nggak bentrok sama e2e lain.
const A = marketOf(Keypair.generate().publicKey)
console.log('[L1] create_market perp, harga pembuat $150 · seed 2 SOL · depth 25 SOL')
await create(A, 150_000_000n)
rentMin = BigInt(await conn.getMinimumBalanceForRentExemption((await conn.getAccountInfo(A.vault)).data.length))
same('total saham kolam', (await readPool(A.market)).totalShares, 2n * SOL)
same('saham pembuat (setoran awal - DEAD_SHARES)', await lpShares(A, kp.publicKey), 2n * SOL - DEAD_SHARES)
same('nilai kolam awal', E.poolValue(await readPool(A.market), await vaultBalance(A), rentMin), 2n * SOL)
await expectErr('bandar luar di pasar yang harganya masih diketik pembuat', 'CreatorPricedMarket', () => deposit(A, outsider, SOL))

// ━━ L2 ━━
console.log('[L2] pembuat setor 1 SOL · trader LONG 0.5 SOL 5x · narik di atas cadangan vs narik MAX')
await lpAction(A, kp, 'deposit', SOL)
await programFor(trader).methods
  .openPosition(new BN(HALF.toString()), new BN(5), true)
  .accountsPartial({ trader: trader.publicKey, market: A.market, vault: A.vault, position: positionOf(A.market, trader.publicKey), systemProgram: SystemProgram.programId })
  .rpc()
const mOpen = await readPool(A.market)
const navOpen = E.poolValue({ ...mOpen, ...E.accrueFunding(mOpen, await chainNow()) }, await vaultBalance(A), rentMin)
const drift = navOpen - 3n * SOL
console.log(`    nilai kolam abis trader buka: ${navOpen} (sebelum buka 3 SOL, selisih ${drift}) · cadangan ${E.poolReserve(mOpen)}`)
if (drift < 0n || drift > 1_000_000n) fail(`buka posisi mestinya nggak ngubah nilai kolam (cuma funding + pembulatan), selisih ${drift}`)
const allShares = await lpShares(A, kp.publicKey)
await expectErr('narik semua pas posisi kebuka', 'LiquidityLocked', () => withdraw(A, kp, allShares))
const maxShares = E.maxWithdrawShares(mOpen, allShares, navOpen)
console.log(`    MAX yang boleh ditarik sekarang (angka tombol MAX di UI): ${maxShares} saham`)
await lpAction(A, kp, 'withdraw', maxShares)

// ━━ L3 ━━
const posT = await program.account.position.fetch(positionOf(A.market, trader.publicKey))
const crash = (big(posT.entryPrice) * 75n) / 100n
console.log(`[L3] crash -25% dari entry -> $${Number(crash) / 1e6}, likuidasi, pembuat narik semua sisa sahamnya`)
await program.methods.setMarkPrice(new BN(crash.toString())).accountsPartial({ market: A.market, authority: kp.publicKey }).rpc()
await program.methods
  .liquidatePosition()
  .accountsPartial({ liquidator: kp.publicKey, market: A.market, vault: A.vault, owner: trader.publicKey, position: positionOf(A.market, trader.publicKey) })
  .rpc()
same('cadangan abis posisi ditutup', E.poolReserve(await readPool(A.market)), 0n)
await lpAction(A, kp, 'withdraw', await lpShares(A, kp.publicKey))
const lpEnd = await program.account.lpPosition.fetch(lpOf(A.market, kp.publicKey))
const profit = big(lpEnd.withdrawn) - big(lpEnd.deposited)
console.log(`    bandar pembuat: setor ${big(lpEnd.deposited)} · tarik ${big(lpEnd.withdrawn)} · untung ${profit} lamports`)
if (profit <= 0n) fail(`kolam dapet jaminan trader yang kelikuidasi, bandar mestinya untung, dapet ${profit}`)

// ━━ L4 ━━
console.log('[L4] pasar ETH ber-harga Pyth (akun SINTETIS e2e) · bandar LUAR setor 1 SOL lalu narik semua')
const B = marketOf(new PublicKey(Buffer.from(ETH, 'hex')))
await create(B, 3_400_000_000n)
await program.methods.updateMarkFromPyth().accountsPartial({ cranker: kp.publicKey, market: B.market, priceUpdate: new PublicKey(ethPyth) }).rpc()
if (big((await program.account.market.fetch(B.market)).lastOracleTs) === 0n) fail('pasar ETH mestinya udah ber-harga Pyth')
await lpAction(B, outsider, 'deposit', SOL)
await lpAction(B, outsider, 'withdraw', await lpShares(B, outsider.publicKey))
const lpOut = await program.account.lpPosition.fetch(lpOf(B.market, outsider.publicKey))
console.log(`    bandar luar: setor ${big(lpOut.deposited)} · tarik ${big(lpOut.withdrawn)} (nggak ada posisi = balik modal)`)
if (big(lpOut.withdrawn) !== big(lpOut.deposited)) fail('tanpa posisi, bandar luar mestinya balik modal persis')

console.log('\nE2E OK (kolam bandar), nilai kolam, saham, penarikan, cadangan: angka UI == angka on-chain.')
