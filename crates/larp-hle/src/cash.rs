//! In-game F1 Cash Mod Menu (`VODKA - AMD · by Momenzi`).
//!
//! Credits or debits the player's carried wallet through the title's own
//! inventory transaction pipeline (`pay_credit` / `pay_out` + `hud_wallet_updated`,
//! verified for retail build `1.0.2.1` / `b99f876b`, MIT approach via VISE & ViceHook)
//! so both the in-game HUD and save file stay completely in sync.

use std::sync::atomic::{AtomicBool, AtomicI64, AtomicU32, Ordering};
use std::sync::{Mutex, OnceLock};

use larp_gpu::seh_cash::{self, CashFns, CashStatus};
use larp_overlay::cash::{PRESETS, format_dollars};
use larp_overlay::{CashTone, CashView};

const BUILD_1_0_2_1: &str = "b99f876b74d4a77f";

// Verified RVAs and entry prologues for retail build 1.0.2.1 (`game_scarlett_master.exe`).
const LOCAL_INVENTORY_RVA: usize = 0x02ED_E700;
const LOCAL_INVENTORY_PROLOGUE: [u8; 8] = [0x48, 0x8B, 0x05, 0x31, 0x87, 0xC7, 0x07, 0x48];

const INVENTORY_READY_RVA: usize = 0x0012_9270;
const INVENTORY_READY_PROLOGUE: [u8; 8] = [0x48, 0x89, 0xD0, 0x48, 0x85, 0xD2, 0x74, 0x0A];

const QUANTITY_SUM_RVA: usize = 0x00B1_EF00;
const QUANTITY_SUM_PROLOGUE: [u8; 7] = [0x56, 0x57, 0x53, 0x48, 0x81, 0xEC, 0xA0];

const PAY_CREDIT_RVA: usize = 0x011F_C930;
const PAY_CREDIT_PROLOGUE: [u8; 8] = [0x4D, 0x85, 0xC9, 0x0F, 0x8F, 0xA7, 0x7E, 0xCC];

const PAY_OUT_RVA: usize = 0x011F_C840;
const PAY_OUT_PROLOGUE: [u8; 8] = [0x41, 0x56, 0x56, 0x57, 0x55, 0x53, 0x48, 0x83];

const NO_TRANSACTION_ID_RVA: usize = 0x0AB3_CD80;

const BANK_TOTAL_RVA: usize = 0x00B7_C910;
const BANK_TOTAL_PROLOGUE: [u8; 8] = [0x48, 0x83, 0xEC, 0x28, 0x48, 0x8B, 0x05, 0x1D];

const STASH_TOTAL_RVA: usize = 0x00B7_C990;
const STASH_TOTAL_PROLOGUE: [u8; 8] = [0x48, 0x83, 0xEC, 0x28, 0x48, 0x8B, 0x05, 0x9D];

const CASH_TOTAL_RVA: usize = 0x00B7_C9E0;
const CASH_TOTAL_PROLOGUE: [u8; 8] = [0x48, 0x83, 0xEC, 0x28, 0x48, 0x8B, 0x05, 0x4D];

const ALL_TOTAL_RVA: usize = 0x00B7_CA30;
const ALL_TOTAL_PROLOGUE: [u8; 8] = [0x48, 0x83, 0xEC, 0x28, 0x48, 0x8B, 0x05, 0xFD];

const HUD_WALLET_UPDATED_RVA: usize = 0x00B7_CA60;
const HUD_WALLET_UPDATED_PROLOGUE: [u8; 8] = [0x48, 0x83, 0xEC, 0x48, 0x48, 0x8D, 0x44, 0x24];

