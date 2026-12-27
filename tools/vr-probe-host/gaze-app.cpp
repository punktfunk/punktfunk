// A SteamVR game that asks SteamVR once a second where the player looks: by the input action for
// the next frame, and by the centre each eye would be drawn sharpest around. It is a real game, so
// the host sees a VR game draw.
//
// Given the direction a test client makes up, it prints how many degrees each answer lies off it.
// Without one it prints "active" or "not active". It never prints a direction. An eye's centre
// may lie 1.8 degrees off: the driver puts the point 1 m away, and each eye sits 32 mm aside.
//
// "Not active" with 0 origins says nothing about SteamVR's gaze: the binding below did not reach
// the action. That "generic_hmd" is the type SteamVR looks for here is an assumption.
//
// It writes its action manifest and its binding into the folder it is started in.
// usage: gaze-app [seconds [degrees-right degrees-up]], 10 and 5 for vr-smoke's --gaze=fixed
// build: g++ -O2 -std=c++17 gaze-app.cpp volk.o -DVK_NO_PROTOTYPES -I<volk> -I<vulkan include>
//        -I<openvr headers> -L<openvr lib> -lopenvr_api -ldl -lpthread -Wl,-rpath,'$ORIGIN'
#include "volk.h"
#include "openvr.h"
#include <algorithm>
#include <chrono>
#include <cmath>
#include <cstdio>
#include <cstdlib>
#include <filesystem>
#include <fstream>
#include <sstream>
#include <string>
#include <vector>

#define VK(x) do { VkResult r_ = (x); if (r_ != VK_SUCCESS) { printf("%s = %d\n", #x, r_); exit(1); } } while (0)

// Assumed: SteamVR takes "generic_hmd" for a headset whose own type the game has no binding for.
static const char *const ACTIONS = R"({
	"default_bindings": [{ "controller_type": "generic_hmd", "binding_url": "gaze-binding.json" }],
	"actions": [{ "name": "/actions/main/in/gaze", "type": "eyetracking" }],
	"action_sets": [{ "name": "/actions/main", "usage": "leftright" }]
})";
static const char *const BINDING = R"({
	"controller_type": "generic_hmd",
	"name": "gaze-app",
	"bindings": { "/actions/main": { "eyetracking": [{ "output": "/actions/main/in/gaze", "path": "/user/head/eyetracking" }] } }
})";

static std::vector<std::string> split(const std::string &s)
{
	std::istringstream in(s);
	std::vector<std::string> v;
	for (std::string w; in >> w;) v.push_back(w);
	return v;
}
static std::vector<const char *> pointers(const std::vector<std::string> &names)
{
	std::vector<const char *> v;
	for (auto &s : names) v.push_back(s.c_str());
	return v;
}

// The made direction as a unit vector in head space, -z ahead.
struct Made { bool given; double v[3]; };

// How far the direction x, y, z in head space lies off the made one.
static std::string compare(const Made &made, double x, double y, double z)
{
	const double length = std::hypot(x, y, z);
	if (!(length > 0)) return "no direction";
	if (!made.given) return "active";
	const double cosine = (x * made.v[0] + y * made.v[1] + z * made.v[2]) / length;
	char s[32];
	snprintf(s, sizeof s, "%.2f degrees off", acos(std::clamp(cosine, -1.0, 1.0)) * 180 / M_PI);
	return s;
}

// How many inputs SteamVR bound to the gaze action.
static std::string origins(vr::VRActionSetHandle_t set, vr::VRActionHandle_t action)
{
	vr::VRInputValueHandle_t found[vr::k_unMaxActionOriginCount]{};
	const vr::EVRInputError e = vr::VRInput()->GetActionOrigins(set, action, found, vr::k_unMaxActionOriginCount);
	if (e) return "input error " + std::to_string(e);
	return std::to_string(std::count_if(std::begin(found), std::end(found), [](auto o) { return o != 0; }));
}

