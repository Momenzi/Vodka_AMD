// AMD compiler guard adapted from iceboerg00/larp-amd fdfe2bd (GPL-3.0)
// via VGLALALA/vodka-rdna bbd26617. Keep the complete SEH frame in C:
// an exception must never unwind through a Rust callback.
#define COBJMACROS
#include <windows.h>
#include <d3d12.h>
#include <stdint.h>

typedef struct LarpCompilerFault {
    uintptr_t instruction;
    uintptr_t module_base;
    uintptr_t read_address;
} LarpCompilerFault;

// Also exercised with synthetic records by Rust tests. Only the known
// amdxc64 near-null read (e.g. 0x8) qualifies. Leave writes, execution,
// noncontinuable exceptions and faults in application code to Windows.
int larp_compiler_filter(const EXCEPTION_RECORD *record, HMODULE compiler, LarpCompilerFault *fault) {
    MEMORY_BASIC_INFORMATION region;
    if (!compiler || !record || record->ExceptionCode != EXCEPTION_ACCESS_VIOLATION ||
        record->ExceptionFlags != 0 || record->NumberParameters < 2 ||
        record->ExceptionInformation[0] != 0 || record->ExceptionInformation[1] >= 0x10000 ||
        !VirtualQuery(record->ExceptionAddress, &region, sizeof(region)) ||
        region.Type != MEM_IMAGE || region.AllocationBase != (void *)compiler) {
        return EXCEPTION_CONTINUE_SEARCH;
    }
    fault->instruction = (uintptr_t)record->ExceptionAddress;
    fault->module_base = (uintptr_t)compiler;
    fault->read_address = record->ExceptionInformation[1];
    return EXCEPTION_EXECUTE_HANDLER;
}

// Resolve the DLL only on a fault. The driver may load it lazily inside
// the first creation. Do not load a DLL or change its reference count.
static int filter(EXCEPTION_POINTERS *ep, LarpCompilerFault *fault) {
    if (ep->ExceptionRecord->ExceptionCode != EXCEPTION_ACCESS_VIOLATION)
        return EXCEPTION_CONTINUE_SEARCH;
    return larp_compiler_filter(ep->ExceptionRecord, GetModuleHandleW(L"amdxc64.dll"), fault);
}

// Only the COM call is protected. Descriptors, cache and error handling
// stay in the caller. A fault may leave a partially initialized output.
#define GUARDED_CREATE(name, device_type, desc_type, method)                     \
    HRESULT name(device_type *device, const desc_type *desc, REFIID iid,        \
                 void **out, LarpCompilerFault *fault) {                        \
        __try {                                                                \
            return method(device, desc, iid, out);                             \
        } __except (filter(GetExceptionInformation(), fault)) {               \
            *out = NULL;                                                       \
            return E_FAIL;                                                     \
        }                                                                      \
    }

GUARDED_CREATE(larp_guard_compute, ID3D12Device, D3D12_COMPUTE_PIPELINE_STATE_DESC,
               ID3D12Device_CreateComputePipelineState)
GUARDED_CREATE(larp_guard_graphics, ID3D12Device, D3D12_GRAPHICS_PIPELINE_STATE_DESC,
               ID3D12Device_CreateGraphicsPipelineState)
GUARDED_CREATE(larp_guard_stream, ID3D12Device2, D3D12_PIPELINE_STATE_STREAM_DESC,
               ID3D12Device2_CreatePipelineState)

