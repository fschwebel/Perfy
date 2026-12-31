// Perfy Ryzen Master shim (first-party). Calls the user-installed AMD Ryzen Master Monitoring SDK through
// its C++ interfaces and exposes the C ABI of rm_shim.h. The SDK headers are only #included at build
// time from PERFY_RMSDK_DIR (build.rs, feature `rmsdk`); none is committed.
//
// Diagnostics: perfy_rm_init_diag records the stage reached, Init's return value, GetLastError right
// after it, its duration and, through a vectored exception handler registered only for the duration of
// the call, the first-chance exceptions and OutputDebugString texts of every thread (M0b.5b);
// perfy_rm_read_cpu_diag does the same around GetCPUParameters, and perfy_rm_cpu_identity calls the CPU
// device's read-only identity getters (#148, rm_probe only).
//
// Containment: every export is split in two. The inner function catches every C++ exception
// (try/catch(...)); the outer extern "C" function wraps it in __try/__except, so neither a C++ exception
// nor a structured exception (access violation, ...) ever unwinds into Rust. A structured exception
// poisons the shim, because the SDK's state is unknown afterwards.
//
// Built with cl.exe /EHsc /std:c++17 /guard:cf /W4 /WX, static CRT (/MT, DEC-186); the broker links with
// /CETCOMPAT.

// The design asks for RMRONLYSDK before the SDK headers (the monitoring-only part of the interfaces).
// The public SDK 3.1.1.5478 headers do not test it; the layout assertions below are what protects the
// record against another header flavour.
#define RMRONLYSDK 1

#ifndef WIN32_LEAN_AND_MEAN
#define WIN32_LEAN_AND_MEAN
#endif
#ifndef NOMINMAX
#define NOMINMAX
#endif
#include <windows.h>

#include <cstddef>
#include <cstring>

#include "ICPUEx.h"
#include "IDeviceManager.h"
#include "IPlatform.h"

#include "rm_shim.h"

// Layout of the public SDK 3.1.1.5478 headers (x64, MSVC), read from IDevice.h on 2026-10-03. A header
// of another flavour (for example the full SDK's) fails these assertions instead of shifting fields.
static_assert(sizeof(void *) == 8, "x64 only");
static_assert(sizeof(OCMode) == 4, "OCMode");
static_assert(sizeof(EffectiveFreqData) == 40, "EffectiveFreqData: uLength + 4 array pointers");
static_assert(offsetof(EffectiveFreqData, uLength) == 0, "uLength");
static_assert(offsetof(EffectiveFreqData, dFreq) == 8, "dFreq");
static_assert(offsetof(EffectiveFreqData, dState) == 16, "dState");
static_assert(offsetof(EffectiveFreqData, dCurrentFreq) == 24, "dCurrentFreq");
static_assert(offsetof(EffectiveFreqData, dCurrentTemp) == 32, "dCurrentTemp");
static_assert(sizeof(CPUParameters) == 192, "CPUParameters");
static_assert(offsetof(CPUParameters, eMode) == 0, "eMode");
static_assert(offsetof(CPUParameters, stFreqData) == 8, "stFreqData");
static_assert(offsetof(CPUParameters, dPeakCoreVoltage) == 48, "dPeakCoreVoltage");
static_assert(offsetof(CPUParameters, dPeakCoreVoltage_1) == 56, "dPeakCoreVoltage_1");
static_assert(offsetof(CPUParameters, dSocVoltage) == 64, "dSocVoltage");
static_assert(offsetof(CPUParameters, dTemperature) == 72, "dTemperature");
static_assert(offsetof(CPUParameters, dAvgCoreVoltage) == 80, "dAvgCoreVoltage");
static_assert(offsetof(CPUParameters, dAvgCoreVoltage_1) == 88, "dAvgCoreVoltage_1");
static_assert(offsetof(CPUParameters, dPeakSpeed) == 96, "dPeakSpeed");
static_assert(offsetof(CPUParameters, fPPTLimit) == 104, "fPPTLimit");
static_assert(offsetof(CPUParameters, fPPTValue) == 108, "fPPTValue");
static_assert(offsetof(CPUParameters, fTDCLimit_VDD) == 112, "fTDCLimit_VDD");
static_assert(offsetof(CPUParameters, fTDCValue_VDD) == 116, "fTDCValue_VDD");
static_assert(offsetof(CPUParameters, fTDCValue_VDD_1) == 120, "fTDCValue_VDD_1");
static_assert(offsetof(CPUParameters, fEDCLimit_VDD) == 124, "fEDCLimit_VDD");
static_assert(offsetof(CPUParameters, fEDCValue_VDD) == 128, "fEDCValue_VDD");
static_assert(offsetof(CPUParameters, fEDCValue_VDD_1) == 132, "fEDCValue_VDD_1");
static_assert(offsetof(CPUParameters, fcHTCLimit) == 136, "fcHTCLimit");
static_assert(offsetof(CPUParameters, fFCLKP0Freq) == 140, "fFCLKP0Freq");
static_assert(offsetof(CPUParameters, fCCLK_Fmax) == 144, "fCCLK_Fmax");
static_assert(offsetof(CPUParameters, fTDCLimit_SOC) == 148, "fTDCLimit_SOC");
static_assert(offsetof(CPUParameters, fTDCValue_SOC) == 152, "fTDCValue_SOC");
static_assert(offsetof(CPUParameters, fEDCLimit_SOC) == 156, "fEDCLimit_SOC");
static_assert(offsetof(CPUParameters, fEDCValue_SOC) == 160, "fEDCValue_SOC");
static_assert(offsetof(CPUParameters, fVDDCR_VDD_Power) == 164, "fVDDCR_VDD_Power");
static_assert(offsetof(CPUParameters, fVDDCR_SOC_Power) == 168, "fVDDCR_SOC_Power");
static_assert(offsetof(CPUParameters, fTDCLimit_CCD) == 172, "fTDCLimit_CCD");
static_assert(offsetof(CPUParameters, fTDCValue_CCD) == 176, "fTDCValue_CCD");
static_assert(offsetof(CPUParameters, fEDCLimit_CCD) == 180, "fEDCLimit_CCD");
static_assert(offsetof(CPUParameters, fEDCValue_CCD) == 184, "fEDCValue_CCD");

