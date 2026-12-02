use anchor_lang::prelude::*;

/// Satu pasar leverage di atas satu feed harga. Dibuat bebas-izin: siapa pun
/// bisa "menyalakan" pasar. PDA = ["market", oracle_feed, expiry_ts (i64 LE)]: perp (expiry 0)
/// satu per feed; prediction satu per (feed, jatuh tempo) -> ronde baru bisa terus dinyalain.
#[account]
#[derive(InitSpace)]
pub struct Market {
    /// Pembuat pasar (penyetor likuiditas awal).
    pub authority: Pubkey,
    /// Feed harga Pyth yang jadi acuan (32 byte feed id). Dicocokin ke feed_id akun
    /// PriceUpdateV2 tiap kali harga Pyth dibaca (update_mark_from_pyth / resolve_market).
    pub oracle_feed: Pubkey,
    /// Harga acuan saat ini, 6 desimal. Diisi dari Pyth terverifikasi (update_mark_from_pyth,
    /// bebas-izin) atau override demo authority (set_mark_price, cuma perp yg belum pernah
    /// dapet harga Pyth).
    pub mark_price: u64,
    /// Total notional posisi long & short (open interest per sisi).
    pub total_long: u64,
    pub total_short: u64,
    /// Kedalaman pasar (virtual AMM): makin besar -> makin kecil price-impact per
    /// unit skew. Fill = oracle * (1 + skew/skew_scale), skew = total_long - total_short.
    /// Diset pembuat pasar (permissionless depth).
    pub skew_scale: u64,
    /// Funding velocity (SIP-279): funding_rate geser sebanding skew; index akumulasi
    /// tiap interaksi. cumulative_funding = index funding (6-dec fraksi), funding_rate =
    /// 6-dec/detik, last_funding_ts = detik terakhir di-akru (jam on-chain).
    pub cumulative_funding: i128,
    pub funding_rate: i128,
    pub last_funding_ts: i64,
    /// F3: jenis pasar. 0 = Perp (expiry=0, settle live mark price). 1 = Prediction
    /// (ber-expiry, self-resolve dari feed pas jatuh tempo). Lihat constants::MARKET_KIND_*.
    pub market_kind: u8,
    /// F3: unix detik jatuh tempo prediction market. 0 = perpetual (perp, nggak pernah resolve).
    pub expiry_ts: i64,
    /// F3: sudah di-resolve? (prediction). Sekali true, settle pakai resolution_price, bukan mark.
    pub resolved: bool,
    /// F3: harga Pyth terverifikasi yang DIKUNCI pas resolve (6-dec). 0 sebelum resolve.
    pub resolution_price: u64,
    /// F2: publish_time harga Pyth terakhir yang masuk ke mark_price. 0 = pasar BELUM PERNAH
    /// dapet harga Pyth (mark = harga awal / override demo), UI cuma boleh pasang badge Pyth
    /// kalau > 0. Sekali > 0 nggak pernah balik 0 -> override pembuat pasar pensiun permanen.
    pub last_oracle_ts: i64,
    /// Bump PDA vault (kolam lamports lawan-dagang).
    pub vault_bump: u8,
    pub bump: u8,
    /// Kolam bandar: total saham kolam yang beredar, termasuk DEAD_SHARES yang dikunci permanen pas
    /// pasar dibuat (biar harga saham nggak bisa dimainin). Saham = klaim pro-rata atas nilai kolam.
    pub total_shares: u64,
    /// Jaminan trader yang lagi kekunci di vault, per sisi (lamports). Ini punya trader, bukan kolam.
    pub long_collateral: u64,
    pub short_collateral: u64,
    /// Jumlah size * UNITS_SCALE / entry_price semua posisi per sisi. PnL gabungan satu sisi di harga p =
    /// units * p / UNITS_SCALE - total notional, jadi nilai kolam kehitung tanpa muter semua posisi.
    pub long_units: u128,
    pub short_units: u128,
    /// Jumlah size * entry_funding semua posisi per sisi, buat funding gabungan (cermin funding_owed).
    pub long_funding_basis: i128,
    pub short_funding_basis: i128,
}

/// Posisi satu trader di satu pasar (satu posisi per (owner, market) di v1).
#[account]
#[derive(InitSpace)]
pub struct Position {
    pub owner: Pubkey,
    pub market: Pubkey,
    pub is_long: bool,
    /// Notional = collateral * leverage (dalam lamports).
    pub size: u64,
    /// Jaminan terkunci (lamports).
    pub collateral: u64,
    /// Harga masuk, 6 desimal.
    pub entry_price: u64,
    /// Snapshot cumulative_funding pas posisi dibuka (buat settle funding di close).
    pub entry_funding: i128,
    pub bump: u8,
}

impl Position {
    /// PnL belum-terealisasi (lamports, bertanda) pada harga `mark`.
    /// Positif = untung buat trader. Long untung kalau harga naik; short sebaliknya.
    pub fn unrealized_pnl(&self, mark: u64) -> i128 {
        let entry = self.entry_price as i128;
        if entry == 0 {
            return 0;
        }
        let raw = (self.size as i128) * (mark as i128 - entry) / entry;
        if self.is_long {
            raw
        } else {
            -raw
        }
    }