// Verified 1.0.2.1 slot-query & transaction commit helpers (MIT via VISE / ACDevkit).
const ITEM_DEFINITION_RVA: usize = 0x0333_8D40;
const ITEM_DEFINITION_PROLOGUE: [u8; 12] = [0x56, 0x48, 0x8B, 0x05, 0x58, 0xE8, 0x87, 0x07, 0x48, 0x85, 0xC0, 0x74];
const BANK_NEW_TX_RVA: usize = 0x02EC_2410;
const BANK_NEW_TX_PROLOGUE: [u8; 12] = [0x48, 0x83, 0xEC, 0x28, 0x89, 0xD0, 0x48, 0x8D, 0x54, 0x24, 0x27, 0x44];
const BANK_FIND_SLOTS_RVA: usize = 0x008F_8C70;
const BANK_FIND_SLOTS_PROLOGUE: [u8; 12] = [0x41, 0x57, 0x41, 0x56, 0x41, 0x54, 0x56, 0x57, 0x55, 0x53, 0x48, 0x81];
const BANK_MAKE_CHANGE_RVA: usize = 0x02EB_A520;
const BANK_MAKE_CHANGE_PROLOGUE: [u8; 12] = [0x41, 0x57, 0x41, 0x56, 0x56, 0x57, 0x55, 0x53, 0x48, 0x81, 0xEC, 0x48];
const BANK_ADD_CHANGE_RVA: usize = 0x015A_4F20;
const BANK_ADD_CHANGE_PROLOGUE: [u8; 12] = [0x41, 0x56, 0x56, 0x57, 0x53, 0x48, 0x81, 0xEC, 0x18, 0x02, 0x00, 0x00];
const BANK_FREE_CHANGE_RVA: usize = 0x00BF_E920;
const BANK_FREE_CHANGE_PROLOGUE: [u8; 12] = [0x41, 0x57, 0x41, 0x56, 0x56, 0x57, 0x53, 0x48, 0x83, 0xEC, 0x20, 0x48];
const BANK_COMMIT_RVA: usize = 0x00DA_ABA0;
const BANK_COMMIT_PROLOGUE: [u8; 12] = [0x56, 0x57, 0x53, 0x48, 0x83, 0xEC, 0x20, 0x48, 0x89, 0xD6, 0x49, 0x8B];
const BANK_FREE_RVA: usize = 0x04D9_C130;
const BANK_FREE_PROLOGUE: [u8; 12] = [0xE9, 0x1B, 0x00, 0x00, 0x00, 0xCC, 0xCC, 0xCC, 0xCC, 0xCC, 0xCC, 0xCC];
const BANK_NO_ITEM_ID_RVA: usize = 0x0ABB_6900;

const MAX_DIGITS: usize = 8; // Up to $99,999,999.
const MAX_AMOUNT: i64 = 99_999_999;
const MAX_SAFE_WALLET: i64 = 999_999_999;
const POCKET_CASH_CAP: i64 = 20_000;

pub const VK_F1: u8 = 0x70;

/// Bitmask of pad inputs forwarded to the Cash Mod Menu.
pub const PAD_UP: u8 = 1 << 0;
pub const PAD_DOWN: u8 = 1 << 1;
pub const PAD_LEFT: u8 = 1 << 2;
pub const PAD_RIGHT: u8 = 1 << 3;
pub const PAD_CONFIRM: u8 = 1 << 4;
pub const PAD_BACK: u8 = 1 << 5;

static CASH_FNS: OnceLock<CashFns> = OnceLock::new();
static OPEN: AtomicBool = AtomicBool::new(false);
static HAS_WORK: AtomicBool = AtomicBool::new(false);
static REFRESH_WALLET: AtomicBool = AtomicBool::new(false);
static PENDING_DELTA: AtomicI64 = AtomicI64::new(0);
static FILL_MAX: AtomicBool = AtomicBool::new(false);
static AUTO_FILL_MAX: AtomicBool = AtomicBool::new(false);
static AUTO_READY_TICKS: AtomicU32 = AtomicU32::new(0);
static POST_COMMIT_TICKS: AtomicU32 = AtomicU32::new(0);

struct MenuState {
    open: bool,
    wallet: Option<i64>,
    digits: String,
    subtract: bool,
    status: String,
    status_tone: CashTone,
    prev_keys: [u64; 4],
    prev_pad: u8,
    closing_vk: Option<u8>,
    closing_pad_back: bool,
}

impl Default for MenuState {
    fn default() -> Self {
        Self {
            open: false,
            wallet: None,
            digits: "100".into(),
            subtract: false,
            status: "Type amount (0-9) and press Enter".into(),
            status_tone: CashTone::Muted,
            prev_keys: [0; 4],
            prev_pad: 0,
            closing_vk: None,
            closing_pad_back: false,
        }
    }
}

impl MenuState {
    fn view(&self) -> CashView {
        CashView {
            wallet: self.wallet,
            digits: self.digits.clone(),
            subtract: self.subtract,
            status: self.status.clone(),
            status_tone: self.status_tone,
        }
    }

    fn push_overlay(&self) {
        if self.open {
            larp_gpu::overlay::show_cash(self.view());
        }
    }
}