// The record shared with Rust (src/rmsdk.rs asserts the same values).
static_assert(sizeof(PerfyRmCpuRecord) == 2216, "PerfyRmCpuRecord");
static_assert(offsetof(PerfyRmCpuRecord, peak_core_voltage) == 24, "peak_core_voltage");
static_assert(offsetof(PerfyRmCpuRecord, ppt_limit) == 80, "ppt_limit");
static_assert(offsetof(PerfyRmCpuRecord, edc_value_ccd) == 160, "edc_value_ccd");
static_assert(offsetof(PerfyRmCpuRecord, effective_freq) == 168, "effective_freq");
static_assert(offsetof(PerfyRmCpuRecord, c0_residency) == 680, "c0_residency");
static_assert(offsetof(PerfyRmCpuRecord, current_freq) == 1192, "current_freq");
static_assert(offsetof(PerfyRmCpuRecord, current_temp) == 1704, "current_temp");
static_assert(sizeof(PerfyRmDiagEvent) == 136, "PerfyRmDiagEvent");
static_assert(offsetof(PerfyRmDiagEvent, text) == 16, "text");
static_assert(sizeof(PerfyRmInitDiag) == 2216, "PerfyRmInitDiag");
static_assert(offsetof(PerfyRmInitDiag, events) == 40, "events");
static_assert(sizeof(PerfyRmCpuIdentity) == 32, "PerfyRmCpuIdentity");
static_assert(offsetof(PerfyRmCpuIdentity, stepping) == 28, "stepping");
static_assert(sizeof(unsigned long) == sizeof(uint32_t), "LLP64: the SDK's unsigned long is 32 bits");