// The gaze action's ray for the frame `head` was predicted for, turned from the tracking space
// into the head's.
static std::string next_frame(const Made &made, vr::VRActionHandle_t action, const vr::TrackedDevicePose_t &head)
{
	vr::VREyeTrackingData_t d{};
	const auto space = vr::VRCompositor()->GetTrackingSpace();
	const vr::EVRInputError e = vr::VRInput()->GetEyeTrackingDataForNextFrame(action, space, &d, sizeof d);
	if (e) return "input error " + std::to_string(e);
	if (!d.bActive) return "not active";
	if (!head.bPoseIsValid) return "no head pose";
	const auto &m = head.mDeviceToAbsoluteTracking.m;
	double v[3] = {};
	for (int i = 0; i < 3; i++)
		for (int k = 0; k < 3; k++) v[i] += m[k][i] * (d.vGazeTarget.v[k] - d.vGazeOrigin.v[k]);
	const char *flags = d.bValid && d.bTracked ? "" : d.bValid ? " (not tracked)" : " (not valid)";
	return compare(made, v[0], v[1], v[2]) + flags;
}

// The centre of each eye's sharp region, seen from that eye.
static std::string centre(const Made &made, vr::IVRSystem *sys)
{
	vr::HmdVector2_t ndc[2]{};
	if (!sys->GetEyeTrackedFoveationCenter(&ndc[0], &ndc[1])) return "not active";
	std::string s;
	for (int eye = 0; eye < 2; eye++) {
		const vr::HmdMatrix44_t p = sys->GetProjectionMatrix(vr::EVREye(eye), 0.1f, 100);
		const double x = (ndc[eye].v[0] + p.m[0][2]) / p.m[0][0], y = (ndc[eye].v[1] + p.m[1][2]) / p.m[1][1];
		s += (eye ? ", right eye " : "left eye ") + compare(made, x, y, -1);
	}
	return s;
}

