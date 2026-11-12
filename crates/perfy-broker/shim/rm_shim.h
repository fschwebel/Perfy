/*
 * Perfy Ryzen Master shim: the C ABI between perfy-broker (Rust) and the first-party C++ code that calls
 * the user-installed AMD Ryzen Master Monitoring SDK. First-party file; it includes no SDK header.
 *
 * Rules (docs/design/security-architecture.md section 4, docs/design/sensors.md section 3.4):
 * - The shim never loads a DLL and never resolves an export: the caller verifies and loads Device.dll and
 *   Platform.dll (perfy_win::vendor) and passes the address of Platform.dll's GetPlatform export.
 * - C++ exceptions and structured exceptions never cross this boundary. A structured exception poisons
 *   the shim: every later call returns PERFY_RM_E_POISONED and the helper process must exit.
 * - Single-threaded: the caller serialises every call (perfy-broker's Shim type is neither Send nor Sync).
 * - The record has a fixed layout, asserted on both sides (rm_shim.cpp and src/rmsdk.rs).
 */
#ifndef PERFY_RM_SHIM_H
#define PERFY_RM_SHIM_H

#include <stdint.h>

#ifdef __cplusplus
extern "C" {
#endif

#define PERFY_RM_ABI_VERSION 1u
#define PERFY_RM_MAX_CORES 64u

/* Return codes. */
#define PERFY_RM_OK 0
#define PERFY_RM_E_ARGUMENT 1      /* null pointer argument */
#define PERFY_RM_E_STATE 2         /* not initialised, or initialised twice */
#define PERFY_RM_E_INIT_FAILED 3   /* IPlatform::Init returned false */
#define PERFY_RM_E_NO_CPU 4        /* the device manager has no CPU device 0 */
#define PERFY_RM_E_SDK 5           /* the SDK call failed; the record's sdk_status holds its status */
#define PERFY_RM_E_CPP_EXCEPTION 6 /* a C++ exception was caught inside the shim */
#define PERFY_RM_E_SEH 7           /* a structured exception was caught; the shim is now poisoned */
#define PERFY_RM_E_POISONED 8      /* an earlier structured exception poisoned the shim */

/* array_flags bits: which per-core arrays the SDK returned (non-null pointers). */
#define PERFY_RM_HAS_EFFECTIVE_FREQ 0x1u
#define PERFY_RM_HAS_C0_RESIDENCY 0x2u
#define PERFY_RM_HAS_CURRENT_FREQ 0x4u
#define PERFY_RM_HAS_CURRENT_TEMP 0x8u

/*
 * One GetCPUParameters sample, copied out of SDK-owned memory at once. Values are raw: -1 means "not
 * available" as the SDK reports it. Units: V, degrees Celsius, MHz, W, A, percent (C0 residency).
 */
typedef struct PerfyRmCpuRecord {
    uint32_t abi_version;    /* PERFY_RM_ABI_VERSION */
    int32_t sdk_status;      /* GetCPUParameters return value (0 = success) */
    uint32_t oc_mode;        /* OCMode bits as returned */
    uint32_t core_count;     /* valid entries in the per-core arrays: min(cores_reported, MAX_CORES) */
    uint32_t cores_reported; /* EffectiveFreqData.uLength as returned */
    uint32_t array_flags;    /* PERFY_RM_HAS_* */
    double peak_core_voltage;
    double peak_core_voltage_1;
    double soc_voltage;
    double temperature;
    double avg_core_voltage;
    double avg_core_voltage_1;
    double peak_speed;
    float ppt_limit;
    float ppt_value;
    float tdc_limit_vdd;
    float tdc_value_vdd;
    float tdc_value_vdd_1;
    float edc_limit_vdd;
    float edc_value_vdd;
    float edc_value_vdd_1;
    float chtc_limit;
    float fclk_p0_freq;
    float cclk_fmax;
    float tdc_limit_soc;
    float tdc_value_soc;
    float edc_limit_soc;
    float edc_value_soc;
    float vddcr_vdd_power;
    float vddcr_soc_power;
    float tdc_limit_ccd;
    float tdc_value_ccd;
    float edc_limit_ccd;
    float edc_value_ccd;
    uint32_t reserved;       /* zero; keeps the arrays 8-byte aligned */
    double effective_freq[PERFY_RM_MAX_CORES];
    double c0_residency[PERFY_RM_MAX_CORES];
    double current_freq[PERFY_RM_MAX_CORES];
    double current_temp[PERFY_RM_MAX_CORES];
} PerfyRmCpuRecord;

/* Init diagnostics (M0b.5b): what the shim observes around GetPlatform, IPlatform::Init and GetDevice. */
#define PERFY_RM_DIAG_VERSION 1u
#define PERFY_RM_DIAG_MAX_EVENTS 16u
#define PERFY_RM_DIAG_TEXT 120u

/* PerfyRmInitDiag.stage: the last stage entered. */
#define PERFY_RM_STAGE_NONE 0
#define PERFY_RM_STAGE_GET_PLATFORM 1
#define PERFY_RM_STAGE_INIT 2
#define PERFY_RM_STAGE_GET_DEVICE 3
#define PERFY_RM_STAGE_DONE 4
#define PERFY_RM_STAGE_READ 5 /* perfy_rm_read_cpu_diag: GetCPUParameters (#148) */

/* PerfyRmDiagEvent.kind */
#define PERFY_RM_EVENT_DEBUG_STRING 1 /* OutputDebugStringA/W (DBG_PRINTEXCEPTION_C): text holds it */
#define PERFY_RM_EVENT_EXCEPTION 2    /* any other first-chance exception, handled or not */

/* One first-chance event seen by the shim's vectored handler while the SDK initialises (any thread). */
typedef struct PerfyRmDiagEvent {
    uint32_t kind;  /* PERFY_RM_EVENT_* */
    uint32_t code;  /* exception code */
    uint64_t origin; /* C++ exception (0xE06D7363): image base of the throwing module (parameter 3);
                        otherwise the exception address */
    char text[PERFY_RM_DIAG_TEXT]; /* debug string: printable ASCII ('?' for other bytes), NUL-terminated,
                                      truncated; empty for other events */
} PerfyRmDiagEvent;

typedef struct PerfyRmInitDiag {
    uint32_t diag_version;  /* PERFY_RM_DIAG_VERSION */
    int32_t stage;          /* PERFY_RM_STAGE_*: the last stage entered */
    int32_t result;         /* the PERFY_RM_* code the init call returned */
    int32_t init_returned;  /* IPlatform::Init: 1 true, 0 false, -1 not reached or did not return */
    uint32_t last_error;    /* GetLastError right after IPlatform::Init (set to 0 before the call) */
    uint32_t init_ms;       /* duration of IPlatform::Init in milliseconds */
    uint32_t device_type;   /* GetType of CPU device 0, or 0xFFFFFFFF */
    uint32_t events_seen;   /* every event observed, stored or not; 0xFFFFFFFF: no handler, nothing observed */
    uint32_t events_stored; /* entries of events[] filled: min(events_seen, MAX_EVENTS) */
    uint32_t seh_code;      /* code of a structured exception the shim caught, or 0 */
    PerfyRmDiagEvent events[PERFY_RM_DIAG_MAX_EVENTS];
} PerfyRmInitDiag;

/* Initialises the SDK once: GetPlatform(), IPlatform::Init (CPU device only), CPU device 0.
 * get_platform: address of Platform.dll's GetPlatform export (IPlatform& (*)(void)). */
int32_t perfy_rm_init(void *get_platform);

/* perfy_rm_init with diagnostics: *diag (may be null) is zeroed, then filled whatever the outcome. A
 * vectored exception handler records first-chance events of every thread while GetPlatform, Init and
 * GetDevice run; it only copies and always continues the search, and is removed before returning. */
int32_t perfy_rm_init_diag(void *get_platform, PerfyRmInitDiag *diag);

/* Fills *out with one GetCPUParameters sample. *out is zeroed first, then abi_version and sdk_status
 * are always set. */
int32_t perfy_rm_read_cpu(PerfyRmCpuRecord *out);

/* perfy_rm_read_cpu with diagnostics (#148, rm_probe only): *diag (may be null) is zeroed, then filled
 * whatever the outcome, with the fields of PerfyRmInitDiag read as follows: stage PERFY_RM_STAGE_READ,
 * last_error GetLastError right after GetCPUParameters (set to 0 before the call), init_ms the call's
 * duration, init_returned -1 and device_type 0xFFFFFFFF (not used). The vectored handler records the
 * first-chance events of every thread while GetCPUParameters runs, as perfy_rm_init_diag does. */
int32_t perfy_rm_read_cpu_diag(PerfyRmCpuRecord *out, PerfyRmInitDiag *diag);

/* A getter that was not called (an earlier one threw). */
#define PERFY_RM_NOT_CALLED INT32_MIN

/* The CPU device's identity through its read-only getters (#148, rm_probe only). Each status is the
 * getter's return value (ICPUEx.h documents 0 success and -1 failure; any other value is kept as returned),
 * or PERFY_RM_NOT_CALLED; a value
 * means something only with status 0. */
typedef struct PerfyRmCpuIdentity {
    int32_t core_count_status; /* ICPUEx::GetCoreCount */
    uint32_t core_count;
    int32_t family_status;     /* ICPUEx::GetFamily */
    uint32_t family;
    int32_t model_status;      /* ICPUEx::GetModel */
    uint32_t model;
    int32_t stepping_status;   /* ICPUEx::GetStepping */
    uint32_t stepping;
} PerfyRmCpuIdentity;

/* Fills *out with the CPU device's identity. */
int32_t perfy_rm_cpu_identity(PerfyRmCpuIdentity *out);

/* IPlatform::UnInit; the shim can be initialised again afterwards (resume). */
int32_t perfy_rm_shutdown(void);

/* Exception code of the structured exception that poisoned the shim, or 0. */
uint32_t perfy_rm_seh_code(void);

/* Layout facts as compiled, for the Rust side's regression test: out[0] PERFY_RM_ABI_VERSION,
 * out[1] sizeof(PerfyRmCpuRecord), out[2] sizeof(CPUParameters), out[3] sizeof(EffectiveFreqData). */
void perfy_rm_abi_info(uint32_t out[4]);

/* out[0] PERFY_RM_DIAG_VERSION, out[1] sizeof(PerfyRmInitDiag), out[2] sizeof(PerfyRmDiagEvent). */
void perfy_rm_diag_info(uint32_t out[3]);

#ifdef __cplusplus
}
#endif

#endif /* PERFY_RM_SHIM_H */
