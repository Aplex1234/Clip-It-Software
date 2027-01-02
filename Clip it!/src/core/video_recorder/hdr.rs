//! Turns frames from an HDR display into the normal colors clips are saved in.
//!
//! Windows hands over HDR frames as linear light where 1.0 is 80 nits. Dividing
//! by the display's own SDR white level puts ordinary apps back at the exact
//! colors they have on a normal display. Only highlights are compressed.
//! Nothing here is created unless the captured display has HDR on.
use anyhow::{Context, Result};
use std::time::{Duration, Instant};
use windows::core::{s, Interface, PCSTR};
use windows::Win32::Devices::Display::*;
use windows::Win32::Foundation::ERROR_SUCCESS;
use windows::Win32::Graphics::Direct3D::Fxc::D3DCompile;
use windows::Win32::Graphics::Direct3D::{ID3DBlob, D3D_PRIMITIVE_TOPOLOGY_TRIANGLELIST};
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::Dxgi::Common::DXGI_COLOR_SPACE_RGB_FULL_G2084_NONE_P2020;
use windows::Win32::Graphics::Dxgi::{IDXGIOutput1, IDXGIOutput6};

/// Below the knee colors are exact. Above it the brightest channel rolls off
/// smoothly, so highlights keep their hue and some detail instead of clipping.
const SHADER: &[u8] = br#"
Texture2D<float4> desktop : register(t0);
cbuffer Settings : register(b0) { float white; float3 unused; };
static const float knee = 0.8;
float4 vs(uint id : SV_VertexID) : SV_Position {
    float2 uv = float2((id << 1) & 2, id & 2);
    return float4(uv * float2(2, -2) + float2(-1, 1), 0, 1);
}
float4 ps(float4 pos : SV_Position) : SV_Target {
    float3 c = max(desktop.Load(int3(pos.xy, 0)).rgb / white, 0);
    float peak = max(c.r, max(c.g, c.b));
    if (peak > knee)
        c *= (1 - (1 - knee) * exp((knee - peak) / (1 - knee))) / peak;
    c = saturate(c);
    float3 srgb = c <= 0.0031308 ? c * 12.92 : 1.055 * pow(c, 1 / 2.4) - 0.055;
    return float4(srgb, 1);
}
"#;

pub(crate) fn is_on(output: &IDXGIOutput1) -> bool {
    output
        .cast::<IDXGIOutput6>()
        .and_then(|o| unsafe { o.GetDesc1() })
        .is_ok_and(|d| d.ColorSpace == DXGI_COLOR_SPACE_RGB_FULL_G2084_NONE_P2020)
}

/// The "SDR content brightness" slider of one display, where 1.0 is 80 nits.
fn sdr_white(display: &[u16; 32]) -> Option<f32> {
    let (mut paths, mut modes) = (0, 0);
    unsafe {
        if GetDisplayConfigBufferSizes(QDC_ONLY_ACTIVE_PATHS, &mut paths, &mut modes)
            != ERROR_SUCCESS
        {
            return None;
        }
        let mut path = vec![DISPLAYCONFIG_PATH_INFO::default(); paths as usize];
        let mut mode = vec![DISPLAYCONFIG_MODE_INFO::default(); modes as usize];
        if QueryDisplayConfig(
            QDC_ONLY_ACTIVE_PATHS,
            &mut paths,
            path.as_mut_ptr(),
            &mut modes,
            mode.as_mut_ptr(),
            None,
        ) != ERROR_SUCCESS
        {
            return None;
        }
        path.truncate(paths as usize);
        path.iter().find_map(|p| {
            let mut name = DISPLAYCONFIG_SOURCE_DEVICE_NAME::default();
            name.header.r#type = DISPLAYCONFIG_DEVICE_INFO_GET_SOURCE_NAME;
            name.header.size = std::mem::size_of_val(&name) as u32;
            name.header.adapterId = p.sourceInfo.adapterId;
            name.header.id = p.sourceInfo.id;
            if DisplayConfigGetDeviceInfo(&mut name.header) != 0
                || !name
                    .viewGdiDeviceName
                    .iter()
                    .take_while(|c| **c != 0)
                    .eq(display.iter().take_while(|c| **c != 0))
            {
                return None;
            }
            let mut level = DISPLAYCONFIG_SDR_WHITE_LEVEL::default();
            level.header.r#type = DISPLAYCONFIG_DEVICE_INFO_GET_SDR_WHITE_LEVEL;
            level.header.size = std::mem::size_of_val(&level) as u32;
            level.header.adapterId = p.targetInfo.adapterId;
            level.header.id = p.targetInfo.id;
            (DisplayConfigGetDeviceInfo(&mut level.header) == 0 && level.SDRWhiteLevel > 0)
                .then(|| level.SDRWhiteLevel as f32 / 1000.)
        })
    }
}

pub(crate) struct ToneMap {
    vertex: ID3D11VertexShader,
    pixel: ID3D11PixelShader,
    settings: ID3D11Buffer,
    target: Option<ID3D11RenderTargetView>,
    size: (u32, u32),
    white: f32,
    checked: Option<Instant>,
}

