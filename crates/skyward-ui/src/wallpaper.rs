use crate::{Canvas, Rgba};
use anyhow::{Context, Result, bail, ensure};
use jpeg_decoder::PixelFormat;
use std::io::{Cursor, Write};
use std::path::{Component, Path};
use std::sync::Arc;

pub const MAX_FILE: usize = 24 * 1024 * 1024;
const MAX_PIXELS: u64 = 20_000_000;
const MAX_EDGE: u32 = 8192;
const MAX_SAVED_WIDTH: u32 = 720;
const MAX_SAVED_HEIGHT: u32 = 1600;

#[derive(Clone, Debug, PartialEq)]
pub struct Wallpaper {
    width: u32,
    height: u32,
    pixels: Arc<[u8]>,
}

pub(crate) struct Backdrop {
    source: Wallpaper,
    size: (u32, u32),
    tint: (Rgba, bool),
    pixels: Vec<u8>,
}

pub(crate) fn image_name(name: &str) -> bool {
    name.len() <= 255 && !name.chars().any(char::is_control)
        && matches!(Path::new(name).components().next(), Some(Component::Normal(part)) if part == name)
        && crate::media::Kind::from_name(name) == Some(crate::media::Kind::Image)
}

fn check_size(width: u32, height: u32) -> Result<()> {
    ensure!(width > 0 && height > 0 && width <= MAX_EDGE && height <= MAX_EDGE
        && u64::from(width) * u64::from(height) <= MAX_PIXELS, "unsupported wallpaper dimensions {width}×{height}");
    Ok(())
}

impl Wallpaper {
    pub fn decode(bytes: &[u8], screen: (u32, u32)) -> Result<Self> {
        ensure!(bytes.len() <= MAX_FILE, "wallpaper file is too large");
        ensure!(screen.0 > 0 && screen.1 > 0, "invalid screen size");
        let image = if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
            let mut decoder = png::Decoder::new(Cursor::new(bytes));
            decoder.set_transformations(png::Transformations::normalize_to_color8());
            decoder.set_limits(png::Limits { bytes: 16 * 1024 * 1024 });
            let mut reader = decoder.read_info().context("read PNG header")?;
            let (width, height) = reader.info().size();
            check_size(width, height)?;
            let mut pixels = vec![0; reader.output_buffer_size()];
            let frame = reader.next_frame(&mut pixels).context("decode PNG")?;
            let channels = match frame.color_type {
                png::ColorType::Grayscale => 1,
                png::ColorType::GrayscaleAlpha => 2,
                png::ColorType::Rgb => 3,
                png::ColorType::Rgba => 4,
                png::ColorType::Indexed => bail!("PNG palette was not expanded"),
            };
            (frame.width, frame.height, pixels, channels, false)
        } else if bytes.starts_with(b"\xff\xd8") {
            let mut decoder = jpeg_decoder::Decoder::new(Cursor::new(bytes));
            decoder.set_max_decoding_buffer_size(MAX_PIXELS as usize * 4);
            decoder.read_info().context("read JPEG header")?;
            let info = decoder.info().context("missing JPEG dimensions")?;
            check_size(info.width.into(), info.height.into())?;
            let (width, height) = decoder.scale(screen.0.min(MAX_SAVED_WIDTH) as u16, screen.1.min(MAX_SAVED_HEIGHT) as u16)?;
            let pixels = decoder.decode().context("decode JPEG")?;
            match info.pixel_format {
                PixelFormat::L8 => (width.into(), height.into(), pixels, 1, false),
                PixelFormat::RGB24 => (width.into(), height.into(), pixels, 3, false),
                PixelFormat::CMYK32 => (width.into(), height.into(), pixels, 4, true),
                PixelFormat::L16 => bail!("16-bit JPEG wallpapers are not supported"),
            }
        } else {
            bail!("not a JPEG or PNG image");
        };

