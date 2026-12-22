// A SteamVR game for vr-probe-host: per eye, a ramp from 0.25 to 64 in scRGB above, the frame
// number's low 16 bits below, one column per bit, 1.0 for a set bit. Each frame clears to green,
// keeps the GPU busy, then draws, so a driver that reads too early shows green.
// It prints where it finds the head after a second in standing and in seated space. With
// `recenter` as the last word it then recentres both, as SteamVR's own button does, and prints
// the head again a second later.
// usage: hdr-app [seconds] [busy copies] [unorm] [recenter]
// build: g++ -O2 -std=c++17 hdr-app.cpp volk.o -DVK_NO_PROTOTYPES -I<volk> -I<vulkan include>
//        -I<openvr headers> -L<openvr lib> -lopenvr_api -ldl -lpthread -Wl,-rpath,'$ORIGIN'
#include "volk.h"
#include "openvr.h"
#include <chrono>
#include <cmath>
#include <cstdio>
#include <cstdlib>
#include <cstring>
#include <sstream>
#include <string>
#include <vector>

#define VK(x) do { VkResult r_ = (x); if (r_ != VK_SUCCESS) { printf("%s = %d\n", #x, r_); exit(1); } } while (0)

static std::vector<std::string> split(const std::string &s)
{
	std::istringstream in(s);
	std::vector<std::string> v;
	for (std::string w; in >> w;) v.push_back(w);
	return v;
}
static uint16_t half(float f)
{
	if (f == 0) return 0;
	int e;
	float m = frexpf(fabsf(f), &e);
	return (f < 0 ? 0x8000 : 0) | ((e + 14) << 10) | (int(m * 2048) & 1023);
}

struct Img { VkImage i; VkDeviceMemory m; };
static VkPhysicalDevice phys;
static VkDevice dev;
static uint32_t memtype(uint32_t bits, VkMemoryPropertyFlags want)
{
	VkPhysicalDeviceMemoryProperties p;
	vkGetPhysicalDeviceMemoryProperties(phys, &p);
	for (uint32_t i = 0; i < p.memoryTypeCount; i++)
		if ((bits >> i & 1) && (p.memoryTypes[i].propertyFlags & want) == want) return i;
	exit(3);
}
static Img image(uint32_t w, uint32_t h, VkFormat f)
{
	Img o;
	VkImageCreateInfo ci{VK_STRUCTURE_TYPE_IMAGE_CREATE_INFO};
	ci.imageType = VK_IMAGE_TYPE_2D; ci.format = f; ci.extent = {w, h, 1}; ci.mipLevels = ci.arrayLayers = 1;
	ci.samples = VK_SAMPLE_COUNT_1_BIT; ci.tiling = VK_IMAGE_TILING_OPTIMAL;
	ci.usage = VK_IMAGE_USAGE_TRANSFER_SRC_BIT | VK_IMAGE_USAGE_TRANSFER_DST_BIT | VK_IMAGE_USAGE_SAMPLED_BIT | VK_IMAGE_USAGE_COLOR_ATTACHMENT_BIT;
	VK(vkCreateImage(dev, &ci, nullptr, &o.i));
	VkMemoryRequirements r; vkGetImageMemoryRequirements(dev, o.i, &r);
	VkMemoryAllocateInfo a{VK_STRUCTURE_TYPE_MEMORY_ALLOCATE_INFO, nullptr, r.size, memtype(r.memoryTypeBits, VK_MEMORY_PROPERTY_DEVICE_LOCAL_BIT)};
	VK(vkAllocateMemory(dev, &a, nullptr, &o.m));
	VK(vkBindImageMemory(dev, o.i, o.m, 0));
	return o;
}
static void barrier(VkCommandBuffer c, VkImage i, VkImageLayout from, VkImageLayout to)
{
	VkImageMemoryBarrier b{VK_STRUCTURE_TYPE_IMAGE_MEMORY_BARRIER};
	b.srcAccessMask = b.dstAccessMask = VK_ACCESS_MEMORY_READ_BIT | VK_ACCESS_MEMORY_WRITE_BIT;
	b.oldLayout = from; b.newLayout = to; b.srcQueueFamilyIndex = b.dstQueueFamilyIndex = VK_QUEUE_FAMILY_IGNORED;
	b.image = i; b.subresourceRange = {VK_IMAGE_ASPECT_COLOR_BIT, 0, 1, 0, 1};
	vkCmdPipelineBarrier(c, VK_PIPELINE_STAGE_ALL_COMMANDS_BIT, VK_PIPELINE_STAGE_ALL_COMMANDS_BIT, 0, 0, nullptr, 0, nullptr, 1, &b);
}

