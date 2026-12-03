//! Project Riptide frame generation (`RIPTIDE_FRAMEGEN=2`, 3 or 4; off by
//! default): frames made between the title's, from its own two last frames,
//! shown in between by a display thread of ours, so a title at 10 fps is shown
//! at 20 (30, 40).
//!
//! The title hands out no motion vectors, so the motion is estimated from
//! the images:
//!   1. each presented frame is copied (the title draws over it next frame)
//!      and reduced to a quarter-size luma (`LUMA`);
//!   2. block matching (`MATCH`): for every 16x16 pixels, the offset within
//!      +-32 pixels where the last frame's 8x8 quarter-size patch matches the
//!      new frame's best (a small penalty for long vectors keeps still areas
//!      still), then a 3x3 median of those vectors (`MEDIAN`);
//!   3. each in-between frame at time t (`WARP`): every pixel takes the last
//!      frame back along t of its motion and the new frame forward along
//!      1 - t, blended by t.
//!
//! The display thread shows the in-between frames, then the new one, evenly
//! over the title's recent frame time: what is shown runs one title frame
//! behind. Frames more than [`STALL`] apart (loading, a hitch) are not
//! interpolated. The title's controls still answer at the title's rate.
//!
//! The frame meter (and so the `fps` lines) counts the title's frames only.

use std::sync::{Arc, Condvar, Mutex, OnceLock};
use std::time::{Duration, Instant};

use windows::Win32::Graphics::Direct3D::Fxc::D3DCompile;
use windows::Win32::Graphics::Direct3D::ID3DBlob;
use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::core::{PCSTR, s};

use crate::host::{Host, HostList, transition};

/// Frames kept: the display thread reads the last two of a set while the
/// title's next ones are copied.
const SLOTS: usize = 4;
/// Descriptors in each group of the heap (a table's size).
const GROUP: u32 = 3;
/// Title frames further apart than this are shown as they are.
const STALL: Duration = Duration::from_millis(400);

/// The multiplier asked for: 2 to 4, or 0 (off). `RIPTIDE_FRAMEGEN` at
/// start; the Project Riptide menu (F8) changes it while the title runs.
fn asked() -> &'static std::sync::atomic::AtomicU32 {
    static N: OnceLock<std::sync::atomic::AtomicU32> = OnceLock::new();
    N.get_or_init(|| {
        let n = std::env::var("RIPTIDE_FRAMEGEN")
            .ok()
            .and_then(|v| v.trim().trim_end_matches(['x', 'X']).parse::<u32>().ok())
            .unwrap_or(0);
        let n = if n >= 2 { n.min(4) } else { 0 };
        if n > 0 {
            tracing::info!(multiplier = n, "Project Riptide frame generation on (RIPTIDE_FRAMEGEN)");
        }
        std::sync::atomic::AtomicU32::new(n)
    })
}

pub(crate) fn multiplier() -> u32 {
    asked().load(std::sync::atomic::Ordering::Relaxed)
}

/// From the menu: 2 to 4, or anything else for off; from the next title frame on.
pub(crate) fn set_multiplier(n: u32) {
    let n = if n >= 2 { n.min(4) } else { 0 };
    asked().store(n, std::sync::atomic::Ordering::Relaxed);
    tracing::info!(multiplier = n, "Project Riptide frame generation changed from the menu");
}

const LUMA: &str = r#"
Texture2D<float4> color : register(t0);
RWTexture2D<float> luma : register(u0);
cbuffer K : register(b0) { uint w; uint h; uint qw; uint qh; uint4 pad; };
[numthreads(8, 8, 1)]
void main(uint3 id : SV_DispatchThreadID) {
    if (id.x >= qw || id.y >= qh) return;
    float s = 0;
    [unroll] for (uint y = 0; y < 4; y++) {
        [unroll] for (uint x = 0; x < 4; x++) {
            uint2 p = min(id.xy * 4 + uint2(x, y), uint2(w - 1, h - 1));
            float l = max(dot(color.Load(int3(p, 0)).rgb, float3(0.299, 0.587, 0.114)), 0);
            s += l / (1 + l);
        }
    }
    luma[id.xy] = s / 16;
}
"#;

const MATCH: &str = r#"
Texture2D<float> prevL : register(t0);
Texture2D<float> curL : register(t1);
RWTexture2D<float2> motion : register(u0);
cbuffer K : register(b0) { uint qw; uint qh; uint mw; uint mh; uint4 pad; };
float at(Texture2D<float> t, int2 p) {
    return t.Load(int3(clamp(p, int2(0, 0), int2(qw - 1, qh - 1)), 0));
}
[numthreads(8, 8, 1)]
void main(uint3 id : SV_DispatchThreadID) {
    if (id.x >= mw || id.y >= mh) return;
    int2 o = int2(id.xy) * 4 - 2;
    float patch[64];
    [unroll] for (int i = 0; i < 64; i++) patch[i] = at(curL, o + int2(i & 7, i >> 3));
    float best = 0;
    [unroll] for (int j = 0; j < 64; j++) best += abs(patch[j] - at(prevL, o + int2(j & 7, j >> 3)));
    int2 found = int2(0, 0);
    [loop] for (int dy = -8; dy <= 8; dy++) {
        [loop] for (int dx = -8; dx <= 8; dx++) {
            if (dx == 0 && dy == 0) continue;
            float cost = 0.02 * (abs(dx) + abs(dy));
            [loop] for (int k = 0; k < 64 && cost < best; k++)
                cost += abs(patch[k] - at(prevL, o + int2(dx + (k & 7), dy + (k >> 3))));
            if (cost < best) { best = cost; found = int2(dx, dy); }
        }
    }
    // The new frame's patch was at +found in the last one: it moved by -found.
    motion[id.xy] = float2(-found) * 4.0;
}
"#;