        let (source_width, source_height, bytes, channels, cmyk) = image;
        ensure!(bytes.len() >= source_width as usize * source_height as usize * channels, "incomplete wallpaper pixels");
        Ok(Self::crop((source_width, source_height), screen, |index| {
            let start = index * channels;
            match &bytes[start..start + channels] {
                [grey] => [*grey, *grey, *grey, 255],
                [grey, alpha] => [*grey, *grey, *grey, *alpha],
                [red, green, blue] => [*red, *green, *blue, 255],
                [cyan, magenta, yellow, black] if cmyk => {
                    let rgb = |ink: u8| ((255 - u16::from(ink)) * (255 - u16::from(*black)) / 255) as u8;
                    [rgb(*cyan), rgb(*magenta), rgb(*yellow), 255]
                }
                [red, green, blue, alpha] => [*red, *green, *blue, *alpha],
                _ => unreachable!(),
            }
        }))
    }

    pub(crate) fn from_frame(frame: &crate::media::Frame, screen: (u32, u32)) -> Self {
        let pixels = frame.rgba_pixels();
        Self::crop(frame.size(), screen, |index| pixels[index])
    }

    fn crop((source_width, source_height): (u32, u32), screen: (u32, u32), sample: impl Fn(usize) -> [u8; 4]) -> Self {
        let scale = (MAX_SAVED_WIDTH as f64 / screen.0 as f64)
            .min(MAX_SAVED_HEIGHT as f64 / screen.1 as f64).min(1.0);
        let (width, height) = ((screen.0 as f64 * scale).round().max(1.0) as u32,
            (screen.1 as f64 * scale).round().max(1.0) as u32);
        let (xs, ys) = cover(source_width, source_height, width, height);
        let mut pixels = Vec::with_capacity(width as usize * height as usize * 4);
        for y in ys {
            for &x in &xs {
                pixels.extend_from_slice(&sample(y * source_width as usize + x));
            }
        }
        Self { width, height, pixels: pixels.into() }
    }

    pub fn write_png(&self, output: impl Write) -> Result<()> {
        let mut encoder = png::Encoder::new(output, self.width, self.height);
        encoder.set_color(png::ColorType::Rgba);
        encoder.set_depth(png::BitDepth::Eight);
        encoder.set_compression(png::Compression::Fast);
        let mut writer = encoder.write_header()?;
        writer.write_image_data(&self.pixels)?;
        writer.finish()?;
        Ok(())
    }

    pub fn write_saved(&self, name: &str, mut output: impl Write) -> Result<()> {
        ensure!(image_name(name), "invalid wallpaper name");
        output.write_all(&[name.len() as u8])?;
        output.write_all(name.as_bytes())?;
        self.write_png(output)
    }

    pub fn read_saved(bytes: &[u8], screen: (u32, u32)) -> Result<(String, Self)> {
        let length = usize::from(*bytes.first().context("missing wallpaper name")?);
        let name = std::str::from_utf8(bytes.get(1..=length).context("incomplete wallpaper name")?)?;
        ensure!(image_name(name), "invalid saved wallpaper name");
        Ok((name.to_owned(), Self::decode(&bytes[length + 1..], screen)?))
    }

    /// Fill `out` edge-to-edge with this wallpaper as an opaque startup splash.
    pub fn draw_cover(&self, out: &mut Canvas) {
        debug_assert!(out.whole());
        if out.w == 0 || out.h == 0 || self.width == 0 || self.height == 0 {
            return;
        }
        let (xs, ys) = cover(self.width, self.height, out.w, out.h);
        let stride = out.w as usize * 4;
        let mut previous = None;
        for (row, source_y) in ys.into_iter().enumerate() {
            let start = row * stride;
            if previous == Some(source_y) {
                out.data.copy_within(start - stride..start, start);
                continue;
            }
            previous = Some(source_y);
            let samples = &self.pixels.as_chunks::<4>().0[source_y * self.width as usize..];
            let dst = out.data[start..start + stride].as_chunks_mut::<4>().0;
            for (pixel, &source_x) in dst.iter_mut().zip(&xs) {
                let sample = samples[source_x];
                *pixel = match sample[3] {
                    255 => sample,
                    0 => [0, 0, 0, 255],
                    alpha => flatten(sample, [0, 0, 0, 255], alpha.into()),
                };
            }
        }
    }
}

