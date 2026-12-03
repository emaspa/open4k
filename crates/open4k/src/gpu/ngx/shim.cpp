// Thin C ABI over the NVIDIA NGX SDK (DLSS Super Resolution and DLSS Frame
// Generation, Vulkan). The NGX headers are C++ with default arguments and
// inline helpers, so they are wrapped here and called from Rust via FFI.
//
// Built only when the DLSS SDK is found at build time (see build.rs). The SDK
// itself is not part of this repository.

#include <vulkan/vulkan.h>

#include <cstdint>
#include <cstdio>
#include <cstdlib>
#include <cstring>
#include <cwchar>

#include "nvsdk_ngx_vk.h"
#include "nvsdk_ngx_helpers.h"
#include "nvsdk_ngx_helpers_vk.h"
#include "nvsdk_ngx_helpers_dlssg_vk.h"

namespace {

// GUID-like project id, as NGX requires for custom engines.
const char* kProjectId = "6f0e4b1a-3c2d-4e8f-9a7b-0d4c5e6f7a81";
const char* kEngineVersion = "0.1";

NVSDK_NGX_Parameter* g_caps = nullptr;
VkDevice g_device = VK_NULL_HANDLE;

void ngx_log(const char* msg, NVSDK_NGX_Logging_Level, NVSDK_NGX_Feature) {
    std::fprintf(stderr, "[ngx] %s", msg);
}

bool log_enabled() {
    const char* v = std::getenv("OPEN4K_NGX_LOG");
    return v && *v && std::strcmp(v, "0") != 0;
}

NVSDK_NGX_FeatureCommonInfo common_info(const wchar_t* const* paths, unsigned n) {
    NVSDK_NGX_FeatureCommonInfo ci;
    std::memset(&ci, 0, sizeof(ci));
    ci.PathListInfo.Path = paths;
    ci.PathListInfo.Length = n;
    if (log_enabled()) {
        ci.LoggingInfo.LoggingCallback = ngx_log;
        ci.LoggingInfo.MinimumLoggingLevel = NVSDK_NGX_LOGGING_LEVEL_ON;
        ci.LoggingInfo.DisableOtherLoggingSinks = true;
    } else {
        ci.LoggingInfo.MinimumLoggingLevel = NVSDK_NGX_LOGGING_LEVEL_OFF;
    }
    return ci;
}

NVSDK_NGX_FeatureDiscoveryInfo discovery(NVSDK_NGX_Feature f, const wchar_t* data_path,
                                         const NVSDK_NGX_FeatureCommonInfo* ci) {
    NVSDK_NGX_FeatureDiscoveryInfo d;
    std::memset(&d, 0, sizeof(d));
    d.SDKVersion = NVSDK_NGX_Version_API;
    d.FeatureID = f;
    d.Identifier.IdentifierType = NVSDK_NGX_Application_Identifier_Type_Project_Id;
    d.Identifier.v.ProjectDesc.ProjectId = kProjectId;
    d.Identifier.v.ProjectDesc.EngineType = NVSDK_NGX_ENGINE_TYPE_CUSTOM;
    d.Identifier.v.ProjectDesc.EngineVersion = kEngineVersion;
    d.ApplicationDataPath = data_path;
    d.FeatureInfo = ci;
    return d;
}

const NVSDK_NGX_Feature kFeatures[] = {NVSDK_NGX_Feature_SuperSampling, NVSDK_NGX_Feature_FrameGeneration};

struct Instance {
    NVSDK_NGX_Handle* handle;
    NVSDK_NGX_Parameter* params;
};

}  // namespace

