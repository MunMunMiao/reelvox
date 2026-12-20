//! Cover image decoding, data-URI parsing, and fast downscaling for GPU upload.

use gpui_kit::RenderImage;
use rv_app::AppService;
use std::sync::Arc;

use super::cover_store::{COVER_THUMBNAIL_MAX_EDGE, CachedCover, CoverKey};

const MEDIA_SCHEME_PREFIX: &str = "rv-media://";

const B64_INVALID: u8 = 0xFF;
const B64_PAD: u8 = 0xFE;
const B64_WS: u8 = 0xFD;

const BASE64_LUT: [u8; 256] = {
    let mut lut = [B64_INVALID; 256];
    let mut b = b'A';
    while b <= b'Z' {
        lut[b as usize] = b - b'A';
        b += 1;
    }
    b = b'a';
    while b <= b'z' {
        lut[b as usize] = b - b'a' + 26;
        b += 1;
    }
    b = b'0';
    while b <= b'9' {
        lut[b as usize] = b - b'0' + 52;
        b += 1;
    }
    lut[b'+' as usize] = 62;
    lut[b'/' as usize] = 63;
    lut[b'=' as usize] = B64_PAD;
    lut[b' ' as usize] = B64_WS;
    lut[b'\t' as usize] = B64_WS;
    lut[b'\n' as usize] = B64_WS;
    lut[b'\r' as usize] = B64_WS;
    lut[0x0C] = B64_WS;
    lut
};

const HEX_INVALID: u8 = 0xFF;

const HEX_LUT: [u8; 256] = {
    let mut lut = [HEX_INVALID; 256];
    let mut b = b'0';
    while b <= b'9' {
        lut[b as usize] = b - b'0';
        b += 1;
    }
    b = b'A';
    while b <= b'F' {
        lut[b as usize] = b - b'A' + 10;
        b += 1;
    }
    b = b'a';
    while b <= b'f' {
        lut[b as usize] = b - b'a' + 10;
        b += 1;
    }
    lut
};

pub(super) struct DecodedCoverTier {
    pub(super) image: Arc<RenderImage>,
    /// True when `image` was not downscaled relative to the decoded source.
    pub(super) full_res: bool,
    /// Optional 128 px thumbnail derived alongside the requested tier.
    pub(super) thumb: Option<CachedCover>,
}

pub(super) fn media_cover_request(src: &str) -> Option<CoverKey> {
    if !src
        .get(..MEDIA_SCHEME_PREFIX.len())
        .is_some_and(|prefix| prefix.eq_ignore_ascii_case(MEDIA_SCHEME_PREFIX))
    {
        return None;
    }
    let url = url::Url::parse(src).ok()?;
    if url.scheme() != "rv-media"
        || url.host_str() != Some("cover")
        || !url.username().is_empty()
        || url.password().is_some()
        || url.port().is_some()
    {
        return None;
    }
    let id: i64 = url.path().strip_prefix('/')?.parse().ok()?;
    let version = url
        .query_pairs()
        .find(|(name, _)| name == "v")
        .map(|(_, value)| value.into_owned());
    (id > 0).then_some((id, version))
}

pub(crate) fn viewer_source_allowed(src: &str) -> bool {
    media_cover_request(src).is_some() || inline_image_payload(src).is_some()
}

pub(super) fn inline_image_payload(src: &str) -> Option<(bool, &str)> {
    const MAX_INLINE_URI_BYTES: usize = 32 * 1024 * 1024;
    if src.len() > MAX_INLINE_URI_BYTES {
        return None;
    }
    let data = src.get(5..).filter(|_| {
        src.get(..5)
            .is_some_and(|prefix| prefix.eq_ignore_ascii_case("data:"))
    })?;
    let (header, payload) = data.split('#').next()?.split_once(',')?;
    let mime = header.split(';').next()?;
    if !mime
        .get(..6)
        .is_some_and(|prefix| prefix.eq_ignore_ascii_case("image/"))
        || mime.len() == 6
    {
        return None;
    }
    let is_base64 = header
        .rsplit_once(';')
        .is_some_and(|(_, encoding)| encoding.eq_ignore_ascii_case("base64"));
    Some((is_base64, payload))
}

