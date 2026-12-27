// The OpenVR side of the Punktfunk SteamVR driver: the C++ classes vrserver calls, each method
// forwarding to a function in Rust's `PfCalls`, and the `pf_shim_*` calls Rust makes into vrserver.
// Built freestanding (no exceptions, no RTTI, no C++ runtime), so the library needs no
// libstdc++ in Steam's runtime container. Each `pf_shim_*` call does nothing without a driver
// context: the Rust tests link this file with no vrserver around it.
#include <openvr_driver.h>

#include <stddef.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

using namespace vr;

// What Rust hands over for one pose of one device.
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
    uint32_t named_width; // the size SteamVR gives a game for an eye's picture
    uint32_t named_height;
    float projection[2][4]; // per eye: left, right, top, bottom
};

// Rust's entry points, handed over at the factory call rather than linked by name, so the
// library exports `HmdDriverFactory` alone. Mirrored by `Calls` in `ffi.rs`.
struct PfCalls {
    int32_t (*init)(); // an EVRInitError
    void (*cleanup)();
    void (*run_frame)();
    void (*activate)(uint32_t id, uint64_t container);
    void (*deactivate)();
    void (*pose)(PfPose *out);
    void (*display)(PfDisplay *out);
    void (*create_swap_set)(uint32_t pid, const IVRDriverDirectModeComponent::SwapTextureSetDesc_t *desc,
        IVRDriverDirectModeComponent::SwapTextureSet_t *out);
    void (*destroy_swap_set)(SharedTextureHandle_t handle);
    void (*destroy_swap_sets)(uint32_t pid);
    void (*next_swap_index)(const SharedTextureHandle_t *handles, uint32_t (*indices)[2]);
    void (*submit_layer)(const IVRDriverDirectModeComponent::SubmitLayerPerEye_t *eyes);
    void (*present)();
    void (*post_present)();
    void (*wrong_adapter)(uint32_t pid);
    void (*activate_controller)(uint32_t n, uint32_t id, uint64_t container);
    void (*deactivate_controller)(uint32_t n);
    void (*haptic)(uint64_t component, float seconds, float hertz, float amplitude);
    void (*dashboard)(bool open);
    void (*process)(uint32_t event, uint32_t pid, bool forced, bool lost);
};

// Set by the factory call, before vrserver can call anything else.
static const PfCalls *pf;

// The layouts Rust mirrors in `ffi.rs`.
static_assert(sizeof(PfPose) == 120, "PfPose layout");
static_assert(sizeof(PfDisplay) == 48, "PfDisplay layout");
static_assert(sizeof(IVRDriverDirectModeComponent::SwapTextureSetDesc_t) == 16, "desc layout");
static_assert(sizeof(IVRDriverDirectModeComponent::SwapTextureSet_t) == 32, "set layout");
static_assert(sizeof(IVRDriverDirectModeComponent::SubmitLayerPerEye_t) == 152, "layer layout");
static_assert(offsetof(IVRDriverDirectModeComponent::SubmitLayerPerEye_t, mHmdPose) == 96, "pose offset");
static_assert(sizeof(PfCalls) == 20 * sizeof(void *), "calls layout");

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

class Hmd final : public ITrackedDeviceServerDriver, public IVRDisplayComponent, public IVRDriverDirectModeComponent {
public:
    EVRInitError Activate(uint32_t id) override {
        CVRPropertyHelpers *props = VRProperties();
        pf->activate(id, props ? props->TrackedDeviceToPropertyContainer(id) : 0);
        return VRInitError_None;
    }
    void Deactivate() override { pf->deactivate(); }
    void EnterStandby() override {}
    void *GetComponent(const char *name) override {
        if (strcmp(name, IVRDisplayComponent_Version) == 0) return static_cast<IVRDisplayComponent *>(this);
        if (strcmp(name, IVRDriverDirectModeComponent_Version) == 0) return static_cast<IVRDriverDirectModeComponent *>(this);
        return nullptr;
    }
    void DebugRequest(const char *, char *response, uint32_t size) override {
        if (size > 0) response[0] = 0;
    }
    DriverPose_t GetPose() override {
        PfPose p;
        pf->pose(&p);
        return driver_pose(p);
    }

