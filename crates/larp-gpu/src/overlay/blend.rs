//! Host-only overlay composition. No translated shaders or title pipeline cache.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock};

use windows::Win32::Foundation::RECT;
use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::Common::*;

use super::fit::Fit;

const SOURCE: &str = r#"
Texture2D<float4> panel : register(t0);
cbuffer Params : register(b0) {
    int2 origin;
    float paper_white_nits;
    uint linear_output;
};
float4 corner(uint i : SV_VertexID) : SV_Position {
    return float4((i & 1) * 4.0 - 1.0, 1.0 - (i >> 1) * 4.0, 0.0, 1.0);
}
float3 linear_to_pq(float3 nits) {
    float3 y = saturate(nits / 10000.0);
    float3 p = pow(y, 0.1593017578125);
    return pow((0.8359375 + 18.8515625 * p) / (1.0 + 18.6875 * p), 78.84375);
}
float4 texel(float4 at : SV_Position) : SV_Target {
    float4 col = panel.Load(int3(int2(at.xy) - origin, 0));
    // Convert straight display RGB, then premultiply in the target's space.
    float3 straight = saturate(col.rgb / max(col.a, 1e-4));
    if (paper_white_nits > 0.0) {
        float3 lin709 = pow(saturate(straight), 2.2);
        float3 lin2020 = float3(
            0.6274039 * lin709.r + 0.3292830 * lin709.g + 0.0433131 * lin709.b,
            0.0690973 * lin709.r + 0.9195404 * lin709.g + 0.0113623 * lin709.b,
            0.0163914 * lin709.r + 0.0880133 * lin709.g + 0.8955953 * lin709.b
        );
        col.rgb = linear_to_pq(lin2020 * paper_white_nits) * col.a;
    } else if (linear_output != 0) {
        float3 linear709 = (straight <= 0.04045) ? straight / 12.92 : pow((straight + 0.055) / 1.055, 2.4);
        col.rgb = linear709 * col.a;
    }
    return col;
}
"#;

// One immutable descriptor per live texture, including pooled and retiring
// textures. Never overwrite an in-flight view, even after a long queue stall.
pub(super) struct Pass {
    views: ID3D12DescriptorHeap,
    free: AtomicU64,
    step: u32,
    root: ID3D12RootSignature,
    made: Mutex<Vec<(i32, Option<ID3D12PipelineState>)>>,
}

pub(super) struct View<'a> {
    pass: &'a Pass,
    slot: u32,
}

impl Drop for View<'_> {
    fn drop(&mut self) {
        self.pass.free.fetch_or(1 << self.slot, Ordering::Release);
    }
}

pub(super) fn pass(device: &ID3D12Device) -> Option<&'static Pass> {
    static PASS: OnceLock<Option<Pass>> = OnceLock::new();
    PASS.get_or_init(|| match Pass::new(device) {
        Ok(pass) => Some(pass),
        Err(e) => {
            tracing::warn!(error = %e, "overlay: could not create the blend pass");
            None
        }
    })
    .as_ref()
}

