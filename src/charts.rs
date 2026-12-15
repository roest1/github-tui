//! Pure-Rust anti-aliased chart rendering for terminal image panes.
//!
//! Renders crisp PNGs directly into `RgbaImage` using the `image` crate already
//! in `Cargo.toml` — zero native libraries, zero external tools, and the exact
//! same Kitty graphics pipeline that draws circular contributor avatars.
//!
//! Two charts live here:
//! - `actions_donut`: a ring that sweeps counter-clockwise from 12 o'clock back
//!   to 12 o'clock as its slices fill in (passed green, failed red, cancelled
//!   amber).
//! - `contributor_charts`: stacked smooth Catmull-Rom spline curves with
//!   vertical fading gradients underneath — commits over time on top, and
//!   diverging additions (green) / deletions (red) below.

use std::f32::consts::TAU;

use image::{ImageEncoder, Rgba, RgbaImage};

/// Background / track colors matching the app's Rosé Pine dark palette.
const TRACK: [u8; 3] = [0x26, 0x23, 0x3a];
const DIVIDER: [u8; 3] = [0x19, 0x17, 0x24];
const GRID: [u8; 3] = [0x2b, 0x27, 0x42];
const BASELINE: [u8; 3] = [0x58, 0x58, 0x6e];
const TEAL: [u8; 3] = [0x7a, 0xca, 0xca];
const GREEN: [u8; 3] = [0xaf, 0xd7, 0x87];
const RED: [u8; 3] = [0xff, 0x5f, 0x5f];

/// Alpha-blend `src` over `dst` (`src_alpha` in `0.0..=1.0`).
fn blend(dst: &mut Rgba<u8>, src: [u8; 3], src_alpha: f32) {
    let sa = src_alpha.clamp(0.0, 1.0);
    if sa <= 0.001 {
        return;
    }
    let da = dst.0[3] as f32 / 255.0;
    let out_a = sa + da * (1.0 - sa);
    if out_a <= 0.001 {
        return;
    }
    for c in 0..3 {
        let sc = src[c] as f32;
        let dc = dst.0[c] as f32;
        let out_c = (sc * sa + dc * da * (1.0 - sa)) / out_a;
        dst.0[c] = out_c.round().clamp(0.0, 255.0) as u8;
    }
    dst.0[3] = (out_a * 255.0).round().clamp(0.0, 255.0) as u8;
}

fn encode_png(img: &RgbaImage) -> Option<Vec<u8>> {
    let mut out = Vec::new();
    image::codecs::png::PngEncoder::new(&mut out)
        .write_image(
            img.as_raw(),
            img.width(),
            img.height(),
            image::ExtendedColorType::Rgba8,
        )
        .ok()?;
    Some(out)
}

/// Cubic ease-out for smooth chart animation (`t` in `0.0..=1.0`).
pub(crate) fn ease_out_cubic(t: f32) -> f32 {
    let inv = 1.0 - t.clamp(0.0, 1.0);
    1.0 - inv * inv * inv
}