impl Backdrop {
    pub(crate) fn get<'cache>(cache: &'cache mut Option<Self>, source: &Wallpaper, canvas: &Canvas, background: Rgba, dark: bool) -> &'cache Self {
        let size = (canvas.w, canvas.h);
        let tint = (background.with_alpha(255), dark);
        if cache.as_ref().is_none_or(|old| !old.matches(source, size, background, dark)) {
            let mut pixels = cache.take().map_or_else(Vec::new, |old| old.pixels);
            Self::prepare(&mut pixels, source, size, tint);
            *cache = Some(Self { source: source.clone(), size, tint, pixels });
        }
        cache.as_ref().expect("the wallpaper backdrop is prepared")
    }

    pub(crate) fn matches(&self, source: &Wallpaper, size: (u32, u32), background: Rgba, dark: bool) -> bool {
        self.size == size && self.tint == (background.with_alpha(255), dark) && Arc::ptr_eq(&self.source.pixels, &source.pixels)
    }

    fn prepare(pixels: &mut Vec<u8>, source: &Wallpaper, size: (u32, u32), (background, dark): (Rgba, bool)) {
        let (xs, ys) = cover(source.width, source.height, size.0, size.1);
        let base = [background.r, background.g, background.b, 255];
        let strength = if dark { 115 } else { 100 };
        let stride = size.0 as usize * 4;
        pixels.resize(stride * size.1 as usize, 0);
        let mut previous = None;
        for (row, source_y) in ys.into_iter().enumerate() {
            let start = row * stride;
            if previous == Some(source_y) {
                pixels.copy_within(start - stride..start, start);
                continue;
            }
            previous = Some(source_y);
            let samples = &source.pixels.as_chunks::<4>().0[source_y * source.width as usize..];
            let row = pixels[start..start + stride].as_chunks_mut::<4>().0;
            for (pixel, &source_x) in row.iter_mut().zip(&xs) {
                let image = samples[source_x];
                let alpha = (u32::from(image[3]) * strength + 127) / 255;
                *pixel = flatten(image, base, alpha);
            }
        }
    }

    pub(crate) fn paint(&self, canvas: &mut Canvas) {
        self.paint_rows(canvas, 0..canvas.h);
    }

    pub(crate) fn paint_rows(&self, canvas: &mut Canvas, rows: std::ops::Range<u32>) {
        debug_assert!(canvas.whole() && self.size == (canvas.w, canvas.h));
        let start = rows.start.min(canvas.h) as usize;
        let end = rows.end.min(canvas.h) as usize;
        if start >= end {
            return;
        }
        let stride = canvas.w as usize * 4;
        let count = end - start;
        let dst = &mut canvas.data[start * stride..end * stride];
        let back = &self.pixels[start * stride..end * stride];
        crate::parallel::for_rows_mut(dst, count, stride, 128, |offset, band| {
            let b0 = offset * stride;
            flatten_pixels(band, &back[b0..b0 + band.len()]);
        });
    }

    /// Copy the cached opaque backdrop directly into `canvas` in a single pass.
    pub(crate) fn copy_to(&self, canvas: &mut Canvas) {
        debug_assert!(canvas.whole() && self.size == (canvas.w, canvas.h));
        let stride = canvas.w as usize * 4;
        let back = &self.pixels;
        crate::parallel::for_rows_mut(&mut canvas.data, canvas.h as usize, stride, 128, |offset, band| {
            let b0 = offset * stride;
            band.copy_from_slice(&back[b0..b0 + band.len()]);
        });
    }

    /// Composite a uniform `color` band over the cached backdrop into `canvas`,
    /// matching [`Canvas::fill_rect`]'s vertical row rounding.
    pub(crate) fn fill_rect_rows(&self, canvas: &mut Canvas, y: f32, height: f32, color: Rgba) {
        debug_assert!(canvas.whole() && self.size == (canvas.w, canvas.h));
        let start = (y.floor().max(0.0) as i32).clamp(0, canvas.h as i32) as usize;
        let end = ((y + height).ceil().max(0.0) as i32).clamp(0, canvas.h as i32) as usize;
        if start >= end {
            return;
        }
        let stride = canvas.w as usize * 4;
        let count = end - start;
        let dst = &mut canvas.data[start * stride..end * stride];
        let back = &self.pixels[start * stride..end * stride];
        match color.a {
            0 => {
                crate::parallel::for_rows_mut(dst, count, stride, 128, |offset, band| {
                    let b0 = offset * stride;
                    band.copy_from_slice(&back[b0..b0 + band.len()]);
                });
            }
            255 => {
                let px = [color.r, color.g, color.b, 255];
                crate::parallel::for_rows_mut(dst, count, stride, 128, |_, band| {
                    band.as_chunks_mut::<4>().0.fill(px);
                });
            }
            alpha => {
                let front = [color.r, color.g, color.b, alpha];
                crate::parallel::for_rows_mut(dst, count, stride, 128, |offset, band| {
                    let b0 = offset * stride;
                    let len = band.len();
                    for (out, &b) in band.as_chunks_mut::<4>().0.iter_mut().zip(back[b0..b0 + len].as_chunks::<4>().0) {
                        *out = flatten(front, b, alpha.into());
                    }
                });
            }
        }
    }

    /// Fused single-pass equivalent of `dst.put_rows(src, from, to, y)` followed
    /// by `self.paint_rows(dst, ..)`. Reads `src` and `self.pixels` once and
    /// writes directly to `dst`.
    pub(crate) fn compose_rows(&self, dst: &mut Canvas, src: &Canvas, from: i32, to: i32, y: i32) {
        assert_eq!(src.w, dst.w, "the rows span the canvas");
        assert!(dst.whole() && self.size == (dst.w, dst.h), "rows are composed on a whole canvas");
        let skip = (-from).max(0);
        let (from, to, y) = (from + skip, to.min(src.h as i32), y + skip);
        let n = (to - from).max(0);
        let first = (-y).clamp(0, n);
        let last = (dst.h as i32 - y).clamp(first, n);
        if first == last {
            return;
        }
        let held = src.held();
        assert!(held.start as i32 <= from + first && from + last <= held.end as i32, "the rows composed are held");
        assert_eq!(src.cols(), 0..src.w, "the rows composed are held whole");
        let stride = dst.w as usize * 4;
        let count = (last - first) as usize;
        let dst_row = (y + first) as usize;
        let src_row = (from + first - held.start as i32) as usize;
        let out = &mut dst.data[dst_row * stride..(dst_row + count) * stride];
        let front = &src.data[src_row * stride..(src_row + count) * stride];
        let back = &self.pixels[dst_row * stride..(dst_row + count) * stride];
        crate::parallel::for_rows_mut(out, count, stride, 128, |offset, band| {
            let b0 = offset * stride;
            let len = band.len();
            compose_pixels(band, &front[b0..b0 + len], &back[b0..b0 + len]);
        });
    }

    /// Fused single-pass equivalent of `dst.put(strip, y)` followed by
    /// `self.paint_rows(dst, ..)`.
    pub(crate) fn compose_at(&self, dst: &mut Canvas, strip: &Canvas, y: i32) {
        assert!(strip.whole(), "a strip is composed whole");
        self.compose_rows(dst, strip, 0, strip.h as i32, y);
    }
}

