//! Native Win32 non-focus-stealing Toast overlay (`WS_EX_TOPMOST | WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW`)
//! and temporary monitor-identification DisplayBadge overlays.
//!
//! Runs on its own Win32 message-loop thread so popups work reliably over borderless games
//! and while the main egui window is hidden in the system tray.
//!
//! Rendering: every frame is rasterised in pure Rust into a premultiplied 32-bit BGRA buffer using
//! signed-distance-field coverage (smooth antialiased corners, borders, pills and stroke icons),
//! text is laid on top with ClearType GDI, and the result is pushed with `UpdateLayeredWindow`
//! (per-pixel alpha, so there is no jagged `SetWindowRgn` clipping and fully transparent pixels
//! are click-through).
//!
//! Input: the class has an arrow cursor and `WM_SETCURSOR` picks `IDC_HAND` over interactive
//! targets, `WM_MOUSEACTIVATE` returns `MA_NOACTIVATE` so clicks never steal focus from games,
//! and press/hover are tracked with `SetCapture` + `TrackMouseEvent(TME_LEAVE)` so an action only
//! fires when the button is pressed and released on the same target.

use std::cell::RefCell;
use std::f32::consts::TAU;
use std::sync::Once;
use std::time::{Duration, Instant};

use crossbeam_channel::Sender;
use parking_lot::Mutex;
use windows::core::PCWSTR;
use windows::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, POINT, RECT, SIZE, WPARAM};
use windows::Win32::Graphics::Gdi::{
    CreateCompatibleDC, CreateDIBSection, CreateFontW, DeleteDC, DeleteObject, DrawTextW, GdiFlush,
    GetDC, MonitorFromPoint, ReleaseDC, ScreenToClient, SelectObject, SetBkMode, SetTextColor,
    BITMAPINFO, BITMAPINFOHEADER, BI_RGB, BLENDFUNCTION, DIB_RGB_COLORS, DRAW_TEXT_FORMAT,
    DT_CENTER, DT_END_ELLIPSIS, DT_LEFT, DT_NOPREFIX, DT_SINGLELINE, DT_VCENTER, FONT_CHARSET,
    FONT_CLIP_PRECISION, FONT_OUTPUT_PRECISION, FONT_QUALITY, FW_BOLD, FW_NORMAL, FW_SEMIBOLD,
    HFONT, MONITOR_DEFAULTTONEAREST, TRANSPARENT,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::HiDpi::{
    GetDpiForMonitor, SetThreadDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
    MDT_EFFECTIVE_DPI,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetCapture, ReleaseCapture, SetCapture, TrackMouseEvent, TME_LEAVE, TRACKMOUSEEVENT,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GetCursorPos, GetMessageW,
    KillTimer, LoadCursorW, PeekMessageW, PostMessageW, PostQuitMessage, RegisterClassW, SetCursor,
    SetTimer, SetWindowDisplayAffinity, SetWindowPos, ShowWindow, TranslateMessage,
    UpdateLayeredWindow, HWND_TOPMOST, IDC_ARROW, IDC_HAND, MSG, PM_REMOVE, SWP_NOACTIVATE,
    SWP_NOMOVE, SWP_NOSIZE, SW_HIDE, SW_SHOWNOACTIVATE, ULW_ALPHA, WDA_EXCLUDEFROMCAPTURE, WM_APP,
    WM_CAPTURECHANGED, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSEACTIVATE, WM_MOUSEMOVE, WM_NCHITTEST,
    WM_SETCURSOR, WM_TIMER, WNDCLASSW, WS_EX_LAYERED, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW,
    WS_EX_TOPMOST, WS_EX_TRANSPARENT, WS_POPUP,
};

use crate::core::config::split_position;
use crate::core::controller::{ToastAction, ToastMode, ToastState};
use crate::core::winutil::{enumerate_monitors, to_wide, MonitorRect};

const WM_TOAST_SYNC: u32 = WM_APP + 10;
const WM_TOAST_QUIT: u32 = WM_APP + 11;
const WM_MOUSELEAVE: u32 = 0x02A3;

const HT_CLIENT: isize = 1;
const HT_TRANSPARENT: isize = -1;
const MA_NO_ACTIVATE: isize = 3;
const ANIM_TIMER_ID: usize = 1;
const ANIM_FRAME_MS: u32 = 16;

// ---------- Layout (logical 96-DPI units, card-local coordinates) ----------

const CARD_W: f32 = 432.0;
const CARD_H: f32 = 76.0;
const RADIUS: f32 = 18.0;
/// Compact mini-pill dimensions for `ToastMode::ClipAck` ("Clipping" confirmation).
const MINI_W: f32 = 136.0;
const SCREENSHOT_W: f32 = 184.0;
const MINI_H: f32 = 38.0;
const MINI_RADIUS: f32 = 19.0;
/// Transparent margin around the card for the soft drop shadow.
const MX: f32 = 18.0;
const MT: f32 = 14.0;
const MB: f32 = 24.0;
const WIN_W: f32 = CARD_W + 2.0 * MX;
const WIN_H: f32 = CARD_H + MT + MB;
const EDGE_GAP: f32 = 20.0;

fn card_size(t: &ToastState) -> (f32, f32) {
    match t.mode {
        ToastMode::ClipAck => (MINI_W, MINI_H),
        ToastMode::ScreenshotAck => (SCREENSHOT_W, MINI_H),
        _ => (CARD_W, CARD_H),
    }
}

const BADGE_C: (f32, f32) = (37.0, 38.0);
const BADGE_R: f32 = 18.0;
const TEXT_L: f32 = 66.0;
const TEXT_R_ACTIONS: f32 = 252.0;
const TEXT_R_PLAIN: f32 = 378.0;

/// `Clip` / `Mark` pill.
const CLIP_R: (f32, f32, f32, f32) = (264.0, 22.0, 336.0, 54.0);
/// `Not funny` circular button.
const NF_C: (f32, f32) = (358.0, 38.0);
const NF_RAD: f32 = 16.0;
/// `×` close button.
const CLOSE_C: (f32, f32) = (402.0, 38.0);
const CLOSE_RAD: f32 = 14.0;

// Generous hit targets (slightly larger than the visuals, never overlapping).
const CLIP_HIT: (f32, f32, f32, f32) = (259.0, 14.0, 339.0, 62.0);
const NF_HIT: (f32, f32, f32, f32) = (339.0, 14.0, 379.0, 62.0);
const CLOSE_HIT: (f32, f32, f32, f32) = (381.0, 10.0, 428.0, 66.0);

// ---------- Palette (mirrors src/ui/theme.rs) ----------

#[derive(Clone, Copy, Debug, PartialEq)]
struct Rgba {
    r: u8,
    g: u8,
    b: u8,
    a: f32,
}

const fn hex(v: u32) -> Rgba {
    Rgba {
        r: ((v >> 16) & 0xFF) as u8,
        g: ((v >> 8) & 0xFF) as u8,
        b: (v & 0xFF) as u8,
        a: 1.0,
    }
}

impl Rgba {
    fn with_alpha(self, a: f32) -> Rgba {
        Rgba { a, ..self }
    }
    fn colorref(self) -> COLORREF {
        COLORREF((self.r as u32) | ((self.g as u32) << 8) | ((self.b as u32) << 16))
    }
}

fn mix(a: Rgba, b: Rgba, t: f32) -> Rgba {
    let t = t.clamp(0.0, 1.0);
    let l = |x: u8, y: u8| (x as f32 + (y as f32 - x as f32) * t).round() as u8;
    Rgba {
        r: l(a.r, b.r),
        g: l(a.g, b.g),
        b: l(a.b, b.b),
        a: a.a + (b.a - a.a) * t,
    }
}

const BLACK: Rgba = hex(0x000000);
const WHITE: Rgba = hex(0xFFFFFF);
/// Colors with a version for each look: the new one, then the standard one.
macro_rules! shades {
    ($($name:ident $new:literal $standard:literal;)*) => {
        $(fn $name() -> Rgba { super::theme::look(hex($new), hex($standard)) })*
    };
}
shades! {
    card_top 0x1C171F 0x18181D;
    card_bot 0x120F15 0x121216;
    border 0x3A2F36 0x2D2D36;
    ink1 0xFFFAF3 0xF3F3F5;
    ink2 0xBDB4B4 0xA3A3AD;
    ink3 0x9A8F94 0x8C8C96;
    acc 0xFBB584 0xE8A27C;
    acc2 0xFFC79F 0xF2BC9C;
    acc_press 0xE39A68 0xD38F6B;
    raise 0x201C24 0x1C1C22;
    hover 0x2B252E 0x25252C;
    press 0x352D37 0x2E2E36;
    line2 0x393139 0x31313A;
    line_hover 0x4C414A 0x3E3E48;
    track 0x2A252D 0x26262E;
}
const ACC_TEXT: Rgba = hex(0x110E0C);
const WARN: Rgba = hex(0xE4B062);
const OK_GREEN: Rgba = hex(0x52C482);
const DANGER: Rgba = hex(0xE58E8E);

fn mode_accent(mode: ToastMode) -> Rgba {
    match mode {
        ToastMode::Pending => WARN,
        ToastMode::Saved | ToastMode::ClipAck | ToastMode::ScreenshotAck => OK_GREEN,
        ToastMode::Failed => DANGER,
        ToastMode::Ask | ToastMode::Saving | ToastMode::Info => acc(),
    }
}

fn has_actions(mode: ToastMode) -> bool {
    matches!(mode, ToastMode::Ask | ToastMode::Pending)
}

// ---------- Software rasteriser (premultiplied BGRA, SDF coverage) ----------

struct Canvas {
    w: usize,
    h: usize,
    px: Vec<u8>,
}

impl Canvas {
    fn new(w: usize, h: usize) -> Self {
        Self {
            w,
            h,
            px: vec![0; w * h * 4],
        }
    }

    #[inline]
    fn blend(&mut self, x: usize, y: usize, c: Rgba, cov: f32) {
        let a = (c.a * cov).clamp(0.0, 1.0);
        if a <= 0.0 {
            return;
        }
        let i = (y * self.w + x) * 4;
        let inv = 1.0 - a;
        let p = &mut self.px[i..i + 4];
        p[0] = (c.b as f32 * a + p[0] as f32 * inv + 0.5).min(255.0) as u8;
        p[1] = (c.g as f32 * a + p[1] as f32 * inv + 0.5).min(255.0) as u8;
        p[2] = (c.r as f32 * a + p[2] as f32 * inv + 0.5).min(255.0) as u8;
        p[3] = (255.0 * a + p[3] as f32 * inv + 0.5).min(255.0) as u8;
    }

    /// Evaluate `f` at every pixel centre inside the (pixel-space) bounding box.
    fn shade<F: FnMut(f32, f32) -> (Rgba, f32)>(
        &mut self,
        x0: f32,
        y0: f32,
        x1: f32,
        y1: f32,
        mut f: F,
    ) {
        let xs = x0.floor().max(0.0) as usize;
        let ys = y0.floor().max(0.0) as usize;
        let xe = (x1.ceil().max(0.0) as usize).min(self.w);
        let ye = (y1.ceil().max(0.0) as usize).min(self.h);
        for y in ys..ye {
            for x in xs..xe {
                let (c, cov) = f(x as f32 + 0.5, y as f32 + 0.5);
                if cov > 0.0 {
                    self.blend(x, y, c, cov);
                }
            }
        }
    }

    #[cfg(test)]
    fn alpha_at(&self, x: usize, y: usize) -> u8 {
        self.px[(y * self.w + x) * 4 + 3]
    }
}

#[inline]
fn coverage(sd: f32) -> f32 {
    (0.5 - sd).clamp(0.0, 1.0)
}

fn sd_rrect(px: f32, py: f32, cx: f32, cy: f32, hx: f32, hy: f32, r: f32) -> f32 {
    let r = r.min(hx).min(hy);
    let qx = (px - cx).abs() - hx + r;
    let qy = (py - cy).abs() - hy + r;
    let ox = qx.max(0.0);
    let oy = qy.max(0.0);
    (ox * ox + oy * oy).sqrt() + qx.max(qy).min(0.0) - r
}

fn dist_segment(px: f32, py: f32, ax: f32, ay: f32, bx: f32, by: f32) -> f32 {
    let (dx, dy) = (bx - ax, by - ay);
    let len2 = dx * dx + dy * dy;
    let t = if len2 > 0.0 {
        (((px - ax) * dx + (py - ay) * dy) / len2).clamp(0.0, 1.0)
    } else {
        0.0
    };
    let (qx, qy) = (ax + dx * t - px, ay + dy * t - py);
    (qx * qx + qy * qy).sqrt()
}

fn dist_arc(px: f32, py: f32, cx: f32, cy: f32, r: f32, start: f32, sweep: f32) -> f32 {
    let (dx, dy) = (px - cx, py - cy);
    let rel = (dy.atan2(dx) - start).rem_euclid(TAU);
    if rel <= sweep {
        ((dx * dx + dy * dy).sqrt() - r).abs()
    } else {
        let end = start + sweep;
        let d0 = ((px - cx - r * start.cos()).powi(2) + (py - cy - r * start.sin()).powi(2)).sqrt();
        let d1 = ((px - cx - r * end.cos()).powi(2) + (py - cy - r * end.sin()).powi(2)).sqrt();
        d0.min(d1)
    }
}

/// Canvas + logical-to-pixel transform (`pixel = origin + logical * scale`).
struct Painter {
    c: Canvas,
    s: f32,
    ox: f32,
    oy: f32,
}

impl Painter {
    fn new(w: usize, h: usize, s: f32, ox: f32, oy: f32) -> Self {
        Self {
            c: Canvas::new(w, h),
            s,
            ox,
            oy,
        }
    }

    fn pt(&self, x: f32, y: f32) -> (f32, f32) {
        (self.ox + x * self.s, self.oy + y * self.s)
    }

    /// Pixel-space centre / half-extent / radius of a logical rounded rect.
    fn rr(&self, x0: f32, y0: f32, x1: f32, y1: f32, r: f32) -> (f32, f32, f32, f32, f32) {
        let (cx, cy) = self.pt((x0 + x1) * 0.5, (y0 + y1) * 0.5);
        (
            cx,
            cy,
            (x1 - x0) * 0.5 * self.s,
            (y1 - y0) * 0.5 * self.s,
            r * self.s,
        )
    }

    fn fill_rrect(&mut self, x0: f32, y0: f32, x1: f32, y1: f32, r: f32, c: Rgba) {
        let (cx, cy, hx, hy, rr) = self.rr(x0, y0, x1, y1, r);
        self.c.shade(
            cx - hx - 1.0,
            cy - hy - 1.0,
            cx + hx + 1.0,
            cy + hy + 1.0,
            |px, py| (c, coverage(sd_rrect(px, py, cx, cy, hx, hy, rr))),
        );
    }

    fn fill_rrect_vgrad(
        &mut self,
        x0: f32,
        y0: f32,
        x1: f32,
        y1: f32,
        r: f32,
        top: Rgba,
        bottom: Rgba,
    ) {
        let (cx, cy, hx, hy, rr) = self.rr(x0, y0, x1, y1, r);
        self.c.shade(
            cx - hx - 1.0,
            cy - hy - 1.0,
            cx + hx + 1.0,
            cy + hy + 1.0,
            |px, py| {
                let t = (py - (cy - hy)) / (2.0 * hy).max(1.0);
                (
                    mix(top, bottom, t),
                    coverage(sd_rrect(px, py, cx, cy, hx, hy, rr)),
                )
            },
        );
    }

    /// Border drawn fully inside the shape (`width` logical units).
    fn stroke_rrect_inner(
        &mut self,
        x0: f32,
        y0: f32,
        x1: f32,
        y1: f32,
        r: f32,
        width: f32,
        c: Rgba,
    ) {
        let (cx, cy, hx, hy, rr) = self.rr(x0, y0, x1, y1, r);
        let w = width * self.s;
        self.c.shade(
            cx - hx - 1.0,
            cy - hy - 1.0,
            cx + hx + 1.0,
            cy + hy + 1.0,
            |px, py| {
                let sd = sd_rrect(px, py, cx, cy, hx, hy, rr);
                (c, (coverage(sd) - coverage(sd + w)).max(0.0))
            },
        );
    }

    fn fill_circle(&mut self, x: f32, y: f32, r: f32, c: Rgba) {
        self.fill_rrect(x - r, y - r, x + r, y + r, r, c);
    }

    /// Ring centred on radius `r`.
    fn stroke_circle(&mut self, x: f32, y: f32, r: f32, width: f32, c: Rgba) {
        let (cx, cy) = self.pt(x, y);
        let (rr, hw) = (r * self.s, width * self.s * 0.5);
        let ext = rr + hw + 1.0;
        self.c
            .shade(cx - ext, cy - ext, cx + ext, cy + ext, |px, py| {
                let d = ((px - cx).powi(2) + (py - cy).powi(2)).sqrt();
                (c, coverage((d - rr).abs() - hw))
            });
    }

    /// Round-capped, round-joined polyline (single pass so joints never double-blend).
    fn polyline(&mut self, pts: &[(f32, f32)], width: f32, c: Rgba) {
        if pts.is_empty() {
            return;
        }
        let pp: Vec<(f32, f32)> = pts.iter().map(|&(x, y)| self.pt(x, y)).collect();
        let hw = width * self.s * 0.5;
        let (mut x0, mut y0, mut x1, mut y1) = (f32::MAX, f32::MAX, f32::MIN, f32::MIN);
        for &(x, y) in &pp {
            x0 = x0.min(x);
            y0 = y0.min(y);
            x1 = x1.max(x);
            y1 = y1.max(y);
        }
        let pad = hw + 1.0;
        self.c
            .shade(x0 - pad, y0 - pad, x1 + pad, y1 + pad, |px, py| {
                let mut d = f32::MAX;
                if pp.len() == 1 {
                    d = dist_segment(px, py, pp[0].0, pp[0].1, pp[0].0, pp[0].1);
                }
                for seg in pp.windows(2) {
                    d = d.min(dist_segment(px, py, seg[0].0, seg[0].1, seg[1].0, seg[1].1));
                }
                (c, coverage(d - hw))
            });
    }

    fn arc(&mut self, x: f32, y: f32, r: f32, start: f32, sweep: f32, width: f32, c: Rgba) {
        let (cx, cy) = self.pt(x, y);
        let (rr, hw) = (r * self.s, width * self.s * 0.5);
        let ext = rr + hw + 1.0;
        self.c
            .shade(cx - ext, cy - ext, cx + ext, cy + ext, |px, py| {
                (c, coverage(dist_arc(px, py, cx, cy, rr, start, sweep) - hw))
            });
    }

    /// The surface every popup sits on: soft shadows of (offset, blur, strength), a subtle
    /// vertical gradient, a hairline border and a faint highlight along the top.
    fn card(&mut self, w: f32, h: f32, r: f32, shadows: &[(f32, f32, f32)], sheen: f32) {
        for &(dy, blur, alpha) in shadows {
            self.shadow(0.0, 0.0, w, h, r, dy, blur, alpha);
        }
        self.fill_rrect_vgrad(0.0, 0.0, w, h, r, card_top(), card_bot());
        self.stroke_rrect_inner(0.0, 0.0, w, h, r, 1.0, border());
        self.polyline(&[(r, 1.5), (w - r, 1.5)], 1.0, WHITE.with_alpha(sheen));
    }

    /// Soft drop shadow of a rounded rect, offset `dy` down, fading out over `blur`.
    fn shadow(
        &mut self,
        x0: f32,
        y0: f32,
        x1: f32,
        y1: f32,
        r: f32,
        dy: f32,
        blur: f32,
        alpha: f32,
    ) {
        let (cx, cy, hx, hy, rr) = self.rr(x0, y0 + dy, x1, y1 + dy, r);
        let b = (blur * self.s).max(1.0);
        let (w, h) = (self.c.w as f32, self.c.h as f32);
        self.c.shade(0.0, 0.0, w, h, |px, py| {
            let sd = sd_rrect(px, py, cx, cy, hx, hy, rr);
            let t = (sd / b).clamp(0.0, 1.0);
            let k = 1.0 - t;
            (BLACK.with_alpha(alpha), k * k * k)
        });
    }
}

// ---------- Toast scene description ----------

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum FontKind {
    Title,
    Sub,
    Button,
}

struct TextItem {
    text: String,
    /// Logical card-local rect (left, top, right, bottom).
    rect: (f32, f32, f32, f32),
    font: FontKind,
    color: Rgba,
    flags: DRAW_TEXT_FORMAT,
}

/// Interactive target under the pointer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Hit {
    None,
    Body,
    Clip,
    NotFunny,
    Close,
}

