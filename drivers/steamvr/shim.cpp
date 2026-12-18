// The OpenVR side of the Punktfunk SteamVR driver: the C++ classes vrserver calls, each method
// forwarding to a `pf_*` function in Rust, and the `pf_shim_*` calls Rust makes into vrserver.
// Built freestanding (no exceptions, no RTTI, no C++ runtime), so the library needs no
// libstdc++ in Steam's runtime container. Each `pf_shim_*` call does nothing without a driver
// context: the Rust tests link this file with no vrserver around it.
#include <openvr_driver.h>

#include <stddef.h>
#include <stdlib.h>
#include <string.h>

using namespace vr;

// What Rust hands over for one head pose.
struct PfPose {
    double position[3];
    double velocity[3];
    double rotation[4]; // w, x, y, z
    double angular_velocity[3];
    double time_offset;
    int32_t result;
    uint8_t valid;
    uint8_t connected;
};

// The headset's display as Rust knows it from the session.
struct PfDisplay {
    uint32_t eye_width;
    uint32_t eye_height;
    float projection[2][4]; // per eye: left, right, top, bottom
};

extern "C" {
// Rust, called from here.
bool pf_init();
void pf_cleanup();
void pf_run_frame();
void pf_activate(uint32_t id, uint64_t container);
void pf_deactivate();
void pf_pose(PfPose *out);
void pf_display(PfDisplay *out);
}

// The layouts Rust mirrors in `ffi.rs`.
static_assert(sizeof(PfPose) == 120, "PfPose layout");
static_assert(sizeof(PfDisplay) == 40, "PfDisplay layout");

// A pure virtual call can only come from a broken vtable; the C++ runtime is not linked.
extern "C" void __cxa_pure_virtual() { abort(); }

static DriverPose_t driver_pose(const PfPose &p) {
    DriverPose_t d;
    memset(&d, 0, sizeof d);
    d.qWorldFromDriverRotation.w = 1;
    d.qDriverFromHeadRotation.w = 1;
    for (int i = 0; i < 3; i++) {
        d.vecPosition[i] = p.position[i];
        d.vecVelocity[i] = p.velocity[i];
        d.vecAngularVelocity[i] = p.angular_velocity[i];
    }
    d.qRotation.w = p.rotation[0];
    d.qRotation.x = p.rotation[1];
    d.qRotation.y = p.rotation[2];
    d.qRotation.z = p.rotation[3];
    d.poseTimeOffset = p.time_offset;
    d.result = (ETrackingResult)p.result;
    d.poseIsValid = p.valid != 0;
    d.deviceIsConnected = p.connected != 0;
    return d;
}

class Hmd final : public ITrackedDeviceServerDriver, public IVRDisplayComponent {
public:
    EVRInitError Activate(uint32_t id) override {
        CVRPropertyHelpers *props = VRProperties();
        pf_activate(id, props ? props->TrackedDeviceToPropertyContainer(id) : 0);
        return VRInitError_None;
    }
    void Deactivate() override { pf_deactivate(); }
    void EnterStandby() override {}
    void *GetComponent(const char *name) override {
        if (strcmp(name, IVRDisplayComponent_Version) == 0) return static_cast<IVRDisplayComponent *>(this);
        return nullptr;
    }
    void DebugRequest(const char *, char *response, uint32_t size) override {
        if (size > 0) response[0] = 0;
    }
    DriverPose_t GetPose() override {
        PfPose p;
        pf_pose(&p);
        return driver_pose(p);
    }

    void GetWindowBounds(int32_t *x, int32_t *y, uint32_t *width, uint32_t *height) override {
        PfDisplay d;
        pf_display(&d);
        *x = 0;
        *y = 0;
        *width = d.eye_width * 2;
        *height = d.eye_height;
    }
    bool IsDisplayOnDesktop() override { return false; }
    bool IsDisplayRealDisplay() override { return false; }
    void GetRecommendedRenderTargetSize(uint32_t *width, uint32_t *height) override {
        PfDisplay d;
        pf_display(&d);
        *width = d.eye_width;
        *height = d.eye_height;
    }
    void GetEyeOutputViewport(EVREye eye, uint32_t *x, uint32_t *y, uint32_t *width, uint32_t *height) override {
        PfDisplay d;
        pf_display(&d);
        *x = eye == Eye_Left ? 0 : d.eye_width;
        *y = 0;
        *width = d.eye_width;
        *height = d.eye_height;
    }
    void GetProjectionRaw(EVREye eye, float *left, float *right, float *top, float *bottom) override {
        PfDisplay d;
        pf_display(&d);
        const float *p = d.projection[eye == Eye_Left ? 0 : 1];
        *left = p[0];
        *right = p[1];
        *top = p[2];
        *bottom = p[3];
    }
    // The client corrects for the lenses: every channel samples straight through.
    DistortionCoordinates_t ComputeDistortion(EVREye, float u, float v) override {
        DistortionCoordinates_t c;
        c.rfRed[0] = c.rfGreen[0] = c.rfBlue[0] = u;
        c.rfRed[1] = c.rfGreen[1] = c.rfBlue[1] = v;
        return c;
    }
    bool ComputeInverseDistortion(HmdVector2_t *out, EVREye, uint32_t, float u, float v) override {
        out->v[0] = u;
        out->v[1] = v;
        return true;
    }
};