impl ToneMap {
    pub(crate) fn new(device: &ID3D11Device, target: &ID3D11Texture2D) -> Result<Self> {
        let compile = |entry: PCSTR, profile: PCSTR| -> Result<ID3DBlob> {
            let mut code = None;
            unsafe {
                D3DCompile(
                    SHADER.as_ptr().cast(),
                    SHADER.len(),
                    PCSTR::null(),
                    None,
                    None,
                    entry,
                    profile,
                    0,
                    0,
                    &mut code,
                    None,
                )?;
            }
            code.context("Missing shader")
        };
        let vs = compile(s!("vs"), s!("vs_5_0"))?;
        let ps = compile(s!("ps"), s!("ps_5_0"))?;
        let (mut vertex, mut pixel, mut settings, mut view) = (None, None, None, None);
        let mut desc = D3D11_TEXTURE2D_DESC::default();
        unsafe {
            let bytes = |b: &ID3DBlob| {
                std::slice::from_raw_parts(b.GetBufferPointer().cast::<u8>(), b.GetBufferSize())
            };
            device.CreateVertexShader(bytes(&vs), None, Some(&mut vertex))?;
            device.CreatePixelShader(bytes(&ps), None, Some(&mut pixel))?;
            device.CreateBuffer(
                &D3D11_BUFFER_DESC {
                    ByteWidth: 16,
                    Usage: D3D11_USAGE_DEFAULT,
                    BindFlags: D3D11_BIND_CONSTANT_BUFFER.0 as u32,
                    ..Default::default()
                },
                None,
                Some(&mut settings),
            )?;
            device.CreateRenderTargetView(target, None, Some(&mut view))?;
            target.GetDesc(&mut desc);
        }
        Ok(Self {
            vertex: vertex.context("Missing vertex shader")?,
            pixel: pixel.context("Missing pixel shader")?,
            settings: settings.context("Missing shader settings")?,
            target: view,
            size: (desc.Width, desc.Height),
            white: 0.,
            checked: None,
        })
    }

    /// Follow the brightness slider without asking Windows on every frame.
    pub(crate) fn refresh_white(&mut self, display: &[u16; 32]) -> Option<f32> {
        if self
            .checked
            .is_some_and(|t| t.elapsed() < Duration::from_secs(2))
        {
            return None;
        }
        self.checked = Some(Instant::now());
        // 200 nits is what Windows itself assumes for a typical HDR display.
        let white = sdr_white(display).unwrap_or(if self.white > 0. { self.white } else { 2.5 });
        (white != self.white).then_some(white)
    }