fn flatten_pixels(panel: &mut [u8], backdrop: &[u8]) {
    debug_assert_eq!(panel.len(), backdrop.len());
    #[cfg(target_arch = "aarch64")]
    let (panel, backdrop) = {
        use std::arch::aarch64::*;

        // AArch64 has NEON. Each pair of loads reads exactly 16 RGBA pixels
        // from the slices, and the store writes only those pixels back.
        let len = panel.len() / 64 * 64;
        unsafe {
            let opaque = vdupq_n_u8(255);
            for i in (0..len).step_by(64) {
                let dst = panel.as_mut_ptr().add(i);
                let front = vld4q_u8(dst);
                let alpha = front.3;
                if vmaxvq_u8(alpha) == 0 {
                    std::ptr::copy_nonoverlapping(backdrop.as_ptr().add(i), dst, 64);
                    continue;
                }
                if vminvq_u8(alpha) == 255 {
                    continue;
                }
                let back = vld4q_u8(backdrop.as_ptr().add(i));
                let inv = vmvnq_u8(alpha);
                let mix = |f, b| {
                    let lo = vmlal_u8(vmull_u8(vget_low_u8(f), vget_low_u8(alpha)), vget_low_u8(b), vget_low_u8(inv));
                    let hi = vmlal_high_u8(vmull_high_u8(f, alpha), b, inv);
                    let round = |sum| {
                        let biased = vaddq_u16(sum, vdupq_n_u16(128));
                        vshrn_n_u16::<8>(vaddq_u16(biased, vshrq_n_u16::<8>(biased)))
                    };
                    vcombine_u8(round(lo), round(hi))
                };
                vst4q_u8(dst, uint8x16x4_t(mix(front.0, back.0), mix(front.1, back.1), mix(front.2, back.2), opaque));
            }
        }
        (&mut panel[len..], &backdrop[len..])
    };
    for (pixel, &back) in panel.as_chunks_mut::<4>().0.iter_mut().zip(backdrop.as_chunks::<4>().0) {
        match pixel[3] {
            0 => *pixel = back,
            255 => (),
            alpha => *pixel = flatten(*pixel, back, alpha.into()),
        }
    }
}