// SEH-guarded in-game wallet & BuckMe bank helpers for the F1 Cash Mod Menu (build 1.0.2.1).
// Keep the complete __try / __except frame in C so exceptions never unwind through Rust.
typedef struct LarpCashFns {
    uintptr_t local_inventory;
    uintptr_t inventory_ready;
    uintptr_t quantity_sum;
    uintptr_t pay_credit;
    uintptr_t pay_out;
    uintptr_t no_transaction_id;
    uintptr_t cash_total;
    uintptr_t bank_total;
    uintptr_t stash_total;
    uintptr_t all_total;
    uintptr_t hud_wallet_updated;
    uintptr_t item_definition;
    uintptr_t bank_new_transaction;
    uintptr_t bank_find_slots;
    uintptr_t bank_make_change;
    uintptr_t bank_add_change;
    uintptr_t bank_free_change;
    uintptr_t bank_commit;
    uintptr_t bank_free;
    uintptr_t bank_no_item_id;
} LarpCashFns;

typedef struct LarpCashTotals {
    int64_t wallet;
    int64_t bank;
    int64_t stash;
    int64_t all;
} LarpCashTotals;

#define LARP_BANK_SLOT_ENTRY_SIZE 0x38u

typedef struct __declspec(align(16)) LarpBankSlotList {
    uint32_t capacity;
    uint32_t count;
    uint8_t *data;
    uint8_t own[4u * LARP_BANK_SLOT_ENTRY_SIZE];
} LarpBankSlotList;

typedef void *(*LarpLocalInventoryFn)(void);
typedef uint32_t (*LarpInventoryReadyFn)(uint32_t id, uint64_t storage);
typedef int64_t (*LarpQuantitySumFn)(void *inventory, uint32_t item, uint32_t pathset);
typedef void (*LarpPayCreditFn)(uint64_t query, uint32_t *tx_id, uint32_t item, int64_t amount,
                                uint32_t reason, const uint8_t *flags);
typedef void (*LarpPayOutFn)(uint64_t transactions, uint32_t *tx_id, uint32_t item, int64_t amount,
                             uint32_t reason, const uint8_t *flags);
typedef int64_t (*LarpTotalFn)(void);
typedef void (*LarpHudWalletUpdatedFn)(int64_t total, int64_t cash, int64_t stash, int64_t bank);
typedef const void *(*LarpItemDefFn)(uint32_t pathset);
typedef uint64_t (*LarpBankNewTxFn)(uint64_t query, uint32_t reason, uint8_t flags, uint32_t zero);
typedef uint8_t (*LarpBankFindSlotsFn)(uint64_t query, uint32_t item, int64_t amount,
                                       LarpBankSlotList *out, const void *def, void *snapshot);
typedef void (*LarpBankMakeChangeFn)(void *change, uint32_t item, int64_t amount,
                                     const uint8_t *slot, uint32_t slot_id, uint8_t p5,
                                     uint32_t reason, const uint8_t *id, uint64_t p8, uint8_t p9);
typedef void (*LarpBankAddChangeFn)(uint64_t tx, void *change, uint8_t flags);
typedef void (*LarpBankFreeChangeFn)(void *change);
typedef void (*LarpBankCommitFn)(uint64_t query, uint32_t *tx_id, uint64_t *tx);
typedef void (*LarpBankFreeFn)(void *ptr);

static const uint32_t LARP_CURRENCY_CASH = 0x7C407083u;
static const uint32_t LARP_PATHSET_WALLET = 0x96F2DE61u;
static const uint32_t LARP_PATHSET_BANK = 0x545AA73Au;
static const uint32_t LARP_PATHSET_BANK_SECONDARY = 0x3CC9BCDCu;
static const uint32_t LARP_PATHSET_STASH = 0xA1768710u;
static const uint32_t LARP_PAY_CREDIT_REASON = 0xBC9403C8u;
static const uint32_t LARP_PAY_OUT_REASON = 0x518E5C1Cu;
static const int64_t LARP_CASH_MAX_BALANCE = 999999999ll;

enum {
    LARP_CASH_OK = 0,
    LARP_CASH_NO_INVENTORY = 1,
    LARP_CASH_NOT_READY = 2,
    LARP_CASH_NO_QUERY = 3,
    LARP_CASH_REJECTED = 4,
    LARP_CASH_FAULTED = 5,
    LARP_CASH_INVALID_ARG = 6,
};

