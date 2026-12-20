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

// SEH-guarded in-game wallet helpers for the F1 Cash Mod Menu (build 1.0.2.1).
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
} LarpCashFns;

typedef void *(*LarpLocalInventoryFn)(void);
typedef uint32_t (*LarpInventoryReadyFn)(uint32_t id, uint64_t storage);
typedef int64_t (*LarpQuantitySumFn)(void *inventory, uint32_t item, uint32_t pathset);
typedef void (*LarpPayCreditFn)(uint64_t query, uint32_t *tx_id, uint32_t item, int64_t amount,
                                uint32_t reason, const uint8_t *flags);
typedef void (*LarpPayOutFn)(uint64_t transactions, uint32_t *tx_id, uint32_t item, int64_t amount,
                             uint32_t reason, const uint8_t *flags);
typedef int64_t (*LarpTotalFn)(void);
typedef void (*LarpHudWalletUpdatedFn)(int64_t total, int64_t cash, int64_t stash, int64_t bank);

static const uint32_t LARP_CURRENCY_CASH = 0x7C407083u;
static const uint32_t LARP_PATHSET_WALLET = 0x96F2DE61u;
static const uint32_t LARP_PAY_CREDIT_REASON = 0xBC9403C8u;
static const uint32_t LARP_PAY_OUT_REASON = 0x518E5C1Cu;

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