impl Pass {
    fn new(device: &ID3D12Device) -> windows::core::Result<Pass> {
        let kind = D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV;
        let range = D3D12_DESCRIPTOR_RANGE {
            RangeType: D3D12_DESCRIPTOR_RANGE_TYPE_SRV,
            NumDescriptors: 1,
            BaseShaderRegister: 0,
            RegisterSpace: 0,
            OffsetInDescriptorsFromTableStart: D3D12_DESCRIPTOR_RANGE_OFFSET_APPEND,
        };
        let params = [
            D3D12_ROOT_PARAMETER {
                ParameterType: D3D12_ROOT_PARAMETER_TYPE_DESCRIPTOR_TABLE,
                Anonymous: D3D12_ROOT_PARAMETER_0 {
                    DescriptorTable: D3D12_ROOT_DESCRIPTOR_TABLE { NumDescriptorRanges: 1, pDescriptorRanges: &range },
                },
                ShaderVisibility: D3D12_SHADER_VISIBILITY_PIXEL,
            },
            D3D12_ROOT_PARAMETER {
                ParameterType: D3D12_ROOT_PARAMETER_TYPE_32BIT_CONSTANTS,
                Anonymous: D3D12_ROOT_PARAMETER_0 {
                    Constants: D3D12_ROOT_CONSTANTS {
                        ShaderRegister: 0,
                        RegisterSpace: 0,
                        Num32BitValues: 4,
                    },
                },
                ShaderVisibility: D3D12_SHADER_VISIBILITY_PIXEL,
            },
        ];
        let desc = D3D12_ROOT_SIGNATURE_DESC {
            NumParameters: params.len() as u32,
            pParameters: params.as_ptr(),
            ..Default::default()
        };
        // SAFETY: the description points at the live parameters and range.
        // The blob's bytes are used before it is dropped; plain
        // heap creation and queries.
        unsafe {
            let mut blob: Option<windows::Win32::Graphics::Direct3D::ID3DBlob> = None;
            D3D12SerializeRootSignature(&desc, D3D_ROOT_SIGNATURE_VERSION_1, &mut blob, None)?;
            let blob = blob.ok_or_else(windows::core::Error::empty)?;
            let bytes = std::slice::from_raw_parts(blob.GetBufferPointer().cast::<u8>(), blob.GetBufferSize());
            let root: ID3D12RootSignature = device.CreateRootSignature(0, bytes)?;
            let views: ID3D12DescriptorHeap = device.CreateDescriptorHeap(&D3D12_DESCRIPTOR_HEAP_DESC {
                Type: kind,
                NumDescriptors: u64::BITS,
                Flags: D3D12_DESCRIPTOR_HEAP_FLAG_SHADER_VISIBLE,
                NodeMask: 0,
            })?;
            Ok(Pass {
                free: AtomicU64::new(u64::MAX),
                step: device.GetDescriptorHandleIncrementSize(kind),
                views,
                root,
                made: Mutex::default(),
            })
        }
    }