static int larp_cash_fetch_inventory(const LarpCashFns *fns, uint8_t **out_inv) {
    LarpLocalInventoryFn get_inv = (LarpLocalInventoryFn)fns->local_inventory;
    LarpInventoryReadyFn is_ready = (LarpInventoryReadyFn)fns->inventory_ready;
    if (!get_inv || !is_ready) {
        return LARP_CASH_INVALID_ARG;
    }
    uint8_t *inv = (uint8_t *)get_inv();
    if ((uintptr_t)inv < 0x10000u) {
        return LARP_CASH_NO_INVENTORY;
    }
    uint32_t inv_id = 0;
    uint64_t storage = 0;
    memcpy(&inv_id, inv + 0x0Cu, sizeof(inv_id));
    memcpy(&storage, inv + 0x10u, sizeof(storage));
    if (is_ready(inv_id, storage) == 0u) {
        return LARP_CASH_NOT_READY;
    }
    *out_inv = inv;
    return LARP_CASH_OK;
}

static void larp_cash_notify_hud_unchecked(const LarpCashFns *fns) {
    if (!fns->hud_wallet_updated || !fns->cash_total || !fns->bank_total ||
        !fns->stash_total || !fns->all_total) {
        return;
    }
    int64_t cash = ((LarpTotalFn)fns->cash_total)();
    int64_t bank = ((LarpTotalFn)fns->bank_total)();
    int64_t stash = ((LarpTotalFn)fns->stash_total)();
    int64_t total = ((LarpTotalFn)fns->all_total)();
    ((LarpHudWalletUpdatedFn)fns->hud_wallet_updated)(total, cash, stash, bank);
}

int32_t larp_cash_read_wallet(const LarpCashFns *fns, int64_t *out_wallet) {
    if (!fns || !out_wallet || !fns->quantity_sum) {
        return LARP_CASH_INVALID_ARG;
    }
    __try {
        uint8_t *inv = NULL;
        int rc = larp_cash_fetch_inventory(fns, &inv);
        if (rc != LARP_CASH_OK) {
            return rc;
        }
        LarpQuantitySumFn qty = (LarpQuantitySumFn)fns->quantity_sum;
        *out_wallet = qty(inv, LARP_CURRENCY_CASH, LARP_PATHSET_WALLET);
        return LARP_CASH_OK;
    } __except (EXCEPTION_EXECUTE_HANDLER) {
        return LARP_CASH_FAULTED;
    }
}

int32_t larp_cash_read_totals(const LarpCashFns *fns, LarpCashTotals *out_totals) {
    if (!fns || !out_totals || !fns->quantity_sum) {
        return LARP_CASH_INVALID_ARG;
    }
    __try {
        uint8_t *inv = NULL;
        int rc = larp_cash_fetch_inventory(fns, &inv);
        if (rc != LARP_CASH_OK) {
            return rc;
        }
        LarpQuantitySumFn qty = (LarpQuantitySumFn)fns->quantity_sum;
        int64_t wallet = qty(inv, LARP_CURRENCY_CASH, LARP_PATHSET_WALLET);
        int64_t bank_p = qty(inv, LARP_CURRENCY_CASH, LARP_PATHSET_BANK);
        int64_t bank_s = qty(inv, LARP_CURRENCY_CASH, LARP_PATHSET_BANK_SECONDARY);
        int64_t stash = qty(inv, LARP_CURRENCY_CASH, LARP_PATHSET_STASH);
        int64_t bank = (bank_p >= 0 && bank_s >= 0) ? (bank_p + bank_s) : 0;
        out_totals->wallet = wallet;
        out_totals->bank = bank;
        out_totals->stash = stash >= 0 ? stash : 0;
        out_totals->all = fns->all_total ? ((LarpTotalFn)fns->all_total)() : (wallet + bank + out_totals->stash);
        return LARP_CASH_OK;
    } __except (EXCEPTION_EXECUTE_HANDLER) {
        return LARP_CASH_FAULTED;
    }
}