/// Render an anti-aliased donut chart as PNG bytes.
///
/// `slices` are `(weight, [r, g, b])` in display order starting at 12 o'clock
/// and sweeping **counter-clockwise** back to 12 o'clock.
/// `progress` in `0.0..=1.0` controls how far around the circle the sweep has
/// reached; unswept portions show the subtle dark track ring.
///
/// Keeps >= 12% margin around all four cardinal edges so the ring never crowds
/// or clips against its bounding box.
pub(crate) fn actions_donut(
    slices: &[(f32, [u8; 3])],
    progress: f32,
    size_px: u32,
) -> Option<Vec<u8>> {
    let s = size_px.max(32);
    let mut img = RgbaImage::new(s, s);
    let total: f32 = slices.iter().map(|(w, _)| w.max(0.0)).sum();

    // Cumulative end angles (in radians CCW from 12 o'clock).
    let mut stops: Vec<(f32, [u8; 3])> = Vec::with_capacity(slices.len());
    if total > 0.0 {
        let mut acc = 0.0f32;
        for &(w, col) in slices {
            if w > 0.0 {
                acc += (w / total) * TAU;
                stops.push((acc, col));
            }
        }
    }

    let sweep = progress.clamp(0.0, 1.0) * TAU;
    let half = s as f32 * 0.5;
    // Outer radius 0.38*s leaves 12% padding on N/S/E/W.
    let r_out = s as f32 * 0.38;
    let r_in = s as f32 * 0.24;
    let r_out_sq = r_out * r_out;
    let r_in_sq = r_in * r_in;
    // Crisp hairline at 12 o'clock (dx near 0, dy < 0).
    let tick_half = (s as f32 * 0.008).max(0.9);

    for y in 0..s {
        for x in 0..s {
            let mut acc_r = 0.0f32;
            let mut acc_g = 0.0f32;
            let mut acc_b = 0.0f32;
            let mut acc_a = 0.0f32;
            for sy in 0..4 {
                for sx in 0..4 {
                    let px = x as f32 + (sx as f32 + 0.5) * 0.25 - half;
                    let py = y as f32 + (sy as f32 + 0.5) * 0.25 - half;
                    let r2 = px * px + py * py;
                    if r2 < r_in_sq || r2 > r_out_sq {
                        continue;
                    }
                    // Counter-clockwise angle starting at 12 o'clock (px=0, py<0):
                    // 12->0, 9->pi/2, 6->pi, 3->3pi/2, 12->2pi.
                    let angle = (-px).atan2(-py).rem_euclid(TAU);
                    let col = if py < 0.0 && px.abs() < tick_half && sweep > 0.02 {
                        DIVIDER
                    } else if angle <= sweep && !stops.is_empty() {
                        stops
                            .iter()
                            .find(|(end, _)| angle <= *end)
                            .map(|(_, c)| *c)
                            .unwrap_or_else(|| stops.last().unwrap().1)
                    } else {
                        TRACK
                    };
                    acc_r += col[0] as f32;
                    acc_g += col[1] as f32;
                    acc_b += col[2] as f32;
                    acc_a += 1.0;
                }
            }
            if acc_a > 0.0 {
                img.put_pixel(
                    x,
                    y,
                    Rgba([
                        (acc_r / acc_a).round() as u8,
                        (acc_g / acc_a).round() as u8,
                        (acc_b / acc_a).round() as u8,
                        ((acc_a / 16.0) * 255.0).round() as u8,
                    ]),
                );
            }
        }
    }
    encode_png(&img)
}

/// Evaluate a smooth Catmull-Rom spline across `values` at normalized `u` in
/// `0.0..=1.0`, clamped to `>= 0.0` so non-negative counts never dip below zero.
fn sample_spline(values: &[f32], u: f32) -> f32 {
    if values.is_empty() {
        return 0.0;
    }
    if values.len() == 1 {
        return values[0].max(0.0);
    }
    let last = values.len() - 1;
    let pos = u.clamp(0.0, 1.0) * last as f32;
    let i = (pos.floor() as usize).min(last - 1);
    let t = pos - i as f32;
    let p0 = values[i.saturating_sub(1)];
    let p1 = values[i];
    let p2 = values[i + 1];
    let p3 = values[(i + 2).min(last)];
    let t2 = t * t;
    let t3 = t2 * t;
    let y = 0.5
        * ((2.0 * p1)
            + (-p0 + p2) * t
            + (2.0 * p0 - 5.0 * p1 + 4.0 * p2 - p3) * t2
            + (-p0 + 3.0 * p1 - 3.0 * p2 + p3) * t3);
    y.max(0.0)
}

/// Draw a subtle dashed horizontal gridline.
fn draw_hgrid(img: &mut RgbaImage, x0: u32, x1: u32, y: u32, col: [u8; 3], dashed: bool) {
    if y >= img.height() {
        return;
    }
    for x in x0..=x1.min(img.width().saturating_sub(1)) {
        if dashed && ((x - x0) % 7) >= 3 {
            continue;
        }
        blend(img.get_pixel_mut(x, y), col, 0.9);
    }
}

