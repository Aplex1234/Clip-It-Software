use super::Edit;
use anyhow::{ensure, Context, Result};
use serde::{Deserialize, Serialize};
use std::{
    fs,
    path::{Path, PathBuf},
};

#[derive(Debug, Default, Clone, Serialize, Deserialize, PartialEq)]
pub struct Overlays {
    #[serde(default)]
    pub covers: Vec<Cover>,
    #[serde(default)]
    pub texts: Vec<Caption>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Cover {
    pub rect: [f64; 4],
    pub color: String,
    #[serde(default)]
    pub blur: bool,
    pub from: f64,
    pub to: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Caption {
    pub text: String,
    pub color: String,
    pub style: u8,
    pub center: [f64; 2],
    pub caption_scale: f64,
    pub fades: [f64; 2],
    pub ink: Option<[f64; 2]>,
    pub from: f64,
    pub to: f64,
}

pub(super) fn include_legacy(e: &mut Edit) {
    if e.text.trim().is_empty() || !e.overlays.texts.is_empty() {
        return;
    }
    let y = match e.position {
        1 => 0.5,
        2 => 0.13,
        _ => 0.87,
    };
    e.overlays.texts.push(Caption {
        text: e.text.clone(),
        color: "#ffffff".into(),
        style: e.style,
        center: e.center.unwrap_or([0.5, y]),
        caption_scale: e.caption_scale,
        fades: [0., 0.],
        ink: None,
        from: e.from,
        to: e.to,
    });
}

impl Overlays {
    pub(super) fn is_empty(&self) -> bool {
        self.covers.is_empty() && self.texts.is_empty()
    }

    pub(super) fn validate(&self) -> Result<()> {
        let valid = |color: &str, from: f64, to: f64| {
            color.len() == 7
                && color.starts_with('#')
                && color[1..].bytes().all(|b| b.is_ascii_hexdigit())
                && from >= 0.
                && to > from
                && to <= 86400.
        };
        ensure!(
            self.covers.len() <= 16 && self.texts.len() <= 16,
            "Too many layers"
        );
        for c in &self.covers {
            let [x, y, right, bottom] = c.rect;
            ensure!(
                valid(&c.color, c.from, c.to)
                    && x >= 0.
                    && y >= 0.
                    && x < right
                    && y < bottom
                    && right <= 1.
                    && bottom <= 1.,
                "Invalid cover"
            );
        }
        for c in &self.texts {
            ensure!(
                valid(&c.color, c.from, c.to)
                    && c.text.chars().count() <= 80
                    && !c.text.trim().is_empty()
                    && (0.001..=256.).contains(&c.caption_scale)
                    && c.fades.iter().all(|v| (0.0..=2.).contains(v)),
                "Invalid text layer"
            );
            ensure!(
                c.center.iter().all(|v| (0.0..=1.).contains(v)),
                "Invalid caption position"
            );
            if let Some([left, right]) = c.ink {
                ensure!(
                    left.abs() <= 4. && right > left && right <= 160.,
                    "Invalid text bounds"
                );
            }
        }
        Ok(())
    }
}

#[derive(Default)]
pub(super) struct Layers<'a> {
    covers: Vec<(&'a Cover, [u32; 4])>,
    texts: Vec<(&'a Caption, String)>,
    sigma: f64,
}

impl<'a> Layers<'a> {
    pub(super) fn prepare(
        e: &'a Edit,
        export_dims: Option<(u32, u32)>,
        scratch: &Path,
    ) -> Result<Self> {
        let mut layers = Self::default();
        if e.overlays.is_empty() {
            return Ok(layers);
        }
        let (width, height) = export_dims.context("Could not determine video size")?;
        ensure!(width > 0 && height > 0, "Invalid video size");
        layers.sigma = height as f64 * 0.027;
        // Expand outwards to chroma boundaries rather than exposing an edge.
        for cover in &e.overlays.covers {
            let [x, y, r, b] = cover.rect;
            let low =
                |p: f64, n: u32| (2 * (p * n as f64 / 2.).floor() as u32).min(n.saturating_sub(2));
            let high = |p: f64, n: u32| (2 * (p * n as f64 / 2.).ceil() as u32).min(n);
            let (x, y) = (low(x, width), low(y, height));
            let cw = high(r, width).saturating_sub(x).max(2).min(width - x);
            let ch = high(b, height).saturating_sub(y).max(2).min(height - y);
            layers.covers.push((cover, [x, y, cw, ch]));
        }
        if !e.overlays.texts.is_empty() {
            let fonts =
                PathBuf::from(std::env::var_os("WINDIR").context("Windows folder missing")?)
                    .join("Fonts");
            fs::copy(fonts.join("segoeuib.ttf"), scratch.join("font.ttf"))?;
        }
        for (i, c) in e.overlays.texts.iter().enumerate() {
            let file = format!("caption{i}.txt");
            fs::write(scratch.join(&file), c.text.trim().as_bytes())?;
            let [x, y] = c.center;
            let size = (height as f64 * 0.075 * c.caption_scale).floor().max(1.);
            ensure!(size <= 32767., "Text too large for this resolution");
            let border = (size * 0.037).round().max(1.);
            let pad = (height as f64 * 0.008).round().max(1.);
            let style = match c.style {
                1 => format!("box=1:boxcolor=black@0.75:boxborderw={pad}"),
                2 => "borderw=0".into(),
                _ => format!("borderw={border}:bordercolor=black"),
            };
            let x_expr = match c.ink {
                Some([left, right]) if c.style != 1 => {
                    format!("round(w*{x}-({}))", (left + right) * size / 2.)
                }
                _ => format!("round(w*{x}-text_w/2)"),
            };
            let color = &c.color[1..];
            layers.texts.push((c,format!(
                "drawtext=fontfile=font.ttf:textfile={file}:expansion=none:fontsize={size}:fontcolor=0x{color}:{style}:x='{x_expr}':y='round(h*{y}-text_h/2)'"
            )));
        }
        Ok(layers)
    }

    pub(super) fn append(&self, filters: &mut Vec<String>, segment: usize, start: f64, end: f64) {
        let timing = |from: f64, to: f64| {
            let lo = from.max(start) - start;
            let hi = to.min(end) - start;
            (hi > lo).then(|| format!("enable='gte(t,{lo:.9})*lt(t,{hi:.9})'"))
        };
        for (i, (c, [x, y, w, h])) in self.covers.iter().enumerate() {
            let Some(enable) = timing(c.from, c.to) else {
                continue;
            };
            if c.blur {
                let id = format!("s{segment}c{i}");
                let sigma = self.sigma;
                filters.push(format!(
                    "split[base{id}][src{id}];[src{id}]crop={w}:{h}:{x}:{y},gblur=sigma={sigma}:steps=2:{enable}[patch{id}];[base{id}][patch{id}]overlay=x={x}:y={y}:{enable}"
                ));
            } else {
                let color = &c.color[1..];
                filters.push(format!(
                    "drawbox=x={x}:y={y}:w={w}:h={h}:color=0x{color}:t=fill:{enable}"
                ));
            }
        }
        for (c, base) in &self.texts {
            let Some(enable) = timing(c.from, c.to) else {
                continue;
            };
            let [fi, fo] = c.fades;
            let mut alpha = "1".to_string();
            if fi > 0. {
                alpha.push_str(&format!("*clip((t-({}))/{fi},0,1)", c.from - start));
            }
            if fo > 0. {
                alpha.push_str(&format!("*clip(({}-t)/{fo},0,1)", c.to - start));
            }
            filters.push(format!("{base}:alpha='{alpha}':{enable}"));
        }
    }
}