int32_t larp_cash_notify_hud(const LarpCashFns *fns) {
    if (!fns) {
        return LARP_CASH_INVALID_ARG;
    }
    __try {
        larp_cash_notify_hud_unchecked(fns);
        return LARP_CASH_OK;
    } __except (EXCEPTION_EXECUTE_HANDLER) {
        return LARP_CASH_FAULTED;
    }
}

// Queries RAGE 9's inventory slot table for the exact remaining capacity of `pathset`
// (wallet, BuckMe bank, or stash) and commits one official transaction filling it up to
// the current chapter's native cap (adapted from MIT VISE / ACDevkit).
int32_t larp_cash_fill_bucket(const LarpCashFns *fns, uint32_t pathset, int64_t max_amount,
                              int64_t *out_credited) {
    if (!fns || !out_credited || max_amount <= 0 || !fns->no_transaction_id ||
        !fns->item_definition || !fns->bank_new_transaction || !fns->bank_find_slots ||
        !fns->bank_make_change || !fns->bank_add_change || !fns->bank_free_change ||
        !fns->bank_commit || !fns->bank_free || !fns->bank_no_item_id) {
        return LARP_CASH_INVALID_ARG;
    }
    *out_credited = 0;
    __try {
        uint8_t *inv = NULL;
        int rc = larp_cash_fetch_inventory(fns, &inv);
        if (rc != LARP_CASH_OK) {
            return rc;
        }
        uint64_t query = 0;
        memcpy(&query, inv + 0x198u, sizeof(query));
        if (query < 0x10000u) {
            return LARP_CASH_NO_QUERY;
        }
        const void *def = ((LarpItemDefFn)fns->item_definition)(pathset);
        if (!def) {
            return LARP_CASH_REJECTED;
        }

        uint32_t none_tx = 0;
        memcpy(&none_tx, (const void *)fns->no_transaction_id, sizeof(none_tx));
        uint32_t tx_id = none_tx;

        LarpBankSlotList slots;
        memset(&slots, 0, sizeof(slots));
        slots.capacity = 4u;
        slots.data = slots.own;
        uint8_t found = ((LarpBankFindSlotsFn)fns->bank_find_slots)(
            query, LARP_CURRENCY_CASH, max_amount, &slots, def, NULL);

        int64_t fits = 0;
        if (found != 0u && slots.data != NULL && slots.count > 0u) {
            uint64_t tx = ((LarpBankNewTxFn)fns->bank_new_transaction)(
                query, LARP_PAY_CREDIT_REASON, 0u, 0u);
            if (tx >= 0x10000u) {
                for (uint32_t k = 0u; k < slots.count && k < 64u; ++k) {
                    const uint8_t *slot = slots.data + (size_t)k * LARP_BANK_SLOT_ENTRY_SIZE;
                    uint64_t key0 = 0, key1 = 0;
                    int64_t part = 0;
                    uint32_t slot_id = 0;
                    memcpy(&key0, slot + 0x00u, sizeof(key0));
                    memcpy(&key1, slot + 0x08u, sizeof(key1));
                    memcpy(&part, slot + 0x20u, sizeof(part));
                    memcpy(&slot_id, slot + 0x30u, sizeof(slot_id));
                    if (slot_id == 0u || key0 == 0u || key1 == 0u || part <= 0) {
                        continue;
                    }
                    __declspec(align(16)) uint8_t change[0x200];
                    __declspec(align(16)) uint8_t inst_id[16];
                    memset(change, 0, sizeof(change));
                    memcpy(inst_id, (const void *)fns->bank_no_item_id, sizeof(inst_id));
                    ((LarpBankMakeChangeFn)fns->bank_make_change)(
                        change, LARP_CURRENCY_CASH, part, slot, slot_id, 0u,
                        LARP_PAY_CREDIT_REASON, inst_id, 0u, 1u);
                    ((LarpBankAddChangeFn)fns->bank_add_change)(tx, change, 0u);
                    ((LarpBankFreeChangeFn)fns->bank_free_change)(change);
                    fits = (fits > LARP_CASH_MAX_BALANCE - part) ? LARP_CASH_MAX_BALANCE : (fits + part);
                }
                uint32_t change_count = 0;
                memcpy(&change_count, (const uint8_t *)(uintptr_t)tx + 0x16Cu, sizeof(change_count));
                if (change_count != 0u) {
                    ((LarpBankCommitFn)fns->bank_commit)(query, &tx_id, &tx);
                } else {
                    typedef void (*DeleteTxFn)(uint64_t, uint32_t);
                    const DeleteTxFn *vt = NULL;
                    memcpy(&vt, (const void *)(uintptr_t)tx, sizeof(vt));
                    if (vt && vt[3]) {
                        vt[3](tx, 1u);
                    }
                }
            }
        }
        if (slots.data != NULL && slots.data != slots.own) {
            ((LarpBankFreeFn)fns->bank_free)(slots.data);
        }
        if (tx_id != none_tx) {
            *out_credited = fits;
            larp_cash_notify_hud_unchecked(fns);
            return LARP_CASH_OK;
        }
        if (found != 0u && fits == 0) {
            *out_credited = 0;
            return LARP_CASH_OK;
        }
        return LARP_CASH_REJECTED;
    } __except (EXCEPTION_EXECUTE_HANDLER) {
        return LARP_CASH_FAULTED;
    }
}