namespace {

using GetPlatformFn = IPlatform &(*)(void);

IPlatform *g_platform = nullptr;
ICPUEx *g_cpu = nullptr;
bool g_poisoned = false;
DWORD g_seh_code = 0;

// Diagnostics (M0b.5b): first-chance events of every thread while the SDK initialises. The handler only
// copies into this fixed storage and always continues the search; it records only while g_diag_active
// is set.
volatile LONG g_diag_active = 0;
volatile LONG g_events_seen = 0;
PerfyRmDiagEvent g_events[PERFY_RM_DIAG_MAX_EVENTS];

constexpr DWORD kDbgPrint = 0x40010006UL;     // DBG_PRINTEXCEPTION_C: OutputDebugStringA
constexpr DWORD kDbgPrintWide = 0x4001000AUL; // DBG_PRINTEXCEPTION_WIDE_C: OutputDebugStringW
constexpr DWORD kCppException = 0xE06D7363UL; // MSVC C++ throw

// Printable ASCII copy of at most `limit` bytes of `text` (stops at a NUL), '?' for other bytes, line
// breaks and tabs as spaces, trailing spaces removed, NUL-terminated.
void copy_text(char *to, const char *text, ULONG_PTR limit) {
    uint32_t n = 0;
    if (text != nullptr) {
        for (ULONG_PTR i = 0; i < limit && n + 1 < PERFY_RM_DIAG_TEXT; ++i) {
            const unsigned char c = static_cast<unsigned char>(text[i]);
            if (c == 0) {
                break;
            }
            if (c >= 0x20 && c < 0x7F) {
                to[n++] = static_cast<char>(c);
            } else if (c == '\r' || c == '\n' || c == '\t') {
                to[n++] = ' ';
            } else {
                to[n++] = '?';
            }
        }
    }
    while (n > 0 && to[n - 1] == ' ') {
        --n;
    }
    to[n] = '\0';
}

LONG CALLBACK diag_handler(EXCEPTION_POINTERS *info) {
    if (InterlockedCompareExchange(&g_diag_active, 0, 0) == 0 || info == nullptr ||
        info->ExceptionRecord == nullptr) {
        return EXCEPTION_CONTINUE_SEARCH;
    }
    const DWORD saved = GetLastError();
    const EXCEPTION_RECORD *r = info->ExceptionRecord;
    // OutputDebugStringW raises the wide form first and, with no debugger, the ANSI form next: only the
    // ANSI form is recorded, so that each string counts once.
    if (r->ExceptionCode != kDbgPrintWide) {
        const LONG n = InterlockedIncrement(&g_events_seen);
        if (n > 0 && static_cast<ULONG>(n) <= PERFY_RM_DIAG_MAX_EVENTS) {
            PerfyRmDiagEvent &e = g_events[n - 1];
            e.code = r->ExceptionCode;
            if (r->ExceptionCode == kDbgPrint && r->NumberParameters >= 2) {
                e.kind = PERFY_RM_EVENT_DEBUG_STRING;
                e.origin = 0;
                // Parameter 0: length including the NUL; parameter 1: the string OutputDebugStringA was
                // given (it measured the string before raising).
                copy_text(e.text, reinterpret_cast<const char *>(r->ExceptionInformation[1]),
                          r->ExceptionInformation[0]);
            } else {
                e.kind = PERFY_RM_EVENT_EXCEPTION;
                e.origin = (r->ExceptionCode == kCppException && r->NumberParameters >= 4)
                               ? static_cast<uint64_t>(r->ExceptionInformation[3])
                               : reinterpret_cast<uint64_t>(r->ExceptionAddress);
                e.text[0] = '\0';
            }
        }
    }
    SetLastError(saved);
    return EXCEPTION_CONTINUE_SEARCH;
}

// Clears the event storage and registers the handler first in the chain; null if it cannot be
// registered (then nothing is recorded).
void *diag_begin() {
    std::memset(g_events, 0, sizeof(g_events));
    InterlockedExchange(&g_events_seen, 0);
    InterlockedExchange(&g_diag_active, 1);
    void *handler = AddVectoredExceptionHandler(1, diag_handler);
    if (handler == nullptr) {
        InterlockedExchange(&g_diag_active, 0);
    }
    return handler;
}

// Stops recording, removes the handler and copies the events into *d.
void diag_end(void *handler, PerfyRmInitDiag *d) {
    InterlockedExchange(&g_diag_active, 0);
    if (handler == nullptr) {
        d->events_seen = 0xFFFFFFFFu; // the handler could not be registered: nothing was observed
        return;
    }
    RemoveVectoredExceptionHandler(handler);
    const ULONG seen = static_cast<ULONG>(InterlockedCompareExchange(&g_events_seen, 0, 0));
    d->events_seen = seen;
    d->events_stored = seen < PERFY_RM_DIAG_MAX_EVENTS ? seen : PERFY_RM_DIAG_MAX_EVENTS;
    std::memcpy(d->events, g_events, sizeof(PerfyRmDiagEvent) * d->events_stored);
}

int32_t init_inner(void *get_platform, PerfyRmInitDiag *d) {
    try {
        if (get_platform == nullptr) {
            return PERFY_RM_E_ARGUMENT;
        }
        if (g_platform != nullptr) {
            return PERFY_RM_E_STATE;
        }
        d->stage = PERFY_RM_STAGE_GET_PLATFORM;
        GetPlatformFn get = reinterpret_cast<GetPlatformFn>(get_platform);
        IPlatform &platform = get();
        // No board vendor, CPU device only: the BIOS device is not needed for GetCPUParameters.
        d->stage = PERFY_RM_STAGE_INIT;
        SetLastError(0);
        const ULONGLONG t0 = GetTickCount64();
        const bool ok = platform.Init(nullptr, true);
        d->last_error = GetLastError();
        const ULONGLONG ms = GetTickCount64() - t0;
        d->init_ms = ms > 0xFFFFFFFFull ? 0xFFFFFFFFu : static_cast<uint32_t>(ms);
        d->init_returned = ok ? 1 : 0;
        if (!ok) {
            return PERFY_RM_E_INIT_FAILED;
        }
        d->stage = PERFY_RM_STAGE_GET_DEVICE;
        IDevice *device = platform.GetIDeviceManager().GetDevice(dtCPU, 0);
        if (device != nullptr) {
            d->device_type = static_cast<uint32_t>(device->GetType());
        }
        if (device == nullptr || device->GetType() != dtCPU) {
            platform.UnInit();
            return PERFY_RM_E_NO_CPU;
        }
        g_platform = &platform;
        // The device of type dtCPU implements ICPUEx (DeviceType.h: "each device type has a
        // corresponding interface class").
        g_cpu = static_cast<ICPUEx *>(device);
        d->stage = PERFY_RM_STAGE_DONE;
        return PERFY_RM_OK;
    } catch (...) {
        return PERFY_RM_E_CPP_EXCEPTION;
    }
}

void copy_array(double *to, const double *from, uint32_t count, uint32_t flag, uint32_t &flags) {
    if (from != nullptr) {
        std::memcpy(to, from, sizeof(double) * count);
        flags |= flag;
    }
}

int32_t read_inner(PerfyRmCpuRecord *out) {
    try {
        if (out == nullptr) {
            return PERFY_RM_E_ARGUMENT;
        }
        std::memset(out, 0, sizeof(*out));
        out->abi_version = PERFY_RM_ABI_VERSION;
        if (g_cpu == nullptr) {
            return PERFY_RM_E_STATE;
        }
        CPUParameters p;
        std::memset(&p, 0, sizeof(p));
        const int status = g_cpu->GetCPUParameters(p);
        out->sdk_status = status;
        if (status != 0) {
            return PERFY_RM_E_SDK;
        }
        // Everything is copied now: the arrays belong to the SDK and may change on the next call.
        out->oc_mode = p.eMode.uOCMode;
        out->cores_reported = p.stFreqData.uLength;
        const uint32_t n = p.stFreqData.uLength < PERFY_RM_MAX_CORES ? p.stFreqData.uLength
                                                                     : PERFY_RM_MAX_CORES;
        out->core_count = n;
        copy_array(out->effective_freq, p.stFreqData.dFreq, n, PERFY_RM_HAS_EFFECTIVE_FREQ,
                   out->array_flags);
        copy_array(out->c0_residency, p.stFreqData.dState, n, PERFY_RM_HAS_C0_RESIDENCY,
                   out->array_flags);
        copy_array(out->current_freq, p.stFreqData.dCurrentFreq, n, PERFY_RM_HAS_CURRENT_FREQ,
                   out->array_flags);
        copy_array(out->current_temp, p.stFreqData.dCurrentTemp, n, PERFY_RM_HAS_CURRENT_TEMP,
                   out->array_flags);
        out->peak_core_voltage = p.dPeakCoreVoltage;
        out->peak_core_voltage_1 = p.dPeakCoreVoltage_1;
        out->soc_voltage = p.dSocVoltage;
        out->temperature = p.dTemperature;
        out->avg_core_voltage = p.dAvgCoreVoltage;
        out->avg_core_voltage_1 = p.dAvgCoreVoltage_1;
        out->peak_speed = p.dPeakSpeed;
        out->ppt_limit = p.fPPTLimit;
        out->ppt_value = p.fPPTValue;
        out->tdc_limit_vdd = p.fTDCLimit_VDD;
        out->tdc_value_vdd = p.fTDCValue_VDD;
        out->tdc_value_vdd_1 = p.fTDCValue_VDD_1;
        out->edc_limit_vdd = p.fEDCLimit_VDD;
        out->edc_value_vdd = p.fEDCValue_VDD;
        out->edc_value_vdd_1 = p.fEDCValue_VDD_1;
        out->chtc_limit = p.fcHTCLimit;
        out->fclk_p0_freq = p.fFCLKP0Freq;
        out->cclk_fmax = p.fCCLK_Fmax;
        out->tdc_limit_soc = p.fTDCLimit_SOC;
        out->tdc_value_soc = p.fTDCValue_SOC;
        out->edc_limit_soc = p.fEDCLimit_SOC;
        out->edc_value_soc = p.fEDCValue_SOC;
        out->vddcr_vdd_power = p.fVDDCR_VDD_Power;
        out->vddcr_soc_power = p.fVDDCR_SOC_Power;
        out->tdc_limit_ccd = p.fTDCLimit_CCD;
        out->tdc_value_ccd = p.fTDCValue_CCD;
        out->edc_limit_ccd = p.fEDCLimit_CCD;
        out->edc_value_ccd = p.fEDCValue_CCD;
        return PERFY_RM_OK;
    } catch (...) {
        return PERFY_RM_E_CPP_EXCEPTION;
    }
}

// #148: read-only getters of the CPU device, one call each, in this order; a getter after a throw keeps
// PERFY_RM_NOT_CALLED.
int32_t identity_inner(PerfyRmCpuIdentity *out) {
    try {
        if (out == nullptr) {
            return PERFY_RM_E_ARGUMENT;
        }
        std::memset(out, 0, sizeof(*out));
        out->core_count_status = PERFY_RM_NOT_CALLED;
        out->family_status = PERFY_RM_NOT_CALLED;
        out->model_status = PERFY_RM_NOT_CALLED;
        out->stepping_status = PERFY_RM_NOT_CALLED;
        if (g_cpu == nullptr) {
            return PERFY_RM_E_STATE;
        }
        unsigned int cores = 0;
        out->core_count_status = g_cpu->GetCoreCount(cores);
        out->core_count = cores;
        unsigned long value = 0;
        out->family_status = g_cpu->GetFamily(value);
        out->family = static_cast<uint32_t>(value);
        value = 0;
        out->model_status = g_cpu->GetModel(value);
        out->model = static_cast<uint32_t>(value);
        value = 0;
        out->stepping_status = g_cpu->GetStepping(value);
        out->stepping = static_cast<uint32_t>(value);
        return PERFY_RM_OK;
    } catch (...) {
        return PERFY_RM_E_CPP_EXCEPTION;
    }
}

int32_t shutdown_inner() {
    try {
        if (g_platform == nullptr) {
            return PERFY_RM_E_STATE;
        }
        IPlatform *platform = g_platform;
        g_cpu = nullptr;
        g_platform = nullptr;
        return platform->UnInit() ? PERFY_RM_OK : PERFY_RM_E_SDK;
    } catch (...) {
        return PERFY_RM_E_CPP_EXCEPTION;
    }
}

// Exception filter: records the code and handles every structured exception. Exceptions raised with
// __fastfail never reach a filter and end the process, which is the intended outcome for them.
int record_seh(DWORD code) {
    g_seh_code = code;
    return EXCEPTION_EXECUTE_HANDLER;
}

int32_t init_seh(void *get_platform, PerfyRmInitDiag *d) {
    __try {
        return init_inner(get_platform, d);
    } __except (record_seh(GetExceptionCode())) {
        g_poisoned = true;
        return PERFY_RM_E_SEH;
    }
}

int32_t read_seh(PerfyRmCpuRecord *out) {
    __try {
        return read_inner(out);
    } __except (record_seh(GetExceptionCode())) {
        g_poisoned = true;
        return PERFY_RM_E_SEH;
    }
}

} // namespace