/// Per-frame animation inputs (0..1 hover/press amounts for Clip, NotFunny, Close).
#[derive(Clone, Copy, Debug, Default)]
struct ToastView {
    hover: [f32; 3],
    press: [f32; 3],
    pending_frac: Option<f32>,
    phase: f32,
}

fn in_rect(r: (f32, f32, f32, f32), x: f32, y: f32) -> bool {
    x >= r.0 && x <= r.2 && y >= r.1 && y <= r.3
}

/// Hit-test in logical card-local coordinates.
fn hit_test(actions: bool, x: f32, y: f32) -> Hit {
    if !(x >= 0.0 && x <= CARD_W && y >= 0.0 && y <= CARD_H) {
        return Hit::None;
    }
    if in_rect(CLOSE_HIT, x, y) {
        return Hit::Close;
    }
    if actions {
        if in_rect(CLIP_HIT, x, y) {
            return Hit::Clip;
        }
        if in_rect(NF_HIT, x, y) {
            return Hit::NotFunny;
        }
    }
    Hit::Body
}

/// Whether a target reacts to clicks (gets the hand cursor). Without buttons, the body opens the
/// saved clip or screenshot, or just closes the popup if there is nothing to open.
fn is_interactive(hit: Hit, actions: bool) -> bool {
    match hit {
        Hit::Clip | Hit::NotFunny | Hit::Close => true,
        Hit::Body => !actions,
        Hit::None => false,
    }
}