/// Draw a smooth anti-aliased curve with a vertical fading gradient fill
/// between the curve and `y_base`.
///
/// `ys[dx]` holds the exact floating-point pixel Y coordinate of the curve at
/// column `x0 + dx`. Works identically for upward curves (`ys <= y_base`) and
/// downward mirrored curves (`ys >= y_base`).
fn draw_gradient_curve(
    img: &mut RgbaImage,
    x0: u32,
    y_base: f32,
    y_extreme: f32,
    ys: &[f32],
    col: [u8; 3],
    stroke_radius: f32,
) {
    let span = (y_base - y_extreme).abs().max(1.0);
    let going_up = y_extreme < y_base;
    let h = img.height();

    // 1. Vertical fading gradient fill under/above the curve toward `y_base`.
    for (dx, &cy) in ys.iter().enumerate() {
        let x = x0 + dx as u32;
        if x >= img.width() {
            break;
        }
        let (top, bot) = if going_up {
            (
                cy.floor().max(0.0) as u32,
                y_base.ceil().min(h as f32 - 1.0) as u32,
            )
        } else {
            (
                y_base.floor().max(0.0) as u32,
                cy.ceil().min(h as f32 - 1.0) as u32,
            )
        };
        for y in top..=bot {
            let yf = y as f32 + 0.5;
            let dist_from_base = if going_up { y_base - yf } else { yf - y_base };
            if dist_from_base <= 0.0 {
                continue;
            }
            let curve_height = (y_base - cy).abs();
            if dist_from_base > curve_height {
                continue;
            }
            // Smooth vertical fade: 0.42 near peak down to 0.0 at baseline.
            let frac = (dist_from_base / span).clamp(0.0, 1.0);
            let alpha = 0.42 * frac.powf(1.25);
            blend(img.get_pixel_mut(x, y), col, alpha);
        }
    }

    // 2. Anti-aliased spline stroke using segment distance so steep slopes stay
    // smooth and uniform thickness.
    for dx in 0..ys.len() {
        let x = x0 + dx as u32;
        if x >= img.width() {
            break;
        }
        let y_here = ys[dx];
        let y_prev = if dx > 0 { ys[dx - 1] } else { y_here };
        let y_next = if dx + 1 < ys.len() {
            ys[dx + 1]
        } else {
            y_here
        };
        let slope = 0.5 * (y_next - y_prev);
        let inv_len = 1.0 / (1.0 + slope * slope).sqrt();
        let pad = (stroke_radius + slope.abs() + 2.0).ceil() as i32;
        let yc = y_here.round() as i32;
        for y in (yc - pad).max(0)..=(yc + pad).min(h as i32 - 1) {
            let perp = ((y as f32 + 0.5) - y_here).abs() * inv_len;
            if perp <= stroke_radius + 0.8 {
                let cov = ((stroke_radius + 0.8 - perp) / 1.2).clamp(0.0, 1.0);
                blend(img.get_pixel_mut(x, y as u32), col, cov);
            }
        }
    }
}

/// Draw a glowing peak indicator dot at `(cx, cy)`.
fn draw_peak_dot(img: &mut RgbaImage, cx: f32, cy: f32, col: [u8; 3]) {
    let r_glow = 9.0f32;
    let r_ring = 4.2f32;
    let r_core = 2.0f32;
    let x0 = (cx - r_glow).floor().max(0.0) as u32;
    let x1 = (cx + r_glow).ceil().min(img.width() as f32 - 1.0) as u32;
    let y0 = (cy - r_glow).floor().max(0.0) as u32;
    let y1 = (cy + r_glow).ceil().min(img.height() as f32 - 1.0) as u32;
    for y in y0..=y1 {
        for x in x0..=x1 {
            let d = ((x as f32 + 0.5 - cx).powi(2) + (y as f32 + 0.5 - cy).powi(2)).sqrt();
            if d < r_core {
                blend(img.get_pixel_mut(x, y), DIVIDER, 1.0);
            } else if d < r_ring {
                let cov = (r_ring - d).clamp(0.0, 1.0);
                blend(img.get_pixel_mut(x, y), col, cov);
            } else if d < r_glow {
                let falloff = (1.0 - (d - r_ring) / (r_glow - r_ring)).clamp(0.0, 1.0);
                blend(img.get_pixel_mut(x, y), col, 0.22 * falloff * falloff);
            }
        }
    }
}