static void print_head(vr::IVRSystem *sys, const char *when)
{
	for (auto space : {vr::TrackingUniverseStanding, vr::TrackingUniverseSeated}) {
		vr::TrackedDevicePose_t p{};
		sys->GetDeviceToAbsoluteTrackingPose(space, 0, &p, 1);
		const auto &m = p.mDeviceToAbsoluteTracking.m;
		printf("head %s, %s: %.3f %.3f %.3f%s\n", when, space == vr::TrackingUniverseSeated ? "seated" : "standing",
			m[0][3], m[1][3], m[2][3], p.bPoseIsValid ? "" : " (no valid pose)");
	}
}

int main(int argc, char **argv)
{
	setbuf(stdout, nullptr);
	const double seconds = argc > 1 ? atof(argv[1]) : 20;
	const int busy = argc > 2 ? atoi(argv[2]) : 20;
	const bool unorm = argc > 3 && !strcmp(argv[3], "unorm");
	const bool recenter = !strcmp(argv[argc - 1], "recenter");
	const VkFormat fmt = unorm ? VK_FORMAT_R8G8B8A8_SRGB : VK_FORMAT_R16G16B16A16_SFLOAT;
	vr::EVRInitError ie;
	vr::IVRSystem *sys = vr::VR_Init(&ie, vr::VRApplication_Scene);
	if (ie) { printf("VR_Init: %s\n", vr::VR_GetVRInitErrorAsEnglishDescription(ie)); return 1; }
	vr::ETrackedPropertyError pe;
	printf("HDR10 property: %d\n", sys->GetBoolTrackedDeviceProperty(0, vr::Prop_Hmd_SupportsHDR10_Bool, &pe));
	uint32_t w, h;
	sys->GetRecommendedRenderTargetSize(&w, &h);
	VK(volkInitialize());
	auto names = [](uint32_t n, auto get) { std::string s(n, 0); get(s.data(), n); return split(s.c_str()); };
	auto iext = names(vr::VRCompositor()->GetVulkanInstanceExtensionsRequired(nullptr, 0),
		[](char *p, uint32_t n) { vr::VRCompositor()->GetVulkanInstanceExtensionsRequired(p, n); });
	std::vector<const char *> ie_c; for (auto &s : iext) ie_c.push_back(s.c_str());
	VkApplicationInfo ai{VK_STRUCTURE_TYPE_APPLICATION_INFO}; ai.apiVersion = VK_API_VERSION_1_2;
	VkInstanceCreateInfo ic{VK_STRUCTURE_TYPE_INSTANCE_CREATE_INFO}; ic.pApplicationInfo = &ai;
	ic.enabledExtensionCount = ie_c.size(); ic.ppEnabledExtensionNames = ie_c.data();
	VkInstance inst; VK(vkCreateInstance(&ic, nullptr, &inst)); volkLoadInstance(inst);
	uint64_t want = 0; sys->GetOutputDevice(&want, vr::TextureType_Vulkan, inst); phys = (VkPhysicalDevice)want;
	if (!phys) { printf("SteamVR named no device\n"); return 1; }
	VkPhysicalDeviceProperties pp; vkGetPhysicalDeviceProperties(phys, &pp);
	auto dext = names(vr::VRCompositor()->GetVulkanDeviceExtensionsRequired(phys, nullptr, 0),
		[](char *p, uint32_t n) { vr::VRCompositor()->GetVulkanDeviceExtensionsRequired(phys, p, n); });
	std::vector<const char *> de_c; for (auto &s : dext) de_c.push_back(s.c_str());
	float prio = 1;
	VkDeviceQueueCreateInfo qc{VK_STRUCTURE_TYPE_DEVICE_QUEUE_CREATE_INFO}; qc.queueCount = 1; qc.pQueuePriorities = &prio; // family 0 is graphics
	VkPhysicalDeviceTimelineSemaphoreFeatures ts{VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_TIMELINE_SEMAPHORE_FEATURES}; ts.timelineSemaphore = VK_TRUE;
	VkDeviceCreateInfo dc{VK_STRUCTURE_TYPE_DEVICE_CREATE_INFO, &ts}; dc.queueCreateInfoCount = 1; dc.pQueueCreateInfos = &qc;
	dc.enabledExtensionCount = de_c.size(); dc.ppEnabledExtensionNames = de_c.data();
	VK(vkCreateDevice(phys, &dc, nullptr, &dev)); volkLoadDevice(dev);
	VkQueue q; vkGetDeviceQueue(dev, 0, 0, &q);
	printf("%s, %ux%u per eye, %s, busy %d\n", pp.deviceName, w, h, unorm ? "SRGB8" : "RGBA16F", busy);

	const int N = 3;
	Img eye[N][2], tiny = image(16, 2, VK_FORMAT_R16G16B16A16_SFLOAT), scratch[2] = {image(4096, 4096, fmt), image(4096, 4096, fmt)};
	for (auto &e : eye) for (auto &i : e) i = image(w, h, fmt);
	VkBufferCreateInfo bc{VK_STRUCTURE_TYPE_BUFFER_CREATE_INFO}; bc.size = 256 * N; bc.usage = VK_BUFFER_USAGE_TRANSFER_SRC_BIT;
	VkBuffer buf; VK(vkCreateBuffer(dev, &bc, nullptr, &buf));
	VkMemoryRequirements br; vkGetBufferMemoryRequirements(dev, buf, &br);
	VkMemoryAllocateInfo ba{VK_STRUCTURE_TYPE_MEMORY_ALLOCATE_INFO, nullptr, br.size, memtype(br.memoryTypeBits, VK_MEMORY_PROPERTY_HOST_VISIBLE_BIT | VK_MEMORY_PROPERTY_HOST_COHERENT_BIT)};
	VkDeviceMemory bm; VK(vkAllocateMemory(dev, &ba, nullptr, &bm)); VK(vkBindBufferMemory(dev, buf, bm, 0));
	uint16_t *host; VK(vkMapMemory(dev, bm, 0, VK_WHOLE_SIZE, 0, (void **)&host));
	VkCommandPoolCreateInfo pc{VK_STRUCTURE_TYPE_COMMAND_POOL_CREATE_INFO}; pc.flags = VK_COMMAND_POOL_CREATE_RESET_COMMAND_BUFFER_BIT;
	VkCommandPool pool; VK(vkCreateCommandPool(dev, &pc, nullptr, &pool));
	VkCommandBufferAllocateInfo ca{VK_STRUCTURE_TYPE_COMMAND_BUFFER_ALLOCATE_INFO}; ca.commandPool = pool; ca.commandBufferCount = N;
	VkCommandBuffer cb[N]; VK(vkAllocateCommandBuffers(dev, &ca, cb));
	VkFence fence[N]; VkFenceCreateInfo fc{VK_STRUCTURE_TYPE_FENCE_CREATE_INFO}; fc.flags = VK_FENCE_CREATE_SIGNALED_BIT;
	for (auto &f : fence) VK(vkCreateFence(dev, &fc, nullptr, &f));

	const auto t0 = std::chrono::steady_clock::now();
	auto now = [&] { return std::chrono::duration<double>(std::chrono::steady_clock::now() - t0).count(); };
	long n = 0, errors = 0;
	for (; now() < seconds; n++) {
		vr::TrackedDevicePose_t pose[vr::k_unMaxTrackedDeviceCount];
		vr::VRCompositor()->WaitGetPoses(pose, vr::k_unMaxTrackedDeviceCount, nullptr, 0);
		if (n == 90) {
			print_head(sys, "at start");
			if (recenter) for (auto space : {vr::TrackingUniverseSeated, vr::TrackingUniverseStanding}) vr::VRChaperone()->ResetZeroPose(space);
		}
		if (n == 180 && recenter) print_head(sys, "recentred");
		const int s = n % N;
		VK(vkWaitForFences(dev, 1, &fence[s], VK_TRUE, UINT64_MAX)); VK(vkResetFences(dev, 1, &fence[s]));
		uint16_t *p = host + 128 * s;
		for (int c = 0; c < 16; c++) {
			const uint16_t ramp = half(0.25f * exp2f(c * 8 / 15.f)), id = half((n >> c & 1) ? 1.f : 0.f);
			for (int k = 0; k < 3; k++) { p[c * 4 + k] = ramp; p[64 + c * 4 + k] = id; }
			p[c * 4 + 3] = p[64 + c * 4 + 3] = half(1);
		}
		VkCommandBufferBeginInfo bi{VK_STRUCTURE_TYPE_COMMAND_BUFFER_BEGIN_INFO};
		VK(vkBeginCommandBuffer(cb[s], &bi));
		const VkClearColorValue bad = {{0, 1, 0, 1}};
		const VkImageSubresourceRange all = {VK_IMAGE_ASPECT_COLOR_BIT, 0, 1, 0, 1};
		for (auto &e : eye[s]) { barrier(cb[s], e.i, VK_IMAGE_LAYOUT_UNDEFINED, VK_IMAGE_LAYOUT_TRANSFER_DST_OPTIMAL); vkCmdClearColorImage(cb[s], e.i, VK_IMAGE_LAYOUT_TRANSFER_DST_OPTIMAL, &bad, 1, &all); }
		for (auto &e : scratch) barrier(cb[s], e.i, VK_IMAGE_LAYOUT_UNDEFINED, VK_IMAGE_LAYOUT_GENERAL);
		for (int b = 0; b < busy; b++) {
			VkImageCopy r{}; r.srcSubresource = r.dstSubresource = {VK_IMAGE_ASPECT_COLOR_BIT, 0, 0, 1}; r.extent = {4096, 4096, 1};
			vkCmdCopyImage(cb[s], scratch[b & 1].i, VK_IMAGE_LAYOUT_GENERAL, scratch[~b & 1].i, VK_IMAGE_LAYOUT_GENERAL, 1, &r);
			barrier(cb[s], scratch[~b & 1].i, VK_IMAGE_LAYOUT_GENERAL, VK_IMAGE_LAYOUT_GENERAL);
		}
		barrier(cb[s], tiny.i, VK_IMAGE_LAYOUT_UNDEFINED, VK_IMAGE_LAYOUT_TRANSFER_DST_OPTIMAL);
		VkBufferImageCopy up{}; up.bufferOffset = 256 * s; up.imageSubresource = {VK_IMAGE_ASPECT_COLOR_BIT, 0, 0, 1}; up.imageExtent = {16, 2, 1};
		vkCmdCopyBufferToImage(cb[s], buf, tiny.i, VK_IMAGE_LAYOUT_TRANSFER_DST_OPTIMAL, 1, &up);
		barrier(cb[s], tiny.i, VK_IMAGE_LAYOUT_TRANSFER_DST_OPTIMAL, VK_IMAGE_LAYOUT_TRANSFER_SRC_OPTIMAL);
		for (auto &e : eye[s]) {
			barrier(cb[s], e.i, VK_IMAGE_LAYOUT_TRANSFER_DST_OPTIMAL, VK_IMAGE_LAYOUT_TRANSFER_DST_OPTIMAL);
			VkImageBlit r{}; r.srcSubresource = r.dstSubresource = {VK_IMAGE_ASPECT_COLOR_BIT, 0, 0, 1};
			r.srcOffsets[1] = {16, 2, 1}; r.dstOffsets[1] = {int(w), int(h), 1};
			vkCmdBlitImage(cb[s], tiny.i, VK_IMAGE_LAYOUT_TRANSFER_SRC_OPTIMAL, e.i, VK_IMAGE_LAYOUT_TRANSFER_DST_OPTIMAL, 1, &r, VK_FILTER_NEAREST);
			barrier(cb[s], e.i, VK_IMAGE_LAYOUT_TRANSFER_DST_OPTIMAL, VK_IMAGE_LAYOUT_TRANSFER_SRC_OPTIMAL);
		}
		VK(vkEndCommandBuffer(cb[s]));
		VkSubmitInfo si{VK_STRUCTURE_TYPE_SUBMIT_INFO}; si.commandBufferCount = 1; si.pCommandBuffers = &cb[s];
		VK(vkQueueSubmit(q, 1, &si, fence[s]));
		for (int e = 0; e < 2; e++) {
			vr::VRVulkanTextureData_t d{};
			d.m_nImage = (uint64_t)eye[s][e].i; d.m_pDevice = dev; d.m_pPhysicalDevice = phys; d.m_pInstance = inst; d.m_pQueue = q;
			d.m_nWidth = w; d.m_nHeight = h; d.m_nFormat = fmt; d.m_nSampleCount = 1;
			vr::Texture_t t{&d, vr::TextureType_Vulkan, unorm ? vr::ColorSpace_Gamma : vr::ColorSpace_Linear};
			vr::EVRCompositorError ce = vr::VRCompositor()->Submit(vr::EVREye(e), &t);
			if (ce && errors++ < 5) printf("Submit eye %d: %d\n", e, ce);
		}
	}
	vkDeviceWaitIdle(dev);
	printf("%ld frames in %.1f s = %.1f/s, %ld submit errors\n", n, now(), n / now(), errors);
	vr::VR_Shutdown();
}