fn action_for(hit: Hit, actions: bool, id: u64) -> Option<ToastAction> {
    match hit {
        Hit::Clip if actions => Some(ToastAction::Clip(id)),
        Hit::NotFunny if actions => Some(ToastAction::NotFunny(id)),
        Hit::Close => Some(ToastAction::Close(id)),
        Hit::Body if !actions => Some(ToastAction::Open(id)),
        _ => None,
    }
}

fn badge_glyph(p: &mut Painter, t: &ToastState, v: &ToastView, c: Rgba) {
    let (cx, cy) = BADGE_C;
    match t.mode {
        ToastMode::Ask | ToastMode::Pending => {
            // Laugh waveform; gently pulses while the laugh is still going.
            const BARS: [(f32, f32); 5] =
                [(-7.0, 2.4), (-3.5, 4.8), (0.0, 7.0), (3.5, 4.4), (7.0, 2.8)];
            for (i, &(dx, hh)) in BARS.iter().enumerate() {
                let k = if t.mode == ToastMode::Pending && t.laughing {
                    0.72 + 0.28 * (v.phase * 7.0 + i as f32 * 1.4).sin()
                } else {
                    1.0
                };
                let hh = (hh * k).max(1.2);
                p.polyline(&[(cx + dx, cy - hh), (cx + dx, cy + hh)], 1.9, c);
            }
        }
        ToastMode::Saving => {
            p.stroke_circle(cx, cy, 6.5, 2.0, c.with_alpha(0.22));
            p.arc(cx, cy, 6.5, v.phase * TAU * 1.15, 4.2, 2.0, c);
        }
        ToastMode::Saved | ToastMode::ClipAck | ToastMode::ScreenshotAck => {
            p.polyline(
                &[
                    (cx - 5.2, cy + 0.2),
                    (cx - 1.7, cy + 3.7),
                    (cx + 5.3, cy - 3.6),
                ],
                2.0,
                c,
            );
        }
        ToastMode::Failed => {
            p.polyline(&[(cx, cy - 5.6), (cx, cy + 1.2)], 2.2, c);
            p.fill_circle(cx, cy + 5.0, 1.35, c);
        }
        ToastMode::Info => {
            p.fill_circle(cx, cy - 5.2, 1.35, c);
            p.polyline(&[(cx, cy - 1.4), (cx, cy + 5.6)], 2.2, c);
        }
    }
}

/// Clean stroke thumbs-down (24-unit grid, matches theme.rs' minimalist icon style).
fn thumbs_down(p: &mut Painter, cx: f32, cy: f32, size: f32, width: f32, c: Rgba) {
    const OUTLINE: [(f32, f32); 20] = [
        (9.0, 18.12),
        (10.0, 14.0),
        (4.17, 14.0),
        (2.75, 13.4),
        (2.25, 11.44),
        (4.58, 3.44),
        (5.3, 2.4),
        (6.5, 2.0),
        (20.0, 2.0),
        (21.41, 2.59),
        (22.0, 4.0),
        (22.0, 12.0),
        (21.41, 13.41),
        (20.0, 14.0),
        (17.24, 14.0),
        (16.2, 14.3),
        (15.45, 15.11),
        (12.0, 22.0),
        (9.7, 21.1),
        (9.0, 18.12),
    ];
    let k = size / 24.0;
    let map = |&(x, y): &(f32, f32)| (cx + (x - 12.0) * k, cy + (y - 12.0) * k);
    let outline: Vec<(f32, f32)> = OUTLINE.iter().map(map).collect();
    p.polyline(&outline, width, c);
    p.polyline(&[map(&(17.0, 14.0)), map(&(17.0, 2.0))], width, c);
}