const MEDIAN: &str = r#"
Texture2D<float2> raw : register(t0);
RWTexture2D<float2> motion : register(u0);
cbuffer K : register(b0) { uint mw; uint mh; uint2 pad0; uint4 pad; };
float median9(float v[9]) {
    [unroll] for (int i = 0; i < 5; i++) {
        [unroll] for (int j = i + 1; j < 9; j++) {
            float a = min(v[i], v[j]);
            float b = max(v[i], v[j]);
            v[i] = a; v[j] = b;
        }
    }
    return v[4];
}
[numthreads(8, 8, 1)]
void main(uint3 id : SV_DispatchThreadID) {
    if (id.x >= mw || id.y >= mh) return;
    float xs[9]; float ys[9];
    [unroll] for (int i = 0; i < 9; i++) {
        int2 p = clamp(int2(id.xy) + int2(i % 3 - 1, i / 3 - 1), int2(0, 0), int2(mw - 1, mh - 1));
        float2 m = raw.Load(int3(p, 0));
        xs[i] = m.x; ys[i] = m.y;
    }
    motion[id.xy] = float2(median9(xs), median9(ys));
}
"#;

/// The title's own motion vectors (those of its upscaling, which DLSS reads)
/// as ours: one for each 2x2 output pixels (the fine texture), scaled into
/// output pixels from the last frame to the new one. A grid of one for each
/// 16x16 pixels moved whole blocks and smeared every edge.
const GAMEMV: &str = r#"
Texture2D<float2> mv : register(t0);
RWTexture2D<float2> motion : register(u0);
cbuffer K : register(b0) { uint fw; uint fh; uint vw; uint vh; float sx; float sy; float w; float h; };
[numthreads(8, 8, 1)]
void main(uint3 id : SV_DispatchThreadID) {
    if (id.x >= fw || id.y >= fh) return;
    float2 px = (float2(id.xy) + 0.5) * float2(w / fw, h / fh);
    int2 at = clamp(int2(px / float2(w, h) * float2(vw, vh)), int2(0, 0), int2(vw - 1, vh - 1));
    float2 m = mv.Load(int3(at, 0));
    motion[id.xy] = float2(m.x * sx, m.y * sy);
}
"#;

const WARP: &str = r#"
Texture2D<float4> prevC : register(t0);
Texture2D<float4> curC : register(t1);
Texture2D<float2> motion : register(t2);
SamplerState smooth_ : register(s0);
cbuffer K : register(b0) { float t; float w; float h; float mw; float mh; float fine; float2 pad; };
struct V { float4 at : SV_Position; float2 uv : TEXCOORD0; };
V vs(uint id : SV_VertexID) {
    V v;
    v.uv = float2((id << 1) & 2, id & 2);
    v.at = float4(v.uv * float2(2, -2) + float2(-1, 1), 0, 1);
    return v;
}
float4 ps(V v) : SV_Target {
    float2 size = float2(w, h);
    float2 px = v.uv * size;
    // The fine texture (the title's vectors): the nearest one, so that an
    // edge is not a blend of the two motions; the grid: filtered.
    float2 m = fine > 0.5
        ? motion.Load(int3(min(int2(v.uv * float2(mw, mh)), int2(mw - 1, mh - 1)), 0))
        : motion.SampleLevel(smooth_, px / (16 * float2(mw, mh)), 0);
    float4 a = prevC.SampleLevel(smooth_, (px - t * m) / size, 0);
    float4 b = curC.SampleLevel(smooth_, (px + (1 - t) * m) / size, 0);
    return float4(lerp(a.rgb, b.rgb, t), 1);
}
"#;

fn compile(source: &str, entry: PCSTR, target: PCSTR) -> windows::core::Result<ID3DBlob> {
    let mut code: Option<ID3DBlob> = None;
    let mut errors: Option<ID3DBlob> = None;
    // SAFETY: the source and names live through the call; the out pointers
    // are ours, and the error blob is read in full before it is released.
    unsafe {
        let compiled = D3DCompile(
            source.as_ptr().cast(),
            source.len(),
            s!("riptide_framegen"),
            None,
            None,
            entry,
            target,
            0,
            0,
            &mut code,
            Some(&mut errors),
        );
        if let Err(e) = compiled {
            if let Some(errors) = errors {
                let text = std::slice::from_raw_parts(errors.GetBufferPointer().cast::<u8>(), errors.GetBufferSize());
                tracing::warn!("Project Riptide frame generation shader: {}", String::from_utf8_lossy(text));
            }
            return Err(e);
        }
    }
    code.ok_or_else(windows::core::Error::empty)
}

fn bytecode(b: &ID3DBlob) -> D3D12_SHADER_BYTECODE {
    // SAFETY: a live blob.
    unsafe { D3D12_SHADER_BYTECODE { pShaderBytecode: b.GetBufferPointer(), BytecodeLength: b.GetBufferSize() } }
}