extern "C" int32_t perfy_rm_init_diag(void *get_platform, PerfyRmInitDiag *diag) {
    PerfyRmInitDiag local;
    PerfyRmInitDiag *d = diag != nullptr ? diag : &local;
    std::memset(d, 0, sizeof(*d));
    d->diag_version = PERFY_RM_DIAG_VERSION;
    d->init_returned = -1;
    d->device_type = 0xFFFFFFFFu;
    if (g_poisoned) {
        d->result = PERFY_RM_E_POISONED;
        return PERFY_RM_E_POISONED;
    }
    // M0b5B-F04: the vectored handler is registered only when the caller asked for diagnostics, so the
    // production path (perfy_rm_init, M4b) never installs a process-wide handler.
    void *handler = diag != nullptr ? diag_begin() : nullptr;
    const int32_t result = init_seh(get_platform, d);
    if (diag != nullptr) {
        diag_end(handler, d);
    }
    d->result = result;
    d->seh_code = result == PERFY_RM_E_SEH ? g_seh_code : 0;
    return result;
}

extern "C" int32_t perfy_rm_init(void *get_platform) {
    return perfy_rm_init_diag(get_platform, nullptr);
}

extern "C" int32_t perfy_rm_read_cpu(PerfyRmCpuRecord *out) {
    if (g_poisoned) {
        return PERFY_RM_E_POISONED;
    }
    return read_seh(out);
}