static MENU: Mutex<Option<MenuState>> = Mutex::new(None);

fn with_menu<R>(f: impl FnOnce(&mut MenuState) -> R) -> R {
    let mut guard = MENU.lock().unwrap_or_else(|e| e.into_inner());
    let menu = guard.get_or_insert_with(MenuState::default);
    f(menu)
}

#[inline]
fn bytes_match(base: usize, rva: usize, expected: &[u8]) -> bool {
    // SAFETY: `base` is the mapped title image before execution begins.
    let actual = unsafe { std::slice::from_raw_parts((base + rva) as *const u8, expected.len()) };
    actual == expected
}

/// Verifies the title binary's inventory transaction entry points and arms the
/// F1 Cash Mod Menu backend. Call before the title starts running.
pub fn install_for(blake3_hex: &str, base: usize) {
    if !blake3_hex.to_ascii_lowercase().starts_with(BUILD_1_0_2_1) {
        tracing::info!("cash mod menu (F1): off (unsupported title build)");
        return;
    }
    let required: &[(&str, usize, &[u8])] = &[
        ("local_inventory", LOCAL_INVENTORY_RVA, &LOCAL_INVENTORY_PROLOGUE),
        ("inventory_ready", INVENTORY_READY_RVA, &INVENTORY_READY_PROLOGUE),
        ("quantity_sum", QUANTITY_SUM_RVA, &QUANTITY_SUM_PROLOGUE),
        ("pay_credit", PAY_CREDIT_RVA, &PAY_CREDIT_PROLOGUE),
        ("pay_out", PAY_OUT_RVA, &PAY_OUT_PROLOGUE),
    ];
    for &(name, rva, expected) in required {
        if !bytes_match(base, rva, expected) {
            tracing::warn!(
                func = name,
                rva = format_args!("{rva:#x}"),
                "cash mod menu (F1): prologue mismatch; disabled"
            );
            return;
        }
    }

    let hud_ok = bytes_match(base, BANK_TOTAL_RVA, &BANK_TOTAL_PROLOGUE)
        && bytes_match(base, STASH_TOTAL_RVA, &STASH_TOTAL_PROLOGUE)
        && bytes_match(base, CASH_TOTAL_RVA, &CASH_TOTAL_PROLOGUE)
        && bytes_match(base, ALL_TOTAL_RVA, &ALL_TOTAL_PROLOGUE)
        && bytes_match(base, HUD_WALLET_UPDATED_RVA, &HUD_WALLET_UPDATED_PROLOGUE);

    let bank_tx_ok = bytes_match(base, ITEM_DEFINITION_RVA, &ITEM_DEFINITION_PROLOGUE)
        && bytes_match(base, BANK_NEW_TX_RVA, &BANK_NEW_TX_PROLOGUE)
        && bytes_match(base, BANK_FIND_SLOTS_RVA, &BANK_FIND_SLOTS_PROLOGUE)
        && bytes_match(base, BANK_MAKE_CHANGE_RVA, &BANK_MAKE_CHANGE_PROLOGUE)
        && bytes_match(base, BANK_ADD_CHANGE_RVA, &BANK_ADD_CHANGE_PROLOGUE)
        && bytes_match(base, BANK_FREE_CHANGE_RVA, &BANK_FREE_CHANGE_PROLOGUE)
        && bytes_match(base, BANK_COMMIT_RVA, &BANK_COMMIT_PROLOGUE)
        && bytes_match(base, BANK_FREE_RVA, &BANK_FREE_PROLOGUE);

    let fns = CashFns {
        local_inventory: base + LOCAL_INVENTORY_RVA,
        inventory_ready: base + INVENTORY_READY_RVA,
        quantity_sum: base + QUANTITY_SUM_RVA,
        pay_credit: base + PAY_CREDIT_RVA,
        pay_out: base + PAY_OUT_RVA,
        no_transaction_id: base + NO_TRANSACTION_ID_RVA,
        cash_total: if hud_ok { base + CASH_TOTAL_RVA } else { 0 },
        bank_total: if hud_ok { base + BANK_TOTAL_RVA } else { 0 },
        stash_total: if hud_ok { base + STASH_TOTAL_RVA } else { 0 },
        all_total: if hud_ok { base + ALL_TOTAL_RVA } else { 0 },
        hud_wallet_updated: if hud_ok { base + HUD_WALLET_UPDATED_RVA } else { 0 },
        item_definition: if bank_tx_ok { base + ITEM_DEFINITION_RVA } else { 0 },
        bank_new_transaction: if bank_tx_ok { base + BANK_NEW_TX_RVA } else { 0 },
        bank_find_slots: if bank_tx_ok { base + BANK_FIND_SLOTS_RVA } else { 0 },
        bank_make_change: if bank_tx_ok { base + BANK_MAKE_CHANGE_RVA } else { 0 },
        bank_add_change: if bank_tx_ok { base + BANK_ADD_CHANGE_RVA } else { 0 },
        bank_free_change: if bank_tx_ok { base + BANK_FREE_CHANGE_RVA } else { 0 },
        bank_commit: if bank_tx_ok { base + BANK_COMMIT_RVA } else { 0 },
        bank_free: if bank_tx_ok { base + BANK_FREE_RVA } else { 0 },
        bank_no_item_id: if bank_tx_ok { base + BANK_NO_ITEM_ID_RVA } else { 0 },
    };

    let _ = CASH_FNS.set(fns);
    if std::env::var("LARP_GRANT_MAX_CASH")
        .ok()
        .is_some_and(|v| matches!(v.trim(), "1" | "true" | "on" | "yes"))
    {
        AUTO_FILL_MAX.store(true, Ordering::Release);
        AUTO_READY_TICKS.store(0, Ordering::Release);
        HAS_WORK.store(true, Ordering::Release);
        tracing::info!("cash mod menu (F1): LARP_GRANT_MAX_CASH=1 armed (will top up wallet + BuckMe bank to chapter max on world load)");
    }
    tracing::info!(
        hud_notify = hud_ok,
        bank_tx = bank_tx_ok,
        "cash mod menu (F1): ready for retail 1.0.2.1 (press F1 in-game to open, M for chapter max)"
    );
}