fn close_glyph(p: &mut Painter, cx: f32, cy: f32, c: Rgba) {
    let r = 4.3;
    p.polyline(&[(cx - r, cy - r), (cx + r, cy + r)], 1.6, c);
    p.polyline(&[(cx - r, cy + r), (cx + r, cy - r)], 1.6, c);
}

/// Rasterise the full toast scene at `s` (DPI scale). Returns the canvas and text overlay list.
fn paint_toast(t: &ToastState, v: &ToastView, s: f32) -> (Painter, Vec<TextItem>) {
    if matches!(t.mode, ToastMode::ClipAck | ToastMode::ScreenshotAck) {
        let (width, height) = card_size(t);
        let win_w = width + 2.0 * MX;
        let win_h = height + MT + MB;
        let w = (win_w * s).ceil() as usize;
        let h = (win_h * s).ceil() as usize;
        let mut p = Painter::new(w, h, s, (MX * s).round(), (MT * s).round());
        let mut texts = Vec::new();

        p.card(
            width,
            height,
            MINI_RADIUS,
            &[(5.0, 14.0, 0.30), (1.0, 4.0, 0.36)],
            0.045,
        );

        let accent = mode_accent(t.mode);
        let (bx, by) = (20., height * 0.5);
        p.fill_circle(bx, by, 10.5, accent.with_alpha(0.14));
        p.stroke_circle(bx, by, 10.0, 1.0, accent.with_alpha(0.32));
        p.polyline(
            &[
                (bx - 3.8, by + 0.2),
                (bx - 1.1, by + 2.8),
                (bx + 4.0, by - 2.6),
            ],
            1.8,
            accent,
        );

        texts.push(TextItem {
            text: t.title.clone(),
            rect: (bx + 17., by - 15., width - 10., by + 15.),
            font: FontKind::Button,
            color: ink1(),
            flags: DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
        });
        return (p, texts);
    }

    let w = (WIN_W * s).ceil() as usize;
    let h = (WIN_H * s).ceil() as usize;
    let mut p = Painter::new(w, h, s, (MX * s).round(), (MT * s).round());
    let mut texts = Vec::new();

    p.card(
        CARD_W,
        CARD_H,
        RADIUS,
        &[(7.0, 20.0, 0.34), (1.5, 5.0, 0.40)],
        0.045,
    );

    // Status badge
    let accent = mode_accent(t.mode);
    let (bx, by) = BADGE_C;
    p.fill_circle(bx, by, BADGE_R, accent.with_alpha(0.13));
    p.stroke_circle(bx, by, BADGE_R - 0.5, 1.0, accent.with_alpha(0.30));
    badge_glyph(&mut p, t, v, accent);

    // Text
    let actions = has_actions(t.mode);
    let text_r = if actions {
        TEXT_R_ACTIONS
    } else {
        TEXT_R_PLAIN
    };
    let bar = v.pending_frac.filter(|_| t.mode == ToastMode::Pending);
    let (title_y, sub_y) = if bar.is_some() {
        ((11.0, 32.0), (32.0, 51.0))
    } else {
        ((16.0, 37.0), (37.0, 57.0))
    };
    let line = DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX;
    texts.push(TextItem {
        text: t.title.clone(),
        rect: (TEXT_L, title_y.0, text_r, title_y.1),
        font: FontKind::Title,
        color: ink1(),
        flags: line,
    });
    texts.push(TextItem {
        text: t.subtitle.clone(),
        rect: (TEXT_L, sub_y.0, text_r, sub_y.1),
        font: FontKind::Sub,
        color: ink2(),
        flags: line,
    });

    // Auto-save countdown bar
    if let Some(frac) = bar {
        let (y0, y1) = (57.0, 60.0);
        p.fill_rrect(TEXT_L, y0, text_r, y1, 1.5, track());
        let fw = (text_r - TEXT_L) * frac.clamp(0.0, 1.0);
        if fw > 0.25 {
            p.fill_rrect(TEXT_L, y0, TEXT_L + fw.max(3.0), y1, 1.5, WARN);
        }
    }

    if actions {
        // Primary pill: warm peach with dark label
        let fill = mix(mix(acc(), acc2(), v.hover[0]), acc_press(), v.press[0]);
        let (l, tp, r, b) = CLIP_R;
        p.fill_rrect(l, tp, r, b, (b - tp) * 0.5, fill);
        p.polyline(
            &[(l + 14.0, tp + 1.2), (r - 14.0, tp + 1.2)],
            1.0,
            WHITE.with_alpha(0.16 + 0.08 * v.hover[0]),
        );
        texts.push(TextItem {
            text: "Clip".to_string(),
            rect: (l, tp, r, b - 0.5),
            font: FontKind::Button,
            color: ACC_TEXT,
            flags: DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
        });

        // Not funny: dark circular button with stroke thumbs-down
        let (nx, ny) = NF_C;
        let bg = mix(mix(raise(), hover(), v.hover[1]), press(), v.press[1]);
        let border = mix(line2(), line_hover(), v.hover[1]);
        p.fill_circle(nx, ny, NF_RAD, bg);
        p.stroke_circle(nx, ny, NF_RAD - 0.5, 1.0, border);
        thumbs_down(
            &mut p,
            nx,
            ny + 0.5,
            16.5,
            1.45,
            mix(ink2(), ink1(), v.hover[1]),
        );
    }

    // Close ×
    let (cx, cy) = CLOSE_C;
    let ch = v.hover[2].max(v.press[2]);
    if ch > 0.0 {
        let bg = mix(hover(), press(), v.press[2]);
        p.fill_circle(cx, cy, CLOSE_RAD, bg.with_alpha(ch));
    }
    close_glyph(&mut p, cx, cy, mix(ink3(), ink1(), ch));

    (p, texts)
}

// ---------- Native plumbing ----------

pub fn toast_size_scale(size: &str) -> f32 {
    match size {
        "small" => 0.82,
        "large" => 1.22,
        "xlarge" => 1.46,
        _ => 1.0,
    }
}

#[derive(Clone)]
struct OverlaySnapshot {
    toast: Option<ToastState>,
    monitor: usize,
    position: String,
    size: String,
}

static OVERLAY_DATA: once_cell::sync::Lazy<Mutex<OverlaySnapshot>> =
    once_cell::sync::Lazy::new(|| {
        Mutex::new(OverlaySnapshot {
            toast: None,
            monitor: 1,
            position: "bottom-center".to_string(),
            size: "medium".to_string(),
        })
    });

static ACTION_TX: once_cell::sync::Lazy<Mutex<Option<Sender<ToastAction>>>> =
    once_cell::sync::Lazy::new(|| Mutex::new(None));

static REGISTER_ONCE: Once = Once::new();
static REGISTER_BADGE_ONCE: Once = Once::new();

struct Fonts {
    scale: f32,
    title: HFONT,
    sub: HFONT,
    button: HFONT,
}

impl Fonts {
    unsafe fn new(scale: f32) -> Self {
        let px = |v: f32| -((v * scale).round() as i32);
        Self {
            scale,
            title: make_font(px(15.5), FW_SEMIBOLD.0 as i32),
            sub: make_font(px(13.0), FW_NORMAL.0 as i32),
            button: make_font(px(13.5), FW_BOLD.0 as i32),
        }
    }
}

impl Drop for Fonts {
    fn drop(&mut self) {
        unsafe {
            let _ = DeleteObject(self.title.into());
            let _ = DeleteObject(self.sub.into());
            let _ = DeleteObject(self.button.into());
        }
    }
}

/// Toast-thread-only interaction + animation state.
struct ToastUi {
    toast: Option<ToastState>,
    synced_at: Instant,
    shown_at: Instant,
    pos: (i32, i32),
    scale: f32,
    mouse: Option<(i32, i32)>,
    tracking: bool,
    hover: Hit,
    pressed: Hit,
    pressed_id: u64,
    anim_hover: [f32; 3],
    anim_press: [f32; 3],
    last_frame: Instant,
    timer_on: bool,
    fonts: Option<Fonts>,
}

impl ToastUi {
    fn new() -> Self {
        let now = Instant::now();
        Self {
            toast: None,
            synced_at: now,
            shown_at: now,
            pos: (0, 0),
            scale: 1.0,
            mouse: None,
            tracking: false,
            hover: Hit::None,
            pressed: Hit::None,
            pressed_id: 0,
            anim_hover: [0.0; 3],
            anim_press: [0.0; 3],
            last_frame: now,
            timer_on: false,
            fonts: None,
        }
    }

    fn actions(&self) -> bool {
        self.toast
            .as_ref()
            .map(|t| has_actions(t.mode))
            .unwrap_or(false)
    }

