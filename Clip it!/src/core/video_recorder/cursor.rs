//! Mouse pointer overlay drawn entirely on the GPU.
//!
//! The pointer is rasterized once per shape. Each frame only touches the few
//! pixels under it: they are set aside, the pointer is drawn over them, and
//! they are put back after conversion. No full-screen copy or GDI sync.
use super::DxgiCapturer;
use anyhow::{Context, Result};
use std::time::{Duration, Instant};
use windows::core::{s, Interface, PCSTR};
use windows::Win32::Graphics::Direct3D::Fxc::D3DCompile;
use windows::Win32::Graphics::Direct3D::{ID3DBlob, D3D_PRIMITIVE_TOPOLOGY_TRIANGLELIST};
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::Dxgi::Common::{DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_SAMPLE_DESC};
use windows::Win32::Graphics::Gdi::{
    CreateCompatibleDC, CreateDIBSection, DeleteDC, DeleteObject, GdiFlush, GetObjectW,
    SelectObject, BITMAP, BITMAPINFO, BITMAPINFOHEADER, BI_RGB, DIB_RGB_COLORS,
};
use windows::Win32::UI::WindowsAndMessaging::{
    DrawIconEx, GetIconInfo, DI_NORMAL, HCURSOR, ICONINFO,
};

/// GDI blends every pointer pixel linearly with what is behind it, so drawing it
/// once over black and once over white describes it completely. This covers
/// opaque, transparent, soft-edged and inverting (text caret) pixels alike.
const SHADER: &[u8] = br#"
Texture2D<float4> on_black : register(t0);
Texture2D<float4> on_white : register(t1);
Texture2D<float4> behind : register(t2);
struct Vertex { float4 pos : SV_Position; float2 uv : TEXCOORD; };
Vertex vs(uint id : SV_VertexID) {
    Vertex v;
    v.uv = float2((id << 1) & 2, id & 2);
    v.pos = float4(v.uv * float2(2, -2) + float2(-1, 1), 0, 1);
    return v;
}
float4 ps(Vertex v) : SV_Target {
    uint w, h;
    on_black.GetDimensions(w, h);
    int3 p = int3(v.uv * float2(w, h), 0);
    float3 dark = on_black.Load(p).rgb;
    return float4(dark + behind.Load(p).rgb * (on_white.Load(p).rgb - dark), 1);
}
"#;

pub(super) type State = Option<(HCURSOR, i32, i32)>;

/// Where a pointer lands on the captured display, and which artwork it shows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Placed {
    shape: u64,
    left: i32,
    top: i32,
}

#[derive(PartialEq)]
struct Shape {
    hotspot: (i32, i32),
    size: (i32, i32),
    on_black: Vec<u32>,
    on_white: Vec<u32>,
}

impl Shape {
    fn read(cursor: HCURSOR) -> Result<Self> {
        let mut info = ICONINFO::default();
        unsafe { GetIconInfo(cursor.into(), &mut info) }?;
        // Monochrome cursors store two stacked masks instead of a color bitmap.
        let mono = info.hbmColor.is_invalid();
        let bitmap = if mono { info.hbmMask } else { info.hbmColor };
        let mut bm = BITMAP::default();
        unsafe {
            GetObjectW(
                bitmap.into(),
                std::mem::size_of::<BITMAP>() as i32,
                Some(std::ptr::addr_of_mut!(bm).cast()),
            );
            for handle in [info.hbmMask, info.hbmColor] {
                if !handle.is_invalid() {
                    let _ = DeleteObject(handle.into());
                }
            }
        }
        let size = (bm.bmWidth, if mono { bm.bmHeight / 2 } else { bm.bmHeight });
        anyhow::ensure!(
            (1..=1024).contains(&size.0) && (1..=1024).contains(&size.1),
            "Unexpected cursor size"
        );
        Ok(Self {
            hotspot: (info.xHotspot as i32, info.yHotspot as i32),
            size,
            on_black: rasterize(cursor, size, 0)?,
            on_white: rasterize(cursor, size, 0x00ff_ffff)?,
        })
    }
}

fn rasterize(cursor: HCURSOR, (w, h): (i32, i32), background: u32) -> Result<Vec<u32>> {
    let info = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: w,
            biHeight: -h,
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB.0,
            ..Default::default()
        },
        ..Default::default()
    };
    unsafe {
        let mut bits = std::ptr::null_mut();
        let dib = CreateDIBSection(None, &info, DIB_RGB_COLORS, &mut bits, None, 0)?;
        let dc = CreateCompatibleDC(None);
        let old = SelectObject(dc, dib.into());
        let len = (w * h) as usize;
        std::slice::from_raw_parts_mut(bits.cast::<u32>(), len).fill(background);
        let drawn = DrawIconEx(dc, 0, 0, cursor.into(), 0, 0, 0, None, DI_NORMAL);
        let _ = GdiFlush();
        let pixels = std::slice::from_raw_parts(bits.cast::<u32>(), len).to_vec();
        SelectObject(dc, old);
        let _ = DeleteDC(dc);
        let _ = DeleteObject(dib.into());
        drawn?;
        Ok(pixels)
    }
}