    /// Ekuitas = jaminan + PnL belum-terealisasi (bisa negatif = bangkrut).
    pub fn equity(&self, mark: u64) -> i128 {
        self.collateral as i128 + self.unrealized_pnl(mark)
    }

    /// Funding yang jatuh tempo pada index `cumulative_funding` sekarang.
    /// + = posisi BAYAR (kurangi payout), - = posisi TERIMA. Long bayar pas pasar long-heavy.
    pub fn funding_owed(&self, cumulative_funding: i128) -> i128 {
        let signed_size = if self.is_long {
            self.size as i128
        } else {
            -(self.size as i128)
        };
        signed_size.saturating_mul(cumulative_funding - self.entry_funding) / crate::constants::FUNDING_SCALE
    }
}

impl Market {
    /// Harga KELUAR (6-dec) buat nutup posisi `size` di sisi `is_long` pada harga acuan `mark`: ikut skew,
    /// cermin persis harga isi pas buka (open_position). Nutup long ngurangin skew, jadi premiumnya rata-rata
    /// sebelum dan sesudah posisi dicabut. Buka lalu langsung tutup di pasar sepi = impas (premium balik).
    pub fn exit_price(&self, mark: u64, size: u64, is_long: bool) -> Result<u64> {
        use crate::error::PerpetuaError;
        let one = crate::constants::PRICE_ONE as i128;
        let scale = self.skew_scale as i128;
        let skew_before = self.total_long as i128 - self.total_short as i128;
        let signed = if is_long { size as i128 } else { -(size as i128) };
        let skew_after = skew_before.checked_sub(signed).ok_or(PerpetuaError::MathOverflow)?;
        let prem_before = skew_before.checked_mul(one).ok_or(PerpetuaError::MathOverflow)? / scale;
        let prem_after = skew_after.checked_mul(one).ok_or(PerpetuaError::MathOverflow)? / scale;
        let avg = (prem_before + prem_after) / 2;
        let px = (mark as i128)
            .checked_mul(one.checked_add(avg).ok_or(PerpetuaError::MathOverflow)?)
            .ok_or(PerpetuaError::MathOverflow)?
            / one;
        require!(px > 0, PerpetuaError::InvalidPrice);
        Ok(px as u64)
    }

    /// Akru funding sampai `now` (SIP-279). Dipanggil PERTAMA tiap interaksi (open/close/
    /// liquidate) sebelum OI berubah. funding_rate geser dgn velocity sebanding skew; index
    /// naik dari rata-rata rate x selang waktu. Semua saturating (nggak boleh panik on-chain).
    pub fn accrue_funding(&mut self, now: i64) {
        let dt = now.saturating_sub(self.last_funding_ts);
        if dt <= 0 {
            self.last_funding_ts = now;
            return;
        }
        let scale = crate::constants::FUNDING_SCALE;
        let skew = (self.total_long as i128) - (self.total_short as i128);
        // prop_skew (skala FUNDING_SCALE) di-clamp ke [-1, 1].
        let mut prop = skew.saturating_mul(scale) / (self.skew_scale as i128);
        if prop > scale {
            prop = scale;
        } else if prop < -scale {
            prop = -scale;
        }
        // velocity = perubahan funding_rate per detik (sebanding skew).
        let velocity = (crate::constants::MAX_FUNDING_VELOCITY as i128).saturating_mul(prop) / scale;
        let new_rate = self
            .funding_rate
            .saturating_add(velocity.saturating_mul(dt as i128));
        let avg_rate = (self.funding_rate + new_rate) / 2;
        self.cumulative_funding = self
            .cumulative_funding
            .saturating_add(avg_rate.saturating_mul(dt as i128));
        self.funding_rate = new_rate;
        self.last_funding_ts = now;
    }

    /// Prediksi yang udah resolve: harga final, funding beku, settle di resolution_price tanpa premium.
    pub fn is_settled(&self) -> bool {
        self.market_kind == crate::constants::MARKET_KIND_PREDICTION && self.resolved
    }

    /// Catat posisi baru ke agregat kolam (open_position). remove_position nyabut angka yang sama persis.
    pub fn add_position(&mut self, p: &Position) -> Result<()> {
        use crate::error::PerpetuaError;
        let units = Self::position_units(p)?;
        let basis = (p.size as i128).saturating_mul(p.entry_funding);
        if p.is_long {
            self.long_collateral = self.long_collateral.checked_add(p.collateral).ok_or(PerpetuaError::MathOverflow)?;
            self.long_units = self.long_units.checked_add(units).ok_or(PerpetuaError::MathOverflow)?;
            self.long_funding_basis = self.long_funding_basis.saturating_add(basis);
        } else {
            self.short_collateral = self.short_collateral.checked_add(p.collateral).ok_or(PerpetuaError::MathOverflow)?;
            self.short_units = self.short_units.checked_add(units).ok_or(PerpetuaError::MathOverflow)?;
            self.short_funding_basis = self.short_funding_basis.saturating_add(basis);
        }
        Ok(())
    }