fn compose_pixels(dst: &mut [u8], src: &[u8], backdrop: &[u8]) {
    debug_assert_eq!(dst.len(), src.len());
    debug_assert_eq!(dst.len(), backdrop.len());
    #[cfg(target_arch = "aarch64")]
    let (dst, src, backdrop) = {
        use std::arch::aarch64::*;

        let len = dst.len() / 64 * 64;
        unsafe {
            let opaque = vdupq_n_u8(255);
            for i in (0..len).step_by(64) {
                let out = dst.as_mut_ptr().add(i);
                let src_ptr = src.as_ptr().add(i);
                let back_ptr = backdrop.as_ptr().add(i);
                let front = vld4q_u8(src_ptr);
                let alpha = front.3;
                if vmaxvq_u8(alpha) == 0 {
                    std::ptr::copy_nonoverlapping(back_ptr, out, 64);
                    continue;
                }
                if vminvq_u8(alpha) == 255 {
                    std::ptr::copy_nonoverlapping(src_ptr, out, 64);
                    continue;
                }
                let back = vld4q_u8(back_ptr);
                let inv = vmvnq_u8(alpha);
                let mix = |f, b| {
                    let lo = vmlal_u8(vmull_u8(vget_low_u8(f), vget_low_u8(alpha)), vget_low_u8(b), vget_low_u8(inv));
                    let hi = vmlal_high_u8(vmull_high_u8(f, alpha), b, inv);
                    let round = |sum| {
                        let biased = vaddq_u16(sum, vdupq_n_u16(128));
                        vshrn_n_u16::<8>(vaddq_u16(biased, vshrq_n_u16::<8>(biased)))
                    };
                    vcombine_u8(round(lo), round(hi))
                };
                vst4q_u8(out, uint8x16x4_t(mix(front.0, back.0), mix(front.1, back.1), mix(front.2, back.2), opaque));
            }
        }
        (&mut dst[len..], &src[len..], &backdrop[len..])
    };
    for ((out, &front), &back) in dst
        .as_chunks_mut::<4>()
        .0
        .iter_mut()
        .zip(src.as_chunks::<4>().0)
        .zip(backdrop.as_chunks::<4>().0)
    {
        *out = match front[3] {
            0 => back,
            255 => front,
            alpha => flatten(front, back, alpha.into()),
        };
    }
}

#[inline]
fn flatten(surface: [u8; 4], backdrop: [u8; 4], alpha: u32) -> [u8; 4] {
    const LANES: u32 = 0x00ff_00ff;
    let surface = u32::from_le_bytes(surface);
    let backdrop = u32::from_le_bytes(backdrop);
    let mix = |front, back| {
        let sum: u32 = front * alpha + back * (255 - alpha) + 0x0080_0080;
        ((sum + ((sum >> 8) & LANES)) >> 8) & LANES
    };
    let red_blue = mix(surface & LANES, backdrop & LANES);
    let green = mix((surface >> 8) & 0xff, (backdrop >> 8) & 0xff) & 0xff;
    (red_blue | (green << 8) | 0xff00_0000).to_le_bytes()
}