    fn hit_at(&self, x: i32, y: i32) -> Hit {
        let Some(t) = self.toast.as_ref() else {
            return Hit::None;
        };
        let lx = (x as f32 - (MX * self.scale).round()) / self.scale;
        let ly = (y as f32 - (MT * self.scale).round()) / self.scale;
        if matches!(t.mode, ToastMode::ClipAck | ToastMode::ScreenshotAck) {
            let (width, height) = card_size(t);
            return if lx >= 0.0 && lx <= width && ly >= 0.0 && ly <= height {
                Hit::Body
            } else {
                Hit::None
            };
        }
        hit_test(self.actions(), lx, ly)
    }

    fn targets(&self) -> ([f32; 3], [f32; 3]) {
        let actions = self.actions();
        let idx = |h: Hit| match h {
            Hit::Clip => Some(0),
            Hit::NotFunny => Some(1),
            Hit::Close => Some(2),
            _ => None,
        };
        let mut hv = [0.0; 3];
        let mut pr = [0.0; 3];
        if let Some(i) = idx(self.hover) {
            hv[i] = 1.0;
            if self.pressed == self.hover {
                pr[i] = 1.0;
            }
        } else if self.hover == Hit::Body
            && !actions
            && self.toast.as_ref().is_some_and(|t| t.entry_id.is_none())
        {
            // Whole toast dismisses: hint at it by lighting the close button.
            hv[2] = 0.6;
            if self.pressed == Hit::Body {
                pr[2] = 1.0;
            }
        }
        (hv, pr)
    }

    fn fade(&self) -> f32 {
        (self.shown_at.elapsed().as_secs_f32() / 0.16).min(1.0)
    }

    fn needs_animation(&self) -> bool {
        let Some(t) = &self.toast else {
            return false;
        };
        let (hv, pr) = self.targets();
        let settled = (0..3).all(|i| {
            (self.anim_hover[i] - hv[i]).abs() < 0.001 && (self.anim_press[i] - pr[i]).abs() < 0.001
        });
        !settled || self.fade() < 1.0 || matches!(t.mode, ToastMode::Pending | ToastMode::Saving)
    }

    fn step_animation(&mut self) {
        let now = Instant::now();
        let dt = now
            .duration_since(self.last_frame)
            .as_secs_f32()
            .clamp(0.0, 0.05);
        self.last_frame = now;
        let (hv, pr) = self.targets();
        let approach = |cur: &mut f32, target: f32, secs: f32| {
            let step = dt / secs;
            if (*cur - target).abs() <= step {
                *cur = target;
            } else if *cur < target {
                *cur += step;
            } else {
                *cur -= step;
            }
        };
        for i in 0..3 {
            approach(&mut self.anim_hover[i], hv[i], 0.12);
            approach(&mut self.anim_press[i], pr[i], 0.07);
        }
    }

    fn view(&self) -> ToastView {
        let ease = |x: f32| x * x * (3.0 - 2.0 * x);
        let mut v = ToastView {
            hover: self.anim_hover.map(ease),
            press: self.anim_press.map(ease),
            pending_frac: None,
            phase: self.shown_at.elapsed().as_secs_f32(),
        };
        if let Some(t) = &self.toast {
            if t.mode == ToastMode::Pending && t.total_secs > 0.0 {
                // Extrapolate between controller ticks for a perfectly smooth countdown.
                let rem = if t.laughing {
                    t.remaining_secs
                } else {
                    (t.remaining_secs - self.synced_at.elapsed().as_secs_f64()).max(0.0)
                };
                v.pending_frac = Some((rem / t.total_secs).clamp(0.0, 1.0) as f32);
            }
        }
        v
    }

    fn reset_pointer(&mut self) {
        self.hover = Hit::None;
        self.pressed = Hit::None;
        self.anim_hover = [0.0; 3];
        self.anim_press = [0.0; 3];
    }
}

thread_local! {
    static UI: RefCell<ToastUi> = RefCell::new(ToastUi::new());
}

pub struct ToastOverlay {
    hwnd: Mutex<Option<isize>>,
}

impl ToastOverlay {
    pub fn start(action_tx: Sender<ToastAction>) -> std::sync::Arc<Self> {
        *ACTION_TX.lock() = Some(action_tx);
        let overlay = std::sync::Arc::new(Self {
            hwnd: Mutex::new(None),
        });
        let ov_clone = std::sync::Arc::clone(&overlay);

        std::thread::Builder::new()
            .name("toast-overlay".to_string())
            .spawn(move || unsafe {
                // Physical-pixel coordinates + crisp (non-bitmap-stretched) rendering on every monitor.
                enable_per_monitor_dpi();
                let hinst = GetModuleHandleW(None).unwrap_or_default();
                let cls_name = to_wide("ClipItToastOverlay");
                REGISTER_ONCE.call_once(|| {
                    let wc = WNDCLASSW {
                        lpfnWndProc: Some(toast_wnd_proc),
                        hInstance: hinst.into(),
                        hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
                        lpszClassName: PCWSTR(cls_name.as_ptr()),
                        ..Default::default()
                    };
                    let _ = RegisterClassW(&wc);
                });

                let title = to_wide("Clip it! Toast");
                let hwnd = CreateWindowExW(
                    WS_EX_TOPMOST | WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW | WS_EX_LAYERED,
                    PCWSTR(cls_name.as_ptr()),
                    PCWSTR(title.as_ptr()),
                    WS_POPUP,
                    0,
                    0,
                    WIN_W as i32,
                    WIN_H as i32,
                    None,
                    None,
                    Some(hinst.into()),
                    None,
                );
                let Ok(hwnd) = hwnd else {
                    log::warn!("Failed to create Win32 toast window");
                    return;
                };
                // Hide the toast overlay from screen capture (DXGI) so popups never appear in recorded clips.
                let _ = SetWindowDisplayAffinity(hwnd, WDA_EXCLUDEFROMCAPTURE);
                *ov_clone.hwnd.lock() = Some(hwnd.0 as isize);

                let mut msg = MSG::default();
                while GetMessageW(&mut msg, None, 0, 0).as_bool() {
                    let _ = TranslateMessage(&msg);
                    DispatchMessageW(&msg);
                }
                UI.with(|u| u.borrow_mut().fonts = None);
            })
            .ok();

        overlay
    }

    pub fn sync(&self, toast: Option<ToastState>, monitor: usize, position: &str, size: &str) {
        {
            let mut data = OVERLAY_DATA.lock();
            data.toast = toast;
            data.monitor = monitor;
            data.position = position.to_string();
            data.size = size.to_string();
        }
        if let Some(raw) = *self.hwnd.lock() {
            unsafe {
                let _ = PostMessageW(
                    Some(HWND(raw as *mut _)),
                    WM_TOAST_SYNC,
                    WPARAM(0),
                    LPARAM(0),
                );
            }
        }
    }

    pub fn stop(&self) {
        if let Some(raw) = self.hwnd.lock().take() {
            unsafe {
                let _ = PostMessageW(
                    Some(HWND(raw as *mut _)),
                    WM_TOAST_QUIT,
                    WPARAM(0),
                    LPARAM(0),
                );
            }
        }
    }
}

unsafe fn enable_per_monitor_dpi() {
    let _ = SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
}

unsafe fn monitor_scale(mon: &MonitorRect) -> f32 {
    let pt = POINT {
        x: (mon.left + mon.right) / 2,
        y: (mon.top + mon.bottom) / 2,
    };
    let hm = MonitorFromPoint(pt, MONITOR_DEFAULTTONEAREST);
    let (mut dx, mut dy) = (96u32, 96u32);
    if GetDpiForMonitor(hm, MDT_EFFECTIVE_DPI, &mut dx, &mut dy).is_ok() && dx > 0 {
        (dx as f32 / 96.0).clamp(1.0, 4.0)
    } else {
        1.0
    }
}

/// Top-left of a `w`×`h` card on `mon` for the configured anchor.
fn toast_xy(mon: &MonitorRect, position: &str, w: i32, h: i32, gap: i32) -> (i32, i32) {
    let (av, ah) = split_position(position);
    let x = match ah {
        "left" => mon.work_left + gap,
        "right" => mon.work_right - gap - w,
        _ => (mon.work_left + mon.work_right - w) / 2,
    };
    let y = match av {
        "top" => mon.work_top + gap,
        "middle" => (mon.work_top + mon.work_bottom - h) / 2,
        _ => mon.work_bottom - gap - h,
    };
    (x, y)
}

