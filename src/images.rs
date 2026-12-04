//! Kitty graphics protocol support: PNG decoding for libghostty-vt and
//! extraction of stored images / placements as PNG payloads.

use crate::error::{Result, VtermError};
use libghostty_vt::{
    Terminal,
    alloc::{Allocator, Bytes},
    kitty::graphics::{
        self, Compression, DecodePng, DecodedImage, Graphics, Image, ImageFormat,
        PlacementIterator,
    },
};
use serde::Serialize;

/// Virtual cell size in pixels. Reported to the child via TIOCGWINSZ and
/// XTWINOPS so image tools can size their output, and used by libghostty-vt
/// to map image pixels onto grid cells.
pub const CELL_WIDTH_PX: u32 = 10;
pub const CELL_HEIGHT_PX: u32 = 20;

/// Upper bound on memory used to store kitty images per terminal.
pub const STORAGE_LIMIT_BYTES: u64 = 64 * 1024 * 1024;

/// Install our PNG decoder. The decoder slot is thread-local in
/// libghostty-vt, so this must run on the thread that owns the terminal.
pub fn install_png_decoder() -> Result<()> {
    graphics::set_png_decoder(Some(Box::new(PngDecoder)))?;
    Ok(())
}

/// Decodes PNG into the 8-bit RGBA buffer libghostty-vt expects.
struct PngDecoder;

impl DecodePng for PngDecoder {
    fn decode_png<'alloc>(
        &mut self,
        alloc: &'alloc Allocator<'_>,
        data: &[u8],
    ) -> Option<DecodedImage<'alloc>> {
        let (width, height, rgba) = decode_png_rgba(data)?;
        let mut bytes = Bytes::new_with_alloc(alloc, rgba.len()).ok()?;
        bytes.copy_from_slice(&rgba);
        Some(DecodedImage { width, height, data: bytes })
    }
}

fn decode_png_rgba(data: &[u8]) -> Option<(u32, u32, Vec<u8>)> {
    use png::{BitDepth, ColorType, Transformations};
    let mut decoder = png::Decoder::new(std::io::Cursor::new(data));
    // EXPAND: palette -> RGB(A), low-bit gray -> 8-bit, tRNS -> alpha.
    decoder.set_transformations(Transformations::EXPAND | Transformations::STRIP_16);
    let mut reader = decoder.read_info().ok()?;
    let mut buf = vec![0u8; reader.output_buffer_size()?];
    let info = reader.next_frame(&mut buf).ok()?;
    if info.bit_depth != BitDepth::Eight {
        return None;
    }
    buf.truncate(info.buffer_size());
    let px = (info.width as usize) * (info.height as usize);
    let rgba = match info.color_type {
        ColorType::Rgba => buf,
        ColorType::Rgb => {
            let mut out = Vec::with_capacity(px * 4);
            for c in buf.chunks_exact(3) {
                out.extend_from_slice(&[c[0], c[1], c[2], 0xff]);
            }
            out
        }
        ColorType::GrayscaleAlpha => {
            let mut out = Vec::with_capacity(px * 4);
            for c in buf.chunks_exact(2) {
                out.extend_from_slice(&[c[0], c[0], c[0], c[1]]);
            }
            out
        }
        ColorType::Grayscale => {
            let mut out = Vec::with_capacity(px * 4);
            for &g in &buf {
                out.extend_from_slice(&[g, g, g, 0xff]);
            }
            out
        }
        ColorType::Indexed => return None,
    };
    (rgba.len() == px * 4).then_some((info.width, info.height, rgba))
}

#[derive(Debug, Serialize, Clone, Copy)]
pub struct Rect {
    pub x: u32,
    pub y: u32,
    pub width: u32,
    pub height: u32,
}

/// One kitty-graphics placement as seen in the current viewport.
#[derive(Debug, Serialize, Clone)]
pub struct ImagePlacement {
    pub image_id: u32,
    pub placement_id: u32,
    /// Unicode-placeholder placement: the image is drawn wherever the
    /// placeholder characters are (see `image_rows`), not at `row`/`col`.
    #[serde(rename = "virtual")]
    pub is_virtual: bool,
    pub z: i32,
    /// Viewport position of the top-left cell. `row` may be negative when the
    /// image is partially scrolled off the top. Absent for virtual or
    /// off-screen placements.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub row: Option<i32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub col: Option<i32>,
    pub visible: bool,
    pub grid_cols: u32,
    pub grid_rows: u32,
    /// Rendered size in pixels (at the virtual cell size).
    pub pixel_width: u32,
    pub pixel_height: u32,
    pub image_width: u32,
    pub image_height: u32,
    pub format: &'static str,
    /// Source rectangle of the image shown by this placement.
    pub source: Rect,
}

/// PNG-encoded pixel data for one image (or a crop of it).
#[derive(Debug, Clone)]
pub struct EncodedImage {
    pub image_id: u32,
    pub placement_id: u32,
    pub png: Vec<u8>,
}

fn format_name(f: ImageFormat) -> &'static str {
    match f {
        ImageFormat::Rgb => "rgb",
        ImageFormat::Rgba => "rgba",
        ImageFormat::Png => "png",
        ImageFormat::GrayAlpha => "gray_alpha",
        ImageFormat::Gray => "gray",
        _ => "unknown",
    }
}

