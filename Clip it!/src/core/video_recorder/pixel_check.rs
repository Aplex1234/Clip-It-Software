//! Exact comparison for desktop presents that redraw the same pixels.
//! Only a single 32-bit flag crosses back to the CPU.
use super::DxgiCapturer;
use std::time::{Duration, Instant};
use windows::core::{s, Result, PCSTR};
use windows::Win32::Graphics::Direct3D::Fxc::D3DCompile;
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_R32_UINT;

const SHADER: &[u8] = br#"
Texture2D<float4> current : register(t0);
Texture2D<float4> previous : register(t1);
RWTexture2D<uint> changed : register(u0);
groupshared uint different;
[numthreads(16,16,1)]
void main(uint3 pos : SV_DispatchThreadID, uint index : SV_GroupIndex) {
    if (index == 0) different = 0;
    GroupMemoryBarrierWithGroupSync();
    // Out-of-range texture loads return zero for both inputs. Desktop
    // alpha isn't visible and the cursor is checked separately.
    if (any(current[pos.xy].rgb != previous[pos.xy].rgb))
        InterlockedOr(different, 1);
    GroupMemoryBarrierWithGroupSync();
    if (index == 0 && different != 0)
        InterlockedOr(changed[uint2(0,0)], 1);
}
"#;

#[derive(Default)]
pub(super) struct PixelCheck {
    gpu: Option<Comparison>,
    revision: Option<u64>,
    retry: Option<Instant>,
    misses: u32,
    failed: bool,
}

impl PixelCheck {
    pub(super) fn matches(&mut self, capture: &DxgiCapturer, previous: u64) -> bool {
        if self.failed || self.retry.is_some_and(|t| Instant::now() < t) {
            return false;
        }
        self.retry = None;
        match self.check(capture, previous) {
            Ok(equal) => equal,
            Err(e) => {
                log::warn!("Pixel comparison unavailable, using desktop updates: {e}");
                self.failed = true;
                self.gpu = None;
                false
            }
        }
    }

    fn check(&mut self, capture: &DxgiCapturer, previous: u64) -> Result<bool> {
        if self.gpu.is_none() {
            self.gpu = Some(Comparison::new(capture)?);
        }
        let gpu = self.gpu.as_ref().unwrap();
        // A cursor change, reconnect or a stretch of motion can bypass
        // comparisons. Never skip against a stale reference.
        if self.revision == Some(previous) {
            if gpu.equal(capture)? {
                self.misses = 0;
                self.revision = Some(capture.desktop_revision);
                return Ok(true);
            }
            self.misses += 1;
            if self.misses >= 3 {
                self.misses = 0;
                self.retry = Some(Instant::now() + Duration::from_millis(300));
                self.revision = None;
                return Ok(false);
            }
        }
        unsafe {
            capture
                .context
                .CopyResource(&gpu.previous, &capture.latest_bgra)
        };
        self.revision = Some(capture.desktop_revision);
        Ok(false)
    }
}

struct Comparison {
    previous: ID3D11Texture2D,
    inputs: [Option<ID3D11ShaderResourceView>; 2],
    shader: ID3D11ComputeShader,
    flag: ID3D11Texture2D,
    output: ID3D11UnorderedAccessView,
    readback: ID3D11Texture2D,
}