#[inline(always)]
fn pack_b64_group(group: [u8; 4]) -> [u8; 3] {
    [
        (group[0] << 2) | (group[1] >> 4),
        (group[1] << 4) | (group[2] >> 2),
        (group[2] << 6) | group[3],
    ]
}

#[derive(Default)]
struct Base64DecoderState {
    group: [u8; 4],
    group_len: usize,
    pad_digits: usize,
    saw_pad: bool,
    done_after_pad: bool,
}

impl Base64DecoderState {
    #[inline]
    fn fast_block(&self) -> bool {
        self.group_len == 0 && !self.saw_pad && !self.done_after_pad
    }

    #[inline]
    fn step(&mut self, byte: u8, mut emit: impl FnMut(&[u8])) -> Option<()> {
        let code = BASE64_LUT[byte as usize];
        if code == B64_WS {
            return Some(());
        }
        if code == B64_INVALID || self.done_after_pad {
            return None;
        }
        if code == B64_PAD {
            if self.group_len < 2 || self.group_len >= 4 {
                return None;
            }
            if !self.saw_pad {
                self.pad_digits = self.group_len;
                self.saw_pad = true;
            }
            self.group[self.group_len] = 0;
            self.group_len += 1;
            if self.group_len == 4 {
                let bytes = pack_b64_group(self.group);
                emit(&bytes[..self.pad_digits - 1]);
                self.group = [0; 4];
                self.group_len = 0;
                self.saw_pad = false;
                self.done_after_pad = true;
            }
            return Some(());
        }
        if self.saw_pad {
            return None;
        }
        self.group[self.group_len] = code;
        self.group_len += 1;
        if self.group_len == 4 {
            let bytes = pack_b64_group(self.group);
            emit(&bytes);
            self.group = [0; 4];
            self.group_len = 0;
        }
        Some(())
    }

    #[inline]
    fn finish(mut self, mut emit: impl FnMut(&[u8])) -> Option<()> {
        if self.saw_pad || self.group_len == 1 {
            return None;
        }
        if self.group_len >= 2 {
            self.group[self.group_len..].fill(0);
            let bytes = pack_b64_group(self.group);
            emit(&bytes[..self.group_len - 1]);
        }
        Some(())
    }
}

pub(super) fn decode_base64_slice(input: &[u8]) -> Option<Vec<u8>> {
    let mut out = Vec::with_capacity((input.len() / 4 + 1) * 3);
    let mut state = Base64DecoderState::default();
    let mut i = 0;
    while i < input.len() {
        if state.fast_block() && i + 4 <= input.len() {
            let a = BASE64_LUT[input[i] as usize];
            let b = BASE64_LUT[input[i + 1] as usize];
            let c = BASE64_LUT[input[i + 2] as usize];
            let d = BASE64_LUT[input[i + 3] as usize];
            if (a | b | c | d) < 64 {
                out.extend_from_slice(&pack_b64_group([a, b, c, d]));
                i += 4;
                continue;
            }
        }
        state.step(input[i], |chunk| out.extend_from_slice(chunk))?;
        i += 1;
    }
    state.finish(|chunk| out.extend_from_slice(chunk))?;
    Some(out)
}

pub(super) fn decode_base64_in_place(buf: &mut Vec<u8>) -> Option<()> {
    let mut state = Base64DecoderState::default();
    let mut r = 0;
    let mut w = 0;
    while r < buf.len() {
        if state.fast_block() && r + 4 <= buf.len() {
            let a = BASE64_LUT[buf[r] as usize];
            let b = BASE64_LUT[buf[r + 1] as usize];
            let c = BASE64_LUT[buf[r + 2] as usize];
            let d = BASE64_LUT[buf[r + 3] as usize];
            if (a | b | c | d) < 64 {
                let packed = pack_b64_group([a, b, c, d]);
                buf[w..w + 3].copy_from_slice(&packed);
                w += 3;
                r += 4;
                continue;
            }
        }
        let byte = buf[r];
        state.step(byte, |chunk| {
            buf[w..w + chunk.len()].copy_from_slice(chunk);
            w += chunk.len();
        })?;
        r += 1;
    }
    state.finish(|chunk| {
        buf[w..w + chunk.len()].copy_from_slice(chunk);
        w += chunk.len();
    })?;
    buf.truncate(w);
    Some(())
}