/// Render stacked Contributor Insights charts as one high-DPI PNG:
/// - Top: Commits over time (smooth teal spline + fading vertical gradient + peak dot)
/// - Bottom: Additions (green, upward) & Deletions (red, downward) diverging curves
///   with mirrored vertical fading gradients toward the zero centerline.
///
/// `weeks` is `(commits, additions, deletions)` in chronological order.
pub(crate) fn contributor_charts(
    weeks: &[(u64, u64, u64)],
    width_px: u32,
    height_px: u32,
) -> Option<Vec<u8>> {
    if weeks.is_empty() {
        return None;
    }
    let w = width_px.max(120);
    let h = height_px.max(120);
    let mut img = RgbaImage::new(w, h);

    let pad_x = 14u32;
    let x0 = pad_x;
    let x1 = w.saturating_sub(pad_x + 1);
    let plot_w = (x1.saturating_sub(x0) + 1) as usize;
    if plot_w < 8 {
        return None;
    }

    // ── Top panel: Commits over time (upper 44% of canvas) ──
    let c_top = 12.0f32;
    let c_bot = (h as f32 * 0.43).round();
    for step in 1..=3 {
        let yy = c_bot - (c_bot - c_top) * (step as f32 / 3.0);
        draw_hgrid(&mut img, x0, x1, yy.round() as u32, GRID, true);
    }
    draw_hgrid(&mut img, x0, x1, c_bot.round() as u32, BASELINE, false);

    let commits: Vec<f32> = weeks.iter().map(|(c, _, _)| *c as f32).collect();
    let max_c = commits.iter().copied().fold(1.0f32, f32::max);
    let c_ys: Vec<f32> = (0..plot_w)
        .map(|i| {
            let u = if plot_w > 1 {
                i as f32 / (plot_w - 1) as f32
            } else {
                0.0
            };
            let v = sample_spline(&commits, u).min(max_c);
            c_bot - (c_bot - c_top) * (v / max_c)
        })
        .collect();
    draw_gradient_curve(&mut img, x0, c_bot, c_top, &c_ys, TEAL, 1.8);

    // Highlight peak commit point when there is activity.
    if let Some((peak_i, &peak_y)) = c_ys
        .iter()
        .enumerate()
        .min_by(|(_, a), (_, b)| a.total_cmp(b))
    {
        if max_c > 0.0 && (c_bot - peak_y) > 2.0 {
            draw_peak_dot(&mut img, x0 as f32 + peak_i as f32, peak_y, TEAL);
        }
    }

    // ── Bottom panel: Diverging Additions (green) & Deletions (red) ──
    let ad_top = (h as f32 * 0.54).round();
    let ad_bot = (h as f32 - 12.0).max(ad_top + 20.0);
    let ad_mid = ((ad_top + ad_bot) * 0.5).round();
    draw_hgrid(
        &mut img,
        x0,
        x1,
        ((ad_top + ad_mid) * 0.5).round() as u32,
        GRID,
        true,
    );
    draw_hgrid(
        &mut img,
        x0,
        x1,
        ((ad_mid + ad_bot) * 0.5).round() as u32,
        GRID,
        true,
    );
    draw_hgrid(&mut img, x0, x1, ad_mid as u32, BASELINE, false);

    let adds: Vec<f32> = weeks.iter().map(|(_, a, _)| *a as f32).collect();
    let dels: Vec<f32> = weeks.iter().map(|(_, _, d)| *d as f32).collect();
    let max_ad = adds
        .iter()
        .chain(dels.iter())
        .copied()
        .fold(1.0f32, f32::max);
    let add_ys: Vec<f32> = (0..plot_w)
        .map(|i| {
            let u = if plot_w > 1 {
                i as f32 / (plot_w - 1) as f32
            } else {
                0.0
            };
            let v = sample_spline(&adds, u).min(max_ad);
            ad_mid - (ad_mid - ad_top) * (v / max_ad)
        })
        .collect();
    let del_ys: Vec<f32> = (0..plot_w)
        .map(|i| {
            let u = if plot_w > 1 {
                i as f32 / (plot_w - 1) as f32
            } else {
                0.0
            };
            let v = sample_spline(&dels, u).min(max_ad);
            ad_mid + (ad_bot - ad_mid) * (v / max_ad)
        })
        .collect();
    draw_gradient_curve(&mut img, x0, ad_mid, ad_top, &add_ys, GREEN, 1.6);
    draw_gradient_curve(&mut img, x0, ad_mid, ad_bot, &del_ys, RED, 1.6);

    encode_png(&img)
}