fn origin(shape: &Shape, x: i32, y: i32, width: u32, height: u32) -> Option<(i32, i32)> {
    let left = x - shape.hotspot.0;
    let top = y - shape.hotspot.1;
    // A pointer on the adjacent screen can still overlap this monitor.
    (left < width as i32 && top < height as i32 && left > -shape.size.0 && top > -shape.size.1)
        .then_some((left, top))
}

#[derive(Default)]
pub(super) struct Overlay {
    gpu: Option<Pipeline>,
    current: Option<Artwork>,
    shapes: u64,
    /// The GPU can't draw pointers at all. Record without one instead of retrying every frame.
    failed: bool,
    /// The visible pointer could not be read or drawn on the last frame.
    pub(super) missed: bool,
}

struct Artwork {
    cursor: HCURSOR,
    checked: Instant,
    id: u64,
    shape: Shape,
    behind: ID3D11Texture2D,
    inputs: [Option<ID3D11ShaderResourceView>; 3],
}

struct Pipeline {
    vertex: ID3D11VertexShader,
    pixel: ID3D11PixelShader,
    target: Option<ID3D11RenderTargetView>,
}

impl Overlay {
    /// `None` when there is no pointer to draw on this display.
    pub(super) fn place(&mut self, c: &DxgiCapturer, state: State) -> Option<Placed> {
        self.missed = false;
        let (cursor, x, y) = state.filter(|_| !self.failed)?;
        let result = self.load(&c.device, cursor);
        if let Err(e) = result {
            log::debug!("Cursor unavailable: {e:#}");
            self.missed = true;
            return None;
        }
        let art = self.current.as_ref()?;
        let (left, top) = origin(&art.shape, x - c.mon_left, y - c.mon_top, c.width, c.height)?;
        Some(Placed {
            shape: art.id,
            left,
            top,
        })
    }

    fn load(&mut self, device: &ID3D11Device, cursor: HCURSOR) -> Result<()> {
        // Recheck occasionally in case Windows reuses a handle for a different shape.
        if self
            .current
            .as_ref()
            .is_some_and(|a| a.cursor == cursor && a.checked.elapsed() < Duration::from_secs(1))
        {
            return Ok(());
        }
        let shape = Shape::read(cursor)?;
        if let Some(art) = self.current.as_mut().filter(|a| a.shape == shape) {
            art.cursor = cursor;
            art.checked = Instant::now();
            return Ok(());
        }
        let desc = D3D11_TEXTURE2D_DESC {
            Width: shape.size.0 as u32,
            Height: shape.size.1 as u32,
            MipLevels: 1,
            ArraySize: 1,
            Format: DXGI_FORMAT_B8G8R8A8_UNORM,
            SampleDesc: DXGI_SAMPLE_DESC {
                Count: 1,
                Quality: 0,
            },
            Usage: D3D11_USAGE_DEFAULT,
            BindFlags: D3D11_BIND_SHADER_RESOURCE.0 as u32,
            CPUAccessFlags: 0,
            MiscFlags: 0,
        };
        let texture =
            |pixels: &[u32]| -> Result<(ID3D11Texture2D, Option<ID3D11ShaderResourceView>)> {
                let data = D3D11_SUBRESOURCE_DATA {
                    pSysMem: pixels.as_ptr().cast(),
                    SysMemPitch: desc.Width * 4,
                    SysMemSlicePitch: 0,
                };
                let (mut tex, mut view) = (None, None);
                unsafe {
                    device.CreateTexture2D(&desc, Some(&data), Some(&mut tex))?;
                    let tex = tex.context("Missing cursor texture")?;
                    device.CreateShaderResourceView(&tex, None, Some(&mut view))?;
                    Ok((tex, view))
                }
            };
        let (_, black) = texture(&shape.on_black)?;
        let (_, white) = texture(&shape.on_white)?;
        let (behind, under) = texture(&shape.on_black)?;
        self.shapes += 1;
        self.current = Some(Artwork {
            cursor,
            checked: Instant::now(),
            id: self.shapes,
            shape,
            behind,
            inputs: [black, white, under],
        });
        Ok(())
    }