pub(super) fn percent_decode_bytes(raw: &[u8]) -> Option<Vec<u8>> {
    let mut bytes = Vec::with_capacity(raw.len());
    let mut i = 0;
    while i < raw.len() {
        let byte = raw[i];
        if byte == b'%' {
            let hi = HEX_LUT[*raw.get(i + 1)? as usize];
            let lo = HEX_LUT[*raw.get(i + 2)? as usize];
            if (hi | lo) >= 16 {
                return None;
            }
            bytes.push((hi << 4) | lo);
            i += 3;
        } else {
            bytes.push(byte);
            i += 1;
        }
    }
    Some(bytes)
}

pub(super) fn decode_inline_image(src: &str) -> Option<Arc<RenderImage>> {
    let (base64, payload) = inline_image_payload(src)?;
    let raw = payload.as_bytes();
    if !raw.contains(&b'%') {
        return if base64 {
            let decoded = decode_base64_slice(raw)?;
            decode_cover_full(&decoded)
        } else {
            decode_cover_full(raw)
        };
    }
    let mut bytes = percent_decode_bytes(raw)?;
    if base64 {
        decode_base64_in_place(&mut bytes)?;
    }
    decode_cover_full(&bytes)
}

pub(super) fn read_verified_cover_bytes(
    app: &AppService,
    track_id: i64,
    requested: Option<&str>,
) -> Option<Vec<u8>> {
    let resolved = app.resolve_cover(track_id).ok().flatten()?;
    let bytes = std::fs::read(resolved.file_path).ok()?;
    // Track rows carry the full hash. The audio cache also exposes its shorter version.
    if let Some(version) = requested
        && version != resolved.version
        && version != rv_db::cover_hash(&bytes)
    {
        return None;
    }
    Some(bytes)
}

fn decode_dynamic_image(bytes: &[u8]) -> Option<image::DynamicImage> {
    let mut reader = image::ImageReader::new(std::io::Cursor::new(bytes))
        .with_guessed_format()
        .ok()?;
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(16_384);
    limits.max_image_height = Some(16_384);
    limits.max_alloc = Some(256 * 1024 * 1024);
    reader.limits(limits);
    reader.decode().ok()
}

fn fit_dimensions(width: u32, height: u32, max_edge: u32) -> (u32, u32) {
    if width <= max_edge && height <= max_edge {
        return (width, height);
    }
    let wratio = f64::from(max_edge) / f64::from(width);
    let hratio = f64::from(max_edge) / f64::from(height);
    let ratio = wratio.min(hratio);
    let nw = ((f64::from(width) * ratio).round() as u64).max(1) as u32;
    let nh = ((f64::from(height) * ratio).round() as u64).max(1) as u32;
    (nw, nh)
}

/// Fast anti-aliased downscale of a [`image::DynamicImage`].
///
/// Uses the non-generic [`image::DynamicImage::thumbnail`] (single-pass row-major integer area
/// average, zero f32 buffer) for `>= 2×` reductions and [`image::DynamicImage::resize`] with
/// `FilterType::Triangle` when the target is close to the source size so neither aliases.
fn downscale_dynamic(image: &image::DynamicImage, max_edge: u32) -> image::DynamicImage {
    let (w, h) = (image.width(), image.height());
    let (target_w, target_h) = fit_dimensions(w, h, max_edge);
    if w >= target_w.saturating_mul(2) && h >= target_h.saturating_mul(2) {
        image.thumbnail_exact(target_w, target_h)
    } else {
        image.resize_exact(target_w, target_h, image::imageops::FilterType::Triangle)
    }
}