    void GetWindowBounds(int32_t *x, int32_t *y, uint32_t *width, uint32_t *height) override {
        PfDisplay d;
        pf->display(&d);
        *x = 0;
        *y = 0;
        *width = d.eye_width * 2;
        *height = d.eye_height;
    }
    bool IsDisplayOnDesktop() override { return false; }
    bool IsDisplayRealDisplay() override { return false; }
    void GetRecommendedRenderTargetSize(uint32_t *width, uint32_t *height) override {
        PfDisplay d;
        pf->display(&d);
        *width = d.named_width;
        *height = d.named_height;
    }
    void GetEyeOutputViewport(EVREye eye, uint32_t *x, uint32_t *y, uint32_t *width, uint32_t *height) override {
        PfDisplay d;
        pf->display(&d);
        *x = eye == Eye_Left ? 0 : d.eye_width;
        *y = 0;
        *width = d.eye_width;
        *height = d.eye_height;
    }
    void GetProjectionRaw(EVREye eye, float *left, float *right, float *top, float *bottom) override {
        PfDisplay d;
        pf->display(&d);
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

    void CreateSwapTextureSet(uint32_t pid, const SwapTextureSetDesc_t *desc, SwapTextureSet_t *out) override {
        pf->create_swap_set(pid, desc, out);
    }
    void DestroySwapTextureSet(SharedTextureHandle_t handle) override { pf->destroy_swap_set(handle); }
    void DestroyAllSwapTextureSets(uint32_t pid) override { pf->destroy_swap_sets(pid); }
    void GetNextSwapTextureSetIndex(SharedTextureHandle_t handles[2], uint32_t (*indices)[2]) override {
        pf->next_swap_index(handles, indices);
    }
    void SubmitLayer(const SubmitLayerPerEye_t (&eyes)[2]) override { pf->submit_layer(eyes); }
    void Present(SharedTextureHandle_t) override { pf->present(); }
    void PostPresent(const Throttling_t *) override { pf->post_present(); }
    void GetFrameTiming(DriverDirectMode_FrameTiming *timing) override {
        if (timing->m_nSize >= sizeof(DriverDirectMode_FrameTiming)) {
            timing->m_nNumFramePresents = 1;
            timing->m_nNumMisPresented = 0;
            timing->m_nNumDroppedFrames = 0;
        }
        // These bits overlap the throttle mask: left set, SteamVR reads them as throttling.
        timing->m_nReprojectionFlags = 0;
    }
};

// A controller. Its inputs, its battery and its poses go to vrserver from `RunFrame`.
class Controller final : public ITrackedDeviceServerDriver {
public:
    constexpr explicit Controller(uint32_t n) : n_(n) {}
    EVRInitError Activate(uint32_t id) override {
        CVRPropertyHelpers *props = VRProperties();
        pf->activate_controller(n_, id, props ? props->TrackedDeviceToPropertyContainer(id) : 0);
        return VRInitError_None;
    }
    void Deactivate() override { pf->deactivate_controller(n_); }
    void EnterStandby() override {}
    void *GetComponent(const char *) override { return nullptr; }
    void DebugRequest(const char *, char *response, uint32_t size) override {
        if (size > 0) response[0] = 0;
    }
    // OpenVR never calls it; the pose reads as a device that is not there.
    DriverPose_t GetPose() override {
        PfPose p;
        memset(&p, 0, sizeof p);
        p.rotation[0] = 1;
        return driver_pose(p);
    }

private:
    uint32_t n_; // as `DEVICES` in `controller.rs` counts them
};

class Provider final : public IServerTrackedDeviceProvider {
public:
    EVRInitError Init(IVRDriverContext *context) override {
        VR_INIT_SERVER_DRIVER_CONTEXT(context);
        return (EVRInitError)pf->init();
    }
    void Cleanup() override {
        pf->cleanup();
        VR_CLEANUP_SERVER_DRIVER_CONTEXT();
    }
    const char *const *GetInterfaceVersions() override { return k_InterfaceVersions; }
    void RunFrame() override {
        IVRServerDriverHost *host = VRServerDriverHost();
        VREvent_t event;
        while (host && host->PollNextEvent(&event, sizeof event)) {
            if (event.eventType == VREvent_SceneApplicationUsingWrongGraphicsAdapter) pf->wrong_adapter(event.data.process.pid);
            if (event.eventType == VREvent_DashboardActivated) pf->dashboard(true);
            if (event.eventType == VREvent_DashboardDeactivated) pf->dashboard(false);
            if (event.eventType == VREvent_Input_HapticVibration) {
                const VREvent_HapticVibration_t &h = event.data.hapticVibration;
                pf->haptic(h.componentHandle, h.fDurationSeconds, h.fFrequency, h.fAmplitude);
            }
            if (event.eventType == VREvent_ProcessConnected || event.eventType == VREvent_ProcessDisconnected ||
                event.eventType == VREvent_ProcessQuit || event.eventType == VREvent_Quit) {
                const VREvent_Process_t &p = event.data.process;
                // Only a disconnect fills the two flags.
                const bool gone = event.eventType == VREvent_ProcessDisconnected;
                pf->process(event.eventType, p.pid, gone && p.bForced, gone && p.bConnectionLost);
            }
        }
        pf->run_frame();
    }
    bool ShouldBlockStandbyMode() override { return false; }
    void EnterStandby() override {}
    void LeaveStandby() override {}
};

static Hmd g_hmd;
static Controller g_controllers[4] = {Controller(0), Controller(1), Controller(2), Controller(3)};
static Provider g_provider;

// Whether vrserver's interfaces can be asked for: between `Init` and `Cleanup`.
static bool live() { return VRDriverContext() != nullptr; }

extern "C" {

void *pf_shim_factory(const char *name, int *code, const PfCalls *calls) {
    pf = calls;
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

bool pf_shim_add_controller(uint32_t n, const char *serial) {
    if (!live() || n > 3) return false;
    IVRServerDriverHost *host = VRServerDriverHost();
    return host && host->TrackedDeviceAdded(serial, TrackedDeviceClass_Controller, &g_controllers[n]);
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
    host->SetRecommendedRenderTargetSize(id, d->named_width, d->named_height);
}

// A vsync of the driver's own timer, now: there is no panel. vrserver times its frames and
// predictions from it.
void pf_shim_vsync() {
    if (!live()) return;
    if (IVRServerDriverHost *host = VRServerDriverHost()) host->VsyncEvent(0.0);
}

// Asks SteamVR to shut down, as device `id`, which must be this driver's: vrserver passes the
// event on, and vrmonitor acts on it.
void pf_shim_quit(uint32_t id) {
    if (!live()) return;
    VREvent_Data_t data;
    memset(&data, 0, sizeof data);
    if (IVRServerDriverHost *host = VRServerDriverHost()) host->VendorSpecificEvent(id, VREvent_DriverRequestedQuit, data, 0.0);
}

// The class of tracked device `id`, 0 when vrserver has none there, and its serial number into
// `serial`, empty when it has none or it does not fit.
int32_t pf_shim_device(uint32_t id, char *serial, uint32_t len) {
    if (len > 0) serial[0] = 0;
    if (!live()) return 0;
    CVRPropertyHelpers *p = VRProperties();
    PropertyContainerHandle_t c = p ? p->TrackedDeviceToPropertyContainer(id) : k_ulInvalidPropertyContainer;
    if (c == k_ulInvalidPropertyContainer) return 0;
    ETrackedPropertyError e = TrackedProp_Success;
    int32_t cls = p->GetInt32Property(c, Prop_DeviceClass_Int32, &e);
    if (e != TrackedProp_Success) return 0;
    if (p->GetStringProperty(c, Prop_SerialNumber_String, serial, len, &e) == 0 || e != TrackedProp_Success) serial[0] = 0;
    return cls;
}

void pf_shim_prop_f32(uint64_t c, uint32_t prop, float v) {
    if (!live()) return;
    if (CVRPropertyHelpers *p = VRProperties()) p->SetFloatProperty(c, (ETrackedDeviceProperty)prop, v);
}

void pf_shim_prop_bool(uint64_t c, uint32_t prop, bool v) {
    if (!live()) return;
    if (CVRPropertyHelpers *p = VRProperties()) p->SetBoolProperty(c, (ETrackedDeviceProperty)prop, v);
}

void pf_shim_prop_i32(uint64_t c, uint32_t prop, int32_t v) {
    if (!live()) return;
    if (CVRPropertyHelpers *p = VRProperties()) p->SetInt32Property(c, (ETrackedDeviceProperty)prop, v);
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

// A new component at `path` of the device whose properties are `c`: its handle, 0 when vrserver
// refuses it. The kinds are `Component` in `ffi.rs`.
uint64_t pf_shim_component(uint64_t c, const char *path, uint32_t kind) {
    if (!live()) return 0;
    IVRDriverInput *input = VRDriverInput();
    if (!input) return 0;
    VRInputComponentHandle_t handle = 0;
    EVRInputError e = VRInputError_InvalidParam;
    switch (kind) {
    case 0: e = input->CreateBooleanComponent(c, path, &handle); break;
    case 1: e = input->CreateScalarComponent(c, path, &handle, VRScalarType_Absolute, VRScalarUnits_NormalizedOneSided); break;
    case 2: e = input->CreateScalarComponent(c, path, &handle, VRScalarType_Absolute, VRScalarUnits_NormalizedTwoSided); break;
    case 3: e = input->CreateHapticComponent(c, path, &handle); break;
    case 4:
        e = input->CreateEyeTrackingComponent(c, path, &handle);
        // The number names the reason: 19 is VRInputError_PermissionDenied.
        if (e != VRInputError_None) {
            char line[64];
            snprintf(line, sizeof line, "eye tracking refused by vrserver: input error %d", (int)e);
            pf_shim_log(line);
        }
        break;
    }
    return e == VRInputError_None ? handle : 0;
}

void pf_shim_button(uint64_t component, bool on, double offset_s) {
    if (!live()) return;
    if (IVRDriverInput *input = VRDriverInput()) input->UpdateBooleanComponent(component, on, offset_s);
}

void pf_shim_scalar(uint64_t component, float v, double offset_s) {
    if (!live()) return;
    if (IVRDriverInput *input = VRDriverInput()) input->UpdateScalarComponent(component, v, offset_s);
}

// Tells vrserver that the player looks from the middle of the head at the point x, y, z, and
// returns its EVRInputError. Valve's header names no space for the two points: that they are in
// head space is assumed. Not active, it is not known where the player looks.
int32_t pf_shim_gaze(uint64_t component, bool active, float x, float y, float z, double offset_s) {
    IVRDriverInput *input = live() ? VRDriverInput() : nullptr;
    if (!input) return VRInputError_InvalidHandle;
    VREyeTrackingData_t d;
    memset(&d, 0, sizeof d);
    d.bActive = d.bValid = d.bTracked = active;
    d.vGazeTarget.v[0] = x;
    d.vGazeTarget.v[1] = y;
    d.vGazeTarget.v[2] = z;
    return input->UpdateEyeTrackingComponent(component, &d, offset_s);
}

bool pf_shim_new_image(uint32_t format, uint32_t width, uint32_t height, uint32_t usage, SharedTextureHandle_t *out) {
    if (!live()) return false;
    IVRIPCResourceManagerClient *m = VRIPCResourceManager();
    return m && m->NewSharedVulkanImage(format, width, height, true, false, false, 1, 1, 0, usage, out);
}

// A new descriptor for `handle`, or -1. It takes a reference that `pf_shim_unref` drops.
int pf_shim_fd(SharedTextureHandle_t handle) {
    if (!live()) return -1;
    IVRIPCResourceManagerClient *m = VRIPCResourceManager();
    uint64_t ipc = 0;
    int fd = -1;
    if (!m || !m->RefResource(handle, &ipc)) return -1;
    if (!m->ReceiveSharedFd(ipc, &fd) || fd < 0) {
        m->UnrefResource(handle);
        return -1;
    }
    return fd;
}

void pf_shim_unref(SharedTextureHandle_t handle) {
    if (!live()) return;
    if (IVRIPCResourceManagerClient *m = VRIPCResourceManager()) m->UnrefResource(handle);
}

} // extern "C"