extern "C" int32_t perfy_rm_read_cpu_diag(PerfyRmCpuRecord *out, PerfyRmInitDiag *diag) {
    PerfyRmInitDiag local;
    PerfyRmInitDiag *d = diag != nullptr ? diag : &local;
    std::memset(d, 0, sizeof(*d));
    d->diag_version = PERFY_RM_DIAG_VERSION;
    d->init_returned = -1;
    d->device_type = 0xFFFFFFFFu;
    d->stage = PERFY_RM_STAGE_READ;
    if (g_poisoned) {
        d->result = PERFY_RM_E_POISONED;
        return PERFY_RM_E_POISONED;
    }
    // As in perfy_rm_init_diag (M0b5B-F04): the handler only when the caller asked for diagnostics.
    void *handler = diag != nullptr ? diag_begin() : nullptr;
    SetLastError(0);
    const ULONGLONG t0 = GetTickCount64();
    const int32_t result = read_seh(out);
    d->last_error = GetLastError();
    const ULONGLONG ms = GetTickCount64() - t0;
    d->init_ms = ms > 0xFFFFFFFFull ? 0xFFFFFFFFu : static_cast<uint32_t>(ms);
    if (diag != nullptr) {
        diag_end(handler, d);
    }
    d->result = result;
    d->seh_code = result == PERFY_RM_E_SEH ? g_seh_code : 0;
    return result;
}