/// Compact Unicode sparkline fallback for terminals without Kitty graphics.
pub(crate) fn sparkline(values: &[u64], width: usize) -> String {
    const BARS: [char; 8] = ['▁', '▂', '▃', '▄', '▅', '▆', '▇', '█'];
    if values.is_empty() || width == 0 {
        return String::new();
    }
    let max = values.iter().copied().max().unwrap_or(0);
    if max == 0 {
        return "▁".repeat(width.min(values.len()));
    }
    let cols = width.min(values.len());
    (0..cols)
        .map(|i| {
            let start = i * values.len() / cols;
            let end = ((i + 1) * values.len() / cols).max(start + 1);
            let peak = values[start..end].iter().copied().max().unwrap_or(0);
            let idx = ((peak as f64 / max as f64) * 7.0).round() as usize;
            BARS[idx.min(7)]
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn actions_donut_sweeps_counter_clockwise_from_12_oclock_with_cardinal_margin() {
        let slices = [(89.0, GREEN), (8.4, RED), (2.6, [0xff, 0xaf, 0x00])];
        // At progress=0.25 (first quarter CCW = 12 o'clock to 9 o'clock),
        // the upper-left ring pixel must be lit green while upper-right stays track.
        let quarter = actions_donut(&slices, 0.25, 160).expect("valid png");
        let img = image::load_from_memory(&quarter).unwrap().to_rgba8();
        assert_eq!(img.dimensions(), (160, 160));
        // Cardinal borders stay completely transparent (no edge clipping).
        for (x, y) in [(80, 0), (80, 159), (0, 80), (159, 80), (80, 80)] {
            assert_eq!(
                img.get_pixel(x, y).0[3],
                0,
                "expected transparent at ({x},{y})"
            );
        }
        // Radius mid = 0.31 * 160 = 49.6px. Upper-left 10:30 (~45 deg CCW) is green.
        let ul = img.get_pixel(80 - 35, 80 - 35).0;
        assert_eq!([ul[0], ul[1], ul[2]], GREEN, "upper-left should be green");
        // Upper-right 1:30 (~315 deg CCW) is still dark track at 25% sweep.
        let ur = img.get_pixel(80 + 35, 80 - 35).0;
        assert_eq!(
            [ur[0], ur[1], ur[2]],
            TRACK,
            "upper-right should still be track"
        );

        // At progress=1.0, upper-right 1:00 (~330 deg CCW, inside red 89%..97.4%) is red.
        let full = actions_donut(&slices, 1.0, 160).expect("valid png");
        let img = image::load_from_memory(&full).unwrap().to_rgba8();
        let red_pt = img.get_pixel(80 + 18, 80 - 46).0;
        assert_eq!([red_pt[0], red_pt[1], red_pt[2]], RED, "red slice at 1:00");
    }

    #[test]
    fn contributor_charts_renders_valid_png_with_fading_gradient() {
        let weeks = vec![
            (2, 100, 20),
            (8, 900, 150),
            (15, 1800, 400),
            (6, 400, 300),
            (24, 3200, 600),
            (10, 800, 200),
        ];
        let bytes = contributor_charts(&weeks, 480, 240).expect("png");
        let img = image::load_from_memory(&bytes).unwrap().to_rgba8();
        assert_eq!(img.dimensions(), (480, 240));
        // Non-empty pixels exist in both the top (commits) and bottom (add/del) halves.
        let top_lit = (0..110)
            .flat_map(|y| (20..460).map(move |x| (x, y)))
            .any(|(x, y)| img.get_pixel(x, y).0[3] > 100);
        let bot_lit = (130..235)
            .flat_map(|y| (20..460).map(move |x| (x, y)))
            .any(|(x, y)| img.get_pixel(x, y).0[3] > 100);
        assert!(top_lit, "commits curve missing");
        assert!(bot_lit, "additions/deletions curves missing");
    }

    #[test]
    fn sparkline_scales_nonempty_series() {
        assert_eq!(sparkline(&[0, 5, 10], 3), "▁▅█");
        assert_eq!(sparkline(&[], 10), "");
    }
}