    pub fn view(&self, device: &ID3D12Device, texture: &ID3D12Resource) -> Option<View<'_>> {
        let mask = self.free.fetch_update(Ordering::AcqRel, Ordering::Acquire, |free| {
            (free != 0).then(|| free & (free - 1))
        }).ok()?;
        let slot = mask.trailing_zeros();
        // SAFETY: this slot is exclusively held until the last reference
        // retires. A typed, single-mip RGBA texture needs no custom view.
        unsafe {
            let mut cpu = self.views.GetCPUDescriptorHandleForHeapStart();
            cpu.ptr += (slot * self.step) as usize;
            device.CreateShaderResourceView(texture, None, cpu);
            crate::shows::wrote(cpu, Some(texture), "as an overlay panel");
        }
        Some(View { pass: self, slot })
    }

    pub fn pipeline(&self, device: &ID3D12Device, format: DXGI_FORMAT) -> Option<ID3D12PipelineState> {
        let mut made = self.made.lock().unwrap_or_else(|e| e.into_inner());
        if let Some((_, pipeline)) = made.iter().find(|m| m.0 == format.0) {
            return pipeline.clone();
        }
        if format == DXGI_FORMAT_R10G10B10A2_UNORM && crate::hdr::hdr_active() {
            let nits = crate::hdr::paper_white();
            tracing::debug!(nits, white_pq10 = crate::hdr::pq_word([255; 3], nits) & 1023,
                "overlay: reference white for HDR10 composition");
        }
        let pipeline = match self.make(device, format) {
            Ok(pipeline) => Some(pipeline),
            Err(e) => {
                tracing::warn!(error = %e, format = format.0, "overlay: could not create a blend pipeline");
                None
            }
        };
        made.push((format.0, pipeline.clone()));
        pipeline
    }

    fn make(&self, device: &ID3D12Device, format: DXGI_FORMAT) -> windows::core::Result<ID3D12PipelineState> {
        use windows::core::s;
        let vs = crate::host::compile(SOURCE, s!("corner"), s!("vs_5_1"))?;
        let ps = crate::host::compile(SOURCE, s!("texel"), s!("ps_5_1"))?;
        let code = |bytes: &[u8]| D3D12_SHADER_BYTECODE { pShaderBytecode: bytes.as_ptr().cast(), BytecodeLength: bytes.len() };
        let mut blending = D3D12_BLEND_DESC::default();
        blending.RenderTarget[0] = D3D12_RENDER_TARGET_BLEND_DESC {
            BlendEnable: true.into(),
            SrcBlend: D3D12_BLEND_ONE,
            DestBlend: D3D12_BLEND_INV_SRC_ALPHA,
            BlendOp: D3D12_BLEND_OP_ADD,
            SrcBlendAlpha: D3D12_BLEND_ONE,
            DestBlendAlpha: D3D12_BLEND_INV_SRC_ALPHA,
            BlendOpAlpha: D3D12_BLEND_OP_ADD,
            LogicOp: D3D12_LOGIC_OP_NOOP,
            RenderTargetWriteMask: D3D12_COLOR_WRITE_ENABLE_ALL.0 as u8,
            ..Default::default()
        };
        let mut targets = [DXGI_FORMAT_UNKNOWN; 8];
        targets[0] = format;
        // SAFETY: the description points at live data through the call.
        unsafe {
            let desc = D3D12_GRAPHICS_PIPELINE_STATE_DESC {
                pRootSignature: std::mem::transmute_copy(&self.root),
                VS: code(&vs[..]),
                PS: code(&ps[..]),
                BlendState: blending,
                SampleMask: u32::MAX,
                RasterizerState: D3D12_RASTERIZER_DESC {
                    FillMode: D3D12_FILL_MODE_SOLID,
                    CullMode: D3D12_CULL_MODE_NONE,
                    DepthClipEnable: true.into(),
                    ..Default::default()
                },
                PrimitiveTopologyType: D3D12_PRIMITIVE_TOPOLOGY_TYPE_TRIANGLE,
                NumRenderTargets: 1,
                RTVFormats: targets,
                SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                ..Default::default()
            };
            device.CreateGraphicsPipelineState(&desc)
        }
    }

    pub fn begin(&self, list: &ID3D12GraphicsCommandList, target: D3D12_CPU_DESCRIPTOR_HANDLE, pipeline: &ID3D12PipelineState) {
        // SAFETY: open present list, back in RENDER_TARGET. Pass objects
        // and pipeline live for the process, as for the display planes.
        unsafe {
            list.SetDescriptorHeaps(&[Some(self.views.clone())]);
            list.SetGraphicsRootSignature(&self.root);
            list.SetPipelineState(pipeline);
            list.OMSetRenderTargets(1, Some(&target), false, None);
            list.IASetPrimitiveTopology(windows::Win32::Graphics::Direct3D::D3D_PRIMITIVE_TOPOLOGY(4));
        }
    }
}

impl View<'_> {
    pub fn draw(&self, list: &ID3D12GraphicsCommandList, fit: Fit, size: (u32, u32), format: DXGI_FORMAT, white: f32) {
        let (x, y) = (fit.x, fit.y);
        let (w, h) = size;
        let constants = [x, y, white.to_bits(), u32::from(format == DXGI_FORMAT_R16G16B16A16_FLOAT)];
        // SAFETY: begin bound the heap and target. The panel's texture is
        // shader-readable and the caller retains its view through retirement.
        unsafe {
            let mut gpu = self.pass.views.GetGPUDescriptorHandleForHeapStart();
            gpu.ptr += u64::from(self.slot * self.pass.step);
            list.SetGraphicsRootDescriptorTable(0, gpu);
            list.SetGraphicsRoot32BitConstants(1, constants.len() as u32, constants.as_ptr().cast(), 0);
            list.RSSetViewports(&[D3D12_VIEWPORT {
                TopLeftX: x as f32, TopLeftY: y as f32, Width: w as f32, Height: h as f32,
                MinDepth: 0.0, MaxDepth: 1.0,
            }]);
            list.RSSetScissorRects(&[RECT {
                left: x as i32, top: y as i32, right: (x + w) as i32, bottom: (y + h) as i32,
            }]);
            list.DrawInstanced(3, 1, 0, 0);
        }
    }
}

#[cfg(test)]
mod tests;