int32_t larp_cash_apply_delta(const LarpCashFns *fns, int64_t delta, uint32_t *out_tx_id,
                              int64_t *out_wallet_after) {
    if (!fns || !out_tx_id || !out_wallet_after || delta == 0 || !fns->no_transaction_id ||
        !fns->quantity_sum) {
        return LARP_CASH_INVALID_ARG;
    }
    if (delta > 0 && !fns->pay_credit) {
        return LARP_CASH_INVALID_ARG;
    }
    if (delta < 0 && !fns->pay_out) {
        return LARP_CASH_INVALID_ARG;
    }
    __try {
        uint8_t *inv = NULL;
        int rc = larp_cash_fetch_inventory(fns, &inv);
        if (rc != LARP_CASH_OK) {
            return rc;
        }
        uint64_t query = 0;
        memcpy(&query, inv + 0x198u, sizeof(query));
        if (query < 0x10000u) {
            return LARP_CASH_NO_QUERY;
        }
        uint32_t none = 0;
        memcpy(&none, (const void *)fns->no_transaction_id, sizeof(none));
        uint32_t tx_id = none;
        if (delta > 0) {
            uint8_t flags[8] = {0};
            LarpPayCreditFn credit = (LarpPayCreditFn)fns->pay_credit;
            credit(query, &tx_id, LARP_CURRENCY_CASH, delta, LARP_PAY_CREDIT_REASON, flags);
        } else {
            LarpPayOutFn payout = (LarpPayOutFn)fns->pay_out;
            uint64_t transactions = (uint64_t)((uintptr_t)inv + 0x190u);
            payout(transactions, &tx_id, LARP_CURRENCY_CASH, -delta, LARP_PAY_OUT_REASON, NULL);
        }
        *out_tx_id = tx_id;
        LarpQuantitySumFn qty = (LarpQuantitySumFn)fns->quantity_sum;
        *out_wallet_after = qty(inv, LARP_CURRENCY_CASH, LARP_PATHSET_WALLET);
        if (tx_id == none) {
            return LARP_CASH_REJECTED;
        }
        larp_cash_notify_hud_unchecked(fns);
        return LARP_CASH_OK;
    } __except (EXCEPTION_EXECUTE_HANDLER) {
        return LARP_CASH_FAULTED;
    }
}