class Provider final : public IServerTrackedDeviceProvider {
public:
    EVRInitError Init(IVRDriverContext *context) override {
        VR_INIT_SERVER_DRIVER_CONTEXT(context);
        return pf_init() ? VRInitError_None : VRInitError_Driver_Failed;
    }
    void Cleanup() override {
        pf_cleanup();
        VR_CLEANUP_SERVER_DRIVER_CONTEXT();
    }
    const char *const *GetInterfaceVersions() override { return k_InterfaceVersions; }
    void RunFrame() override {
        IVRServerDriverHost *host = VRServerDriverHost();
        VREvent_t event;
        while (host && host->PollNextEvent(&event, sizeof event)) {
        }
        pf_run_frame();
    }
    bool ShouldBlockStandbyMode() override { return false; }
    void EnterStandby() override {}
    void LeaveStandby() override {}
};

static Hmd g_hmd;
static Provider g_provider;

// Whether vrserver's interfaces can be asked for: between `Init` and `Cleanup`.
static bool live() { return VRDriverContext() != nullptr; }

extern "C" {

void *pf_shim_factory(const char *name, int *code) {
    if (strcmp(name, IServerTrackedDeviceProvider_Version) == 0) return static_cast<IServerTrackedDeviceProvider *>(&g_provider);
    if (code) *code = VRInitError_Init_InterfaceNotFound;
    return nullptr;
}

void pf_shim_log(const char *line) {
    if (!live()) return;
    if (IVRDriverLog *log = VRDriverLog()) log->Log(line);
}

bool pf_shim_add_hmd(const char *serial) {
    if (!live()) return false;
    IVRServerDriverHost *host = VRServerDriverHost();
    return host && host->TrackedDeviceAdded(serial, TrackedDeviceClass_HMD, &g_hmd);
}

void pf_shim_pose(uint32_t id, const PfPose *pose) {
    if (!live()) return;
    if (IVRServerDriverHost *host = VRServerDriverHost()) host->TrackedDevicePoseUpdated(id, driver_pose(*pose), sizeof(DriverPose_t));
}

void pf_shim_display(uint32_t id, const PfDisplay *d) {
    if (!live()) return;
    IVRServerDriverHost *host = VRServerDriverHost();
    if (!host) return;
    HmdRect2_t eyes[2];
    for (int i = 0; i < 2; i++) {
        eyes[i].vTopLeft.v[0] = d->projection[i][0];
        eyes[i].vBottomRight.v[0] = d->projection[i][1];
        eyes[i].vTopLeft.v[1] = d->projection[i][2];
        eyes[i].vBottomRight.v[1] = d->projection[i][3];
    }
    host->SetDisplayProjectionRaw(id, eyes[0], eyes[1]);
    host->SetRecommendedRenderTargetSize(id, d->eye_width, d->eye_height);
}

void pf_shim_prop_f32(uint64_t c, uint32_t prop, float v) {
    if (!live()) return;
    if (CVRPropertyHelpers *p = VRProperties()) p->SetFloatProperty(c, (ETrackedDeviceProperty)prop, v);
}

void pf_shim_prop_bool(uint64_t c, uint32_t prop, bool v) {
    if (!live()) return;
    if (CVRPropertyHelpers *p = VRProperties()) p->SetBoolProperty(c, (ETrackedDeviceProperty)prop, v);
}

void pf_shim_prop_u64(uint64_t c, uint32_t prop, uint64_t v) {
    if (!live()) return;
    if (CVRPropertyHelpers *p = VRProperties()) p->SetUint64Property(c, (ETrackedDeviceProperty)prop, v);
}

void pf_shim_prop_str(uint64_t c, uint32_t prop, const char *v) {
    if (!live()) return;
    if (CVRPropertyHelpers *p = VRProperties()) p->SetStringProperty(c, (ETrackedDeviceProperty)prop, v);
}

// A proximity sensor that always reads worn: without one vrserver puts a still headset to sleep.
void pf_shim_worn(uint64_t c) {
    if (!live()) return;
    CVRPropertyHelpers *p = VRProperties();
    IVRDriverInput *input = VRDriverInput();
    if (!p || !input) return;
    p->SetBoolProperty(c, Prop_ContainsProximitySensor_Bool, true);
    VRInputComponentHandle_t worn = 0;
    if (input->CreateBooleanComponent(c, "/proximity", &worn) == VRInputError_None) input->UpdateBooleanComponent(worn, true, 0.0);
}

} // extern "C"