    /// Cabut posisi dari agregat kolam (close / liquidate).
    pub fn remove_position(&mut self, p: &Position) -> Result<()> {
        let units = Self::position_units(p)?;
        let basis = (p.size as i128).saturating_mul(p.entry_funding);
        if p.is_long {
            self.long_collateral = self.long_collateral.saturating_sub(p.collateral);
            self.long_units = self.long_units.saturating_sub(units);
            self.long_funding_basis = self.long_funding_basis.saturating_sub(basis);
        } else {
            self.short_collateral = self.short_collateral.saturating_sub(p.collateral);
            self.short_units = self.short_units.saturating_sub(units);
            self.short_funding_basis = self.short_funding_basis.saturating_sub(basis);
        }
        Ok(())
    }

    fn position_units(p: &Position) -> Result<u128> {
        use crate::error::PerpetuaError;
        require!(p.entry_price > 0, PerpetuaError::InvalidPrice);
        Ok((p.size as u128)
            .checked_mul(crate::constants::UNITS_SCALE)
            .ok_or(PerpetuaError::MathOverflow)?
            / p.entry_price as u128)
    }

    /// Klaim semua trader di satu sisi kalau sisi itu ditutup sekarang (lamports, minimal 0): jaminan + PnL di
    /// harga keluar sisi itu - funding. Minimal 0 karena sisi yang bangkrut nggak bisa nagih kolam, dan ruginya
    /// mentok di jaminan yang udah ada di vault. Panggil abis accrue_funding.
    pub fn side_claim(&self, is_long: bool) -> Result<i128> {
        use crate::error::PerpetuaError;
        let (size, collateral, units, basis) = if is_long {
            (self.total_long, self.long_collateral, self.long_units, self.long_funding_basis)
        } else {
            (self.total_short, self.short_collateral, self.short_units, self.short_funding_basis)
        };
        if size == 0 {
            return Ok(0);
        }
        let settled = self.is_settled();
        let mark = if settled { self.resolution_price } else { self.mark_price };
        require!(mark > 0, PerpetuaError::InvalidPrice);
        // Harga keluar sisi ini kalau ditutup sekaligus: ikut skew, aturan yang sama kayak close_position,
        // jadi buka lalu langsung nilai kolam = nggak berubah (premiumnya balik). Prediksi resolve = harga putusan.
        let exit = if settled { mark } else { self.exit_price(mark, size, is_long)? };
        let value = units
            .checked_mul(exit as u128)
            .ok_or(PerpetuaError::MathOverflow)?
            / crate::constants::UNITS_SCALE;
        let value = i128::try_from(value).map_err(|_| PerpetuaError::MathOverflow)?;
        let pnl = if is_long { value - size as i128 } else { size as i128 - value };
        // funding_owed gabungan (+ = sisi ini bayar ke kolam), cermin Position::funding_owed.
        let raw = (size as i128)
            .saturating_mul(self.cumulative_funding)
            .saturating_sub(basis)
            / crate::constants::FUNDING_SCALE;
        let funding = if is_long { raw } else { -raw };
        Ok((collateral as i128 + pnl - funding).max(0))
    }

    /// Nilai kolam bandar (lamports, bisa negatif = kolam bangkrut): isi vault - rent - klaim trader dua sisi.
    /// Untung/rugi posisi yang masih kebuka udah keitung, jadi setor/tarik selalu di harga yang adil: nggak ada
    /// yang bisa nyetor pas trader lagi rugi lalu kabur bawa untungnya, atau narik duluan sebelum kolam bayar.
    pub fn pool_value(&self, vault_lamports: u64, rent_min: u64) -> Result<i128> {
        Ok(vault_lamports as i128 - rent_min as i128 - self.side_claim(true)? - self.side_claim(false)?)
    }

    /// Cadangan yang wajib ditinggal di kolam buat posisi yang lagi kebuka = exposure bersih kolam (selisih
    /// notional long dan short). Prediksi yang udah resolve nggak punya risiko harga lagi -> 0.
    pub fn pool_reserve(&self) -> u64 {
        if self.is_settled() {
            0
        } else {
            self.total_long.abs_diff(self.total_short)
        }
    }
}

/// Bagian satu bandar (penyedia likuiditas) di kolam satu pasar. Satu akun per (pasar, pemilik).
/// Pembuat pasar dapet akun ini otomatis pas create_market (setoran awalnya jadi saham).
#[account]
#[derive(InitSpace)]
pub struct LpPosition {
    pub owner: Pubkey,
    pub market: Pubkey,
    /// Saham kolam yang dipegang. Nilainya = shares * pool_value / total_shares.
    pub shares: u64,
    /// Total lamports yang pernah disetor & ditarik, buat nampilin untung/rugi bandar di layar.
    pub deposited: u64,
    pub withdrawn: u64,
    pub bump: u8,
}

/// Kolam lamports lawan-dagang (vAMM sederhana v1). Akun milik-program yang
/// menyimpan SOL; payout & bounty ditarik manual dari sini.
#[account]
#[derive(InitSpace)]
pub struct Vault {
    pub market: Pubkey,
    pub bump: u8,
}