/// Enumerate placements in the active screen. When `with_pixels` is true,
/// also PNG-encode the source rect of every placement that is visible in the
/// viewport (virtual placements are encoded once per image, uncropped).
pub fn collect(
    terminal: &Terminal<'_, '_>,
    with_pixels: bool,
) -> Result<(Vec<ImagePlacement>, Vec<EncodedImage>)> {
    let gfx = terminal.kitty_graphics()?;
    let mut placements = Vec::new();
    let mut encoded = Vec::new();
    if gfx.generation()? == 0 {
        return Ok((placements, encoded));
    }
    let mut virtual_done: Vec<u32> = Vec::new();
    let mut it = PlacementIterator::new()?;
    let mut iter = it.update(&gfx)?;
    while let Some(p) = iter.next() {
        let image_id = p.image_id()?;
        let Some(image) = gfx.image(image_id) else { continue };
        let info = p.placement_render_info(&image, terminal)?;
        let is_virtual = p.is_virtual()?;
        let source = Rect {
            x: info.source_x,
            y: info.source_y,
            width: info.source_width,
            height: info.source_height,
        };
        let placement = ImagePlacement {
            image_id,
            placement_id: p.placement_id()?,
            is_virtual,
            z: p.z()?,
            row: info.viewport_visible.then_some(info.viewport_row),
            col: info.viewport_visible.then_some(info.viewport_col),
            visible: info.viewport_visible,
            grid_cols: info.grid_cols,
            grid_rows: info.grid_rows,
            pixel_width: info.pixel_width,
            pixel_height: info.pixel_height,
            image_width: image.width()?,
            image_height: image.height()?,
            format: format_name(image.format()?),
            source,
        };
        if with_pixels {
            if is_virtual && !virtual_done.contains(&image_id) {
                virtual_done.push(image_id);
                encoded.push(EncodedImage {
                    image_id,
                    placement_id: placement.placement_id,
                    png: encode_png(&image, None)?,
                });
            } else if info.viewport_visible {
                encoded.push(EncodedImage {
                    image_id,
                    placement_id: placement.placement_id,
                    png: encode_png(&image, Some(source))?,
                });
            }
        }
        placements.push(placement);
    }
    Ok((placements, encoded))
}

/// Metadata about a stored image, independent of any placement.
#[derive(Debug, Serialize)]
pub struct ImageInfo {
    pub image_id: u32,
    pub image_number: u32,
    pub width: u32,
    pub height: u32,
    pub format: &'static str,
}

/// Fetch a stored image by id as a full, uncropped PNG.
pub fn fetch(terminal: &Terminal<'_, '_>, image_id: u32) -> Result<(ImageInfo, Vec<u8>)> {
    let gfx: Graphics<'_> = terminal.kitty_graphics()?;
    let image = gfx
        .image(image_id)
        .ok_or_else(|| VtermError::Other(format!("no kitty image with id {image_id}")))?;
    let info = ImageInfo {
        image_id,
        image_number: image.number()?,
        width: image.width()?,
        height: image.height()?,
        format: format_name(image.format()?),
    };
    Ok((info, encode_png(&image, None)?))
}

/// Encode a stored image (optionally cropped to `crop`) as PNG.
fn encode_png(image: &Image<'_>, crop: Option<Rect>) -> Result<Vec<u8>> {
    use png::ColorType;
    if image.compression()? != Compression::None {
        return Err(VtermError::Other("image data is still compressed".into()));
    }
    let width = image.width()?;
    let height = image.height()?;
    let data = image.data()?;
    let (color, bpp) = match image.format()? {
        // Already PNG: only possible if the terminal stored it undecoded.
        ImageFormat::Png => return Ok(data.to_vec()),
        ImageFormat::Rgb => (ColorType::Rgb, 3),
        ImageFormat::Rgba => (ColorType::Rgba, 4),
        ImageFormat::GrayAlpha => (ColorType::GrayscaleAlpha, 2),
        ImageFormat::Gray => (ColorType::Grayscale, 1),
        #[allow(unreachable_patterns)]
        _ => return Err(VtermError::Other("unsupported image format".into())),
    };
    let stride = width as usize * bpp;
    if data.len() < stride * height as usize {
        return Err(VtermError::Other("image data shorter than its dimensions".into()));
    }

    // Clamp crop to image bounds; fall back to the whole image if empty.
    let r = crop
        .map(|r| {
            let x = r.x.min(width);
            let y = r.y.min(height);
            Rect {
                x,
                y,
                width: r.width.min(width - x),
                height: r.height.min(height - y),
            }
        })
        .filter(|r| r.width > 0 && r.height > 0)
        .unwrap_or(Rect { x: 0, y: 0, width, height });

    let pixels: Vec<u8> = if r.x == 0 && r.y == 0 && r.width == width && r.height == height {
        data[..stride * height as usize].to_vec()
    } else {
        let row_len = r.width as usize * bpp;
        let mut out = Vec::with_capacity(row_len * r.height as usize);
        for y in r.y..r.y + r.height {
            let start = y as usize * stride + r.x as usize * bpp;
            out.extend_from_slice(&data[start..start + row_len]);
        }
        out
    };

    let mut png_bytes = Vec::new();
    {
        let mut enc = png::Encoder::new(&mut png_bytes, r.width, r.height);
        enc.set_color(color);
        enc.set_depth(png::BitDepth::Eight);
        let mut w = enc
            .write_header()
            .map_err(|e| VtermError::Other(format!("png encode: {e}")))?;
        w.write_image_data(&pixels)
            .map_err(|e| VtermError::Other(format!("png encode: {e}")))?;
    }
    Ok(png_bytes)
}