    /// Draw onto the captured desktop image. Call `restore` once it was converted.
    pub(super) fn draw(&mut self, c: &DxgiCapturer, at: Placed) -> bool {
        if self.gpu.is_none() {
            match Pipeline::new(c) {
                Ok(gpu) => self.gpu = Some(gpu),
                Err(e) => {
                    log::warn!("Cursor drawing unavailable: {e:#}");
                    self.failed = true;
                    return false;
                }
            }
        }
        let (Some(gpu), Some(art)) = (&self.gpu, &self.current) else {
            return false;
        };
        let (w, h) = art.shape.size;
        let (x, y, area) = visible(at, (w, h), c);
        let ctx = &c.context;
        // The hardware encoder shares this context from its own threads.
        let lock = ctx.cast::<ID3D11Multithread>().ok();
        unsafe {
            if let Some(lock) = &lock {
                lock.Enter();
            }
            ctx.CopySubresourceRegion(&art.behind, 0, x, y, 0, &c.latest_bgra, 0, Some(&area));
            // The viewport may start off-screen. The render target clips it.
            ctx.RSSetViewports(Some(&[D3D11_VIEWPORT {
                TopLeftX: at.left as f32,
                TopLeftY: at.top as f32,
                Width: w as f32,
                Height: h as f32,
                MinDepth: 0.,
                MaxDepth: 1.,
            }]));
            ctx.IASetPrimitiveTopology(D3D_PRIMITIVE_TOPOLOGY_TRIANGLELIST);
            ctx.VSSetShader(&gpu.vertex, None);
            ctx.PSSetShader(&gpu.pixel, None);
            ctx.PSSetShaderResources(0, Some(&art.inputs));
            ctx.OMSetRenderTargets(Some(std::slice::from_ref(&gpu.target)), None);
            ctx.Draw(3, 0);
            // The converter and the next copy need these textures unbound.
            ctx.OMSetRenderTargets(None, None);
            ctx.PSSetShaderResources(0, Some(&[None, None, None]));
            ctx.VSSetShader(None, None);
            ctx.PSSetShader(None, None);
            if let Some(lock) = &lock {
                lock.Leave();
            }
        }
        true
    }

    pub(super) fn restore(&self, c: &DxgiCapturer, at: Placed) {
        let Some(art) = &self.current else { return };
        let (x, y, area) = visible(at, art.shape.size, c);
        let saved = D3D11_BOX {
            left: x,
            top: y,
            front: 0,
            right: x + area.right - area.left,
            bottom: y + area.bottom - area.top,
            back: 1,
        };
        unsafe {
            c.context.CopySubresourceRegion(
                &c.latest_bgra,
                0,
                area.left,
                area.top,
                0,
                &art.behind,
                0,
                Some(&saved),
            );
        }
    }
}

/// Offset inside the pointer, and the on-screen area it covers.
fn visible(at: Placed, (w, h): (i32, i32), c: &DxgiCapturer) -> (u32, u32, D3D11_BOX) {
    let (left, top) = (at.left.max(0), at.top.max(0));
    let area = D3D11_BOX {
        left: left as u32,
        top: top as u32,
        front: 0,
        right: (at.left + w).min(c.width as i32) as u32,
        bottom: (at.top + h).min(c.height as i32) as u32,
        back: 1,
    };
    ((left - at.left) as u32, (top - at.top) as u32, area)
}

impl Pipeline {
    fn new(c: &DxgiCapturer) -> Result<Self> {
        let compile = |entry: PCSTR, target: PCSTR| -> Result<ID3DBlob> {
            let mut code = None;
            unsafe {
                D3DCompile(
                    SHADER.as_ptr().cast(),
                    SHADER.len(),
                    PCSTR::null(),
                    None,
                    None,
                    entry,
                    target,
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
        let (mut vertex, mut pixel, mut target) = (None, None, None);
        unsafe {
            let bytes = |b: &ID3DBlob| {
                std::slice::from_raw_parts(b.GetBufferPointer().cast::<u8>(), b.GetBufferSize())
            };
            c.device
                .CreateVertexShader(bytes(&vs), None, Some(&mut vertex))?;
            c.device
                .CreatePixelShader(bytes(&ps), None, Some(&mut pixel))?;
            c.device
                .CreateRenderTargetView(&c.latest_bgra, None, Some(&mut target))?;
        }
        Ok(Self {
            vertex: vertex.context("Missing vertex shader")?,
            pixel: pixel.context("Missing pixel shader")?,
            target,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cursor_is_clipped_only_when_fully_outside_the_monitor() {
        let shape = Shape {
            hotspot: (7, 9),
            size: (32, 48),
            on_black: vec![],
            on_white: vec![],
        };
        let origin = |x, y| origin(&shape, x, y, 1920, 1080);
        assert_eq!(origin(-25, 0), None);
        assert_eq!(origin(-24, 0), Some((-31, -9)));
        assert_eq!(origin(0, -39), None);
        assert_eq!(origin(0, -38), Some((-7, -47)));
        assert_eq!(origin(1926, 1088), Some((1919, 1079)));
        assert_eq!(origin(1927, 0), None);
        assert_eq!(origin(0, 1089), None);
    }
}