/// One root signature for every pass: a table of three SRVs (t0-t2), a
/// table of one UAV (u0), eight root constants (b0) and a linear, clamping
/// sampler (s0). Version 1.0: the descriptors a pass does not read need not
/// be valid.
fn root_signature(device: &ID3D12Device) -> windows::core::Result<ID3D12RootSignature> {
    let srvs = D3D12_DESCRIPTOR_RANGE {
        RangeType: D3D12_DESCRIPTOR_RANGE_TYPE_SRV,
        NumDescriptors: GROUP,
        BaseShaderRegister: 0,
        RegisterSpace: 0,
        OffsetInDescriptorsFromTableStart: D3D12_DESCRIPTOR_RANGE_OFFSET_APPEND,
    };
    let uavs = D3D12_DESCRIPTOR_RANGE {
        RangeType: D3D12_DESCRIPTOR_RANGE_TYPE_UAV,
        NumDescriptors: 1,
        BaseShaderRegister: 0,
        RegisterSpace: 0,
        OffsetInDescriptorsFromTableStart: D3D12_DESCRIPTOR_RANGE_OFFSET_APPEND,
    };
    let table = |range: &D3D12_DESCRIPTOR_RANGE| D3D12_ROOT_PARAMETER {
        ParameterType: D3D12_ROOT_PARAMETER_TYPE_DESCRIPTOR_TABLE,
        Anonymous: D3D12_ROOT_PARAMETER_0 {
            DescriptorTable: D3D12_ROOT_DESCRIPTOR_TABLE { NumDescriptorRanges: 1, pDescriptorRanges: range },
        },
        ShaderVisibility: D3D12_SHADER_VISIBILITY_ALL,
    };
    let params = [
        table(&srvs),
        table(&uavs),
        D3D12_ROOT_PARAMETER {
            ParameterType: D3D12_ROOT_PARAMETER_TYPE_32BIT_CONSTANTS,
            Anonymous: D3D12_ROOT_PARAMETER_0 {
                Constants: D3D12_ROOT_CONSTANTS { ShaderRegister: 0, RegisterSpace: 0, Num32BitValues: 8 },
            },
            ShaderVisibility: D3D12_SHADER_VISIBILITY_ALL,
        },
    ];
    let sampler = D3D12_STATIC_SAMPLER_DESC {
        Filter: D3D12_FILTER_MIN_MAG_MIP_LINEAR,
        AddressU: D3D12_TEXTURE_ADDRESS_MODE_CLAMP,
        AddressV: D3D12_TEXTURE_ADDRESS_MODE_CLAMP,
        AddressW: D3D12_TEXTURE_ADDRESS_MODE_CLAMP,
        MipLODBias: 0.0,
        MaxAnisotropy: 1,
        ComparisonFunc: D3D12_COMPARISON_FUNC_NEVER,
        BorderColor: D3D12_STATIC_BORDER_COLOR_OPAQUE_BLACK,
        MinLOD: 0.0,
        MaxLOD: D3D12_FLOAT32_MAX,
        ShaderRegister: 0,
        RegisterSpace: 0,
        ShaderVisibility: D3D12_SHADER_VISIBILITY_ALL,
    };
    let desc = D3D12_ROOT_SIGNATURE_DESC {
        NumParameters: params.len() as u32,
        pParameters: params.as_ptr(),
        NumStaticSamplers: 1,
        pStaticSamplers: &sampler,
        Flags: D3D12_ROOT_SIGNATURE_FLAG_NONE,
    };
    let mut blob: Option<ID3DBlob> = None;
    let mut error: Option<ID3DBlob> = None;
    // SAFETY: `desc` points at live locals; the blobs are read in full
    // before they are released.
    unsafe {
        if let Err(e) = D3D12SerializeRootSignature(&desc, D3D_ROOT_SIGNATURE_VERSION_1, &mut blob, Some(&mut error)) {
            if let Some(error) = error {
                let text = std::slice::from_raw_parts(error.GetBufferPointer().cast::<u8>(), error.GetBufferSize());
                tracing::warn!("Project Riptide frame generation root signature: {}", String::from_utf8_lossy(text));
            }
            return Err(e);
        }
        let blob = blob.ok_or_else(windows::core::Error::empty)?;
        let bytes = std::slice::from_raw_parts(blob.GetBufferPointer().cast::<u8>(), blob.GetBufferSize());
        device.CreateRootSignature(0, bytes)
    }
}

/// The passes, made once.
struct Passes {
    root: ID3D12RootSignature,
    luma: ID3D12PipelineState,
    matching: ID3D12PipelineState,
    median: ID3D12PipelineState,
    gamemv: ID3D12PipelineState,
    vs: ID3DBlob,
    ps: ID3DBlob,
    /// The warp's pipeline for each format of the swap chain met.
    warp: Mutex<Vec<(DXGI_FORMAT, ID3D12PipelineState)>>,
}
// SAFETY: D3D12 objects are free-threaded; the blobs are only read.
unsafe impl Send for Passes {}
// SAFETY: as above.
unsafe impl Sync for Passes {}

impl Passes {
    fn new(device: &ID3D12Device) -> windows::core::Result<Passes> {
        let root = root_signature(device)?;
        let compute = |source: &str| -> windows::core::Result<ID3D12PipelineState> {
            let cs = compile(source, s!("main"), s!("cs_5_1"))?;
            let desc = D3D12_COMPUTE_PIPELINE_STATE_DESC {
                // SAFETY: a borrowed pointer, alive through the call.
                pRootSignature: unsafe { std::mem::transmute_copy(&root) },
                CS: bytecode(&cs),
                ..Default::default()
            };
            // SAFETY: the description and blob are alive through the call.
            unsafe { device.CreateComputePipelineState(&desc) }
        };
        Ok(Passes {
            luma: compute(LUMA)?,
            matching: compute(MATCH)?,
            median: compute(MEDIAN)?,
            gamemv: compute(GAMEMV)?,
            vs: compile(WARP, s!("vs"), s!("vs_5_1"))?,
            ps: compile(WARP, s!("ps"), s!("ps_5_1"))?,
            root,
            warp: Mutex::new(Vec::new()),
        })
    }

