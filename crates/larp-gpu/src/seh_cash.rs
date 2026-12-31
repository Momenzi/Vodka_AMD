//! SEH-guarded FFI wrappers for reading and modifying the title's wallet
//! inventory on Windows MSVC x64 (`d3d12ma/seh_guard.c`).

#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct CashFns {
    pub local_inventory: usize,
    pub inventory_ready: usize,
    pub quantity_sum: usize,
    pub pay_credit: usize,
    pub pay_out: usize,
    pub no_transaction_id: usize,
    pub cash_total: usize,
    pub bank_total: usize,
    pub stash_total: usize,
    pub all_total: usize,
    pub hud_wallet_updated: usize,
    pub item_definition: usize,
    pub bank_new_transaction: usize,
    pub bank_find_slots: usize,
    pub bank_make_change: usize,
    pub bank_add_change: usize,
    pub bank_free_change: usize,
    pub bank_commit: usize,
    pub bank_free: usize,
    pub bank_no_item_id: usize,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct CashTotals {
    pub wallet: i64,
    pub bank: i64,
    pub stash: i64,
    pub all: i64,
}

pub const PATHSET_WALLET: u32 = 0x96F2_DE61;
pub const PATHSET_BANK: u32 = 0x545A_A73A;
pub const PATHSET_STASH: u32 = 0xA176_8710;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CashStatus {
    Ok,
    NoInventory,
    NotReady,
    NoQuery,
    Rejected,
    Faulted,
    InvalidArg,
}

impl CashStatus {
    fn from_code(code: i32) -> Self {
        match code {
            0 => Self::Ok,
            1 => Self::NoInventory,
            2 => Self::NotReady,
            3 => Self::NoQuery,
            4 => Self::Rejected,
            5 => Self::Faulted,
            _ => Self::InvalidArg,
        }
    }
}

#[cfg(all(windows, target_env = "msvc", target_arch = "x86_64"))]
unsafe extern "C" {
    fn larp_cash_read_wallet(fns: *const CashFns, out_wallet: *mut i64) -> i32;
    fn larp_cash_read_totals(fns: *const CashFns, out_totals: *mut CashTotals) -> i32;
    fn larp_cash_notify_hud(fns: *const CashFns) -> i32;
    fn larp_cash_fill_bucket(
        fns: *const CashFns,
        pathset: u32,
        max_amount: i64,
        out_credited: *mut i64,
    ) -> i32;
    fn larp_cash_apply_delta(
        fns: *const CashFns,
        delta: i64,
        out_tx_id: *mut u32,
        out_wallet_after: *mut i64,
    ) -> i32;
}

/// Reads the player's current wallet balance under a C SEH guard.
///
/// # Safety
/// All non-zero pointers in `fns` must match the verified title image layout.
pub unsafe fn read_wallet(fns: &CashFns) -> Result<i64, CashStatus> {
    #[cfg(all(windows, target_env = "msvc", target_arch = "x86_64"))]
    {
        let mut wallet = 0i64;
        // SAFETY: `fns` and `wallet` are valid for the duration of the SEH-guarded C call.
        let rc = unsafe { larp_cash_read_wallet(fns, &mut wallet) };
        match CashStatus::from_code(rc) {
            CashStatus::Ok => Ok(wallet),
            err => Err(err),
        }
    }
    #[cfg(not(all(windows, target_env = "msvc", target_arch = "x86_64")))]
    {
        let _ = fns;
        Err(CashStatus::InvalidArg)
    }
}

/// Reads wallet, BuckMe bank, stash, and combined totals under a C SEH guard.
///
/// # Safety
/// All non-zero pointers in `fns` must match the verified title image layout.
pub unsafe fn read_totals(fns: &CashFns) -> Result<CashTotals, CashStatus> {
    #[cfg(all(windows, target_env = "msvc", target_arch = "x86_64"))]
    {
        let mut totals = CashTotals::default();
        let rc = unsafe { larp_cash_read_totals(fns, &mut totals) };
        match CashStatus::from_code(rc) {
            CashStatus::Ok => Ok(totals),
            err => Err(err),
        }
    }
    #[cfg(not(all(windows, target_env = "msvc", target_arch = "x86_64")))]
    {
        let _ = fns;
        Err(CashStatus::InvalidArg)
    }
}

