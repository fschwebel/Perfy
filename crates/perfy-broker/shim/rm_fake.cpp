// Test double of the Ryzen Master SDK interfaces (first-party), used only by perfy-broker's tests with
// feature `rmsdk`: it lets the tests drive rm_shim.cpp (record copy, error paths, C++ exception and
// structured exception containment) without loading any AMD DLL or touching the SDK driver. Its objects
// sit in the shim's static library and are linked only into binaries that reference them (the tests).

#ifndef WIN32_LEAN_AND_MEAN
#define WIN32_LEAN_AND_MEAN
#endif
#ifndef NOMINMAX
#define NOMINMAX
#endif
#include <windows.h>

#include <cstdint>
#include <stdexcept>

#include "ICPUEx.h"
#include "IDeviceManager.h"
#include "IPlatform.h"

namespace {

enum Mode : int32_t {
    Normal = 0,
    InitThrows = 1,
    InitFails = 2,
    NoCpu = 3,
    ReadFails = 4,
    ReadThrows = 5,
    ReadFaults = 6,
    Wide = 7,
    InitFailsNoisily = 8, // debug strings, a C++ exception caught inside, SetLastError(1722), false
    InitFaults = 9,       // an access violation inside Init
    ReadFailsNoisily = 10, // GetCPUParameters: a debug string, a C++ exception caught inside, SetLastError(31), -1
    IdentityFails = 11,    // the identity getters fail (GetFamily returns 4, the others -1)
    IdentityThrows = 12,   // GetFamily throws: the later getters are not called
};

Mode g_mode = Normal;
int32_t g_inits = 0;
int32_t g_uninits = 0;

double g_freq[4] = {4500.5, 4400.25, 0.0, 5550.0};
double g_state[4] = {99.5, 50.0, 0.0, 12.5};
double g_temp[4] = {55.0, 56.0, 57.0, 58.0};
double g_wide[200] = {};

class FakeCpu final : public ICPUEx {
  public:
    bool Init(unsigned long) override { return true; }
    bool UnInit(void) override { return true; }
    const wchar_t *GetName(void) override { return L"fake"; }
    const wchar_t *GetDescription(void) override { return L"fake"; }
    const wchar_t *GetVendor(void) override { return L"fake"; }
    const wchar_t *GetRole(void) override { return L"fake"; }
    const wchar_t *GetClassName(void) override { return L"fake"; }
    AOD_DEVICE_TYPE GetType(void) override { return dtCPU; }
    unsigned long GetIndex(void) override { return 0; }
    int GetL1DataCache(CACHE_INFO &) override { return -1; }
    int GetL1InstructionCache(CACHE_INFO &) override { return -1; }
    int GetL2Cache(CACHE_INFO &) override { return -1; }
    int GetL3Cache(CACHE_INFO &) override { return -1; }
    int GetCoreCount(unsigned int &v) override {
        if (g_mode == IdentityFails) {
            return -1;
        }
        v = 16;
        return 0;
    }
    int GetCorePark(unsigned int &) override { return -1; }
    const wchar_t *GetPackage(void) override { return L"fake"; }
    int GetChipsetName(wchar_t *) override { return -1; }
    int GetFamily(unsigned long &v) override {
        if (g_mode == IdentityFails) {
            return 4;
        }
        if (g_mode == IdentityThrows) {
            throw std::runtime_error("fake getter failure");
        }
        v = 0x1A;
        return 0;
    }
    int GetStepping(unsigned long &v) override {
        if (g_mode == IdentityFails) {
            return -1;
        }
        v = 0;
        return 0;
    }
    int GetModel(unsigned long &v) override {
        if (g_mode == IdentityFails) {
            return -1;
        }
        v = 0x44;
        return 0;
    }