/// Fast lock-free check used on the input hot path.
#[inline]
pub fn is_open() -> bool {
    OPEN.load(Ordering::Acquire)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InputOutcome {
    /// Whether the Cash Mod Menu is open and owns all keyboard & pad input.
    pub open: bool,
    /// A key that just closed the menu and must stay hidden from the title until released.
    pub suppress_vk: Option<u8>,
    /// Whether pad `B` just closed the menu and must stay hidden until released.
    pub suppress_pad_back: bool,
}

fn vk_bitset(vks: &[u8]) -> [u64; 4] {
    let mut bits = [0u64; 4];
    for &vk in vks {
        bits[(vk >> 6) as usize] |= 1u64 << (vk & 63);
    }
    bits
}

#[inline]
fn bit_is_set(bits: &[u64; 4], vk: u8) -> bool {
    (bits[(vk >> 6) as usize] & (1u64 << (vk & 63))) != 0
}

fn digit_from_vk(vk: u8) -> Option<char> {
    match vk {
        0x30..=0x39 => Some((b'0' + (vk - 0x30)) as char),
        0x60..=0x69 => Some((b'0' + (vk - 0x60)) as char),
        _ => None,
    }
}

fn step_preset(digits: &str, forward: bool) -> String {
    let current = digits.parse::<i64>().unwrap_or(0);
    let next = if forward {
        PRESETS.iter().copied().find(|&p| p > current).unwrap_or(PRESETS[0])
    } else {
        PRESETS.iter().rev().copied().find(|&p| p < current).unwrap_or(PRESETS[PRESETS.len() - 1])
    };
    next.to_string()
}

/// Processes one input poll for the F1 Cash Mod Menu.
pub fn poll_input(vks: &[u8], pad_bits: u8) -> InputOutcome {
    let now_keys = vk_bitset(vks);
    let alt = bit_is_set(&now_keys, 0x12) || bit_is_set(&now_keys, 0xA4) || bit_is_set(&now_keys, 0xA5);

    with_menu(|m| {
        let rising_keys = [
            now_keys[0] & !m.prev_keys[0],
            now_keys[1] & !m.prev_keys[1],
            now_keys[2] & !m.prev_keys[2],
            now_keys[3] & !m.prev_keys[3],
        ];
        let rising_pad = pad_bits & !m.prev_pad;
        m.prev_keys = now_keys;
        m.prev_pad = pad_bits;

        if let Some(vk) = m.closing_vk {
            if !bit_is_set(&now_keys, vk) {
                m.closing_vk = None;
            }
        }
        if m.closing_pad_back && (pad_bits & PAD_BACK) == 0 {
            m.closing_pad_back = false;
        }

        let f1_pressed = bit_is_set(&rising_keys, VK_F1);
        if !m.open {
            if f1_pressed && !alt {
                m.open = true;
                OPEN.store(true, Ordering::Release);
                if m.digits.is_empty() {
                    m.digits = "100".into();
                }
                m.status = "Type amount (0-9) and press Enter".into();
                m.status_tone = CashTone::Muted;
                REFRESH_WALLET.store(true, Ordering::Release);
                HAS_WORK.store(true, Ordering::Release);
                m.push_overlay();
                return InputOutcome { open: true, suppress_vk: None, suppress_pad_back: false };
            }
            return InputOutcome {
                open: false,
                suppress_vk: m.closing_vk,
                suppress_pad_back: m.closing_pad_back,
            };
        }

        // Menu is open: close on F1, Escape, F10, or Pad B.
        let esc_pressed = bit_is_set(&rising_keys, 0x1B);
        let f10_pressed = bit_is_set(&rising_keys, 0x79);
        let pad_b_pressed = (rising_pad & PAD_BACK) != 0;
        if f1_pressed || esc_pressed || f10_pressed || pad_b_pressed {
            m.open = false;
            OPEN.store(false, Ordering::Release);
            larp_gpu::overlay::hide();
            m.closing_vk = if f1_pressed {
                Some(VK_F1)
            } else if esc_pressed {
                Some(0x1B)
            } else if f10_pressed {
                Some(0x79)
            } else {
                None
            };
            m.closing_pad_back = pad_b_pressed;
            return InputOutcome {
                open: false,
                suppress_vk: m.closing_vk,
                suppress_pad_back: m.closing_pad_back,
            };
        }

        let mut dirty = false;

        // Digits 0-9 (top row & numpad).
        for &vk in vks {
            if !bit_is_set(&rising_keys, vk) {
                continue;
            }
            if let Some(ch) = digit_from_vk(vk) {
                if m.digits == "0" {
                    m.digits.clear();
                }
                if m.digits.len() < MAX_DIGITS {
                    m.digits.push(ch);
                    dirty = true;
                }
            }
        }

        // Backspace removes the last digit.
        if bit_is_set(&rising_keys, 0x08) && !m.digits.is_empty() {
            m.digits.pop();
            dirty = true;
        }

        // Delete or C clears the input; M fills wallet to the exact chapter maximum.
        if (bit_is_set(&rising_keys, 0x2E) || bit_is_set(&rising_keys, b'C')) && !m.digits.is_empty() {
            m.digits.clear();
            dirty = true;
        }
        if bit_is_set(&rising_keys, b'M') {
            FILL_MAX.store(true, Ordering::Release);
            HAS_WORK.store(true, Ordering::Release);
            m.status = "Filling wallet to maximum possible...".into();
            m.status_tone = CashTone::Muted;
            dirty = true;
        }

        // '-' toggles add/subtract mode; '+' forces add mode.
        if bit_is_set(&rising_keys, 0xBD) || bit_is_set(&rising_keys, 0x6D) {
            m.subtract = !m.subtract;
            dirty = true;
        } else if bit_is_set(&rising_keys, 0xBB) || bit_is_set(&rising_keys, 0x6B) {
            if m.subtract {
                m.subtract = false;
                dirty = true;
            }
        }

        // Arrows / D-pad cycle quick presets ($100 .. $10,000).
        if bit_is_set(&rising_keys, 0x26)
            || bit_is_set(&rising_keys, 0x27)
            || (rising_pad & (PAD_UP | PAD_RIGHT)) != 0
        {
            m.digits = step_preset(&m.digits, true);
            dirty = true;
        } else if bit_is_set(&rising_keys, 0x28)
            || bit_is_set(&rising_keys, 0x25)
            || (rising_pad & (PAD_DOWN | PAD_LEFT)) != 0
        {
            m.digits = step_preset(&m.digits, false);
            dirty = true;
        }

        // Enter (not Alt+Enter) or Pad A submits the cash transaction.
        let confirm = (!alt && bit_is_set(&rising_keys, 0x0D)) || (rising_pad & PAD_CONFIRM) != 0;
        if confirm {
            match m.digits.parse::<i64>() {
                Ok(amount) if (1..=MAX_AMOUNT).contains(&amount) => {
                    let delta = if m.subtract { -amount } else { amount };
                    PENDING_DELTA.store(delta, Ordering::Release);
                    HAS_WORK.store(true, Ordering::Release);
                    m.status = format!("Applying transaction ({})...", format_dollars(delta));
                    m.status_tone = CashTone::Muted;
                    dirty = true;
                }
                _ => {
                    m.status = "Enter an amount greater than $0".into();
                    m.status_tone = CashTone::Warn;
                    dirty = true;
                }
            }
        }

        if dirty {
            m.push_overlay();
        }
        InputOutcome { open: true, suppress_vk: None, suppress_pad_back: false }
    })
}

/// Submits official RAGE 9 inventory transactions filling Pocket Wallet (up to $20,000),
/// BuckMe Checking Account (up to the current chapter's tier cap, e.g. $15,000 in Chapter 1),
/// and Stash (if unlocked). Transactions book asynchronously within a few frames.
unsafe fn submit_chapter_max(fns: &CashFns) -> Result<(seh_cash::CashTotals, i64, i64, i64), CashStatus> {
    let before = unsafe { seh_cash::read_totals(fns) }?;
    let mut wallet_req = 0i64;
    match unsafe { seh_cash::fill_bucket(fns, seh_cash::PATHSET_WALLET, MAX_SAFE_WALLET) } {
        Ok(c) if c > 0 => wallet_req = c,
        _ => {
            let room = (POCKET_CASH_CAP - before.wallet).max(0);
            if room > 0 {
                if let Ok((tx_id, _)) = unsafe { seh_cash::apply_delta(fns, room) } {
                    tracing::info!(room, tx_id, "cash mod menu: submitted pocket pay_credit fallback");
                    wallet_req = room;
                }
            }
        }
    }
    let bank_req = unsafe { seh_cash::fill_bucket(fns, seh_cash::PATHSET_BANK, MAX_SAFE_WALLET) }
        .unwrap_or(0);
    let stash_req = unsafe { seh_cash::fill_bucket(fns, seh_cash::PATHSET_STASH, MAX_SAFE_WALLET) }
        .unwrap_or(0);
    Ok((before, wallet_req, bank_req, stash_req))
}

/// Runs queued wallet reads and transactions on the title's per-frame update hook.
/// Fast-path when idle is a single relaxed/acquire atomic load.
pub fn tick_on_game_thread(world_ready: bool) {
    if !HAS_WORK.load(Ordering::Acquire) {
        return;
    }
    let auto_max = AUTO_FILL_MAX.load(Ordering::Acquire);
    let post_wait = POST_COMMIT_TICKS.load(Ordering::Acquire);
    let fill_max = FILL_MAX.swap(false, Ordering::AcqRel);
    let delta = PENDING_DELTA.swap(0, Ordering::AcqRel);
    let refresh = REFRESH_WALLET.swap(false, Ordering::AcqRel);
    if !auto_max && post_wait == 0 {
        HAS_WORK.store(false, Ordering::Release);
    }
    if delta == 0 && !refresh && !fill_max && !auto_max && post_wait == 0 {
        return;
    }

    let Some(fns) = CASH_FNS.get() else {
        AUTO_FILL_MAX.store(false, Ordering::Release);
        POST_COMMIT_TICKS.store(0, Ordering::Release);
        HAS_WORK.store(false, Ordering::Release);
        with_menu(|m| {
            m.status = "Cash hook unavailable for this build".into();
            m.status_tone = CashTone::Danger;
            m.push_overlay();
        });
        return;
    };

    // Phase 2: wait ~2 seconds (60 frames) after committing async transactions, then verify & refresh HUD.
    if post_wait > 0 {
        let next = post_wait - 1;
        POST_COMMIT_TICKS.store(next, Ordering::Release);
        if next == 0 {
            if !AUTO_FILL_MAX.load(Ordering::Acquire) {
                HAS_WORK.store(false, Ordering::Release);
            }
            let _ = unsafe { seh_cash::notify_hud(fns) };
            match unsafe { seh_cash::read_totals(fns) } {
                Ok(after) => {
                    tracing::info!(
                        wallet = after.wallet,
                        bank = after.bank,
                        stash = after.stash,
                        total = after.all,
                        "cash mod menu: chapter max verified after async commit"
                    );
                    with_menu(|m| {
                        m.wallet = Some(after.wallet);
                        m.status = format!(
                            "Maxed! Wallet {} | Bank {}",
                            format_dollars(after.wallet),
                            format_dollars(after.bank)
                        );
                        m.status_tone = CashTone::Ok;
                        m.push_overlay();
                    });
                }
                Err(status) => {
                    tracing::warn!(?status, "cash mod menu: post-commit read_totals failed");
                }
            }
        }
        if delta == 0 && !fill_max && !refresh {
            return;
        }
    }

    if auto_max && delta == 0 && !fill_max {
        // Wait until the 3D world is rendered AND inventory stays ready for 60 frames (~2s, before autosave).
        if !world_ready {
            AUTO_READY_TICKS.store(0, Ordering::Release);
            if !refresh {
                return;
            }
        } else {
            match unsafe { seh_cash::read_totals(fns) } {
                Ok(_) => {
                    let ticks = AUTO_READY_TICKS.fetch_add(1, Ordering::AcqRel) + 1;
                    if ticks >= 60 {
                        AUTO_FILL_MAX.store(false, Ordering::Release);
                        match unsafe { submit_chapter_max(fns) } {
                            Ok((before, wallet_req, bank_req, stash_req)) => {
                                tracing::info!(
                                    wallet_before = before.wallet,
                                    bank_before = before.bank,
                                    stash_before = before.stash,
                                    total_before = before.all,
                                    wallet_req,
                                    bank_req,
                                    stash_req,
                                    "cash mod menu: LARP_GRANT_MAX_CASH submitted chapter max transactions"
                                );
                                POST_COMMIT_TICKS.store(60, Ordering::Release);
                                HAS_WORK.store(true, Ordering::Release);
                            }
                            Err(status) => {
                                HAS_WORK.store(false, Ordering::Release);
                                tracing::warn!(?status, "cash mod menu: LARP_GRANT_MAX_CASH failed");
                            }
                        }
                    }
                }
                Err(_) => {
                    AUTO_READY_TICKS.store(0, Ordering::Release);
                }
            }
            if !refresh {
                return;
            }
        }
    }

    if fill_max {
        match unsafe { submit_chapter_max(fns) } {
            Ok((before, wallet_req, bank_req, stash_req)) => {
                tracing::info!(
                    wallet_before = before.wallet,
                    bank_before = before.bank,
                    stash_before = before.stash,
                    wallet_req,
                    bank_req,
                    stash_req,
                    "cash mod menu: submitted chapter max transactions"
                );
                POST_COMMIT_TICKS.store(45, Ordering::Release);
                HAS_WORK.store(true, Ordering::Release);
                with_menu(|m| {
                    m.status = format!(
                        "Crediting +{} wallet, +{} bank...",
                        format_dollars(wallet_req),
                        format_dollars(bank_req)
                    );
                    m.status_tone = CashTone::Muted;
                    m.push_overlay();
                });
            }
            Err(status) => {
                tracing::warn!(?status, "cash mod menu: submit_chapter_max failed");
                with_menu(|m| {
                    m.status = "Load into the 3D world and try again".into();
                    m.status_tone = CashTone::Warn;
                    m.push_overlay();
                });
            }
        }
        return;
    }

    if delta != 0 {
        // SAFETY: `fns` pointers were verified against retail build 1.0.2.1 prologues
        // before title execution, and the call is wrapped in a C SEH frame.
        let result = unsafe { seh_cash::apply_delta(fns, delta) };
        match result {
            Ok((tx_id, wallet_after)) => {
                tracing::info!(
                    delta,
                    tx_id,
                    wallet = wallet_after,
                    "cash mod menu: wallet transaction succeeded"
                );
                let msg = if delta > 0 {
                    format!("+{} added! (Wallet: {})", format_dollars(delta), format_dollars(wallet_after))
                } else {
                    format!("{} removed! (Wallet: {})", format_dollars(delta), format_dollars(wallet_after))
                };
                with_menu(|m| {
                    m.wallet = Some(wallet_after);
                    m.status = msg;
                    m.status_tone = CashTone::Ok;
                    m.push_overlay();
                });
            }
            Err(status) => {
                let current_wallet = unsafe { seh_cash::read_wallet(fns) }.ok();
                tracing::warn!(delta, ?status, ?current_wallet, "cash mod menu: transaction failed");
                let (msg, tone) = match status {
                    CashStatus::NoInventory | CashStatus::NotReady | CashStatus::NoQuery => {
                        ("Load into the 3D world and try again".into(), CashTone::Warn)
                    }
                    CashStatus::Rejected => (
                        "Rejected - check wallet limit or balance".into(),
                        CashTone::Warn,
                    ),
                    CashStatus::Faulted => {
                        ("Transaction error (SEH protected)".into(), CashTone::Danger)
                    }
                    CashStatus::InvalidArg | CashStatus::Ok => {
                        ("Invalid amount".into(), CashTone::Danger)
                    }
                };
                with_menu(|m| {
                    if current_wallet.is_some() {
                        m.wallet = current_wallet;
                    }
                    m.status = msg;
                    m.status_tone = tone;
                    m.push_overlay();
                });
            }
        }
    } else if refresh {
        // SAFETY: verified build 1.0.2.1 entry points inside C SEH guard.
        let result = unsafe { seh_cash::read_wallet(fns) };
        with_menu(|m| {
            match result {
                Ok(w) => {
                    m.wallet = Some(w);
                    if m.status_tone == CashTone::Warn {
                        m.status = "Type amount (0-9) and press Enter".into();
                        m.status_tone = CashTone::Muted;
                    }
                }
                Err(CashStatus::NoInventory | CashStatus::NotReady) => {
                    m.wallet = None;
                    m.status = "Load into the 3D world to edit cash".into();
                    m.status_tone = CashTone::Warn;
                }
                Err(_) => {}
            }
            m.push_overlay();
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    static TEST_LOCK: Mutex<()> = Mutex::new(());

    fn reset() {
        OPEN.store(false, Ordering::Release);
        HAS_WORK.store(false, Ordering::Release);
        REFRESH_WALLET.store(false, Ordering::Release);
        PENDING_DELTA.store(0, Ordering::Release);
        with_menu(|m| *m = MenuState::default());
        larp_gpu::overlay::hide();
    }

    #[test]
    fn f1_opens_types_amount_submits_and_closes_cleanly() {
        let _guard = TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        reset();
        // Press F1 -> opens with default "100".
        let out = poll_input(&[VK_F1], 0);
        assert!(out.open);
        assert!(is_open());
        // Release F1.
        assert!(poll_input(&[], 0).open);
        // Clear default with Delete, then type "250" (top row + numpad).
        assert!(poll_input(&[0x2E], 0).open);
        assert!(poll_input(&[], 0).open);
        for vk in [b'2', 0x65 /* numpad 5 */, b'0'] {
            assert!(poll_input(&[vk], 0).open);
            assert!(poll_input(&[], 0).open);
        }
        with_menu(|m| assert_eq!(m.digits, "250"));

        // Press Enter -> queues +250.
        assert!(poll_input(&[0x0D], 0).open);
        assert_eq!(PENDING_DELTA.load(Ordering::Acquire), 250);
        assert!(HAS_WORK.load(Ordering::Acquire));
        assert!(poll_input(&[], 0).open);

        // Press Escape -> closes and suppresses Esc while still held.
        let out = poll_input(&[0x1B], 0);
        assert!(!out.open);
        assert_eq!(out.suppress_vk, Some(0x1B));
        assert!(!is_open());
        // Release Esc -> suppression clears.
        let out = poll_input(&[], 0);
        assert!(!out.open);
        assert_eq!(out.suppress_vk, None);
    }

    #[test]
    fn minus_toggles_subtract_and_arrows_cycle_presets() {
        let _guard = TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        reset();
        assert!(poll_input(&[VK_F1], 0).open);
        assert!(poll_input(&[], 0).open);

        // Default is 100 -> Up moves to 500 -> Up moves to 1000.
        assert!(poll_input(&[0x26], 0).open);
        assert!(poll_input(&[], 0).open);
        with_menu(|m| assert_eq!(m.digits, "500"));

        assert!(poll_input(&[0x26], 0).open);
        assert!(poll_input(&[], 0).open);
        with_menu(|m| assert_eq!(m.digits, "1000"));

        // '-' toggles subtract mode, Enter queues -1000.
        assert!(poll_input(&[0xBD], 0).open);
        assert!(poll_input(&[], 0).open);
        assert!(poll_input(&[0x0D], 0).open);
        assert_eq!(PENDING_DELTA.load(Ordering::Acquire), -1000);

        // Close with F1.
        let out = poll_input(&[VK_F1], 0);
        assert!(!out.open);
        assert_eq!(out.suppress_vk, Some(VK_F1));
        assert!(!poll_input(&[], 0).open);
    }
}