    fn warp_for(&self, device: &ID3D12Device, format: DXGI_FORMAT) -> Option<ID3D12PipelineState> {
        let mut made = self.warp.lock().unwrap_or_else(|e| e.into_inner());
        if let Some((_, pso)) = made.iter().find(|(f, _)| *f == format) {
            return Some(pso.clone());
        }
        let mut desc = D3D12_GRAPHICS_PIPELINE_STATE_DESC {
            // SAFETY: a borrowed pointer, alive through the call.
            pRootSignature: unsafe { std::mem::transmute_copy(&self.root) },
            VS: bytecode(&self.vs),
            PS: bytecode(&self.ps),
            SampleMask: u32::MAX,
            RasterizerState: D3D12_RASTERIZER_DESC {
                FillMode: D3D12_FILL_MODE_SOLID,
                CullMode: D3D12_CULL_MODE_NONE,
                ..Default::default()
            },
            PrimitiveTopologyType: D3D12_PRIMITIVE_TOPOLOGY_TYPE_TRIANGLE,
            NumRenderTargets: 1,
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            ..Default::default()
        };
        desc.RTVFormats[0] = format;
        desc.BlendState.RenderTarget[0].RenderTargetWriteMask = D3D12_COLOR_WRITE_ENABLE_ALL.0 as u8;
        // SAFETY: the description and blobs are alive through the call.
        match unsafe { device.CreateGraphicsPipelineState::<ID3D12PipelineState>(&desc) } {
            Ok(pso) => {
                made.push((format, pso.clone()));
                Some(pso)
            }
            Err(e) => {
                tracing::warn!(error = %e, format = format.0, "Project Riptide frame generation: no warp pipeline for this format");
                None
            }
        }
    }
}

/// The textures of one frame size and format, and their views.
struct Frames {
    width: u32,
    height: u32,
    format: DXGI_FORMAT,
    /// Quarter size, and the motion grid (one vector per 16x16 pixels).
    quarter: (u32, u32),
    grid: (u32, u32),
    color: Vec<ID3D12Resource>,
    luma: Vec<ID3D12Resource>,
    motion: Vec<ID3D12Resource>,
    /// The title's vectors, one for each 2x2 output pixels.
    fine: Vec<ID3D12Resource>,
    fine_size: (u32, u32),
    raw: ID3D12Resource,
    heap: ID3D12DescriptorHeap,
    step: u32,
}
// SAFETY: D3D12 objects are free-threaded.
unsafe impl Send for Frames {}
// SAFETY: as above.
unsafe impl Sync for Frames {}

/// Groups of the heap, each [`GROUP`] descriptors: per slot the luma pass's
/// SRVs and UAV, the match's SRVs, the median's UAV and the warp's SRVs;
/// then the match's UAV and the median's SRVs (the raw vectors).
#[derive(Clone, Copy)]
enum Group {
    LumaIn(usize),
    LumaOut(usize),
    MatchIn(usize),
    MedianOut(usize),
    WarpIn(usize),
    GameIn(usize),
    FineOut(usize),
    WarpFineIn(usize),
    MatchOut,
    MedianIn,
}

impl Group {
    fn index(self) -> u32 {
        let per = |slot: usize, k: u32| slot as u32 * 8 + k;
        match self {
            Group::LumaIn(s) => per(s, 0),
            Group::LumaOut(s) => per(s, 1),
            Group::MatchIn(s) => per(s, 2),
            Group::MedianOut(s) => per(s, 3),
            Group::WarpIn(s) => per(s, 4),
            Group::GameIn(s) => per(s, 5),
            Group::FineOut(s) => per(s, 6),
            Group::WarpFineIn(s) => per(s, 7),
            Group::MatchOut => SLOTS as u32 * 8,
            Group::MedianIn => SLOTS as u32 * 8 + 1,
        }
    }
}

const GROUPS: u32 = SLOTS as u32 * 8 + 2;

fn texture(device: &ID3D12Device, width: u32, height: u32, format: DXGI_FORMAT, uav: bool, state: D3D12_RESOURCE_STATES) -> windows::core::Result<ID3D12Resource> {
    let heap = D3D12_HEAP_PROPERTIES { Type: D3D12_HEAP_TYPE_DEFAULT, ..Default::default() };
    let desc = D3D12_RESOURCE_DESC {
        Dimension: D3D12_RESOURCE_DIMENSION_TEXTURE2D,
        Width: u64::from(width),
        Height: height,
        DepthOrArraySize: 1,
        MipLevels: 1,
        Format: format,
        SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
        Flags: if uav { D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS } else { D3D12_RESOURCE_FLAG_NONE },
        ..Default::default()
    };
    let mut made: Option<ID3D12Resource> = None;
    // SAFETY: plain texture creation.
    unsafe { device.CreateCommittedResource(&heap, D3D12_HEAP_FLAG_NONE, &desc, state, None, &mut made)? };
    made.ok_or_else(windows::core::Error::empty)
}

const SHADER_READ: D3D12_RESOURCE_STATES =
    D3D12_RESOURCE_STATES(D3D12_RESOURCE_STATE_PIXEL_SHADER_RESOURCE.0 | D3D12_RESOURCE_STATE_NON_PIXEL_SHADER_RESOURCE.0);

impl Frames {
    fn new(device: &ID3D12Device, desc: &D3D12_RESOURCE_DESC, view: DXGI_FORMAT) -> windows::core::Result<Frames> {
        let (width, height) = (desc.Width as u32, desc.Height);
        let quarter = (width.div_ceil(4), height.div_ceil(4));
        let grid = (quarter.0.div_ceil(4), quarter.1.div_ceil(4));
        let mut color = Vec::new();
        let mut luma = Vec::new();
        let mut motion = Vec::new();
        let mut fine = Vec::new();
        let fine_size = (width.div_ceil(2), height.div_ceil(2));
        for _ in 0..SLOTS {
            color.push(texture(device, width, height, desc.Format, false, SHADER_READ)?);
            luma.push(texture(device, quarter.0, quarter.1, DXGI_FORMAT_R32_FLOAT, true, SHADER_READ)?);
            motion.push(texture(device, grid.0, grid.1, DXGI_FORMAT_R32G32_FLOAT, true, SHADER_READ)?);
            fine.push(texture(device, fine_size.0, fine_size.1, DXGI_FORMAT_R32G32_FLOAT, true, SHADER_READ)?);
        }
        let raw = texture(device, grid.0, grid.1, DXGI_FORMAT_R32G32_FLOAT, true, D3D12_RESOURCE_STATE_UNORDERED_ACCESS)?;
        // SAFETY: plain object creation.
        let heap: ID3D12DescriptorHeap = unsafe {
            device.CreateDescriptorHeap(&D3D12_DESCRIPTOR_HEAP_DESC {
                Type: D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV,
                NumDescriptors: GROUPS * GROUP,
                Flags: D3D12_DESCRIPTOR_HEAP_FLAG_SHADER_VISIBLE,
                NodeMask: 0,
            })?
        };
        // SAFETY: plain query.
        let step = unsafe { device.GetDescriptorHandleIncrementSize(D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV) };
        let frames = Frames { width, height, format: desc.Format, quarter, grid, color, luma, motion, fine, fine_size, raw, heap, step };
        frames.views(device, view);
        Ok(frames)
    }