fn cover(width: u32, height: u32, into_width: u32, into_height: u32) -> (Vec<usize>, Vec<usize>) {
    let scale = (into_width as f64 / width as f64).max(into_height as f64 / height as f64);
    let axis = |input: u32, output: u32| {
        let start = (input as f64 - output as f64 / scale) * 0.5;
        (0..output).map(|at| ((start + (at as f64 + 0.5) / scale) as usize).min(input as usize - 1)).collect()
    };
    (axis(width, into_width), axis(height, into_height))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn picker_accepts_only_supported_image_basenames() {
        assert!(image_name("山水.JpEg"));
        assert!(image_name("paper.png"));
        assert!(image_name("paper.webp"));
        for bad in ["../paper.png", "/paper.png", "dir/paper.jpg", "song.mp3", "paper\n.png"] {
            assert!(!image_name(bad), "{bad:?}");
        }
    }

    #[test]
    fn png_round_trip_keeps_alpha_and_theme_masks_leave_foreground_intact() {
        let original = Wallpaper { width: 2, height: 1, pixels: Arc::from([220, 0, 0, 255, 220, 0, 0, 0]) };
        let mut png = Vec::new();
        original.write_png(&mut png).unwrap();
        let wallpaper = Wallpaper::decode(&png, (4, 2)).unwrap();
        assert!(Wallpaper::decode(&png[..12], (4, 2)).is_err());
        for (background, dark) in [(Rgba::rgb(243, 243, 243), false), (Rgba::rgb(0, 0, 0), true)] {
            let mut canvas = Canvas::new(4, 2);
            canvas.clear(background.with_alpha(0));
            let foreground = Rgba::rgb(13, 151, 61);
            canvas.fill_rect(1.0, 0.0, 1.0, 1.0, foreground);
            let previous = canvas.data.clone();
            Backdrop::get(&mut None, &wallpaper, &canvas, background, dark).paint(&mut canvas);
            assert_ne!(canvas.data[..4], previous[..4]);
            assert_eq!(canvas.data[4..8], previous[4..8]);
            assert_eq!(canvas.data[8..16], [background.r, background.g, background.b, 255].repeat(2));
        }
    }

    #[test]
    fn translucent_surfaces_show_the_wallpaper_without_fading_opaque_ink() {
        let wallpaper = Wallpaper { width: 4, height: 1, pixels: Arc::from([200, 140, 220, 255].repeat(4)) };
        for theme in [crate::theme::Theme::light(4, 1, 1.0), crate::theme::Theme::dark(4, 1, 1.0)] {
            let glass = theme.with_wallpaper();
            let mut canvas = Canvas::new(4, 1);
            canvas.clear(glass.pal.bg);
            canvas.fill_rect(1.0, 0.0, 1.0, 1.0, glass.pal.card);
            canvas.fill_rect(2.0, 0.0, 1.0, 1.0, glass.pal.search);
            canvas.fill_rect(3.0, 0.0, 1.0, 1.0, theme.pal.card);
            Backdrop::get(&mut None, &wallpaper, &canvas, theme.pal.bg, theme.dark).paint(&mut canvas);
            let pixels = canvas.data.as_chunks::<4>().0;
            assert!(pixels.iter().all(|pixel| pixel[3] == 255));
            assert_ne!(pixels[0][0], theme.pal.bg.r);
            assert_ne!(pixels[1][0], theme.pal.card.r);
            assert_ne!(pixels[2][0], theme.pal.search.r);
            assert_eq!(pixels[3], [theme.pal.card.r, theme.pal.card.g, theme.pal.card.b, 255]);
            assert!(glass.pal.card.a < glass.pal.search.a && glass.pal.search.a < glass.pal.track.a);
            assert_eq!(glass.pal.text, theme.pal.text);
        }
    }

    #[test]
    fn wallpaper_spans_copy_clear_pixels_and_blend_mixed_pixels() {
        let mut panel = [[150, 210, 90, 0]; 51];
        let backdrop = std::array::from_fn::<_, 51, _>(|i| [i as u8, 60, 120, 255]);
        for pixel in &mut panel[16..] {
            pixel[3] = 128;
        }
        panel[20][3] = 255;
        let expected = std::array::from_fn::<_, 51, _>(|i| flatten(panel[i], backdrop[i], panel[i][3].into()));
        flatten_pixels(panel.as_flattened_mut(), backdrop.as_flattened());
        assert_eq!(panel, expected);
    }

    #[test]
    fn cached_backdrop_matches_the_per_frame_composite() {
        let source = Wallpaper {
            width: 3,
            height: 5,
            pixels: (0..60).map(|index| (index * 41 + 3) as u8).collect(),
        };
        let alternate = Wallpaper { pixels: Arc::from([80; 60]), ..source.clone() };
        let mut cache = None;
        for (paper, dark, background, height) in [
            (&source, false, Rgba::rgb(243, 243, 243), 17),
            (&source, false, Rgba::rgb(243, 243, 243), 17),
            (&source, false, Rgba::rgb(255, 255, 255), 17),
            (&source, true, Rgba::rgb(0, 0, 0), 17),
            (&alternate, true, Rgba::rgb(0, 0, 0), 17),
            (&alternate, true, Rgba::rgb(0, 0, 0), 21),
        ] {
            let width = 23;
            let mut canvas = Canvas::new(width, height);
            for (index, pixel) in canvas.data.as_chunks_mut::<4>().0.iter_mut().enumerate() {
                *pixel = [12, 231, index as u8, index as u8];
            }
            let mut expected = canvas.data.clone();
            let (xs, ys) = cover(paper.width, paper.height, width, height);
            for y in 2..height as usize - 1 {
                for (x, &source_x) in xs.iter().enumerate() {
                    let start = (ys[y] * paper.width as usize + source_x) * 4;
                    let image = &paper.pixels[start..start + 4];
                    let pixel = &mut expected[(y * width as usize + x) * 4..][..4];
                    let alpha = (u32::from(image[3]) * if dark { 115 } else { 100 } + 127) / 255;
                    let surface_alpha = u32::from(pixel[3]);
                    for (channel, base) in [background.r, background.g, background.b].into_iter().enumerate() {
                        let backdrop = (u32::from(base) * (255 - alpha) + u32::from(image[channel]) * alpha + 127) / 255;
                        pixel[channel] = ((u32::from(pixel[channel]) * surface_alpha + backdrop * (255 - surface_alpha) + 127) / 255) as u8;
                    }
                    pixel[3] = 255;
                }
            }
            Backdrop::get(&mut cache, paper, &canvas, background, dark).paint_rows(&mut canvas, 2..height - 1);
            assert_eq!(canvas.data, expected);
        }
    }

    #[test]
    fn wallpaper_jpeg_import_survives_without_the_source() {
        let source = include_bytes!("../../../assets/hero.jpg");
        let screen = (1080, 2340);
        let wallpaper = Wallpaper::decode(source, screen).unwrap();
        assert!(wallpaper.width <= MAX_SAVED_WIDTH && wallpaper.height <= MAX_SAVED_HEIGHT);
        assert!(wallpaper.pixels.as_chunks::<4>().0.iter().all(|pixel| pixel[3] == 255));
        let mut saved = Vec::new();
        wallpaper.write_saved("山水.JPG", &mut saved).unwrap();
        assert_eq!(Wallpaper::read_saved(&saved, screen).unwrap(), ("山水.JPG".into(), wallpaper));
        assert!(Wallpaper::read_saved(&saved[..4], screen).is_err());
    }

    #[test]
    fn fused_compose_matches_put_rows_then_paint_rows() {
        let (w, h) = (37, 290);
        let source = Wallpaper {
            width: 5,
            height: 7,
            pixels: (0..(5 * 7 * 4)).map(|i| (i * 53 + 17) as u8).collect(),
        };
        let mut src = Canvas::new(w, h + 20);
        for (i, px) in src.data.as_chunks_mut::<4>().0.iter_mut().enumerate() {
            let a = match i % 5 {
                0 => 0,
                1 => 255,
                2 => 144,
                3 => 166,
                _ => (i * 29) as u8,
            };
            *px = [(i * 11) as u8, (i * 23) as u8, (i * 31) as u8, a];
        }
        let mut expected = Canvas::filled(w, h, Rgba::rgb(0, 0, 0).with_alpha(0));
        let mut actual = expected.clone();
        let mut cache = None;
        let backdrop = Backdrop::get(&mut cache, &source, &expected, Rgba::rgb(243, 243, 243), false);
        expected.put_rows(&src, 5, 265, 10);
        backdrop.paint_rows(&mut expected, 10..270);
        backdrop.compose_rows(&mut actual, &src, 5, 265, 10);
        assert_eq!(actual.data, expected.data);

        for color in [Rgba::rgb(12, 34, 56).with_alpha(0), Rgba::rgb(12, 34, 56), Rgba::rgb(12, 34, 56).with_alpha(144)] {
            let mut e = Canvas::new(w, h);
            let mut a = Canvas::new(w, h);
            e.fill_rect(0.0, 20.0, w as f32, 200.0, color);
            backdrop.paint_rows(&mut e, 20..220);
            backdrop.fill_rect_rows(&mut a, 20.0, 200.0, color);
            assert_eq!(a.data, e.data, "fill_rect_rows color={color:?}");
        }
    }
}