    int GetCPUParameters(CPUParameters &p) override {
        switch (g_mode) {
        case ReadFails:
            return -1;
        case ReadFailsNoisily:
            OutputDebugStringA("fake: metrics table not ready\r\n");
            try {
                throw std::runtime_error("caught inside the fake read");
            } catch (const std::exception &) {
            }
            SetLastError(31); // ERROR_GEN_FAILURE
            return -1;
        case ReadThrows:
            throw std::runtime_error("fake SDK failure");
        case ReadFaults:
            RaiseException(EXCEPTION_ACCESS_VIOLATION, 0, 0, nullptr);
            return -1;
        case Wide:
            for (int i = 0; i < 200; ++i) {
                g_wide[i] = static_cast<double>(i);
            }
            p.stFreqData.uLength = 200;
            p.stFreqData.dFreq = g_wide;
            p.stFreqData.dState = g_wide;
            p.stFreqData.dCurrentFreq = g_wide;
            p.stFreqData.dCurrentTemp = g_wide;
            return 0;
        default:
            break;
        }
        p.eMode.uOCMode = 5;
        p.stFreqData.uLength = 4;
        p.stFreqData.dFreq = g_freq;
        p.stFreqData.dState = g_state;
        p.stFreqData.dCurrentFreq = nullptr;
        p.stFreqData.dCurrentTemp = g_temp;
        p.dPeakCoreVoltage = 1.35;
        p.dPeakCoreVoltage_1 = -1.0;
        p.dSocVoltage = 1.2;
        p.dTemperature = 61.5;
        p.dAvgCoreVoltage = 1.1;
        p.dAvgCoreVoltage_1 = -1.0;
        p.dPeakSpeed = 5550.0;
        p.fPPTLimit = 200.0f;
        p.fPPTValue = 88.5f;
        p.fTDCLimit_VDD = 160.0f;
        p.fTDCValue_VDD = 40.25f;
        p.fTDCValue_VDD_1 = -1.0f;
        p.fEDCLimit_VDD = 225.0f;
        p.fEDCValue_VDD = 90.0f;
        p.fEDCValue_VDD_1 = -1.0f;
        p.fcHTCLimit = 95.0f;
        p.fFCLKP0Freq = 2033.0f;
        p.fCCLK_Fmax = 5750.0f;
        p.fTDCLimit_SOC = 25.0f;
        p.fTDCValue_SOC = 8.5f;
        p.fEDCLimit_SOC = 30.0f;
        p.fEDCValue_SOC = 9.5f;
        p.fVDDCR_VDD_Power = 70.5f;
        p.fVDDCR_SOC_Power = 12.25f;
        p.fTDCLimit_CCD = -1.0f;
        p.fTDCValue_CCD = -1.0f;
        p.fEDCLimit_CCD = -1.0f;
        p.fEDCValue_CCD = -1.0f;
        return 0;
    }
};

FakeCpu g_cpu;

class FakeDeviceManager final : public IDeviceManager {
  public:
    bool Init(const char *, bool) override { return true; }
    bool UnInit(void) override { return true; }
    IDevice *GetDevice(AOD_DEVICE_TYPE type, unsigned long index) override {
        if (g_mode == NoCpu || type != dtCPU || index != 0) {
            return nullptr;
        }
        return &g_cpu;
    }
    IDevice *GetDevice(unsigned long) override { return nullptr; }
    unsigned long GetDeviceCount(AOD_DEVICE_TYPE) override { return g_mode == NoCpu ? 0 : 1; }
    unsigned long GetDeviceCount(const wchar_t *) override { return 0; }
    unsigned long GetTotalDeviceCount() override { return g_mode == NoCpu ? 0 : 1; }
};

FakeDeviceManager g_manager;

class FakePlatform final : public IPlatform {
  public:
    bool Init(const char *, bool) override {
        ++g_inits;
        if (g_mode == InitThrows) {
            throw std::runtime_error("fake init failure");
        }
        if (g_mode == InitFailsNoisily) {
            OutputDebugStringA("fake: workstation query failed\r\n");
            OutputDebugStringW(L"fake wide \u00e9");
            try {
                throw std::runtime_error("caught inside the fake");
            } catch (const std::exception &) {
            }
            SetLastError(1722); // RPC_S_SERVER_UNAVAILABLE
            return false;
        }
        if (g_mode == InitFaults) {
            RaiseException(EXCEPTION_ACCESS_VIOLATION, 0, 0, nullptr);
            return false;
        }
        return g_mode != InitFails;
    }
    bool UnInit(void) override {
        ++g_uninits;
        return true;
    }
    IDeviceManager &GetIDeviceManager(void) override { return g_manager; }
};

FakePlatform g_platform;

} // namespace

extern "C" IPlatform &perfy_rm_fake_get_platform(void) {
    return g_platform;
}

extern "C" void perfy_rm_fake_set_mode(int32_t mode) {
    g_mode = static_cast<Mode>(mode);
}

extern "C" int32_t perfy_rm_fake_inits(void) {
    return g_inits;
}

extern "C" int32_t perfy_rm_fake_uninits(void) {
    return g_uninits;
}