    fn cpu(&self, group: Group, at: u32) -> D3D12_CPU_DESCRIPTOR_HANDLE {
        // SAFETY: plain query of our heap.
        let start = unsafe { self.heap.GetCPUDescriptorHandleForHeapStart() };
        D3D12_CPU_DESCRIPTOR_HANDLE { ptr: start.ptr + ((group.index() * GROUP + at) * self.step) as usize }
    }

    fn gpu(&self, group: Group) -> D3D12_GPU_DESCRIPTOR_HANDLE {
        // SAFETY: plain query of our heap.
        let start = unsafe { self.heap.GetGPUDescriptorHandleForHeapStart() };
        D3D12_GPU_DESCRIPTOR_HANDLE { ptr: start.ptr + u64::from(group.index() * GROUP * self.step) }
    }

    /// Every group's views, made once: the textures do not change.
    fn views(&self, device: &ID3D12Device, view: DXGI_FORMAT) {
        let srv = |resource: Option<&ID3D12Resource>, format: DXGI_FORMAT, at: D3D12_CPU_DESCRIPTOR_HANDLE| {
            let desc = D3D12_SHADER_RESOURCE_VIEW_DESC {
                Format: format,
                ViewDimension: D3D12_SRV_DIMENSION_TEXTURE2D,
                Shader4ComponentMapping: D3D12_DEFAULT_SHADER_4_COMPONENT_MAPPING,
                Anonymous: D3D12_SHADER_RESOURCE_VIEW_DESC_0 { Texture2D: D3D12_TEX2D_SRV { MipLevels: 1, ..Default::default() } },
            };
            // SAFETY: a slot of our heap; a live texture or a typed null view.
            unsafe { device.CreateShaderResourceView(resource, Some(&desc), at) };
        };
        let uav = |resource: &ID3D12Resource, format: DXGI_FORMAT, at: D3D12_CPU_DESCRIPTOR_HANDLE| {
            let desc = D3D12_UNORDERED_ACCESS_VIEW_DESC {
                Format: format,
                ViewDimension: D3D12_UAV_DIMENSION_TEXTURE2D,
                Anonymous: D3D12_UNORDERED_ACCESS_VIEW_DESC_0 { Texture2D: D3D12_TEX2D_UAV::default() },
            };
            // SAFETY: a slot of our heap and a live texture.
            unsafe { device.CreateUnorderedAccessView(resource, None::<&ID3D12Resource>, Some(&desc), at) };
        };
        // Every slot of every group first gets a null view.
        for g in 0..GROUPS {
            for at in 0..GROUP {
                // SAFETY: plain query of our heap.
                let start = unsafe { self.heap.GetCPUDescriptorHandleForHeapStart() };
                let handle = D3D12_CPU_DESCRIPTOR_HANDLE { ptr: start.ptr + ((g * GROUP + at) * self.step) as usize };
                srv(None, DXGI_FORMAT_R32_FLOAT, handle);
            }
        }
        for s in 0..SLOTS {
            let prev = (s + SLOTS - 1) % SLOTS;
            srv(Some(&self.color[s]), view, self.cpu(Group::LumaIn(s), 0));
            uav(&self.luma[s], DXGI_FORMAT_R32_FLOAT, self.cpu(Group::LumaOut(s), 0));
            srv(Some(&self.luma[prev]), DXGI_FORMAT_R32_FLOAT, self.cpu(Group::MatchIn(s), 0));
            srv(Some(&self.luma[s]), DXGI_FORMAT_R32_FLOAT, self.cpu(Group::MatchIn(s), 1));
            uav(&self.motion[s], DXGI_FORMAT_R32G32_FLOAT, self.cpu(Group::MedianOut(s), 0));
            srv(Some(&self.color[prev]), view, self.cpu(Group::WarpIn(s), 0));
            srv(Some(&self.color[s]), view, self.cpu(Group::WarpIn(s), 1));
            srv(Some(&self.motion[s]), DXGI_FORMAT_R32G32_FLOAT, self.cpu(Group::WarpIn(s), 2));
            uav(&self.fine[s], DXGI_FORMAT_R32G32_FLOAT, self.cpu(Group::FineOut(s), 0));
            srv(Some(&self.color[prev]), view, self.cpu(Group::WarpFineIn(s), 0));
            srv(Some(&self.color[s]), view, self.cpu(Group::WarpFineIn(s), 1));
            srv(Some(&self.fine[s]), DXGI_FORMAT_R32G32_FLOAT, self.cpu(Group::WarpFineIn(s), 2));
        }
        uav(&self.raw, DXGI_FORMAT_R32G32_FLOAT, self.cpu(Group::MatchOut, 0));
        srv(Some(&self.raw), DXGI_FORMAT_R32G32_FLOAT, self.cpu(Group::MedianIn, 0));
    }

    fn keep_all(&self, list: &HostList) {
        for r in self.color.iter().chain(&self.luma).chain(&self.motion).chain(&self.fine) {
            list.keep(r);
        }
        list.keep(&self.raw);
        list.keep(&self.heap);
    }
}

/// What the display thread shows next: the in-between frames of `slot`'s
/// title frame and the one before it, then the title frame.
#[derive(Clone)]
struct Set {
    id: u64,
    frames: Arc<Frames>,
    slot: usize,
    /// Whether there is a frame before it to interpolate from.
    between: bool,
    arrived: Instant,
    interval: Duration,
    multiplier: u32,
    /// Whether this frame's motion is the title's, in the fine texture.
    fine: bool,
}