/// Convert RGB8 directly into GPUI's BGRA8 `RenderImage` in a single pass.
fn render_image_from_rgb(rgb: &image::RgbImage) -> Arc<RenderImage> {
    let (w, h) = rgb.dimensions();
    let src = rgb.as_raw();
    let mut dst = vec![255u8; (w as usize) * (h as usize) * 4];
    for (s, d) in src
        .as_chunks::<3>()
        .0
        .iter()
        .zip(dst.as_chunks_mut::<4>().0)
    {
        d[0] = s[2];
        d[1] = s[1];
        d[2] = s[0];
    }
    let bgra =
        image::RgbaImage::from_raw(w, h, dst).expect("BGRA buffer matches RGB image dimensions");
    Arc::new(RenderImage::new([image::Frame::new(bgra)]))
}

/// Convert an owned RGBA8 buffer into GPUI's BGRA8 `RenderImage` in-place without cloning.
fn render_image_from_rgba(mut rgba: image::RgbaImage) -> Arc<RenderImage> {
    for pixel in rgba.as_chunks_mut::<4>().0 {
        pixel.swap(0, 2);
    }
    Arc::new(RenderImage::new([image::Frame::new(rgba)]))
}

fn render_image_from_dynamic(image: image::DynamicImage) -> Arc<RenderImage> {
    match image {
        image::DynamicImage::ImageRgb8(rgb) => render_image_from_rgb(&rgb),
        other => render_image_from_rgba(other.into_rgba8()),
    }
}

fn decode_cover_full(bytes: &[u8]) -> Option<Arc<RenderImage>> {
    decode_dynamic_image(bytes).map(render_image_from_dynamic)
}

pub(super) fn decode_cover_thumbnail(bytes: &[u8]) -> Option<(Arc<RenderImage>, bool)> {
    let decoded = decode_cover_tier_and_thumb(bytes, Some(COVER_THUMBNAIL_MAX_EDGE), false)?;
    Some((decoded.image, decoded.full_res))
}

pub(super) fn decode_cover_full_and_thumb(bytes: &[u8]) -> Option<(Arc<RenderImage>, CachedCover)> {
    let decoded = decode_cover_tier_and_thumb(bytes, None, true)?;
    let thumb = decoded.thumb.unwrap_or_else(|| CachedCover {
        image: Some(Arc::clone(&decoded.image)),
        full_res: decoded.full_res,
    });
    Some((decoded.image, thumb))
}

/// Decode a cover image to `max_edge` (or native resolution when `None`) and optionally derive
/// a 128 px thumbnail from the already-downscaled buffer in the same pass.
pub(super) fn decode_cover_tier_and_thumb(
    bytes: &[u8],
    max_edge: Option<u32>,
    need_thumb: bool,
) -> Option<DecodedCoverTier> {
    let image = decode_dynamic_image(bytes)?;
    let (src_w, src_h) = (image.width(), image.height());
    let fits_thumb = src_w <= COVER_THUMBNAIL_MAX_EDGE && src_h <= COVER_THUMBNAIL_MAX_EDGE;
    if fits_thumb {
        let full = render_image_from_dynamic(image);
        let thumb = need_thumb.then(|| CachedCover {
            image: Some(Arc::clone(&full)),
            full_res: true,
        });
        return Some(DecodedCoverTier {
            image: full,
            full_res: true,
            thumb,
        });
    }

    let (tier_dynamic, tier_full_res) = match max_edge {
        Some(limit) if src_w > limit || src_h > limit => (downscale_dynamic(&image, limit), false),
        _ => (image, true),
    };
    let thumb = need_thumb.then(|| {
        let thumb_dynamic = downscale_dynamic(&tier_dynamic, COVER_THUMBNAIL_MAX_EDGE);
        CachedCover {
            image: Some(render_image_from_dynamic(thumb_dynamic)),
            full_res: false,
        }
    });
    let tier_image = render_image_from_dynamic(tier_dynamic);
    Some(DecodedCoverTier {
        image: tier_image,
        full_res: tier_full_res,
        thumb,
    })
}