int main(int argc, char **argv)
{
	setbuf(stdout, nullptr);
	if (argc == 3 || argc > 4) { printf("usage: gaze-app [seconds [degrees-right degrees-up]]\n"); return 1; }
	const double seconds = argc > 1 ? atof(argv[1]) : 20;
	Made made{argc == 4, {}};
	if (made.given) {
		const double right = atof(argv[2]) * M_PI / 180, up = atof(argv[3]) * M_PI / 180;
		made.v[0] = sin(right) * cos(up); made.v[1] = sin(up); made.v[2] = -cos(right) * cos(up);
	}
	vr::EVRInitError ie;
	vr::IVRSystem *sys = vr::VR_Init(&ie, vr::VRApplication_Scene);
	if (ie) { printf("VR_Init: %s\n", vr::VR_GetVRInitErrorAsEnglishDescription(ie)); return 1; }
	char type[64] = "";
	sys->GetStringTrackedDeviceProperty(0, vr::Prop_ControllerType_String, type, sizeof type);
	printf("headset type \"%s\", OpenXR eye gaze %d\n", type, sys->GetBoolTrackedDeviceProperty(0, vr::Prop_SupportsXrEyeGazeInteraction_Bool));
	// SteamVR's own switch, by the name its settings page reads. No header has it.
	vr::EVRSettingsError se = vr::VRSettingsError_None;
	const bool allowed = vr::VRSettings()->GetBool(vr::k_pch_SteamVR_Section, "allowEyeTracking", &se);
	printf("SteamVR allows eye tracking: %d, settings error %d\n", allowed, se);

	const auto dir = std::filesystem::current_path();
	std::ofstream(dir / "gaze-actions.json") << ACTIONS;
	std::ofstream(dir / "gaze-binding.json") << BINDING;
	vr::VRActionSetHandle_t set = 0;
	vr::VRActionHandle_t action = 0;
	const int manifest = vr::VRInput()->SetActionManifestPath((dir / "gaze-actions.json").c_str());
	const int set_error = vr::VRInput()->GetActionSetHandle("/actions/main", &set);
	const int action_error = vr::VRInput()->GetActionHandle("/actions/main/in/gaze", &action);
	printf("input errors: manifest %d, action set %d, action %d\n", manifest, set_error, action_error);

	VK(volkInitialize());
	auto names = [](uint32_t n, auto get) { std::string s(n, 0); get(s.data(), n); return split(s.c_str()); };
	const auto iext = names(vr::VRCompositor()->GetVulkanInstanceExtensionsRequired(nullptr, 0),
		[](char *p, uint32_t n) { vr::VRCompositor()->GetVulkanInstanceExtensionsRequired(p, n); });
	const auto iext_c = pointers(iext);
	VkApplicationInfo ai{VK_STRUCTURE_TYPE_APPLICATION_INFO}; ai.apiVersion = VK_API_VERSION_1_2;
	VkInstanceCreateInfo ic{VK_STRUCTURE_TYPE_INSTANCE_CREATE_INFO}; ic.pApplicationInfo = &ai;
	ic.enabledExtensionCount = iext_c.size(); ic.ppEnabledExtensionNames = iext_c.data();
	VkInstance inst; VK(vkCreateInstance(&ic, nullptr, &inst)); volkLoadInstance(inst);
	uint64_t want = 0; sys->GetOutputDevice(&want, vr::TextureType_Vulkan, inst);
	const VkPhysicalDevice phys = (VkPhysicalDevice)want;
	if (!phys) { printf("SteamVR named no device\n"); return 1; }
	const auto dext = names(vr::VRCompositor()->GetVulkanDeviceExtensionsRequired(phys, nullptr, 0),
		[&](char *p, uint32_t n) { vr::VRCompositor()->GetVulkanDeviceExtensionsRequired(phys, p, n); });
	const auto dext_c = pointers(dext);
	const float prio = 1;
	VkDeviceQueueCreateInfo qc{VK_STRUCTURE_TYPE_DEVICE_QUEUE_CREATE_INFO}; qc.queueCount = 1; qc.pQueuePriorities = &prio; // family 0 is graphics
	VkPhysicalDeviceTimelineSemaphoreFeatures ts{VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_TIMELINE_SEMAPHORE_FEATURES}; ts.timelineSemaphore = VK_TRUE;
	VkDeviceCreateInfo dc{VK_STRUCTURE_TYPE_DEVICE_CREATE_INFO, &ts}; dc.queueCreateInfoCount = 1; dc.pQueueCreateInfos = &qc;
	dc.enabledExtensionCount = dext_c.size(); dc.ppEnabledExtensionNames = dext_c.data();
	VkDevice dev; VK(vkCreateDevice(phys, &dc, nullptr, &dev)); volkLoadDevice(dev);
	VkQueue q; vkGetDeviceQueue(dev, 0, 0, &q);

	// One grey picture, drawn once and submitted for both eyes of every frame.
	uint32_t w, h; sys->GetRecommendedRenderTargetSize(&w, &h);
	VkImageCreateInfo ci{VK_STRUCTURE_TYPE_IMAGE_CREATE_INFO};
	ci.imageType = VK_IMAGE_TYPE_2D; ci.format = VK_FORMAT_R8G8B8A8_SRGB; ci.extent = {w, h, 1}; ci.mipLevels = ci.arrayLayers = 1;
	ci.samples = VK_SAMPLE_COUNT_1_BIT; ci.tiling = VK_IMAGE_TILING_OPTIMAL;
	ci.usage = VK_IMAGE_USAGE_TRANSFER_SRC_BIT | VK_IMAGE_USAGE_TRANSFER_DST_BIT | VK_IMAGE_USAGE_SAMPLED_BIT;
	VkImage img; VK(vkCreateImage(dev, &ci, nullptr, &img));
	VkMemoryRequirements mr; vkGetImageMemoryRequirements(dev, img, &mr);
	VkPhysicalDeviceMemoryProperties mp; vkGetPhysicalDeviceMemoryProperties(phys, &mp);
	uint32_t mt = 0;
	while (mt < mp.memoryTypeCount && !((mr.memoryTypeBits >> mt & 1) && (mp.memoryTypes[mt].propertyFlags & VK_MEMORY_PROPERTY_DEVICE_LOCAL_BIT))) mt++;
	if (mt == mp.memoryTypeCount) { printf("no memory for the picture\n"); return 1; }
	VkMemoryAllocateInfo ma{VK_STRUCTURE_TYPE_MEMORY_ALLOCATE_INFO, nullptr, mr.size, mt};
	VkDeviceMemory mem; VK(vkAllocateMemory(dev, &ma, nullptr, &mem)); VK(vkBindImageMemory(dev, img, mem, 0));
	VkCommandPoolCreateInfo pc{VK_STRUCTURE_TYPE_COMMAND_POOL_CREATE_INFO};
	VkCommandPool pool; VK(vkCreateCommandPool(dev, &pc, nullptr, &pool));
	VkCommandBufferAllocateInfo ca{VK_STRUCTURE_TYPE_COMMAND_BUFFER_ALLOCATE_INFO}; ca.commandPool = pool; ca.commandBufferCount = 1;
	VkCommandBuffer cb; VK(vkAllocateCommandBuffers(dev, &ca, &cb));
	VkCommandBufferBeginInfo bi{VK_STRUCTURE_TYPE_COMMAND_BUFFER_BEGIN_INFO}; VK(vkBeginCommandBuffer(cb, &bi));
	const VkImageSubresourceRange all = {VK_IMAGE_ASPECT_COLOR_BIT, 0, 1, 0, 1};
	auto to = [&](VkImageLayout from, VkImageLayout layout) {
		VkImageMemoryBarrier b{VK_STRUCTURE_TYPE_IMAGE_MEMORY_BARRIER};
		b.srcAccessMask = b.dstAccessMask = VK_ACCESS_MEMORY_READ_BIT | VK_ACCESS_MEMORY_WRITE_BIT;
		b.oldLayout = from; b.newLayout = layout; b.srcQueueFamilyIndex = b.dstQueueFamilyIndex = VK_QUEUE_FAMILY_IGNORED;
		b.image = img; b.subresourceRange = all;
		vkCmdPipelineBarrier(cb, VK_PIPELINE_STAGE_ALL_COMMANDS_BIT, VK_PIPELINE_STAGE_ALL_COMMANDS_BIT, 0, 0, nullptr, 0, nullptr, 1, &b);
	};
	const VkClearColorValue grey = {{0.2f, 0.2f, 0.2f, 1}};
	to(VK_IMAGE_LAYOUT_UNDEFINED, VK_IMAGE_LAYOUT_TRANSFER_DST_OPTIMAL);
	vkCmdClearColorImage(cb, img, VK_IMAGE_LAYOUT_TRANSFER_DST_OPTIMAL, &grey, 1, &all);
	to(VK_IMAGE_LAYOUT_TRANSFER_DST_OPTIMAL, VK_IMAGE_LAYOUT_TRANSFER_SRC_OPTIMAL);
	VK(vkEndCommandBuffer(cb));
	VkSubmitInfo si{VK_STRUCTURE_TYPE_SUBMIT_INFO}; si.commandBufferCount = 1; si.pCommandBuffers = &cb;
	VK(vkQueueSubmit(q, 1, &si, VK_NULL_HANDLE)); VK(vkQueueWaitIdle(q));

	vr::VRVulkanTextureData_t d{};
	d.m_nImage = (uint64_t)img; d.m_pDevice = dev; d.m_pPhysicalDevice = phys; d.m_pInstance = inst; d.m_pQueue = q;
	d.m_nWidth = w; d.m_nHeight = h; d.m_nFormat = ci.format; d.m_nSampleCount = 1;
	const vr::Texture_t t{&d, vr::TextureType_Vulkan, vr::ColorSpace_Gamma};
	const auto t0 = std::chrono::steady_clock::now();
	auto now = [&] { return std::chrono::duration<double>(std::chrono::steady_clock::now() - t0).count(); };
	long n = 0, errors = 0;
	for (int printed = 0; now() < seconds; n++) {
		vr::TrackedDevicePose_t pose[vr::k_unMaxTrackedDeviceCount];
		vr::VRCompositor()->WaitGetPoses(pose, vr::k_unMaxTrackedDeviceCount, nullptr, 0);
		vr::VRActiveActionSet_t active{}; active.ulActionSet = set;
		const vr::EVRInputError update = vr::VRInput()->UpdateActionState(&active, sizeof active, 1);
		if (now() >= printed) {
			const std::string gaze = update ? "update error " + std::to_string(update) : next_frame(made, action, pose[0]);
			printf("%3d s, origins %s, next frame: %s; foveation centre: %s\n", printed++, origins(set, action).c_str(), gaze.c_str(), centre(made, sys).c_str());
		}
		for (auto eye : {vr::Eye_Left, vr::Eye_Right})
			if (const vr::EVRCompositorError e = vr::VRCompositor()->Submit(eye, &t); e && errors++ < 5) printf("Submit eye %d: %d\n", eye, e);
	}
	vkDeviceWaitIdle(dev);
	printf("%ld frames in %.1f s, %ld submit errors\n", n, now(), errors);
	vr::VR_Shutdown();
}