impl Comparison {
    fn new(c: &DxgiCapturer) -> Result<Self> {
        let device = &c.device;
        unsafe {
            let mut code = None;
            D3DCompile(
                SHADER.as_ptr().cast(),
                SHADER.len(),
                PCSTR::null(),
                None,
                None,
                s!("main"),
                s!("cs_5_0"),
                0,
                0,
                &mut code,
                None,
            )?;
            let code = code.unwrap();
            let bytes =
                std::slice::from_raw_parts(code.GetBufferPointer().cast(), code.GetBufferSize());
            let mut shader = None;
            device.CreateComputeShader(bytes, None, Some(&mut shader))?;
            let texture = |desc: &D3D11_TEXTURE2D_DESC| -> Result<ID3D11Texture2D> {
                let mut tex = None;
                device.CreateTexture2D(desc, None, Some(&mut tex))?;
                Ok(tex.unwrap())
            };
            let mut desc = D3D11_TEXTURE2D_DESC::default();
            c.latest_bgra.GetDesc(&mut desc);
            desc.BindFlags = D3D11_BIND_SHADER_RESOURCE.0 as u32;
            let previous = texture(&desc)?;
            let mut inputs = [None, None];
            device.CreateShaderResourceView(&c.latest_bgra, None, Some(&mut inputs[0]))?;
            device.CreateShaderResourceView(&previous, None, Some(&mut inputs[1]))?;
            desc.Width = 1;
            desc.Height = 1;
            desc.Format = DXGI_FORMAT_R32_UINT;
            desc.BindFlags = D3D11_BIND_UNORDERED_ACCESS.0 as u32;
            let flag = texture(&desc)?;
            let mut output = None;
            device.CreateUnorderedAccessView(&flag, None, Some(&mut output))?;
            desc.BindFlags = 0;
            desc.Usage = D3D11_USAGE_STAGING;
            desc.CPUAccessFlags = D3D11_CPU_ACCESS_READ.0 as u32;
            let readback = texture(&desc)?;
            Ok(Self {
                previous,
                inputs,
                shader: shader.unwrap(),
                flag,
                output: output.unwrap(),
                readback,
            })
        }
    }

    fn equal(&self, c: &DxgiCapturer) -> Result<bool> {
        let ctx = &c.context;
        unsafe {
            ctx.ClearUnorderedAccessViewUint(&self.output, &[0; 4]);
            ctx.CSSetShader(&self.shader, None);
            ctx.CSSetShaderResources(0, Some(&self.inputs));
            ctx.CSSetUnorderedAccessViews(0, 1, Some(&Some(self.output.clone())), None);
            ctx.Dispatch(c.width.div_ceil(16), c.height.div_ceil(16), 1);
            ctx.CSSetUnorderedAccessViews(0, 1, Some(&None), None);
            ctx.CSSetShaderResources(0, Some(&[None, None]));
            ctx.CSSetShader(None, None);
            ctx.CopyResource(&self.readback, &self.flag);
            let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
            ctx.Map(&self.readback, 0, D3D11_MAP_READ, 0, Some(&mut mapped))?;
            let equal = *mapped.pData.cast::<u32>() == 0;
            ctx.Unmap(&self.readback, 0);
            Ok(equal)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[ignore = "requires a Windows display and D3D11"]
    fn pixel_check_preserves_small_changes() -> anyhow::Result<()> {
        let mut c = DxgiCapturer::new(1)?;
        let mut pixels = vec![0xff202020u32; (c.width * c.height) as usize];
        let mut check = PixelCheck::default();
        let mut frame = |check: &mut PixelCheck, color, previous| {
            *pixels.last_mut().unwrap() = color;
            unsafe {
                c.context.UpdateSubresource(
                    &c.latest_bgra,
                    0,
                    None,
                    pixels.as_ptr().cast(),
                    c.width * 4,
                    0,
                );
            }
            c.desktop_revision += 1;
            check.matches(&c, previous)
        };
        assert!(!frame(&mut check, 0xff202020, 0));
        assert!(frame(&mut check, 0xff202020, 1));
        assert!(frame(&mut check, 0x00202020, 2));
        assert!(!frame(&mut check, 0xff202021, 3));
        assert!(frame(&mut check, 0xff202021, 4));
        assert!(!frame(&mut check, 0xff202021, 99));
        for n in 6..9 {
            assert!(!frame(&mut check, n as u32, n));
        }
        assert!(check.retry.is_some());
        check.retry = Some(Instant::now());
        assert!(!frame(&mut check, 8, 9));
        assert!(frame(&mut check, 8, 10));
        Ok(())
    }
}