extern "C" {

// An image as NGX sees it.
struct O4kImage {
    VkImageView view;
    VkImage image;
    VkFormat format;
    uint32_t width;
    uint32_t height;
};

typedef void (*O4kNameCb)(void* ctx, const char* name);

static NVSDK_NGX_Resource_VK to_ngx(const O4kImage* img, bool rw) {
    VkImageSubresourceRange range = {VK_IMAGE_ASPECT_COLOR_BIT, 0, 1, 0, 1};
    return NVSDK_NGX_Create_ImageView_Resource_VK(img->view, img->image, range, img->format, img->width,
                                                  img->height, rw);
}

// Report the instance extensions DLSS and DLSS-G need.
int o4k_ngx_instance_extensions(const wchar_t* data_path, const wchar_t* const* paths, unsigned npaths,
                                O4kNameCb cb, void* ctx) {
    NVSDK_NGX_FeatureCommonInfo ci = common_info(paths, npaths);
    int ok = 0;
    for (NVSDK_NGX_Feature f : kFeatures) {
        NVSDK_NGX_FeatureDiscoveryInfo d = discovery(f, data_path, &ci);
        uint32_t n = 0;
        VkExtensionProperties* props = nullptr;
        NVSDK_NGX_Result r = NVSDK_NGX_VULKAN_GetFeatureInstanceExtensionRequirements(&d, &n, &props);
        if (NVSDK_NGX_FAILED(r)) continue;
        ok++;
        for (uint32_t i = 0; i < n && props; i++) cb(ctx, props[i].extensionName);
    }
    return ok;
}

// Report the device extensions DLSS and DLSS-G need on this GPU.
int o4k_ngx_device_extensions(VkInstance inst, VkPhysicalDevice pd, const wchar_t* data_path,
                              const wchar_t* const* paths, unsigned npaths, O4kNameCb cb, void* ctx) {
    NVSDK_NGX_FeatureCommonInfo ci = common_info(paths, npaths);
    int ok = 0;
    for (NVSDK_NGX_Feature f : kFeatures) {
        NVSDK_NGX_FeatureDiscoveryInfo d = discovery(f, data_path, &ci);
        uint32_t n = 0;
        VkExtensionProperties* props = nullptr;
        NVSDK_NGX_Result r = NVSDK_NGX_VULKAN_GetFeatureDeviceExtensionRequirements(inst, pd, &d, &n, &props);
        if (NVSDK_NGX_FAILED(r)) continue;
        ok++;
        for (uint32_t i = 0; i < n && props; i++) cb(ctx, props[i].extensionName);
    }
    return ok;
}

// Initialise NGX on the device and read capabilities.
// Returns an NVSDK_NGX_Result; on success fills the availability flags.
int o4k_ngx_init(VkInstance inst, VkPhysicalDevice pd, VkDevice dev, PFN_vkGetInstanceProcAddr gipa,
                 PFN_vkGetDeviceProcAddr gdpa, const wchar_t* data_path, const wchar_t* const* paths,
                 unsigned npaths, int* dlss, int* dlssg, unsigned* mfg_max, int* dlss_init_result,
                 int* dlssg_init_result) {
    NVSDK_NGX_FeatureCommonInfo ci = common_info(paths, npaths);
    NVSDK_NGX_Result r = NVSDK_NGX_VULKAN_Init_with_ProjectID(kProjectId, NVSDK_NGX_ENGINE_TYPE_CUSTOM,
                                                              kEngineVersion, data_path, inst, pd, dev, gipa,
                                                              gdpa, &ci, NVSDK_NGX_Version_API);
    if (NVSDK_NGX_FAILED(r)) return (int)r;
    g_device = dev;
    r = NVSDK_NGX_VULKAN_GetCapabilityParameters(&g_caps);
    if (NVSDK_NGX_FAILED(r)) return (int)r;
    int v = 0;
    *dlss = NVSDK_NGX_SUCCEED(g_caps->Get(NVSDK_NGX_Parameter_SuperSampling_Available, &v)) && v;
    v = 0;
    *dlssg = NVSDK_NGX_SUCCEED(g_caps->Get(NVSDK_NGX_Parameter_FrameGeneration_Available, &v)) && v;
    unsigned m = 0;
    *mfg_max = NVSDK_NGX_SUCCEED(g_caps->Get(NVSDK_NGX_DLSSG_Parameter_MultiFrameCountMax, &m)) ? m : 0;
    int ir = 0;
    *dlss_init_result = NVSDK_NGX_SUCCEED(g_caps->Get(NVSDK_NGX_Parameter_SuperSampling_FeatureInitResult, &ir)) ? ir : 0;
    ir = 0;
    *dlssg_init_result =
        NVSDK_NGX_SUCCEED(g_caps->Get(NVSDK_NGX_Parameter_FrameGeneration_FeatureInitResult, &ir)) ? ir : 0;
    return (int)NVSDK_NGX_Result_Success;
}

void o4k_ngx_shutdown(void) {
    if (g_caps) {
        NVSDK_NGX_VULKAN_DestroyParameters(g_caps);
        g_caps = nullptr;
    }
    if (g_device) {
        NVSDK_NGX_VULKAN_Shutdown1(g_device);
        g_device = VK_NULL_HANDLE;
    }
}

// Render-size range DLSS accepts for an output size and quality mode.
int o4k_dlss_optimal(uint32_t out_w, uint32_t out_h, int quality, uint32_t* opt_w, uint32_t* opt_h,
                     uint32_t* max_w, uint32_t* max_h, uint32_t* min_w, uint32_t* min_h) {
    if (!g_caps) return (int)NVSDK_NGX_Result_FAIL_NotInitialized;
    float sharp = 0.0f;
    return (int)NGX_DLSS_GET_OPTIMAL_SETTINGS(g_caps, out_w, out_h, (NVSDK_NGX_PerfQuality_Value)quality, opt_w,
                                              opt_h, max_w, max_h, min_w, min_h, &sharp);
}

int o4k_dlss_create(VkCommandBuffer cmd, uint32_t in_w, uint32_t in_h, uint32_t out_w, uint32_t out_h,
                    int quality, int preset, void** out) {
    Instance* inst = new Instance{nullptr, nullptr};
    NVSDK_NGX_Result r = NVSDK_NGX_VULKAN_AllocateParameters(&inst->params);
    if (NVSDK_NGX_FAILED(r)) {
        delete inst;
        return (int)r;
    }
    const char* preset_keys[] = {
        NVSDK_NGX_Parameter_DLSS_Hint_Render_Preset_DLAA,        NVSDK_NGX_Parameter_DLSS_Hint_Render_Preset_Quality,
        NVSDK_NGX_Parameter_DLSS_Hint_Render_Preset_Balanced,    NVSDK_NGX_Parameter_DLSS_Hint_Render_Preset_Performance,
        NVSDK_NGX_Parameter_DLSS_Hint_Render_Preset_UltraPerformance, NVSDK_NGX_Parameter_DLSS_Hint_Render_Preset_UltraQuality,
    };
    for (const char* k : preset_keys) inst->params->Set(k, (unsigned)preset);

    NVSDK_NGX_DLSS_Create_Params cp;
    std::memset(&cp, 0, sizeof(cp));
    cp.Feature.InWidth = in_w;
    cp.Feature.InHeight = in_h;
    cp.Feature.InTargetWidth = out_w;
    cp.Feature.InTargetHeight = out_h;
    cp.Feature.InPerfQualityValue = (NVSDK_NGX_PerfQuality_Value)quality;
    // Motion vectors are at render resolution and not jittered; depth is a
    // constant plane; captured video is display-referred SDR.
    cp.InFeatureCreateFlags = NVSDK_NGX_DLSS_Feature_Flags_MVLowRes | NVSDK_NGX_DLSS_Feature_Flags_AutoExposure;
    r = NGX_VULKAN_CREATE_DLSS_EXT1(g_device, cmd, 1, 1, &inst->handle, inst->params, &cp);
    if (NVSDK_NGX_FAILED(r)) {
        NVSDK_NGX_VULKAN_DestroyParameters(inst->params);
        delete inst;
        return (int)r;
    }
    *out = inst;
    return (int)r;
}

int o4k_dlss_evaluate(VkCommandBuffer cmd, void* h, const O4kImage* color, const O4kImage* mv,
                      const O4kImage* depth, const O4kImage* output, int reset, float mv_scale_x,
                      float mv_scale_y, float frame_ms) {
    Instance* inst = (Instance*)h;
    NVSDK_NGX_Resource_VK c = to_ngx(color, false);
    NVSDK_NGX_Resource_VK m = to_ngx(mv, false);
    NVSDK_NGX_Resource_VK d = to_ngx(depth, false);
    NVSDK_NGX_Resource_VK o = to_ngx(output, true);
    NVSDK_NGX_VK_DLSS_Eval_Params ep;
    std::memset(&ep, 0, sizeof(ep));
    ep.Feature.pInColor = &c;
    ep.Feature.pInOutput = &o;
    ep.pInDepth = &d;
    ep.pInMotionVectors = &m;
    ep.InRenderSubrectDimensions.Width = color->width;
    ep.InRenderSubrectDimensions.Height = color->height;
    ep.InReset = reset;
    ep.InMVScaleX = mv_scale_x;
    ep.InMVScaleY = mv_scale_y;
    ep.InPreExposure = 1.0f;
    ep.InExposureScale = 1.0f;
    ep.InFrameTimeDeltaInMsec = frame_ms;
    return (int)NGX_VULKAN_EVALUATE_DLSS_EXT(cmd, inst->handle, inst->params, &ep);
}

int o4k_dlssg_create(VkCommandBuffer cmd, uint32_t w, uint32_t h, VkFormat format, uint32_t render_w,
                     uint32_t render_h, void** out) {
    Instance* inst = new Instance{nullptr, nullptr};
    NVSDK_NGX_Result r = NVSDK_NGX_VULKAN_AllocateParameters(&inst->params);
    if (NVSDK_NGX_FAILED(r)) {
        delete inst;
        return (int)r;
    }
    NVSDK_NGX_DLSSG_Create_Params cp;
    std::memset(&cp, 0, sizeof(cp));
    cp.Width = w;
    cp.Height = h;
    cp.NativeBackbufferFormat = (unsigned)format;
    cp.RenderWidth = render_w;
    cp.RenderHeight = render_h;
    cp.DynamicResolutionScaling = false;
    inst->params->Set(NVSDK_NGX_DLSSG_Parameter_DynamicResolution, 0);
    r = NGX_VK_CREATE_DLSSG(cmd, 1, 1, &inst->handle, inst->params, &cp);
    if (NVSDK_NGX_FAILED(r)) {
        NVSDK_NGX_VULKAN_DestroyParameters(inst->params);
        delete inst;
        return (int)r;
    }
    *out = inst;
    return (int)r;
}

int o4k_dlssg_evaluate(VkCommandBuffer cmd, void* h, const O4kImage* backbuffer, const O4kImage* depth,
                       const O4kImage* mv, const O4kImage* out_interp, int reset, unsigned mf_count,
                       unsigned mf_index, float mv_scale_x, float mv_scale_y) {
    Instance* inst = (Instance*)h;
    NVSDK_NGX_Resource_VK bb = to_ngx(backbuffer, false);
    NVSDK_NGX_Resource_VK d = to_ngx(depth, false);
    NVSDK_NGX_Resource_VK m = to_ngx(mv, false);
    NVSDK_NGX_Resource_VK o = to_ngx(out_interp, true);
    NVSDK_NGX_VK_DLSSG_Eval_Params ep;
    std::memset(&ep, 0, sizeof(ep));
    ep.pBackbuffer = &bb;
    ep.pDepth = &d;
    ep.pMVecs = &m;
    ep.pOutputInterpFrame = &o;

    NVSDK_NGX_DLSSG_Opt_Eval_Params op{};
    op.multiFrameCount = mf_count;
    op.multiFrameIndex = mf_index;
    // Captured video has no camera: identity matrices, a unit camera
    // looking down +Z, and all motion carried by the motion vectors.
    for (int i = 0; i < 4; i++) {
        for (int j = 0; j < 4; j++) {
            float v = i == j ? 1.0f : 0.0f;
            op.cameraViewToClip[i][j] = v;
            op.clipToCameraView[i][j] = v;
            op.clipToLensClip[i][j] = v;
            op.clipToPrevClip[i][j] = v;
            op.prevClipToClip[i][j] = v;
        }
    }
    op.mvecScale[0] = mv_scale_x;
    op.mvecScale[1] = mv_scale_y;
    op.cameraUp[1] = 1.0f;
    op.cameraRight[0] = 1.0f;
    op.cameraFwd[2] = 1.0f;
    op.cameraNear = 0.1f;
    op.cameraFar = 1000.0f;
    op.cameraFOV = 1.0f;
    op.cameraAspectRatio = (float)backbuffer->width / (float)(backbuffer->height ? backbuffer->height : 1);
    op.colorBuffersHDR = false;
    op.depthInverted = false;
    op.cameraMotionIncluded = true;
    op.reset = reset != 0;
    op.automodeOverrideReset = false;
    op.notRenderingGameFrames = false;
    op.orthoProjection = false;
    op.motionVectorsInvalidValue = 0.0f;
    op.motionVectorsDilated = false;
    op.menuDetectionEnabled = false;
    op.mvecsSubrectSize = {mv->width, mv->height};
    op.depthSubrectSize = {depth->width, depth->height};
    op.backbufferSubrectSize = {backbuffer->width, backbuffer->height};
    op.outputInterpSubrectSize = {out_interp->width, out_interp->height};
    return (int)NGX_VK_EVALUATE_DLSSG(cmd, inst->handle, inst->params, &ep, &op);
}

void o4k_ngx_release(void* h) {
    Instance* inst = (Instance*)h;
    if (!inst) return;
    if (inst->handle) NVSDK_NGX_VULKAN_ReleaseFeature(inst->handle);
    if (inst->params) NVSDK_NGX_VULKAN_DestroyParameters(inst->params);
    delete inst;
}

}  // extern "C"