unsafe fn make_font(height: i32, weight: i32) -> HFONT {
    let face = to_wide("Segoe UI");
    CreateFontW(
        height,
        0,
        0,
        0,
        weight,
        0,
        0,
        0,
        FONT_CHARSET(1), // DEFAULT_CHARSET
        FONT_OUTPUT_PRECISION(0),
        FONT_CLIP_PRECISION(0),
        FONT_QUALITY(5), // CLEARTYPE_QUALITY
        0,
        PCWSTR(face.as_ptr()),
    )
}

/// Copy the canvas into a DIB, lay ClearType text on top (text only ever lands on opaque card
/// pixels, so GDI's alpha-clobbering is undone by restoring the canvas alpha), then push the
/// premultiplied surface with `UpdateLayeredWindow`.
unsafe fn present<F: Fn(FontKind) -> HFONT>(
    hwnd: HWND,
    p: &Painter,
    texts: &[TextItem],
    font: F,
    pos: (i32, i32),
    alpha: u8,
) {
    let (w, h) = (p.c.w as i32, p.c.h as i32);
    if w <= 0 || h <= 0 {
        return;
    }
    let screen = GetDC(None);
    let mem = CreateCompatibleDC(Some(screen));
    let bmi = BITMAPINFO {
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
    let mut bits: *mut core::ffi::c_void = std::ptr::null_mut();
    let Ok(bmp) = CreateDIBSection(Some(mem), &bmi, DIB_RGB_COLORS, &mut bits, None, 0) else {
        let _ = DeleteDC(mem);
        ReleaseDC(None, screen);
        return;
    };
    if bits.is_null() {
        let _ = DeleteObject(bmp.into());
        let _ = DeleteDC(mem);
        ReleaseDC(None, screen);
        return;
    }
    let old_bmp = SelectObject(mem, bmp.into());
    let len = (w * h * 4) as usize;
    let dst = std::slice::from_raw_parts_mut(bits as *mut u8, len);
    dst.copy_from_slice(&p.c.px[..len]);

    if !texts.is_empty() {
        SetBkMode(mem, TRANSPARENT);
        let old_font = SelectObject(mem, font(texts[0].font).into());
        for t in texts {
            if t.text.is_empty() {
                continue;
            }
            SelectObject(mem, font(t.font).into());
            SetTextColor(mem, t.color.colorref());
            let mut r = RECT {
                left: (p.ox + t.rect.0 * p.s).round() as i32,
                top: (p.oy + t.rect.1 * p.s).round() as i32,
                right: (p.ox + t.rect.2 * p.s).round() as i32,
                bottom: (p.oy + t.rect.3 * p.s).round() as i32,
            };
            let mut wide = to_wide(&t.text);
            let n = wide.len().saturating_sub(1);
            DrawTextW(mem, &mut wide[..n], &mut r, t.flags);
        }
        SelectObject(mem, old_font);
        let _ = GdiFlush();
        let dst = std::slice::from_raw_parts_mut(bits as *mut u8, len);
        for i in (3..len).step_by(4) {
            dst[i] = p.c.px[i];
        }
    }

    let blend = BLENDFUNCTION {
        BlendOp: 0, // AC_SRC_OVER
        BlendFlags: 0,
        SourceConstantAlpha: alpha,
        AlphaFormat: 1, // AC_SRC_ALPHA
    };
    let pt_dst = POINT { x: pos.0, y: pos.1 };
    let size = SIZE { cx: w, cy: h };
    let pt_src = POINT { x: 0, y: 0 };
    let _ = UpdateLayeredWindow(
        hwnd,
        Some(screen),
        Some(&pt_dst as *const _),
        Some(&size as *const _),
        Some(mem),
        Some(&pt_src as *const _),
        COLORREF(0),
        Some(&blend as *const _),
        ULW_ALPHA,
    );

    SelectObject(mem, old_bmp);
    let _ = DeleteObject(bmp.into());
    let _ = DeleteDC(mem);
    ReleaseDC(None, screen);
}

/// Advance animations, redraw the toast and keep the frame timer running only while needed.
unsafe fn refresh(hwnd: HWND) {
    let frame = UI.with(|u| {
        let mut u = u.borrow_mut();
        let t = u.toast.clone()?;
        if !u.timer_on {
            u.last_frame = Instant::now() - Duration::from_millis(ANIM_FRAME_MS as u64);
        }
        u.step_animation();
        let scale = u.scale;
        if u.fonts.as_ref().map(|f| f.scale != scale).unwrap_or(true) {
            u.fonts = Some(Fonts::new(scale));
        }
        let f = u.fonts.as_ref()?;
        let handles = (f.title, f.sub, f.button);
        let view = u.view();
        let alpha = (255.0 * u.fade()).round() as u8;
        let (painter, texts) = paint_toast(&t, &view, scale);
        let want_timer = u.needs_animation();
        Some((
            painter, texts, handles, u.pos, alpha, want_timer, u.timer_on,
        ))
    });
    let Some((painter, texts, (title, sub, button), pos, alpha, want_timer, timer_on)) = frame
    else {
        return;
    };
    present(
        hwnd,
        &painter,
        &texts,
        |k| match k {
            FontKind::Title => title,
            FontKind::Sub => sub,
            FontKind::Button => button,
        },
        pos,
        alpha,
    );
    if want_timer && !timer_on {
        SetTimer(Some(hwnd), ANIM_TIMER_ID, ANIM_FRAME_MS, None);
        UI.with(|u| u.borrow_mut().timer_on = true);
    } else if !want_timer && timer_on {
        let _ = KillTimer(Some(hwnd), ANIM_TIMER_ID);
        UI.with(|u| u.borrow_mut().timer_on = false);
    }
}

fn lparam_point(lparam: LPARAM) -> (i32, i32) {
    (
        (lparam.0 & 0xFFFF) as i16 as i32,
        ((lparam.0 >> 16) & 0xFFFF) as i16 as i32,
    )
}

unsafe fn on_sync(hwnd: HWND) {
    let snap = OVERLAY_DATA.lock().clone();
    let Some(t) = snap.toast else {
        let timer_was_on = UI.with(|u| {
            let mut u = u.borrow_mut();
            u.toast = None;
            u.reset_pointer();
            u.mouse = None;
            u.tracking = false;
            std::mem::replace(&mut u.timer_on, false)
        });
        if timer_was_on {
            let _ = KillTimer(Some(hwnd), ANIM_TIMER_ID);
        }
        if GetCapture() == hwnd {
            let _ = ReleaseCapture();
        }
        let _ = ShowWindow(hwnd, SW_HIDE);
        return;
    };

    let mons = enumerate_monitors();
    if mons.is_empty() {
        return;
    }
    let idx = snap.monitor.saturating_sub(1).min(mons.len() - 1);
    let mon = &mons[idx];
    let s = monitor_scale(mon) * toast_size_scale(&snap.size);
    let (card_w, card_h) = card_size(&t);
    let (cx, cy) = toast_xy(
        mon,
        &snap.position,
        (card_w * s).round() as i32,
        (card_h * s).round() as i32,
        (EDGE_GAP * s).round() as i32,
    );
    let pos = (cx - (MX * s).round() as i32, cy - (MT * s).round() as i32);

    let (newly_shown, want_hand) = UI.with(|u| {
        let mut u = u.borrow_mut();
        let newly = u.toast.is_none();
        if newly {
            u.shown_at = Instant::now();
            u.reset_pointer();
        } else if u.toast.as_ref().map(|o| o.id) != Some(t.id) {
            u.pressed = Hit::None;
        }
        u.toast = Some(t);
        u.synced_at = Instant::now();
        u.pos = pos;
        u.scale = s;
        // Mode may have changed under a stationary pointer (e.g. Ask -> Saving): re-evaluate.
        let hand = u.mouse.map(|(x, y)| {
            let h = u.hit_at(x, y);
            u.hover = h;
            is_interactive(h, u.actions())
        });
        (newly, hand)
    });

    refresh(hwnd);
    if newly_shown {
        let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
    }
    let _ = SetWindowPos(
        hwnd,
        Some(HWND_TOPMOST),
        0,
        0,
        0,
        0,
        SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
    );
    if let Some(hand) = want_hand {
        set_cursor(hand);
    }
}

unsafe fn set_cursor(hand: bool) {
    let id = if hand { IDC_HAND } else { IDC_ARROW };
    if let Ok(c) = LoadCursorW(None, id) {
        SetCursor(Some(c));
    }
}

unsafe extern "system" fn toast_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_TOAST_SYNC => {
            on_sync(hwnd);
            LRESULT(0)
        }
        WM_TOAST_QUIT => {
            let _ = KillTimer(Some(hwnd), ANIM_TIMER_ID);
            let _ = DestroyWindow(hwnd);
            PostQuitMessage(0);
            LRESULT(0)
        }
        WM_TIMER if wparam.0 == ANIM_TIMER_ID => {
            refresh(hwnd);
            LRESULT(0)
        }
        // Whole surface is client area: no caption/border drag behaviour, clicks always land.
        WM_NCHITTEST => LRESULT(HT_CLIENT),
        // Process the click but never activate: the game / foreground app keeps focus.
        WM_MOUSEACTIVATE => LRESULT(MA_NO_ACTIVATE),
        WM_SETCURSOR => {
            if (lparam.0 & 0xFFFF) as isize == HT_CLIENT {
                let mut pt = POINT::default();
                let hand =
                    if GetCursorPos(&mut pt).is_ok() && ScreenToClient(hwnd, &mut pt).as_bool() {
                        UI.with(|u| {
                            let u = u.borrow();
                            is_interactive(u.hit_at(pt.x, pt.y), u.actions())
                        })
                    } else {
                        false
                    };
                set_cursor(hand);
                return LRESULT(1);
            }
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }
        WM_MOUSEMOVE => {
            let (x, y) = lparam_point(lparam);
            let (need_track, changed) = UI.with(|u| {
                let mut u = u.borrow_mut();
                u.mouse = Some((x, y));
                let hit = u.hit_at(x, y);
                let changed = std::mem::replace(&mut u.hover, hit) != hit;
                (!std::mem::replace(&mut u.tracking, true), changed)
            });
            if need_track {
                let mut tme = TRACKMOUSEEVENT {
                    cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32,
                    dwFlags: TME_LEAVE,
                    hwndTrack: hwnd,
                    dwHoverTime: 0,
                };
                if TrackMouseEvent(&mut tme).is_err() {
                    UI.with(|u| u.borrow_mut().tracking = false);
                }
            }
            if changed {
                refresh(hwnd);
            }
            LRESULT(0)
        }
        WM_MOUSELEAVE => {
            UI.with(|u| {
                let mut u = u.borrow_mut();
                u.tracking = false;
                u.mouse = None;
                u.hover = Hit::None;
            });
            refresh(hwnd);
            LRESULT(0)
        }
        WM_LBUTTONDOWN => {
            let (x, y) = lparam_point(lparam);
            let capture = UI.with(|u| {
                let mut u = u.borrow_mut();
                let hit = u.hit_at(x, y);
                u.hover = hit;
                if is_interactive(hit, u.actions()) {
                    u.pressed = hit;
                    u.pressed_id = u.toast.as_ref().map(|t| t.id).unwrap_or(0);
                    true
                } else {
                    u.pressed = Hit::None;
                    false
                }
            });
            if capture {
                SetCapture(hwnd);
            }
            refresh(hwnd);
            LRESULT(0)
        }
        WM_LBUTTONUP => {
            let (x, y) = lparam_point(lparam);
            let action = UI.with(|u| {
                let mut u = u.borrow_mut();
                let pressed = std::mem::replace(&mut u.pressed, Hit::None);
                let hit = u.hit_at(x, y);
                u.hover = hit;
                let t = u.toast.as_ref()?;
                if pressed != Hit::None && pressed == hit && t.id == u.pressed_id {
                    action_for(hit, has_actions(t.mode), t.id)
                } else {
                    None
                }
            });
            if GetCapture() == hwnd {
                let _ = ReleaseCapture();
            }
            if let Some(a) = action {
                if let Some(tx) = ACTION_TX.lock().as_ref() {
                    let _ = tx.send(a);
                }
            }
            refresh(hwnd);
            LRESULT(0)
        }
        WM_CAPTURECHANGED => {
            UI.with(|u| u.borrow_mut().pressed = Hit::None);
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

// ---------- Display badges ----------

const BADGE_W: f32 = 184.0;
const BADGE_H: f32 = 184.0;
const BADGE_M: f32 = 18.0;

fn paint_display_badge(mon: &MonitorRect, s: f32) -> (Painter, Vec<TextItem>) {
    let w = ((BADGE_W + 2.0 * BADGE_M) * s).ceil() as usize;
    let h = ((BADGE_H + 2.0 * BADGE_M) * s).ceil() as usize;
    let o = (BADGE_M * s).round();
    let mut p = Painter::new(w, h, s, o, o);
    let r = 30.0;
    p.card(BADGE_W, BADGE_H, r, &[(6.0, 16.0, 0.38)], 0.05);

    let mut texts = vec![TextItem {
        text: mon.index.to_string(),
        rect: (0.0, 14.0, BADGE_W, 132.0),
        font: FontKind::Title,
        color: ink1(),
        flags: DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
    }];
    if mon.primary {
        // Peach-tinted "Main display" pill
        let (l, tp, rr, b) = (40.0, 136.0, BADGE_W - 40.0, 162.0);
        p.fill_rrect(l, tp, rr, b, 13.0, acc().with_alpha(0.13));
        p.stroke_rrect_inner(l, tp, rr, b, 13.0, 1.0, acc().with_alpha(0.32));
        texts.push(TextItem {
            text: "Main display".to_string(),
            rect: (l, tp, rr, b - 0.5),
            font: FontKind::Sub,
            color: acc(),
            flags: DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
        });
    } else {
        texts.push(TextItem {
            text: "Display".to_string(),
            rect: (0.0, 136.0, BADGE_W, 162.0),
            font: FontKind::Sub,
            color: ink2(),
            flags: DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
        });
    }
    (p, texts)
}

/// Show big monitor-number overlays ("1", "2", ...) for 2.2 seconds on every display.
pub fn show_display_badges() {
    std::thread::spawn(|| unsafe {
        enable_per_monitor_dpi();
        let hinst = GetModuleHandleW(None).unwrap_or_default();
        let cls = to_wide("ClipItDisplayBadge");
        REGISTER_BADGE_ONCE.call_once(|| {
            let wc = WNDCLASSW {
                lpfnWndProc: Some(badge_wnd_proc),
                hInstance: hinst.into(),
                hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
                lpszClassName: PCWSTR(cls.as_ptr()),
                ..Default::default()
            };
            let _ = RegisterClassW(&wc);
        });

        let title = to_wide("Clip it! Display");
        let mut wins = Vec::new();
        for mon in enumerate_monitors() {
            let s = monitor_scale(&mon);
            let (p, texts) = paint_display_badge(&mon, s);
            let (w, h) = (p.c.w as i32, p.c.h as i32);
            let x = (mon.left + mon.right - w) / 2;
            let y = (mon.top + mon.bottom - h) / 2;
            let Ok(hwnd) = CreateWindowExW(
                WS_EX_TOPMOST
                    | WS_EX_NOACTIVATE
                    | WS_EX_TOOLWINDOW
                    | WS_EX_LAYERED
                    | WS_EX_TRANSPARENT,
                PCWSTR(cls.as_ptr()),
                PCWSTR(title.as_ptr()),
                WS_POPUP,
                x,
                y,
                w,
                h,
                None,
                None,
                Some(hinst.into()),
                None,
            ) else {
                continue;
            };
            let num = make_font(-((96.0 * s).round() as i32), FW_BOLD.0 as i32);
            let sub = make_font(-((13.5 * s).round() as i32), FW_SEMIBOLD.0 as i32);
            present(
                hwnd,
                &p,
                &texts,
                |k| if k == FontKind::Title { num } else { sub },
                (x, y),
                0,
            );
            let _ = DeleteObject(num.into());
            let _ = DeleteObject(sub.into());
            let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
            wins.push(hwnd);
        }
        if wins.is_empty() {
            return;
        }

        let total = 2200.0f32;
        let start = Instant::now();
        let mut msg = MSG::default();
        loop {
            let ms = start.elapsed().as_secs_f32() * 1000.0;
            if ms >= total {
                break;
            }
            let a = (ms / 150.0)
                .min(1.0)
                .min(((total - ms) / 260.0).clamp(0.0, 1.0));
            let blend = BLENDFUNCTION {
                BlendOp: 0,
                BlendFlags: 0,
                SourceConstantAlpha: (235.0 * a).round() as u8,
                AlphaFormat: 1,
            };
            for &hwnd in &wins {
                let _ = UpdateLayeredWindow(
                    hwnd,
                    None,
                    None,
                    None,
                    None,
                    None,
                    COLORREF(0),
                    Some(&blend as *const _),
                    ULW_ALPHA,
                );
            }
            while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
            std::thread::sleep(Duration::from_millis(16));
        }
        for hwnd in wins {
            let _ = DestroyWindow(hwnd);
        }
    });
}

unsafe extern "system" fn badge_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_NCHITTEST => LRESULT(HT_TRANSPARENT),
        WM_MOUSEACTIVATE => LRESULT(MA_NO_ACTIVATE),
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn toast(mode: ToastMode) -> ToastState {
        ToastState {
            entry_id: None,
            id: 7,
            mode,
            title: "Laughter detected".into(),
            subtitle: "Mic · Press F8".into(),
            source: "Mic".into(),
            sound: "laughter".into(),
            total_secs: 3.0,
            remaining_secs: 1.5,
            laughing: true,
            level: 0.5,
            is_test: true,
            quiet: false,
            expires_at: None,
        }
    }

    #[test]
    fn hit_test_maps_buttons() {
        let (cx, cy) = CLOSE_C;
        assert_eq!(hit_test(true, cx, cy), Hit::Close);
        assert_eq!(hit_test(false, cx, cy), Hit::Close);
        let (nx, ny) = NF_C;
        assert_eq!(hit_test(true, nx, ny), Hit::NotFunny);
        assert_eq!(hit_test(false, nx, ny), Hit::Body);
        let clip = ((CLIP_R.0 + CLIP_R.2) / 2.0, (CLIP_R.1 + CLIP_R.3) / 2.0);
        assert_eq!(hit_test(true, clip.0, clip.1), Hit::Clip);
        assert_eq!(hit_test(true, 120.0, 38.0), Hit::Body);
        assert_eq!(hit_test(true, -2.0, 38.0), Hit::None);
        assert_eq!(hit_test(true, 100.0, CARD_H + 3.0), Hit::None);
    }

    #[test]
    fn hit_boxes_cover_visuals_without_overlap() {
        assert!(CLIP_HIT.0 <= CLIP_R.0 && CLIP_HIT.2 >= CLIP_R.2);
        assert!(NF_HIT.0 <= NF_C.0 - NF_RAD && NF_HIT.2 >= NF_C.0 + NF_RAD);
        assert!(CLOSE_HIT.0 <= CLOSE_C.0 - CLOSE_RAD && CLOSE_HIT.2 >= CLOSE_C.0 + CLOSE_RAD);
        assert!(CLIP_HIT.2 <= NF_HIT.0 && NF_HIT.2 <= CLOSE_HIT.0);
        assert!(TEXT_R_ACTIONS < CLIP_HIT.0 && TEXT_R_PLAIN < CLOSE_HIT.0);
    }

    #[test]
    fn actions_and_cursor_rules() {
        assert_eq!(action_for(Hit::Clip, true, 3), Some(ToastAction::Clip(3)));
        assert_eq!(
            action_for(Hit::NotFunny, true, 3),
            Some(ToastAction::NotFunny(3))
        );
        assert_eq!(action_for(Hit::Close, true, 3), Some(ToastAction::Close(3)));
        assert_eq!(action_for(Hit::Body, true, 3), None);
        assert_eq!(action_for(Hit::Body, false, 3), Some(ToastAction::Open(3)));
        assert_eq!(action_for(Hit::Clip, false, 3), None);
        assert_eq!(action_for(Hit::None, false, 3), None);
        assert!(is_interactive(Hit::Clip, true));
        assert!(!is_interactive(Hit::Body, true));
        assert!(is_interactive(Hit::Body, false));
        assert!(!is_interactive(Hit::None, false));
    }

    #[test]
    fn rounded_rect_is_antialiased() {
        let mut p = Painter::new(40, 40, 1.0, 0.0, 0.0);
        p.fill_rrect(0.0, 0.0, 40.0, 40.0, 12.0, WHITE);
        assert_eq!(p.c.alpha_at(20, 20), 255);
        assert_eq!(p.c.alpha_at(0, 0), 0);
        // Somewhere along the corner arc there must be partial coverage (no hard pixel steps).
        let partial = (0..12).any(|i| {
            let a = p.c.alpha_at(i, 12 - i.min(12));
            a > 0 && a < 255
        }) || (0..12).any(|i| {
            let a = p.c.alpha_at(i, 3);
            a > 0 && a < 255
        });
        assert!(partial);
    }

    #[test]
    fn premultiplied_invariant_holds() {
        let mut p = Painter::new(30, 30, 1.0, 0.0, 0.0);
        p.fill_circle(15.0, 15.0, 10.0, acc());
        p.polyline(&[(3.0, 3.0), (27.0, 20.0)], 1.6, ink1().with_alpha(0.7));
        for px in p.c.px.chunks(4) {
            assert!(px[0] <= px[3] && px[1] <= px[3] && px[2] <= px[3]);
        }
    }

    #[test]
    fn every_mode_renders_with_opaque_card_under_text() {
        for &s in &[1.0f32, 1.25, 1.5, 2.0] {
            for mode in [
                ToastMode::Ask,
                ToastMode::Pending,
                ToastMode::Saving,
                ToastMode::Saved,
                ToastMode::Failed,
                ToastMode::Info,
            ] {
                let v = ToastView {
                    hover: [1.0, 0.5, 0.2],
                    press: [0.3, 0.0, 0.0],
                    pending_frac: Some(0.4),
                    phase: 1.3,
                };
                let (p, texts) = paint_toast(&toast(mode), &v, s);
                assert_eq!(p.c.w, (WIN_W * s).ceil() as usize);
                assert!(texts.len() >= 2);
                for t in &texts {
                    let x = (p.ox + (t.rect.0 + t.rect.2) * 0.5 * s) as usize;
                    let y = (p.oy + (t.rect.1 + t.rect.3) * 0.5 * s) as usize;
                    assert_eq!(p.c.alpha_at(x, y), 255, "text must sit on opaque pixels");
                }
                // Window corner stays (near-)transparent: rounded, not rectangular.
                assert!(p.c.alpha_at(0, 0) < 8);
            }
            let mut shot = toast(ToastMode::ScreenshotAck);
            shot.title = "Screenshot taken".into();
            let (p, texts) = paint_toast(&shot, &ToastView::default(), s);
            assert_eq!(p.c.w, ((SCREENSHOT_W + 2.0 * MX) * s).ceil() as usize);
            assert_eq!(texts.len(), 1);
            assert_eq!(texts[0].text, "Screenshot taken");
            assert!(texts[0].rect.2 - texts[0].rect.0 >= 130.);
            assert_eq!(p.c.h, ((MINI_H + MT + MB) * s).ceil() as usize);
            // Compact voice-clip confirmation pill renders at MINI_W × MINI_H with opaque center.
            let mut ack = toast(ToastMode::ClipAck);
            ack.title = "Clipping".into();
            ack.subtitle.clear();
            let (p, texts) = paint_toast(&ack, &ToastView::default(), s);
            assert_eq!(p.c.w, ((MINI_W + 2.0 * MX) * s).ceil() as usize);
            assert_eq!(p.c.h, ((MINI_H + MT + MB) * s).ceil() as usize);
            assert_eq!(texts.len(), 1);
            let x = (p.ox + (texts[0].rect.0 + texts[0].rect.2) * 0.5 * s) as usize;
            let y = (p.oy + (texts[0].rect.1 + texts[0].rect.3) * 0.5 * s) as usize;
            assert_eq!(p.c.alpha_at(x, y), 255);
        }
    }

    #[test]
    fn display_badge_renders() {
        let mon = MonitorRect {
            handle: 0,
            index: 2,
            primary: true,
            left: 0,
            top: 0,
            right: 1920,
            bottom: 1080,
            work_left: 0,
            work_top: 0,
            work_right: 1920,
            work_bottom: 1040,
            refresh_hz: 60,
        };
        let (p, texts) = paint_display_badge(&mon, 1.5);
        assert_eq!(texts.len(), 2);
        assert_eq!(texts[0].text, "2");
        let c = p.c.w / 2;
        assert_eq!(p.c.alpha_at(c, c), 255);
    }

    #[test]
    fn toast_anchor_positions() {
        let mon = MonitorRect {
            handle: 0,
            index: 1,
            primary: true,
            left: 0,
            top: 0,
            right: 1000,
            bottom: 800,
            work_left: 0,
            work_top: 0,
            work_right: 1000,
            work_bottom: 760,
            refresh_hz: 60,
        };
        assert_eq!(toast_xy(&mon, "bottom-center", 400, 80, 20), (300, 660));
        assert_eq!(toast_xy(&mon, "top-left", 400, 80, 20), (20, 20));
        assert_eq!(toast_xy(&mon, "middle-right", 400, 80, 20), (580, 340));
    }

    #[test]
    fn toast_size_scale_presets() {
        assert!(toast_size_scale("small") < toast_size_scale("medium"));
        assert!(toast_size_scale("medium") < toast_size_scale("large"));
        assert!(toast_size_scale("large") < toast_size_scale("xlarge"));
        assert_eq!(toast_size_scale("unknown"), toast_size_scale("medium"));
    }
}