extern "C" int32_t perfy_rm_cpu_identity(PerfyRmCpuIdentity *out) {
    if (g_poisoned) {
        return PERFY_RM_E_POISONED;
    }
    __try {
        return identity_inner(out);
    } __except (record_seh(GetExceptionCode())) {
        g_poisoned = true;
        return PERFY_RM_E_SEH;
    }
}

extern "C" int32_t perfy_rm_shutdown(void) {
    if (g_poisoned) {
        return PERFY_RM_E_POISONED;
    }
    __try {
        return shutdown_inner();
    } __except (record_seh(GetExceptionCode())) {
        g_poisoned = true;
        return PERFY_RM_E_SEH;
    }
}

extern "C" uint32_t perfy_rm_seh_code(void) {
    return g_seh_code;
}

extern "C" void perfy_rm_diag_info(uint32_t out[3]) {
    if (out == nullptr) {
        return;
    }
    out[0] = PERFY_RM_DIAG_VERSION;
    out[1] = static_cast<uint32_t>(sizeof(PerfyRmInitDiag));
    out[2] = static_cast<uint32_t>(sizeof(PerfyRmDiagEvent));
}

extern "C" void perfy_rm_abi_info(uint32_t out[4]) {
    if (out == nullptr) {
        return;
    }
    out[0] = PERFY_RM_ABI_VERSION;
    out[1] = static_cast<uint32_t>(sizeof(PerfyRmCpuRecord));
    out[2] = static_cast<uint32_t>(sizeof(CPUParameters));
    out[3] = static_cast<uint32_t>(sizeof(EffectiveFreqData));
}