/// Broadcasts the current totals to the HUD wallet widget under a C SEH guard.
///
/// # Safety
/// All non-zero pointers in `fns` must match the verified title image layout.
pub unsafe fn notify_hud(fns: &CashFns) -> Result<(), CashStatus> {
    #[cfg(all(windows, target_env = "msvc", target_arch = "x86_64"))]
    {
        let rc = unsafe { larp_cash_notify_hud(fns) };
        match CashStatus::from_code(rc) {
            CashStatus::Ok => Ok(()),
            err => Err(err),
        }
    }
    #[cfg(not(all(windows, target_env = "msvc", target_arch = "x86_64")))]
    {
        let _ = fns;
        Err(CashStatus::InvalidArg)
    }
}

/// Queries the game's slot table for remaining room in `pathset` (wallet, bank, or stash)
/// and commits one official transaction filling it up to the chapter cap.
///
/// # Safety
/// All non-zero pointers in `fns` must match the verified title image layout.
pub unsafe fn fill_bucket(fns: &CashFns, pathset: u32, max_amount: i64) -> Result<i64, CashStatus> {
    #[cfg(all(windows, target_env = "msvc", target_arch = "x86_64"))]
    {
        let mut credited = 0i64;
        let rc = unsafe { larp_cash_fill_bucket(fns, pathset, max_amount, &mut credited) };
        match CashStatus::from_code(rc) {
            CashStatus::Ok => Ok(credited),
            err => Err(err),
        }
    }
    #[cfg(not(all(windows, target_env = "msvc", target_arch = "x86_64")))]
    {
        let _ = (fns, pathset, max_amount);
        Err(CashStatus::InvalidArg)
    }
}

/// Credits (`delta > 0`) or debits (`delta < 0`) the player's wallet under a C SEH guard,
/// returning `(tx_id, wallet_after)` on success.
///
/// # Safety
/// All non-zero pointers in `fns` must match the verified title image layout.
pub unsafe fn apply_delta(fns: &CashFns, delta: i64) -> Result<(u32, i64), CashStatus> {
    #[cfg(all(windows, target_env = "msvc", target_arch = "x86_64"))]
    {
        let mut tx_id = 0u32;
        let mut wallet_after = 0i64;
        // SAFETY: `fns`, `tx_id`, and `wallet_after` are valid for the duration of the C call.
        let rc = unsafe { larp_cash_apply_delta(fns, delta, &mut tx_id, &mut wallet_after) };
        match CashStatus::from_code(rc) {
            CashStatus::Ok => Ok((tx_id, wallet_after)),
            err => Err(err),
        }
    }
    #[cfg(not(all(windows, target_env = "msvc", target_arch = "x86_64")))]
    {
        let _ = (fns, delta);
        Err(CashStatus::InvalidArg)
    }
}

#[cfg(all(test, windows, target_env = "msvc", target_arch = "x86_64"))]
mod tests {
    use super::*;

    extern "C" fn fake_null_inv() -> *mut std::ffi::c_void {
        std::ptr::null_mut()
    }

    extern "C" fn fake_ready(_id: u32, _storage: u64) -> u32 {
        1
    }

    extern "C" fn fake_qty(_inv: *mut std::ffi::c_void, _item: u32, _pathset: u32) -> i64 {
        1234
    }

    extern "C" fn fake_fault_inv() -> *mut std::ffi::c_void {
        // Deliberately dereference near-null inside the guarded C frame to test SEH recovery.
        unsafe {
            let p = 0x10usize as *const usize;
            std::ptr::read_volatile(p) as *mut std::ffi::c_void
        }
    }

    #[test]
    fn null_inventory_returns_no_inventory() {
        let fns = CashFns {
            local_inventory: fake_null_inv as *const () as usize,
            inventory_ready: fake_ready as *const () as usize,
            quantity_sum: fake_qty as *const () as usize,
            ..Default::default()
        };
        let res = unsafe { read_wallet(&fns) };
        assert_eq!(res, Err(CashStatus::NoInventory));
    }

    #[test]
    fn seh_guard_catches_fault_cleanly() {
        let fns = CashFns {
            local_inventory: fake_fault_inv as *const () as usize,
            inventory_ready: fake_ready as *const () as usize,
            quantity_sum: fake_qty as *const () as usize,
            ..Default::default()
        };
        let res = unsafe { read_wallet(&fns) };
        assert_eq!(res, Err(CashStatus::Faulted));
    }
}