/// The title's side: the frames and where the next one goes.
struct Title {
    frames: Option<Arc<Frames>>,
    slot: usize,
    have_prev: bool,
    last: Option<Instant>,
    mean: f64,
    next_id: u64,
    lists: Vec<(HostList, u64)>,
    /// The number of the title's upscaling whose motion vectors were used last.
    game_mv: u64,
}
// SAFETY: D3D12 objects are free-threaded; the lists are used under the lock
// only, as the present's lists are under the presenter's.
unsafe impl Send for Title {}

static PASSES: OnceLock<Option<Passes>> = OnceLock::new();
static TITLE: Mutex<Option<Title>> = Mutex::new(None);
static LATEST: Mutex<Option<Set>> = Mutex::new(None);
static NEWER: Condvar = Condvar::new();

fn passes(host: &Host) -> Option<&'static Passes> {
    PASSES
        .get_or_init(|| match Passes::new(&host.device) {
            Ok(p) => Some(p),
            Err(e) => {
                tracing::warn!(error = %e, "Project Riptide frame generation off: its passes were not made");
                None
            }
        })
        .as_ref()
}

/// A list of `lists` whose last flight has finished, or a new one.
fn free_list(host: &Host, lists: &mut Vec<(HostList, u64)>) -> Option<usize> {
    let finished = crate::host::finished_flights();
    lists.iter().position(|(_, flown)| *flown <= finished).or_else(|| {
        let list = host.new_list().ok()?;
        list.close();
        lists.push((list, 0));
        Some(lists.len() - 1)
    })
}

/// Whether the title's motion vectors are used when there are some
/// (`RIPTIDE_FG_GAME_MV=0`: never).
fn game_motion() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("RIPTIDE_FG_GAME_MV").is_none_or(|v| v != "0"))
}

/// The sign that turns the title's vectors (from this frame to the last,
/// FidelityFX's convention) into ours (from the last to this):
/// `RIPTIDE_FG_GAME_MV_SIGN=1` keeps them as they are, should a title
/// point them the other way.
fn game_sign() -> f32 {
    static SIGN: OnceLock<f32> = OnceLock::new();
    *SIGN.get_or_init(|| if std::env::var("RIPTIDE_FG_GAME_MV_SIGN").as_deref() == Ok("1") { 1.0 } else { -1.0 })
}

/// Frames whose motion came from the title's vectors, since the last line.
static GAME_MV_FRAMES: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

fn used_game_mv() {
    GAME_MV_FRAMES.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
}

fn groups(x: u32, y: u32) -> (u32, u32) {
    (x.div_ceil(8), y.div_ceil(8))
}