    pub(crate) fn draw(
        &mut self,
        ctx: &ID3D11DeviceContext,
        frame: &ID3D11Texture2D,
        white: Option<f32>,
    ) -> Result<()> {
        let mut input = None;
        unsafe {
            ctx.GetDevice()?
                .CreateShaderResourceView(frame, None, Some(&mut input))?;
            // The hardware encoder shares this context from its own threads.
            let lock = ctx.cast::<ID3D11Multithread>().ok();
            if let Some(lock) = &lock {
                lock.Enter();
            }
            if let Some(white) = white {
                self.white = white;
                ctx.UpdateSubresource(
                    &self.settings,
                    0,
                    None,
                    [white, 0., 0., 0.].as_ptr().cast(),
                    0,
                    0,
                );
            }
            ctx.RSSetViewports(Some(&[D3D11_VIEWPORT {
                Width: self.size.0 as f32,
                Height: self.size.1 as f32,
                MaxDepth: 1.,
                ..Default::default()
            }]));
            ctx.IASetPrimitiveTopology(D3D_PRIMITIVE_TOPOLOGY_TRIANGLELIST);
            ctx.VSSetShader(&self.vertex, None);
            ctx.PSSetShader(&self.pixel, None);
            ctx.PSSetConstantBuffers(0, Some(&[Some(self.settings.clone())]));
            ctx.PSSetShaderResources(0, Some(&[input]));
            ctx.OMSetRenderTargets(Some(std::slice::from_ref(&self.target)), None);
            ctx.Draw(3, 0);
            // The converter, cursor and next frame need these textures unbound.
            ctx.OMSetRenderTargets(None, None);
            ctx.PSSetShaderResources(0, Some(&[None]));
            ctx.VSSetShader(None, None);
            ctx.PSSetShader(None, None);
            if let Some(lock) = &lock {
                lock.Leave();
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::Win32::Foundation::HMODULE;
    use windows::Win32::Graphics::Direct3D::D3D_DRIVER_TYPE_WARP;
    use windows::Win32::Graphics::Dxgi::Common::*;

    fn linear(v: u8) -> f32 {
        let c = v as f32 / 255.;
        if c <= 0.04045 {
            c / 12.92
        } else {
            ((c + 0.055) / 1.055).powf(2.4)
        }
    }

    /// Runs the real shader on the software renderer. No HDR display needed.
    fn convert(pixels: &[[f32; 3]], white: f32) -> Vec<[u8; 3]> {
        let (mut device, mut ctx) = (None, None);
        unsafe {
            D3D11CreateDevice(
                None,
                D3D_DRIVER_TYPE_WARP,
                HMODULE::default(),
                D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                None,
                D3D11_SDK_VERSION,
                Some(&mut device),
                None,
                Some(&mut ctx),
            )
            .unwrap();
            let (device, ctx) = (device.unwrap(), ctx.unwrap());
            let data: Vec<[f32; 4]> = pixels.iter().map(|p| [p[0], p[1], p[2], 1.]).collect();
            let desc = D3D11_TEXTURE2D_DESC {
                Width: pixels.len() as u32,
                Height: 1,
                MipLevels: 1,
                ArraySize: 1,
                Format: DXGI_FORMAT_R32G32B32A32_FLOAT,
                SampleDesc: DXGI_SAMPLE_DESC {
                    Count: 1,
                    Quality: 0,
                },
                Usage: D3D11_USAGE_DEFAULT,
                BindFlags: D3D11_BIND_SHADER_RESOURCE.0 as u32,
                ..Default::default()
            };
            let init = D3D11_SUBRESOURCE_DATA {
                pSysMem: data.as_ptr().cast(),
                SysMemPitch: desc.Width * 16,
                SysMemSlicePitch: 0,
            };
            let texture = |desc: &D3D11_TEXTURE2D_DESC, init| {
                let mut tex = None;
                device.CreateTexture2D(desc, init, Some(&mut tex)).unwrap();
                tex.unwrap()
            };
            let frame = texture(&desc, Some(&init as *const _));
            let mut out = D3D11_TEXTURE2D_DESC {
                Format: DXGI_FORMAT_B8G8R8A8_UNORM,
                BindFlags: D3D11_BIND_RENDER_TARGET.0 as u32,
                ..desc
            };
            let target = texture(&out, None);
            ToneMap::new(&device, &target)
                .unwrap()
                .draw(&ctx, &frame, Some(white))
                .unwrap();
            out.BindFlags = 0;
            out.Usage = D3D11_USAGE_STAGING;
            out.CPUAccessFlags = D3D11_CPU_ACCESS_READ.0 as u32;
            let copy = texture(&out, None);
            ctx.CopyResource(&copy, &target);
            let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
            ctx.Map(&copy, 0, D3D11_MAP_READ, 0, Some(&mut mapped))
                .unwrap();
            let got = std::slice::from_raw_parts(mapped.pData.cast::<[u8; 4]>(), pixels.len());
            got.iter().map(|p| [p[2], p[1], p[0]]).collect()
        }
    }

    #[test]
    fn hdr_keeps_normal_colors_and_rolls_off_highlights() {
        for white in [1., 2.5, 6.] {
            // Everything up to the knee must match a normal display.
            let greys: Vec<_> = (0..=230u8).map(|v| [linear(v) * white; 3]).collect();
            for (v, got) in convert(&greys, white).iter().enumerate() {
                assert!(
                    got.iter().all(|c| c.abs_diff(v as u8) <= 1),
                    "{v} became {got:?} at {white}"
                );
            }
            let mixed = [[linear(200) * white, linear(40) * white, linear(90) * white]];
            let got = convert(&mixed, white)[0];
            assert!(
                got[0].abs_diff(200) <= 1 && got[1].abs_diff(40) <= 1 && got[2].abs_diff(90) <= 1
            );

            // White stays white, and brighter light never gets darker.
            let bright: Vec<_> = (0..60)
                .map(|n| [white * (0.8 + n as f32 / 10.); 3])
                .collect();
            let got = convert(&bright, white);
            assert!(got.windows(2).all(|p| p[0][0] <= p[1][0]));
            assert!(convert(&[[white; 3]], white)[0][0] >= 245);
            assert_eq!(got[59], [255; 3]);

            // A bright orange highlight stays orange. Out-of-range colors stay sane.
            let odd = convert(
                &[[white * 4., white * 2., 0.], [-0.5, white * 0.5, -0.1]],
                white,
            );
            assert!(
                odd[0][0] > 250 && odd[0][1] < 200 && odd[0][2] == 0,
                "{odd:?}"
            );
            assert!(
                odd[1][0] == 0 && odd[1][2] == 0 && odd[1][1] > 180,
                "{odd:?}"
            );
        }
    }

    #[test]
    #[ignore = "requires a Windows display"]
    fn sdr_white_is_readable() {
        use windows::Win32::Graphics::Dxgi::{CreateDXGIFactory1, IDXGIFactory1};
        unsafe {
            let factory: IDXGIFactory1 = CreateDXGIFactory1().unwrap();
            let output = factory.EnumAdapters1(0).unwrap().EnumOutputs(0).unwrap();
            let white = sdr_white(&output.GetDesc().unwrap().DeviceName);
            println!(
                "HDR={}, SDR white={white:?}",
                is_on(&output.cast().unwrap())
            );
            assert!(white.is_some_and(|w| (1.0..=20.).contains(&w)));
        }
    }
}