/// The title presents `texture` (in host state `state`, which it is left
/// in): it is copied and measured against the frame before, and handed to
/// the display thread. `false` if frame generation does not take it (the
/// caller shows it as before).
pub(crate) fn frame(host: &'static Host, texture: &ID3D12Resource, state: u32) -> bool {
    let multiplier = multiplier();
    if multiplier < 2 {
        return false;
    }
    let Some(passes) = passes(host) else {
        return false;
    };
    // SAFETY: a live resource.
    let desc = unsafe { texture.GetDesc() };
    let Some(view) = crate::compose::view(&desc) else {
        return false;
    };
    let mut guard = TITLE.lock().unwrap_or_else(|e| e.into_inner());
    let title = guard.get_or_insert_with(|| Title {
        frames: None,
        slot: 0,
        have_prev: false,
        last: None,
        mean: 0.1,
        next_id: 1,
        lists: Vec::new(),
        game_mv: 0,
    });
    let fits = |f: &Frames| (f.width, f.height, f.format) == (desc.Width as u32, desc.Height, desc.Format);
    if !title.frames.as_deref().is_some_and(fits) {
        match Frames::new(&host.device, &desc, view) {
            Ok(f) => {
                tracing::info!(width = f.width, height = f.height, format = f.format.0, "Project Riptide frame generation: frames made for this size");
                title.frames = Some(Arc::new(f));
                title.have_prev = false;
            }
            Err(e) => {
                tracing::warn!(error = %e, "Project Riptide frame generation: no frames for this size; shown as before");
                return false;
            }
        }
    }
    let frames = title.frames.clone().expect("made above");
    let slot = (title.slot + 1) % SLOTS;
    let between = title.have_prev;
    let Some(i) = free_list(host, &mut title.lists) else {
        return false;
    };
    // The title's own motion vectors, when its upscaling of this frame gave
    // new ones (DLSS on): they replace the block matching
    // (`RIPTIDE_FG_GAME_MV=0`: always the block matching).
    let game = game_motion().then(crate::streamline::latest_motion).flatten().filter(|g| g.4 > title.game_mv).and_then(|g| {
        // SAFETY: a live resource.
        let desc = unsafe { g.0.GetDesc() };
        let view = match desc.Format.0 {
            33 | 34 => DXGI_FORMAT_R16G16_FLOAT,
            15 | 16 => DXGI_FORMAT_R32G32_FLOAT,
            _ => return None,
        };
        Some((g, view))
    });
    let state = D3D12_RESOURCE_STATES(state as i32);
    let mut fine = false;
    {
        let copy = &title.lists[i].0;
        copy.reset();
        copy.keep(texture);
        frames.keep_all(copy);
        let list = &copy.list;
        let constants = |list: &ID3D12GraphicsCommandList, values: [u32; 4]| {
            // SAFETY: four dwords of the eight the root signature has.
            unsafe { list.SetComputeRoot32BitConstants(2, 4, values.as_ptr().cast(), 0) };
        };
        // SAFETY: an open list of ours; live textures in the states named.
        unsafe {
            let color = &frames.color[slot];
            let mut pre = vec![transition(color, SHADER_READ, D3D12_RESOURCE_STATE_COPY_DEST)];
            if state != D3D12_RESOURCE_STATE_COPY_SOURCE {
                pre.push(transition(texture, state, D3D12_RESOURCE_STATE_COPY_SOURCE));
            }
            list.ResourceBarrier(&pre);
            let place = |r: &ID3D12Resource| D3D12_TEXTURE_COPY_LOCATION {
                // SAFETY: a borrowed pointer; the location never releases it.
                pResource: std::mem::transmute_copy(r),
                Type: D3D12_TEXTURE_COPY_TYPE_SUBRESOURCE_INDEX,
                Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 { SubresourceIndex: 0 },
            };
            let source_box = D3D12_BOX { left: 0, top: 0, front: 0, right: frames.width, bottom: frames.height, back: 1 };
            list.CopyTextureRegion(&place(color), 0, 0, 0, &place(texture), Some(&source_box));
            let mut post = vec![transition(color, D3D12_RESOURCE_STATE_COPY_DEST, SHADER_READ)];
            if state != D3D12_RESOURCE_STATE_COPY_SOURCE {
                post.push(transition(texture, D3D12_RESOURCE_STATE_COPY_SOURCE, state));
            }
            post.push(transition(&frames.luma[slot], SHADER_READ, D3D12_RESOURCE_STATE_UNORDERED_ACCESS));
            list.ResourceBarrier(&post);

            list.SetDescriptorHeaps(&[Some(frames.heap.clone())]);
            list.SetComputeRootSignature(&passes.root);
            // 1. Quarter-size luma.
            list.SetPipelineState(&passes.luma);
            list.SetComputeRootDescriptorTable(0, frames.gpu(Group::LumaIn(slot)));
            list.SetComputeRootDescriptorTable(1, frames.gpu(Group::LumaOut(slot)));
            constants(list, [frames.width, frames.height, frames.quarter.0, frames.quarter.1]);
            let (x, y) = groups(frames.quarter.0, frames.quarter.1);
            list.Dispatch(x, y, 1);
            list.ResourceBarrier(&[transition(&frames.luma[slot], D3D12_RESOURCE_STATE_UNORDERED_ACCESS, SHADER_READ)]);
            if between && let Some(((mv, mv_state, scale, size, id), view)) = &game {
                // 2. The title's motion vectors: from the last frame to this
                // one, in output pixels (FidelityFX's point from this frame
                // to the last, in their size's pixels once scaled).
                title.game_mv = *id;
                copy.keep(mv);
                let desc = D3D12_SHADER_RESOURCE_VIEW_DESC {
                    Format: *view,
                    ViewDimension: D3D12_SRV_DIMENSION_TEXTURE2D,
                    Shader4ComponentMapping: D3D12_DEFAULT_SHADER_4_COMPONENT_MAPPING,
                    Anonymous: D3D12_SHADER_RESOURCE_VIEW_DESC_0 { Texture2D: D3D12_TEX2D_SRV { MipLevels: 1, ..Default::default() } },
                };
                host.device.CreateShaderResourceView(mv, Some(&desc), frames.cpu(Group::GameIn(slot), 0));
                let mv_state = D3D12_RESOURCE_STATES(*mv_state as i32);
                let readable = D3D12_RESOURCE_STATE_NON_PIXEL_SHADER_RESOURCE;
                let moved = mv_state & readable != readable;
                let mut pre = vec![transition(&frames.fine[slot], SHADER_READ, D3D12_RESOURCE_STATE_UNORDERED_ACCESS)];
                if moved {
                    pre.push(transition(mv, mv_state, readable));
                }
                list.ResourceBarrier(&pre);
                let sign = game_sign();
                let sx = sign * scale[0] * frames.width as f32 / size[0].max(1) as f32;
                let sy = sign * scale[1] * frames.height as f32 / size[1].max(1) as f32;
                let values = [
                    frames.fine_size.0,
                    frames.fine_size.1,
                    size[0],
                    size[1],
                    sx.to_bits(),
                    sy.to_bits(),
                    (frames.width as f32).to_bits(),
                    (frames.height as f32).to_bits(),
                ];
                list.SetPipelineState(&passes.gamemv);
                list.SetComputeRootDescriptorTable(0, frames.gpu(Group::GameIn(slot)));
                list.SetComputeRootDescriptorTable(1, frames.gpu(Group::FineOut(slot)));
                list.SetComputeRoot32BitConstants(2, 8, values.as_ptr().cast(), 0);
                let (x, y) = groups(frames.fine_size.0, frames.fine_size.1);
                list.Dispatch(x, y, 1);
                let mut post = vec![transition(&frames.fine[slot], D3D12_RESOURCE_STATE_UNORDERED_ACCESS, SHADER_READ)];
                if moved {
                    post.push(transition(mv, readable, mv_state));
                }
                list.ResourceBarrier(&post);
                used_game_mv();
                fine = true;
            } else if between {
                // 2. Block matching against the frame before, then the median.
                let (x, y) = groups(frames.grid.0, frames.grid.1);
                list.SetPipelineState(&passes.matching);
                list.SetComputeRootDescriptorTable(0, frames.gpu(Group::MatchIn(slot)));
                list.SetComputeRootDescriptorTable(1, frames.gpu(Group::MatchOut));
                constants(list, [frames.quarter.0, frames.quarter.1, frames.grid.0, frames.grid.1]);
                list.Dispatch(x, y, 1);
                list.ResourceBarrier(&[
                    transition(&frames.raw, D3D12_RESOURCE_STATE_UNORDERED_ACCESS, SHADER_READ),
                    transition(&frames.motion[slot], SHADER_READ, D3D12_RESOURCE_STATE_UNORDERED_ACCESS),
                ]);
                list.SetPipelineState(&passes.median);
                list.SetComputeRootDescriptorTable(0, frames.gpu(Group::MedianIn));
                list.SetComputeRootDescriptorTable(1, frames.gpu(Group::MedianOut(slot)));
                constants(list, [frames.grid.0, frames.grid.1, 0, 0]);
                list.Dispatch(x, y, 1);
                list.ResourceBarrier(&[
                    transition(&frames.motion[slot], D3D12_RESOURCE_STATE_UNORDERED_ACCESS, SHADER_READ),
                    transition(&frames.raw, SHADER_READ, D3D12_RESOURCE_STATE_UNORDERED_ACCESS),
                ]);
            }
        }
        copy.close();
        let flown = host.execute_own(copy);
        title.lists[i].1 = flown;
    }
    let now = Instant::now();
    let gap = title.last.map(|l| now - l);
    if let Some(gap) = gap.filter(|g| *g < STALL) {
        title.mean = title.mean * 0.8 + gap.as_secs_f64() * 0.2;
    }
    title.last = Some(now);
    title.slot = slot;
    title.have_prev = true;
    let set = Set {
        id: title.next_id,
        frames,
        slot,
        between: between && gap.is_some_and(|g| g < STALL),
        arrived: now,
        interval: Duration::from_secs_f64(title.mean.clamp(0.015, 0.3)),
        multiplier,
        fine,
    };
    title.next_id += 1;
    drop(guard);
    static THREAD: OnceLock<()> = OnceLock::new();
    THREAD.get_or_init(|| {
        let spawned = std::thread::Builder::new().name("riptide-framegen".into()).spawn(move || display(host, passes));
        if let Err(e) = spawned {
            tracing::warn!(error = %e, "Project Riptide frame generation: no display thread");
        }
    });
    *LATEST.lock().unwrap_or_else(|e| e.into_inner()) = Some(set);
    NEWER.notify_all();
    true
}

/// The display thread: each set's in-between frames, then the title's,
/// spread over the title's recent frame time. A newer set cuts the one being
/// shown short.
fn display(host: &'static Host, passes: &'static Passes) {
    let mut lists: Vec<(HostList, u64)> = Vec::new();
    let mut shown = 0u64;
    let mut made = 0u64;
    let mut since = Instant::now();
    loop {
        let set = {
            let mut latest = LATEST.lock().unwrap_or_else(|e| e.into_inner());
            loop {
                if let Some(set) = latest.as_ref().filter(|s| s.id != shown) {
                    break set.clone();
                }
                latest = NEWER.wait(latest).unwrap_or_else(|e| e.into_inner());
            }
        };
        shown = set.id;
        let n = if set.between { set.multiplier } else { 1 };
        for k in 1..=n {
            // Turned off from the menu: the title presents again itself.
            if multiplier() < 2 {
                break;
            }
            if k > 1 {
                let due = set.arrived + set.interval.mul_f64(f64::from(k - 1) / f64::from(n));
                let mut latest = LATEST.lock().unwrap_or_else(|e| e.into_inner());
                let newer = loop {
                    let newer = latest.as_ref().is_some_and(|s| s.id != shown);
                    let now = Instant::now();
                    if newer || now >= due {
                        break newer;
                    }
                    latest = NEWER.wait_timeout(latest, due - now).unwrap_or_else(|e| e.into_inner()).0;
                };
                if newer {
                    break;
                }
            }
            let t = k as f32 / n as f32;
            let Some(i) = free_list(host, &mut lists) else {
                break;
            };
            let frames = &set.frames;
            let flown = host.show_made(&lists[i].0, |list, back, (width, height), format| {
                let Some(pso) = passes.warp_for(&host.device, format) else {
                    return false;
                };
                frames.keep_all(&lists[i].0);
                let (size, group) = if set.fine {
                    (frames.fine_size, Group::WarpFineIn(set.slot))
                } else {
                    (frames.grid, Group::WarpIn(set.slot))
                };
                let values: [f32; 8] = [
                    t,
                    frames.width as f32,
                    frames.height as f32,
                    size.0 as f32,
                    size.1 as f32,
                    if set.fine { 1.0 } else { 0.0 },
                    0.0,
                    0.0,
                ];
                // SAFETY: an open list of ours; the back buffer is a render
                // target here; the frames' textures are read in shader states.
                unsafe {
                    let rtv = host.rtv(Some(back), None);
                    list.OMSetRenderTargets(1, Some(&rtv), false, None);
                    list.SetDescriptorHeaps(&[Some(frames.heap.clone())]);
                    list.SetGraphicsRootSignature(&passes.root);
                    list.SetPipelineState(&pso);
                    list.SetGraphicsRootDescriptorTable(0, frames.gpu(group));
                    list.SetGraphicsRoot32BitConstants(2, 8, values.as_ptr().cast(), 0);
                    list.IASetPrimitiveTopology(windows::Win32::Graphics::Direct3D::D3D_PRIMITIVE_TOPOLOGY_TRIANGLELIST);
                    list.RSSetViewports(&[D3D12_VIEWPORT {
                        Width: width as f32,
                        Height: height as f32,
                        MaxDepth: 1.0,
                        ..Default::default()
                    }]);
                    list.RSSetScissorRects(&[windows::Win32::Foundation::RECT {
                        left: 0,
                        top: 0,
                        right: width as i32,
                        bottom: height as i32,
                    }]);
                    list.DrawInstanced(3, 1, 0, 0);
                }
                true
            });
            match flown {
                Some(flown) => {
                    lists[i].1 = flown;
                    made += u64::from(k < n);
                }
                None => break,
            }
        }
        if since.elapsed() >= Duration::from_secs(10) {
            tracing::info!(
                made_per_second = made as f64 / since.elapsed().as_secs_f64(),
                from_game_vectors = GAME_MV_FRAMES.swap(0, std::sync::atomic::Ordering::Relaxed),
                "Project Riptide frame generation: frames made between the title's"
            );
            (made, since) = (0, Instant::now());
        }
    }
}
