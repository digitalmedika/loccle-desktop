use std::{
    collections::HashMap,
    fs::{self, File},
    io::{BufReader, BufWriter, Read, Write},
    path::Path,
    time::{Duration, Instant},
};

use cosmic_text::{
    Align, Attrs, Buffer, Color, Family, FontSystem, Metrics, Shaping, SwashCache, Weight,
};
use image::{
    AnimationDecoder, DynamicImage, ImageFormat, Rgba, RgbaImage, codecs::gif::GifDecoder, imageops,
};
use muxide::api::{Muxer, MuxerBuilder, MuxerStats, VideoCodec};
use openh264::{
    OpenH264API, Timestamp,
    encoder::{
        BitRate, Complexity, Encoder as H264Encoder, EncoderConfig, FrameRate, FrameType,
        IntraFramePeriod, RateControlMode, UsageType, VuiConfig,
    },
    formats::{RgbaSliceU8, YUVBuffer},
};
use resvg::{
    tiny_skia::{
        Color as SkiaColor, FillRule, LineCap, LineJoin, Paint, PathBuilder, Pixmap, Stroke,
        Transform,
    },
    usvg,
};
use tokio_util::sync::CancellationToken;

use super::{
    BoxError, CameraMotion, CounterSpec, ImageFit, MAX_OUTPUT_BYTES, MotionClip, MotionSpec,
    PendingMotion, Scene, ShapeKind, ShapeLayer, ShapeLoop, ShapeSpec, Store, TextAnimation,
    TextOverlay, TextPosition, ThemePalette, Transition, ValidatedSpec, VideoFormat, parse_color,
};
use crate::artifacts::{ImageFile, ImageStore};

const RENDER_TIMEOUT: Duration = Duration::from_secs(120);
const PREVIEW_MAX_WIDTH: u32 = 480;
const PREVIEW_MAX_FPS: u32 = 12;
const GIF_QUANT_SPEED: i32 = 10;
const PREVIEW_GIF_QUANT_SPEED: i32 = 15;
const GRAIN_TILE_SIZE: usize = 128;

struct PreparedScene {
    start_ms: u32,
    end_ms: u32,
    duration_ms: u32,
    transition: Transition,
    transition_ms: u32,
    motion: CameraMotion,
    has_image: bool,
    hero_color: [u8; 4],
    base_frame: Vec<u8>,
    overscan: Option<RgbaImage>,
    ambient_orbs: Vec<AmbientOrb>,
    shapes: Vec<PreparedShape>,
    text: Option<PreparedSceneText>,
}

struct PreparedShape {
    kind: ShapeKind,
    layer: ShapeLayer,
    sprite: RgbaImage,
    glow: Option<RgbaImage>,
    from_x_px: f32,
    to_x_px: f32,
    from_y_px: f32,
    to_y_px: f32,
    from_scale: f32,
    to_scale: f32,
    from_rotation_rad: f32,
    to_rotation_rad: f32,
    base_opacity: f32,
    delay_ms: u32,
    loop_motion: ShapeLoop,
    phase: f32,
}

struct AmbientOrb {
    sprite: RgbaImage,
    base_x: f32,
    base_y: f32,
    amp_x: f32,
    amp_y: f32,
    freq_x: f32,
    freq_y: f32,
    phase: f32,
}

struct PreparedSceneText {
    animation: TextAnimation,
    hero_color: [u8; 4],
    backdrop: Option<RasterLayer>,
    kicker: Option<RasterLayer>,
    title: Option<AnimatedTextBlock>,
    highlight_pills: Vec<HighlightPill>,
    accent_bar: Option<AccentBar>,
    subtitle: Option<AnimatedTextBlock>,
    counter: Option<PreparedCounter>,
    bullets: Vec<RasterLayer>,
}

struct HighlightPill {
    x: i32,
    y: i32,
    word_index: usize,
    pill_sprite: RgbaImage,
    glow_sprite: RgbaImage,
    glow_pad_x: i32,
    glow_pad_y: i32,
}

struct PreparedCounter {
    frames: Vec<RasterLayer>,
    glow: RasterLayer,
    label: Option<RasterLayer>,
}

struct AccentBar {
    center_x: i32,
    y: i32,
    width: i32,
    height: i32,
    color: [u8; 4],
}

struct AnimatedTextBlock {
    full: RasterLayer,
    lines: Vec<TextLineSlice>,
    words: Vec<TextWordSlice>,
}

struct TextLineSlice {
    src_x: u32,
    src_y: u32,
    width: u32,
    height: u32,
    char_stops: Vec<u32>,
}

struct TextWordSlice {
    src_x: u32,
    src_y: u32,
    width: u32,
    height: u32,
}

struct PreparedOverlay {
    start_ms: u32,
    end_ms: u32,
    fade_ms: u32,
    animation: TextAnimation,
    accent_color: [u8; 4],
    backdrop: RasterLayer,
    text: AnimatedTextBlock,
}

struct RasterLayer {
    x: i32,
    y: i32,
    image: RgbaImage,
}

struct FilmPass {
    width: u32,
    height: u32,
    dark: bool,
    hero: [u8; 4],
    vignette_lut: Vec<u8>,
    grain_tile: Vec<i8>,
}

#[derive(Clone, Copy)]
enum SpringPreset {
    Smooth,
    Snappy,
    Bouncy,
    Counter,
}

pub(super) struct RenderContext<'a> {
    pub store: &'a Store,
    pub image_store: &'a ImageStore,
    pub images: &'a [ImageFile],
    pub spec: ValidatedSpec,
    pub cancel: &'a CancellationToken,
    pub on_progress: &'a (dyn Fn(&'static str) + Send + Sync),
}

enum ClipEncoder {
    Mp4 {
        video: Box<NativeMp4Encoder>,
        preview: PreviewGifSampler,
    },
    Gif(NativeGifEncoder),
}

struct NativeMp4Encoder {
    encoder: H264Encoder,
    muxer: Muxer<BufWriter<File>>,
    yuv: YUVBuffer,
    nal_buf: Vec<u8>,
    width: u32,
    height: u32,
    fps: u32,
}

impl NativeMp4Encoder {
    fn new(path: &Path, width: u32, height: u32, fps: u32) -> Result<Self, BoxError> {
        let api = OpenH264API::from_source();
        let config = EncoderConfig::new()
            .usage_type(UsageType::CameraVideoRealTime)
            .rate_control_mode(RateControlMode::Bufferbased)
            .bitrate(BitRate::from_bps(target_bitrate_bps(width, height, fps)))
            .max_frame_rate(FrameRate::from_hz(fps as f32))
            .skip_frames(false)
            .complexity(Complexity::Medium)
            .intra_frame_period(IntraFramePeriod::from_num_frames(fps.max(1)))
            .vui(VuiConfig::bt601())
            .debug(false);
        let encoder = H264Encoder::with_api_config(api, config)
            .map_err(|err| format!("Could not initialize native H.264 encoder: {err}"))?;

        let file = File::create(path)?;
        let writer = BufWriter::new(file);
        let muxer = MuxerBuilder::new(writer)
            .video(VideoCodec::H264, width, height, f64::from(fps))
            .with_fast_start(true)
            .build()
            .map_err(|err| format!("Could not initialize MP4 muxer: {err}"))?;

        Ok(Self {
            encoder,
            muxer,
            yuv: YUVBuffer::new(width as usize, height as usize),
            nal_buf: Vec::with_capacity(64 * 1024),
            width,
            height,
            fps,
        })
    }

    fn encode_frame(&mut self, frame_idx: u32, rgba: &[u8]) -> Result<(), BoxError> {
        self.yuv.read_rgba8(RgbaSliceU8::new(
            rgba,
            (self.width as usize, self.height as usize),
        ));
        if frame_idx == 0 {
            self.encoder.force_intra_frame();
        }
        let ts_ms = (u64::from(frame_idx) * 1000) / u64::from(self.fps);
        let bitstream = self
            .encoder
            .encode_at(&self.yuv, Timestamp::from_millis(ts_ms))
            .map_err(|err| format!("H.264 encode failed on frame {frame_idx}: {err}"))?;
        let mut frame_type = bitstream.frame_type();
        self.nal_buf.clear();
        bitstream.write_vec(&mut self.nal_buf);

        if self.nal_buf.is_empty() {
            self.encoder.force_intra_frame();
            let retry = self
                .encoder
                .encode_at(&self.yuv, Timestamp::from_millis(ts_ms))
                .map_err(|err| format!("H.264 retry encode failed on frame {frame_idx}: {err}"))?;
            frame_type = retry.frame_type();
            retry.write_vec(&mut self.nal_buf);
            if self.nal_buf.is_empty() {
                return Err(
                    format!("H.264 encoder produced an empty frame at {frame_idx}.").into(),
                );
            }
        }

        let is_keyframe = frame_idx == 0 || matches!(frame_type, FrameType::IDR | FrameType::I);
        let pts_secs = f64::from(frame_idx) / f64::from(self.fps);
        self.muxer
            .write_video(pts_secs, &self.nal_buf, is_keyframe)
            .map_err(|err| format!("MP4 muxer failed on frame {frame_idx}: {err}"))?;
        Ok(())
    }

    fn finish(mut self) -> Result<MuxerStats, BoxError> {
        let stats = self
            .muxer
            .finish_in_place_with_stats()
            .map_err(|err| format!("Could not finalize MP4 container: {err}"))?;
        let mut writer = self.muxer.into_writer();
        writer.flush()?;
        writer.into_inner()?.sync_all()?;
        Ok(stats)
    }
}

struct NativeGifEncoder {
    encoder: gif::Encoder<BufWriter<File>>,
    width: u16,
    height: u16,
    fps: u32,
    speed: i32,
    scratch: Vec<u8>,
}

impl NativeGifEncoder {
    fn new(path: &Path, width: u32, height: u32, fps: u32, speed: i32) -> Result<Self, BoxError> {
        let w = u16::try_from(width).map_err(|_| "GIF width exceeds u16 limit.")?;
        let h = u16::try_from(height).map_err(|_| "GIF height exceeds u16 limit.")?;
        let file = File::create(path)?;
        let mut encoder = gif::Encoder::new(BufWriter::new(file), w, h, &[])
            .map_err(|err| format!("Could not initialize GIF encoder: {err}"))?;
        encoder
            .set_repeat(gif::Repeat::Infinite)
            .map_err(|err| format!("Could not configure GIF looping: {err}"))?;
        Ok(Self {
            encoder,
            width: w,
            height: h,
            fps: fps.max(1),
            speed,
            scratch: vec![0u8; usize::from(w) * usize::from(h) * 4],
        })
    }

    fn encode_frame(&mut self, frame_idx: u32, rgba: &[u8]) -> Result<(), BoxError> {
        self.scratch.copy_from_slice(rgba);
        let mut frame =
            gif::Frame::from_rgba_speed(self.width, self.height, &mut self.scratch, self.speed);
        frame.delay = frame_delay_centiseconds(frame_idx, self.fps);
        self.encoder
            .write_frame(&frame)
            .map_err(|err| format!("GIF encode failed on frame {frame_idx}: {err}"))?;
        Ok(())
    }

    fn finish(self) -> Result<(), BoxError> {
        let mut writer = self
            .encoder
            .into_inner()
            .map_err(|err| format!("Could not finalize GIF stream: {err}"))?;
        writer.flush()?;
        writer.into_inner()?.sync_all()?;
        Ok(())
    }
}

struct PreviewGifSampler {
    encoder: NativeGifEncoder,
    src_w: u32,
    src_h: u32,
    dst_w: u32,
    dst_h: u32,
    src_fps: u32,
    preview_fps: u32,
    written_frames: u32,
    resized: Vec<u8>,
}

impl PreviewGifSampler {
    fn new(path: &Path, width: u32, height: u32, fps: u32) -> Result<Self, BoxError> {
        let dst_w = (width.min(PREVIEW_MAX_WIDTH) & !1).max(64);
        let scaled_h = (u64::from(height) * u64::from(dst_w) / u64::from(width.max(1))) as u32;
        let dst_h = (scaled_h & !1).max(32);
        let preview_fps = fps.clamp(1, PREVIEW_MAX_FPS);
        let encoder =
            NativeGifEncoder::new(path, dst_w, dst_h, preview_fps, PREVIEW_GIF_QUANT_SPEED)?;
        Ok(Self {
            encoder,
            src_w: width,
            src_h: height,
            dst_w,
            dst_h,
            src_fps: fps.max(1),
            preview_fps,
            written_frames: 0,
            resized: vec![0u8; dst_w as usize * dst_h as usize * 4],
        })
    }

    fn maybe_sample(&mut self, frame_idx: u32, rgba: &[u8]) -> Result<(), BoxError> {
        let due = self.written_frames == 0
            || u64::from(frame_idx) * u64::from(self.preview_fps)
                >= u64::from(self.written_frames) * u64::from(self.src_fps);
        if !due {
            return Ok(());
        }
        if self.src_w == self.dst_w && self.src_h == self.dst_h {
            self.encoder.encode_frame(self.written_frames, rgba)?;
        } else {
            downsample_rgba(
                rgba,
                self.src_w,
                self.src_h,
                self.dst_w,
                self.dst_h,
                &mut self.resized,
            );
            self.encoder
                .encode_frame(self.written_frames, &self.resized)?;
        }
        self.written_frames += 1;
        Ok(())
    }

    fn finish(self) -> Result<(), BoxError> {
        self.encoder.finish()
    }
}

fn target_bitrate_bps(width: u32, height: u32, fps: u32) -> u32 {
    let pixels_per_sec = u64::from(width) * u64::from(height) * u64::from(fps);
    ((pixels_per_sec * 22) / 100).clamp(800_000, 8_000_000) as u32
}

fn frame_delay_centiseconds(frame_idx: u32, fps: u32) -> u16 {
    let fps = u64::from(fps.max(1));
    let prev = (u64::from(frame_idx) * 100) / fps;
    let next = (u64::from(frame_idx + 1) * 100) / fps;
    next.saturating_sub(prev).max(1) as u16
}

fn downsample_rgba(src: &[u8], src_w: u32, src_h: u32, dst_w: u32, dst_h: u32, dst: &mut [u8]) {
    let sw = src_w as usize;
    let sh = src_h as usize;
    let dw = dst_w as usize;
    let dh = dst_h as usize;
    let src_stride = sw * 4;
    let dst_stride = dw * 4;

    let mut x_map = Vec::with_capacity(dw);
    for dx in 0..dw {
        let sx = ((dx * sw) / dw).min(sw.saturating_sub(1));
        x_map.push(sx * 4);
    }

    for dy in 0..dh {
        let sy = ((dy * sh) / dh).min(sh.saturating_sub(1));
        let src_row = &src[sy * src_stride..(sy + 1) * src_stride];
        let dst_row = &mut dst[dy * dst_stride..(dy + 1) * dst_stride];
        for (dx, &sx_off) in x_map.iter().enumerate() {
            let d = dx * 4;
            dst_row[d..d + 4].copy_from_slice(&src_row[sx_off..sx_off + 4]);
        }
    }
}

pub(super) fn render_to_staging(ctx: RenderContext<'_>) -> Result<PendingMotion, BoxError> {
    let deadline = Instant::now() + RENDER_TIMEOUT;
    check_cancelled(ctx.cancel, deadline)?;

    fs::create_dir_all(&ctx.store.0)?;
    let staging = tempfile::Builder::new()
        .prefix("staging-")
        .tempdir_in(&ctx.store.0)?;

    (ctx.on_progress)("Preparing motion scenes…");
    let width = ctx.spec.spec.width;
    let height = ctx.spec.spec.height;
    let fps = ctx.spec.fps;
    let total_frames = ctx.spec.total_frames;

    let decoded_images = load_referenced_images(&ctx.spec.spec, ctx.image_store, ctx.images)?;
    check_cancelled(ctx.cancel, deadline)?;

    let mut font_system = FontSystem::new();
    let mut swash_cache = SwashCache::new();

    let scenes = prepare_scenes(
        &ctx.spec,
        &decoded_images,
        &mut font_system,
        &mut swash_cache,
        ctx.cancel,
        deadline,
    )?;
    let overlays = prepare_overlays(
        &ctx.spec,
        &mut font_system,
        &mut swash_cache,
        ctx.cancel,
        deadline,
    )?;

    let ext = ctx.spec.spec.format.extension();
    let staged_video = staging.path().join(format!("clip.{ext}"));
    let staged_poster = staging.path().join("poster.png");
    let staged_preview =
        (ctx.spec.spec.format == VideoFormat::Mp4).then(|| staging.path().join("preview.gif"));

    (ctx.on_progress)("Rendering and encoding motion clip…");
    let mut encoder = match ctx.spec.spec.format {
        VideoFormat::Mp4 => ClipEncoder::Mp4 {
            video: Box::new(NativeMp4Encoder::new(&staged_video, width, height, fps)?),
            preview: PreviewGifSampler::new(
                staged_preview
                    .as_deref()
                    .expect("MP4 clips always generate a preview GIF"),
                width,
                height,
                fps,
            )?,
        },
        VideoFormat::Gif => ClipEncoder::Gif(NativeGifEncoder::new(
            &staged_video,
            width,
            height,
            fps,
            GIF_QUANT_SPEED,
        )?),
    };

    let film_pass = ctx.spec.film_look.then(|| {
        let hero = ctx.spec.default_accent.unwrap_or(ctx.spec.palette.hero);
        FilmPass::new(width, height, ctx.spec.palette.dark, hero)
    });

    let frame_bytes = width as usize * height as usize * 4;
    let mut current_frame = vec![0u8; frame_bytes];
    let mut outgoing_frame = vec![0u8; frame_bytes];
    let mut incoming_frame = vec![0u8; frame_bytes];
    let poster_frame_index = (total_frames / 5).min(total_frames.saturating_sub(1));
    let mut poster_saved = false;

    for frame_idx in 0..total_frames {
        check_cancelled(ctx.cancel, deadline)?;

        let time_ms = ((u64::from(frame_idx) * 1000) / u64::from(fps)) as u32;
        compose_frame(
            frame_idx,
            time_ms,
            ctx.spec.total_duration_ms,
            ctx.spec.show_progress_bar,
            film_pass.as_ref(),
            width,
            height,
            &ctx.spec.default_bg,
            &scenes,
            &overlays,
            &mut outgoing_frame,
            &mut incoming_frame,
            &mut current_frame,
        );

        if frame_idx == poster_frame_index {
            save_poster(&staged_poster, width, height, &current_frame)?;
            poster_saved = true;
        }

        match &mut encoder {
            ClipEncoder::Mp4 { video, preview } => {
                video.encode_frame(frame_idx, &current_frame)?;
                preview.maybe_sample(frame_idx, &current_frame)?;
            }
            ClipEncoder::Gif(gif) => {
                gif.encode_frame(frame_idx, &current_frame)?;
            }
        }
    }

    let mp4_stats = match encoder {
        ClipEncoder::Mp4 { video, preview } => {
            let stats = video.finish()?;
            preview.finish()?;
            Some(stats)
        }
        ClipEncoder::Gif(gif) => {
            gif.finish()?;
            None
        }
    };

    if !poster_saved {
        save_poster(&staged_poster, width, height, &current_frame)?;
    }

    check_cancelled(ctx.cancel, deadline)?;
    (ctx.on_progress)("Validating motion output…");
    validate_output(
        &staged_video,
        staged_preview.as_deref(),
        &ctx.spec,
        mp4_stats,
    )?;

    check_cancelled(ctx.cancel, deadline)?;
    let clip = MotionClip::from_validated(&ctx.spec);
    Ok(PendingMotion {
        clip,
        staging,
        video_file: staged_video,
        poster_file: staged_poster,
        preview_file: staged_preview,
    })
}

fn check_cancelled(cancel: &CancellationToken, deadline: Instant) -> Result<(), BoxError> {
    if cancel.is_cancelled() {
        return Err("Motion render stopped.".into());
    }
    if Instant::now() >= deadline {
        return Err("Motion render timed out.".into());
    }
    Ok(())
}

fn validate_output(
    path: &Path,
    preview_path: Option<&Path>,
    spec: &ValidatedSpec,
    mp4_stats: Option<MuxerStats>,
) -> Result<(), BoxError> {
    let meta = fs::metadata(path)?;
    if !meta.is_file() || meta.len() == 0 {
        return Err("Rendered clip is empty.".into());
    }
    if meta.len() > MAX_OUTPUT_BYTES {
        return Err("Rendered clip exceeds the 64 MiB output limit.".into());
    }

    let mut header = [0u8; 12];
    let mut file = File::open(path)?;
    let n = file.read(&mut header)?;
    match spec.spec.format {
        VideoFormat::Mp4 => {
            if n < 8 || &header[4..8] != b"ftyp" {
                return Err("Rendered MP4 does not have a valid container header.".into());
            }
            if let Some(stats) = mp4_stats {
                if stats.video_frames != u64::from(spec.total_frames) {
                    return Err(format!(
                        "Rendered MP4 frame count ({}) did not match expected {}.",
                        stats.video_frames, spec.total_frames
                    )
                    .into());
                }
                let expected = f64::from(spec.total_duration_ms) / 1000.0;
                let tolerance = (2.0 / f64::from(spec.fps)).max(0.25);
                if (stats.duration_secs - expected).abs() > tolerance {
                    return Err(format!(
                        "Rendered clip duration ({:.2}s) did not match expected {expected:.2}s.",
                        stats.duration_secs
                    )
                    .into());
                }
            }
            if let Some(preview) = preview_path {
                let preview_meta = fs::metadata(preview)?;
                if !preview_meta.is_file() || preview_meta.len() == 0 {
                    return Err("Generated preview GIF is empty.".into());
                }
            }
        }
        VideoFormat::Gif => {
            if n < 6 || (&header[..6] != b"GIF89a" && &header[..6] != b"GIF87a") {
                return Err("Rendered GIF does not have a valid GIF header.".into());
            }
            let decoder = GifDecoder::new(BufReader::new(File::open(path)?))?;
            let frames = decoder.into_frames().collect_frames()?;
            if frames.is_empty() {
                return Err("Rendered GIF contains no frames.".into());
            }
            let (gw, gh) = frames[0].buffer().dimensions();
            if gw != spec.spec.width || gh != spec.spec.height {
                return Err(format!(
                    "Rendered GIF dimensions ({gw}×{gh}) did not match requested {}×{}.",
                    spec.spec.width, spec.spec.height
                )
                .into());
            }
        }
    }

    Ok(())
}

fn save_poster(path: &Path, width: u32, height: u32, rgba: &[u8]) -> Result<(), BoxError> {
    let image =
        RgbaImage::from_raw(width, height, rgba.to_vec()).ok_or("Could not build poster image.")?;
    let mut file = File::create(path)?;
    DynamicImage::ImageRgba8(image).write_to(&mut file, ImageFormat::Png)?;
    file.sync_all()?;
    Ok(())
}

fn load_referenced_images(
    spec: &MotionSpec,
    image_store: &ImageStore,
    attached: &[ImageFile],
) -> Result<HashMap<String, DynamicImage>, BoxError> {
    let mut loaded = HashMap::new();
    for scene in &spec.scenes {
        let Some(asset_id) = scene.image.as_deref() else {
            continue;
        };
        if loaded.contains_key(asset_id) {
            continue;
        }
        let index = super::parse_asset_id(asset_id)
            .and_then(|idx| attached.get(idx))
            .ok_or_else(|| format!("Unknown image asset '{asset_id}'."))?;
        let path = image_store.path(index);
        let decoded = image::open(&path)
            .map_err(|err| format!("Could not decode attached image '{asset_id}': {err}"))?;
        loaded.insert(asset_id.to_owned(), decoded);
    }
    Ok(loaded)
}

fn prepare_scenes(
    validated: &ValidatedSpec,
    decoded_images: &HashMap<String, DynamicImage>,
    font_system: &mut FontSystem,
    swash_cache: &mut SwashCache,
    cancel: &CancellationToken,
    deadline: Instant,
) -> Result<Vec<PreparedScene>, BoxError> {
    let width = validated.spec.width;
    let height = validated.spec.height;
    let mut prepared = Vec::with_capacity(validated.spec.scenes.len());
    let mut cursor_ms = 0u32;

    let palette = validated.palette;
    for (idx, scene) in validated.spec.scenes.iter().enumerate() {
        check_cancelled(cancel, deadline)?;
        let bg = scene
            .background
            .as_deref()
            .map(parse_color)
            .transpose()?
            .unwrap_or(validated.default_bg);
        let hero_color = match scene.accent_color.as_deref() {
            Some(color) => parse_color(color)?,
            None => match validated.default_accent {
                Some(color) => color,
                None => {
                    if validated.spec.theme.is_some() || scene.background.is_none() {
                        palette.hero
                    } else {
                        derive_accent_color(bg)
                    }
                }
            },
        };
        let secondary_orb = if validated.spec.theme.is_some() {
            palette.accent
        } else {
            [
                ((u16::from(hero_color[2]) + u16::from(bg[0]) + 90) / 2).min(255) as u8,
                ((u16::from(hero_color[0]) + u16::from(bg[1]) + 80) / 2).min(255) as u8,
                ((u16::from(hero_color[1]) + u16::from(bg[2]) + 110) / 2).min(255) as u8,
                255,
            ]
        };

        let has_image = scene.image.is_some();
        let (base_image, overscan, ambient_orbs) = match scene.image.as_deref() {
            Some(asset_id) => {
                let src = &decoded_images[asset_id];
                let base = fit_image(src, width, height, scene.fit, bg);
                let overscan = (scene.motion != CameraMotion::None).then(|| {
                    let ow = ((u64::from(width) * 112) / 100) as u32;
                    let oh = ((u64::from(height) * 112) / 100) as u32;
                    fit_image(src, ow.max(width + 4), oh.max(height + 4), scene.fit, bg)
                });
                (base, overscan, Vec::new())
            }
            None => {
                let bg_end = match scene.background_end.as_deref() {
                    Some(color) => parse_color(color)?,
                    None => {
                        if scene.background.is_none() && validated.spec.background.is_none() {
                            palette.bg_end
                        } else {
                            derive_gradient_end(bg)
                        }
                    }
                };
                let base = render_gradient_bg(width, height, bg, bg_end);
                let orbs = build_ambient_orbs(width, height, hero_color, secondary_orb, idx);
                (base, None, orbs)
            }
        };

        let shapes = prepare_shapes(&scene.shapes, hero_color, width, height, idx)?;
        let text = render_scene_text(
            scene,
            palette,
            hero_color,
            width,
            height,
            font_system,
            swash_cache,
        )?;
        let prev_duration = if idx > 0 {
            validated.spec.scenes[idx - 1].duration_ms
        } else {
            scene.duration_ms
        };
        let transition_ms = if scene.transition == Transition::None {
            0
        } else {
            scene
                .transition_ms
                .unwrap_or(420)
                .min(scene.duration_ms)
                .min(prev_duration)
        };

        let start_ms = cursor_ms;
        let end_ms = cursor_ms.saturating_add(scene.duration_ms);
        cursor_ms = end_ms;

        prepared.push(PreparedScene {
            start_ms,
            end_ms,
            duration_ms: scene.duration_ms,
            transition: scene.transition,
            transition_ms,
            motion: scene.motion,
            has_image,
            hero_color,
            base_frame: base_image.into_raw(),
            overscan,
            ambient_orbs,
            shapes,
            text,
        });
    }

    Ok(prepared)
}

fn prepare_overlays(
    validated: &ValidatedSpec,
    font_system: &mut FontSystem,
    swash_cache: &mut SwashCache,
    cancel: &CancellationToken,
    deadline: Instant,
) -> Result<Vec<PreparedOverlay>, BoxError> {
    let spec = &validated.spec;
    let accent_color = validated
        .default_accent
        .unwrap_or(validated.palette.hero);
    let mut out = Vec::with_capacity(spec.overlays.len());
    for overlay in &spec.overlays {
        check_cancelled(cancel, deadline)?;
        let (backdrop, text) = render_overlay_text(
            overlay,
            validated.palette,
            spec.width,
            spec.height,
            font_system,
            swash_cache,
        )?;
        let span = overlay.end_ms.saturating_sub(overlay.start_ms);
        let fade_ms = overlay.fade_ms.unwrap_or(250).min(span / 2);
        out.push(PreparedOverlay {
            start_ms: overlay.start_ms,
            end_ms: overlay.end_ms,
            fade_ms,
            animation: overlay.animation,
            accent_color,
            backdrop,
            text,
        });
    }
    Ok(out)
}

fn fit_image(
    src: &DynamicImage,
    target_w: u32,
    target_h: u32,
    fit: ImageFit,
    bg: [u8; 4],
) -> RgbaImage {
    let sw = src.width().max(1);
    let sh = src.height().max(1);
    match fit {
        ImageFit::Contain => {
            let mut canvas = RgbaImage::from_pixel(target_w, target_h, Rgba(bg));
            let fitted = src
                .resize(target_w, target_h, imageops::FilterType::Triangle)
                .into_rgba8();
            let ox = i64::from((target_w.saturating_sub(fitted.width())) / 2);
            let oy = i64::from((target_h.saturating_sub(fitted.height())) / 2);
            imageops::overlay(&mut canvas, &fitted, ox, oy);
            canvas
        }
        ImageFit::Cover => {
            let scale_x = f64::from(target_w) / f64::from(sw);
            let scale_y = f64::from(target_h) / f64::from(sh);
            let scale = scale_x.max(scale_y);
            let scaled_w = ((f64::from(sw) * scale).ceil() as u32).max(target_w);
            let scaled_h = ((f64::from(sh) * scale).ceil() as u32).max(target_h);
            let scaled = src
                .resize_exact(scaled_w, scaled_h, imageops::FilterType::Triangle)
                .into_rgba8();
            let crop_x = (scaled_w - target_w) / 2;
            let crop_y = (scaled_h - target_h) / 2;
            imageops::crop_imm(&scaled, crop_x, crop_y, target_w, target_h).to_image()
        }
    }
}

fn derive_gradient_end(bg: [u8; 4]) -> [u8; 4] {
    let luma = (u32::from(bg[0]) * 299 + u32::from(bg[1]) * 587 + u32::from(bg[2]) * 114) / 1000;
    if luma < 128 {
        // Deepen dark backgrounds with a richer cool/indigo shift so text pops.
        [
            (f32::from(bg[0]) * 0.58 + 6.0).clamp(0.0, 255.0) as u8,
            (f32::from(bg[1]) * 0.62 + 8.0).clamp(0.0, 255.0) as u8,
            (f32::from(bg[2]) * 0.78 + 18.0).clamp(0.0, 255.0) as u8,
            255,
        ]
    } else {
        // Gently shade light backgrounds toward a soft cool tint.
        [
            (f32::from(bg[0]) * 0.88).clamp(0.0, 255.0) as u8,
            (f32::from(bg[1]) * 0.90).clamp(0.0, 255.0) as u8,
            (f32::from(bg[2]) * 0.95).clamp(0.0, 255.0) as u8,
            255,
        ]
    }
}

fn derive_accent_color(bg: [u8; 4]) -> [u8; 4] {
    let luma = (u32::from(bg[0]) * 299 + u32::from(bg[1]) * 587 + u32::from(bg[2]) * 114) / 1000;
    let max_c = bg[0].max(bg[1]).max(bg[2]);
    let min_c = bg[0].min(bg[1]).min(bg[2]);
    let spread = max_c.saturating_sub(min_c);

    if luma >= 145 {
        return [79, 70, 229, 255];
    }
    if spread < 18 {
        return [96, 165, 250, 255];
    }

    // Lift the dominant hue of a dark colored background into a bright, vivid accent.
    let lift = |channel: u8| -> u8 {
        let norm = if max_c == 0 {
            0.5
        } else {
            f32::from(channel) / f32::from(max_c)
        };
        (90.0 + norm * 165.0).clamp(90.0, 255.0) as u8
    };
    [lift(bg[0]), lift(bg[1]), lift(bg[2]), 255]
}

fn render_gradient_bg(width: u32, height: u32, start: [u8; 4], end: [u8; 4]) -> RgbaImage {
    let mut img = RgbaImage::new(width, height);
    let w_inv = 1.0 / (width.max(1) as f32);
    let h_inv = 1.0 / (height.max(1) as f32);
    let raw: &mut [u8] = img.as_mut();
    let stride = width as usize * 4;

    for y in 0..height {
        let ny = (y as f32) * h_inv;
        let dy = ny - 0.36;
        let dy2 = dy * dy;
        let row = &mut raw[y as usize * stride..(y as usize + 1) * stride];
        for x in 0..width {
            let nx = (x as f32) * w_inv;
            let grad = (0.62 * nx + 0.38 * ny).clamp(0.0, 1.0);
            let dx = nx - 0.50;
            let dist2 = (dx * dx * 1.15 + dy2 * 1.45).min(1.0);
            let glow = (1.0 - dist2) * (1.0 - dist2) * 14.0;
            let d = x as usize * 4;
            for c in 0..3 {
                let base = f32::from(start[c]) * (1.0 - grad) + f32::from(end[c]) * grad + glow;
                row[d + c] = base.clamp(0.0, 255.0) as u8;
            }
            row[d + 3] = 255;
        }
    }
    img
}

fn make_glow_orb(diameter: u32, color: [u8; 4], max_alpha: u8) -> RgbaImage {
    let d = diameter.max(16);
    let mut img = RgbaImage::from_pixel(d, d, Rgba([0, 0, 0, 0]));
    let half = (d as f32) * 0.5;
    let inv_half = 1.0 / half;
    let max_a = f32::from(max_alpha);
    for y in 0..d {
        let dy = ((y as f32) + 0.5 - half) * inv_half;
        let dy2 = dy * dy;
        for x in 0..d {
            let dx = ((x as f32) + 0.5 - half) * inv_half;
            let r2 = dx * dx + dy2;
            if r2 >= 1.0 {
                continue;
            }
            let falloff = (1.0 - r2) * (1.0 - r2);
            let a = (falloff * max_a).round().clamp(0.0, 255.0) as u8;
            if a > 0 {
                img.put_pixel(x, y, Rgba([color[0], color[1], color[2], a]));
            }
        }
    }
    img
}

impl FilmPass {
    fn new(width: u32, height: u32, dark: bool, hero: [u8; 4]) -> Self {
        let mut vignette_lut = Vec::with_capacity(width as usize * height as usize);
        let cx = (width as f32) * 0.5;
        let cy = (height as f32) * 0.5;
        let inv_cx = 1.0 / cx.max(1.0);
        let inv_cy = 1.0 / cy.max(1.0);
        let strength = if dark { 0.24 } else { 0.14 };

        for y in 0..height {
            let ny = ((y as f32) + 0.5 - cy) * inv_cy;
            let ny2 = ny * ny;
            for x in 0..width {
                let nx = ((x as f32) + 0.5 - cx) * inv_cx;
                let dist = (nx * nx + ny2).sqrt();
                let edge = ((dist - 0.62) / 0.80).clamp(0.0, 1.0);
                let vig = 1.0 - edge * edge * strength;
                // Subtle top/bottom vertical framing grade (Layer 4)
                let vy = (y as f32) / (height.max(1) as f32);
                let v_shade = if vy < 0.22 {
                    1.0 - (1.0 - vy / 0.22) * if dark { 0.08 } else { 0.04 }
                } else if vy > 0.78 {
                    1.0 - ((vy - 0.78) / 0.22) * if dark { 0.14 } else { 0.06 }
                } else {
                    1.0
                };
                let factor = (vig * v_shade * 255.0).round().clamp(0.0, 255.0) as u8;
                vignette_lut.push(factor);
            }
        }

        // Deterministic xorshift procedural film grain tile (zero external assets).
        let mut grain_tile = Vec::with_capacity(GRAIN_TILE_SIZE * GRAIN_TILE_SIZE);
        let mut state: u32 = 0x9E37_79B9;
        let amp: i32 = if dark { 6 } else { 4 };
        for _ in 0..(GRAIN_TILE_SIZE * GRAIN_TILE_SIZE) {
            state ^= state << 13;
            state ^= state >> 17;
            state ^= state << 5;
            let sample = ((state & 0xFF) as i32) - 128;
            let g = ((sample * amp) / 128).clamp(-12, 12) as i8;
            grain_tile.push(g);
        }

        Self {
            width,
            height,
            dark,
            hero,
            vignette_lut,
            grain_tile,
        }
    }

    fn apply(&self, frame_idx: u32, buf: &mut [u8]) {
        let w = self.width as usize;
        let h = self.height as usize;
        let ox = (frame_idx as usize * 17) & (GRAIN_TILE_SIZE - 1);
        let oy = (frame_idx as usize * 29) & (GRAIN_TILE_SIZE - 1);
        let wash: u16 = if self.dark { 11 } else { 6 };
        let inv_wash = 256 - wash;
        let hr = u16::from(self.hero[0]) * wash;
        let hg = u16::from(self.hero[1]) * wash;
        let hb = u16::from(self.hero[2]) * wash;

        for y in 0..h {
            let gy_off = ((y + oy) & (GRAIN_TILE_SIZE - 1)) * GRAIN_TILE_SIZE;
            let row_lut = &self.vignette_lut[y * w..(y + 1) * w];
            let row_px = &mut buf[y * w * 4..(y + 1) * w * 4];
            for x in 0..w {
                let d = x * 4;
                let vig = u16::from(row_lut[x]);
                let grain = i32::from(self.grain_tile[gy_off + ((x + ox) & (GRAIN_TILE_SIZE - 1))]);

                let r = ((u16::from(row_px[d]) * inv_wash + hr) >> 8) * vig / 255;
                let g = ((u16::from(row_px[d + 1]) * inv_wash + hg) >> 8) * vig / 255;
                let b = ((u16::from(row_px[d + 2]) * inv_wash + hb) >> 8) * vig / 255;

                row_px[d] = (i32::from(r) + grain).clamp(0, 255) as u8;
                row_px[d + 1] = (i32::from(g) + grain).clamp(0, 255) as u8;
                row_px[d + 2] = (i32::from(b) + grain).clamp(0, 255) as u8;
            }
        }
    }
}

fn build_ambient_orbs(
    width: u32,
    height: u32,
    hero: [u8; 4],
    secondary: [u8; 4],
    scene_idx: usize,
) -> Vec<AmbientOrb> {
    let min_dim = width.min(height) as f32;
    let orb1_d = (min_dim * 0.68).clamp(96.0, 420.0) as u32;
    let orb2_d = (min_dim * 0.52).clamp(80.0, 320.0) as u32;
    let phase_offset = (scene_idx as f32) * 1.35;
    vec![
        AmbientOrb {
            sprite: make_glow_orb(orb1_d, hero, 48),
            base_x: (width as f32) * 0.22,
            base_y: (height as f32) * 0.26,
            amp_x: (width as f32) * 0.14,
            amp_y: (height as f32) * 0.12,
            freq_x: 0.42,
            freq_y: 0.31,
            phase: phase_offset,
        },
        AmbientOrb {
            sprite: make_glow_orb(orb2_d, secondary, 36),
            base_x: (width as f32) * 0.78,
            base_y: (height as f32) * 0.74,
            amp_x: (width as f32) * 0.13,
            amp_y: (height as f32) * 0.11,
            freq_x: 0.35,
            freq_y: 0.47,
            phase: phase_offset + 2.1,
        },
    ]
}

fn render_scene_text(
    scene: &Scene,
    palette: ThemePalette,
    hero_color: [u8; 4],
    canvas_w: u32,
    canvas_h: u32,
    font_system: &mut FontSystem,
    swash_cache: &mut SwashCache,
) -> Result<Option<PreparedSceneText>, BoxError> {
    let kicker = scene
        .kicker
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let title = scene
        .title
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let subtitle = scene
        .subtitle
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let has_bullets = !scene.bullets.is_empty();
    let has_counter = scene.counter.is_some();
    if kicker.is_none() && title.is_none() && subtitle.is_none() && !has_bullets && !has_counter {
        return Ok(None);
    }

    let has_image = scene.image.is_some();
    let text_color = match scene.text_color.as_deref() {
        Some(color) => parse_color(color)?,
        None => {
            if has_image {
                [255, 255, 255, 255]
            } else {
                palette.text
            }
        }
    };
    let sub_color = if scene.text_color.is_some() || has_image {
        [
            text_color[0],
            text_color[1],
            text_color[2],
            (u16::from(text_color[3]) * 224 / 255) as u8,
        ]
    } else {
        palette.muted
    };

    let position = scene.text_position.unwrap_or(if has_image {
        TextPosition::Bottom
    } else {
        TextPosition::Center
    });

    let dense_layout = has_bullets || has_counter;
    let title_scale = if has_image {
        0.068
    } else if dense_layout {
        0.064
    } else {
        0.084
    };
    let subtitle_scale = if has_image {
        0.036
    } else if dense_layout {
        0.034
    } else {
        0.041
    };
    let title_size = ((canvas_h as f32) * title_scale).clamp(16.0, 88.0);
    let subtitle_size = ((canvas_h as f32) * subtitle_scale).clamp(12.0, 46.0);
    let max_text_w = ((canvas_w as f32) * 0.80).max(48.0);
    let pad_x = ((canvas_w as f32) * 0.035).clamp(10.0, 36.0) as u32;
    let pad_y = ((canvas_h as f32) * 0.025).clamp(8.0, 26.0) as u32;

    let kicker_size = ((canvas_h as f32) * 0.025).clamp(11.0, 24.0);
    let kicker_img = kicker.map(|text| {
        rasterize_kicker_pill(
            text,
            kicker_size,
            hero_color,
            palette,
            canvas_w,
            font_system,
            swash_cache,
        )
    });
    let kh = kicker_img.as_ref().map_or(0, RgbaImage::height);
    let kw = kicker_img.as_ref().map_or(0, RgbaImage::width);
    let kicker_gap = if kh > 0 {
        ((canvas_h as f32) * 0.022).clamp(6.0, 20.0).round() as u32
    } else {
        0
    };

    let mut title_buf =
        title.map(|text| layout_buffer(font_system, text, title_size, Weight::BOLD, max_text_w));
    let mut subtitle_buf = subtitle
        .map(|text| layout_buffer(font_system, text, subtitle_size, Weight::NORMAL, max_text_w));

    let (tw, th) = title_buf.as_ref().map_or((0, 0), measure_buffer);
    let (sw, sh) = subtitle_buf.as_ref().map_or((0, 0), measure_buffer);

    let show_accent_bar = !has_image && title.is_some() && !has_counter;
    let bar_h = if show_accent_bar {
        ((canvas_h as f32) * 0.008).clamp(3.0, 6.0).round() as u32
    } else {
        0
    };
    let bar_gap_top = if show_accent_bar {
        (title_size * 0.24).round().clamp(6.0, 20.0) as u32
    } else {
        0
    };
    let bar_gap_bottom = if show_accent_bar && (subtitle.is_some() || has_bullets) {
        (subtitle_size * 0.48).round().clamp(8.0, 22.0) as u32
    } else if !show_accent_bar && title.is_some() && subtitle.is_some() {
        (subtitle_size * 0.42).round() as u32
    } else {
        0
    };

    // Pre-build bullet card images so we know their exact height for vertical centering.
    let bullet_font_size = ((canvas_h as f32) * 0.031).clamp(11.0, 30.0);
    let bullet_gap = ((canvas_h as f32) * 0.015).clamp(5.0, 14.0).round() as u32;
    let bullet_max_w = ((canvas_w as f32) * 0.68).clamp(160.0, 860.0);
    let bullet_imgs: Vec<RgbaImage> = scene
        .bullets
        .iter()
        .map(|item| {
            rasterize_bullet_card(
                item,
                bullet_font_size,
                bullet_max_w,
                hero_color,
                text_color,
                palette,
                font_system,
                swash_cache,
            )
        })
        .collect();
    let bullets_total_h: u32 = if bullet_imgs.is_empty() {
        0
    } else {
        bullet_imgs.iter().map(RgbaImage::height).sum::<u32>()
            + bullet_gap * (bullet_imgs.len().saturating_sub(1) as u32)
    };
    let bullets_max_w = bullet_imgs
        .iter()
        .map(RgbaImage::width)
        .max()
        .unwrap_or(0);
    let bullets_gap_top = if has_bullets && (title.is_some() || subtitle.is_some() || has_counter) {
        ((canvas_h as f32) * 0.026).clamp(8.0, 24.0).round() as u32
    } else {
        0
    };

    // Pre-measure counter dimensions.
    let counter_font_size = ((canvas_h as f32) * 0.135).clamp(24.0, 128.0);
    let counter_label_size = ((canvas_h as f32) * 0.032).clamp(11.0, 30.0);
    let counter_gap_top = if has_counter && (title.is_some() || subtitle.is_some()) {
        ((canvas_h as f32) * 0.022).clamp(6.0, 20.0).round() as u32
    } else {
        0
    };
    let counter_block_h = if let Some(spec) = &scene.counter {
        let sample = format_counter_value(spec, spec.to);
        let sample_buf =
            layout_buffer(font_system, &sample, counter_font_size, Weight::BOLD, max_text_w);
        let (_, ch) = measure_buffer(&sample_buf);
        let lh = spec.label.as_deref().map_or(0, |lbl| {
            let lb = layout_buffer(font_system, lbl, counter_label_size, Weight::NORMAL, max_text_w);
            measure_buffer(&lb).1 + 10
        });
        ch + 16 + lh
    } else {
        0
    };

    let content_w = tw.max(sw).max(kw).max(bullets_max_w).max(1);
    let content_h = kh
        + kicker_gap
        + th
        + bar_gap_top
        + bar_h
        + bar_gap_bottom
        + sh
        + counter_gap_top
        + counter_block_h
        + bullets_gap_top
        + bullets_total_h;
    let box_w = (content_w + pad_x * 2).min(canvas_w);
    let box_h = (content_h + pad_y * 2).min(canvas_h);

    let margin_y = ((canvas_h as f32) * 0.075).round() as i32;
    let box_x = ((canvas_w as i32) - (box_w as i32)) / 2;
    let box_y = match position {
        TextPosition::Top => margin_y,
        TextPosition::Center => ((canvas_h as i32) - (box_h as i32)) / 2,
        TextPosition::Bottom => (canvas_h as i32 - box_h as i32 - margin_y).max(0),
    };

    let backdrop = has_image.then(|| {
        let mut bg_img = RgbaImage::from_pixel(box_w, box_h, Rgba([0, 0, 0, 0]));
        fill_rounded_rect(&mut bg_img, [16, 18, 28, 176], (pad_y / 2).clamp(6, 18));
        RasterLayer {
            x: box_x,
            y: box_y,
            image: bg_img,
        }
    });

    let mut cursor_y = box_y + pad_y as i32;

    let kicker_layer = kicker_img.map(|img| {
        let x = ((canvas_w as i32) - (img.width() as i32)) / 2;
        let y = cursor_y;
        cursor_y += img.height() as i32 + kicker_gap as i32;
        RasterLayer { x, y, image: img }
    });

    let title_y = cursor_y;
    let (title_block, highlight_pills) = match title_buf.as_mut() {
        Some(buf) => {
            let (block, pills) = rasterize_animated_buffer_with_highlight(
                buf,
                max_text_w,
                text_color,
                scene.highlight.as_deref(),
                hero_color,
                canvas_w,
                title_y,
                font_system,
                swash_cache,
            );
            cursor_y += th as i32;
            (Some(block), pills)
        }
        None => (None, Vec::new()),
    };

    let accent_bar = show_accent_bar.then(|| {
        cursor_y += bar_gap_top as i32;
        let bar_w = ((canvas_w as f32) * 0.11).clamp(44.0, 140.0).round() as i32;
        let bar = AccentBar {
            center_x: (canvas_w as i32) / 2,
            y: cursor_y,
            width: bar_w,
            height: bar_h as i32,
            color: hero_color,
        };
        cursor_y += bar_h as i32 + bar_gap_bottom as i32;
        bar
    });
    if !show_accent_bar {
        cursor_y += bar_gap_bottom as i32;
    }

    let subtitle_block = subtitle_buf.as_mut().map(|buf| {
        let block = rasterize_animated_buffer(
            buf,
            max_text_w,
            sub_color,
            canvas_w,
            cursor_y,
            font_system,
            swash_cache,
        );
        cursor_y += sh as i32;
        block
    });

    let counter = scene.counter.as_ref().map(|spec| {
        cursor_y += counter_gap_top as i32;
        let built = prepare_counter(
            spec,
            counter_font_size,
            counter_label_size,
            max_text_w,
            hero_color,
            sub_color,
            canvas_w,
            cursor_y,
            font_system,
            swash_cache,
        );
        cursor_y += counter_block_h as i32;
        built
    });

    if !bullet_imgs.is_empty() {
        cursor_y += bullets_gap_top as i32;
    }
    let mut bullets = Vec::with_capacity(bullet_imgs.len());
    for img in bullet_imgs {
        let x = ((canvas_w as i32) - (img.width() as i32)) / 2;
        let y = cursor_y;
        cursor_y += img.height() as i32 + bullet_gap as i32;
        bullets.push(RasterLayer { x, y, image: img });
    }

    Ok(Some(PreparedSceneText {
        animation: scene.text_animation,
        hero_color,
        backdrop,
        kicker: kicker_layer,
        title: title_block,
        highlight_pills,
        accent_bar,
        subtitle: subtitle_block,
        counter,
        bullets,
    }))
}

fn rasterize_kicker_pill(
    text: &str,
    font_size: f32,
    hero_color: [u8; 4],
    palette: ThemePalette,
    canvas_w: u32,
    font_system: &mut FontSystem,
    swash_cache: &mut SwashCache,
) -> RgbaImage {
    let upper = text.to_uppercase();
    let max_w = ((canvas_w as f32) * 0.70).max(80.0);
    let mut buf = layout_buffer(font_system, &upper, font_size, Weight::BOLD, max_w);
    let (tw, th) = measure_buffer(&buf);
    let dot_d = (font_size * 0.42).clamp(5.0, 10.0).round() as u32;
    let dot_gap = (font_size * 0.45).clamp(6.0, 12.0).round() as u32;
    let pad_x = (font_size * 0.85).clamp(10.0, 22.0).round() as u32;
    let pad_y = (font_size * 0.36).clamp(5.0, 11.0).round() as u32;

    let box_w = (tw + dot_d + dot_gap + pad_x * 2).min(canvas_w).max(16);
    let box_h = (th + pad_y * 2).max(14);
    let mut img = RgbaImage::from_pixel(box_w, box_h, Rgba([0, 0, 0, 0]));
    fill_rounded_rect(&mut img, palette.surface, box_h / 2);
    stroke_rounded_rect(&mut img, palette.surface_border, box_h / 2);

    // Draw hero accent dot inside left side of kicker pill.
    let dot_cx = (pad_x + dot_d / 2) as f32;
    let dot_cy = (box_h as f32) * 0.5;
    let dot_r = (dot_d as f32) * 0.5;
    for y in 0..box_h {
        for x in 0..box_w {
            let dx = (x as f32) + 0.5 - dot_cx;
            let dy = (y as f32) + 0.5 - dot_cy;
            if dx * dx + dy * dy <= dot_r * dot_r {
                let dst = img.get_pixel_mut(x, y);
                blend_pixel(&mut dst.0, hero_color);
            }
        }
    }

    let text_x0 = (pad_x + dot_d + dot_gap) as i32;
    let ox = text_x0 - ((max_w.round() as i32 - tw as i32) / 2);
    let oy = pad_y as i32;
    let label_color = if palette.dark {
        Color::rgba(palette.text[0], palette.text[1], palette.text[2], 235)
    } else {
        Color::rgba(hero_color[0], hero_color[1], hero_color[2], 255)
    };
    draw_buffer_into(&mut buf, ox, oy, label_color, &mut img, font_system, swash_cache);
    img
}

#[allow(clippy::too_many_arguments)]
fn rasterize_bullet_card(
    text: &str,
    font_size: f32,
    max_card_w: f32,
    hero_color: [u8; 4],
    text_color: [u8; 4],
    palette: ThemePalette,
    font_system: &mut FontSystem,
    swash_cache: &mut SwashCache,
) -> RgbaImage {
    let pad_x = (font_size * 0.9).clamp(12.0, 26.0).round() as u32;
    let pad_y = (font_size * 0.52).clamp(8.0, 18.0).round() as u32;
    let bar_w = (font_size * 0.22).clamp(4.0, 6.0).round() as u32;
    let bar_gap = (font_size * 0.65).clamp(10.0, 18.0).round() as u32;
    let text_max_w = (max_card_w - (pad_x * 2 + bar_w + bar_gap) as f32).max(80.0);

    let mut buf = layout_buffer_aligned(
        font_system,
        text,
        font_size,
        Weight::MEDIUM,
        text_max_w,
        Align::Left,
    );
    let (tw, th) = measure_buffer(&buf);
    let card_w = (max_card_w.round() as u32).max(tw + pad_x * 2 + bar_w + bar_gap);
    let card_h = (th + pad_y * 2).max(20);
    let radius = (card_h / 4).clamp(8, 16);

    let mut img = RgbaImage::from_pixel(card_w, card_h, Rgba([0, 0, 0, 0]));
    fill_rounded_rect(&mut img, palette.surface, radius);
    stroke_rounded_rect(&mut img, palette.surface_border, radius);

    // Draw sleek rounded hero accent bar on the left edge of the card.
    let bar_x0 = pad_x;
    let bar_y0 = pad_y.saturating_sub(1);
    let bar_h = th.max(10) + 2;
    for y in bar_y0..(bar_y0 + bar_h).min(card_h) {
        for x in bar_x0..(bar_x0 + bar_w).min(card_w) {
            let dst = img.get_pixel_mut(x, y);
            blend_pixel(&mut dst.0, hero_color);
        }
    }

    let col = Color::rgba(text_color[0], text_color[1], text_color[2], text_color[3]);
    draw_buffer_into(
        &mut buf,
        (pad_x + bar_w + bar_gap) as i32,
        pad_y as i32,
        col,
        &mut img,
        font_system,
        swash_cache,
    );
    img
}

fn format_counter_value(spec: &CounterSpec, value: f64) -> String {
    let prefix = spec.prefix.as_deref().unwrap_or("");
    let suffix = spec.suffix.as_deref().unwrap_or("");
    let dec = usize::from(spec.decimals);
    let formatted = if dec == 0 {
        format!("{:.0}", value.round())
    } else {
        format!("{value:.dec$}")
    };
    format!("{prefix}{formatted}{suffix}")
}

#[allow(clippy::too_many_arguments)]
fn prepare_counter(
    spec: &CounterSpec,
    font_size: f32,
    label_size: f32,
    max_text_w: f32,
    hero_color: [u8; 4],
    label_color: [u8; 4],
    canvas_w: u32,
    top_y: i32,
    font_system: &mut FontSystem,
    swash_cache: &mut SwashCache,
) -> PreparedCounter {
    const STEPS: usize = 32;
    let mut frames = Vec::with_capacity(STEPS + 1);
    let mut max_w = 0u32;
    let mut max_h = 0u32;

    for i in 0..=STEPS {
        let frac = (i as f64) / (STEPS as f64);
        let value = spec.from + (spec.to - spec.from) * frac;
        let text = format_counter_value(spec, value);
        let mut buf = layout_buffer(font_system, &text, font_size, Weight::BOLD, max_text_w);
        let block = rasterize_animated_buffer(
            &mut buf,
            max_text_w,
            hero_color,
            canvas_w,
            top_y,
            font_system,
            swash_cache,
        );
        max_w = max_w.max(block.full.image.width());
        max_h = max_h.max(block.full.image.height());
        frames.push(block.full);
    }

    let glow_d = max_w.max(max_h).saturating_add(80).clamp(100, 380);
    let glow_img = make_glow_orb(glow_d, hero_color, 72);
    let glow = RasterLayer {
        x: ((canvas_w as i32) - (glow_img.width() as i32)) / 2,
        y: top_y + (max_h as i32 / 2) - (glow_img.height() as i32 / 2),
        image: glow_img,
    };

    let label = spec.label.as_deref().map(|lbl| {
        let mut lb = layout_buffer(font_system, lbl, label_size, Weight::MEDIUM, max_text_w);
        rasterize_animated_buffer(
            &mut lb,
            max_text_w,
            label_color,
            canvas_w,
            top_y + max_h as i32 + 4,
            font_system,
            swash_cache,
        )
        .full
    });

    PreparedCounter {
        frames,
        glow,
        label,
    }
}

fn render_overlay_text(
    overlay: &TextOverlay,
    palette: ThemePalette,
    canvas_w: u32,
    canvas_h: u32,
    font_system: &mut FontSystem,
    swash_cache: &mut SwashCache,
) -> Result<(RasterLayer, AnimatedTextBlock), BoxError> {
    let color = overlay
        .color
        .as_deref()
        .map(parse_color)
        .transpose()?
        .unwrap_or([255, 255, 255, 255]);
    let font_size = overlay
        .font_size
        .map(|s| s as f32)
        .unwrap_or_else(|| ((canvas_h as f32) * 0.052).clamp(14.0, 68.0));
    let max_text_w = ((canvas_w as f32) * 0.82).max(48.0);
    let pad_x = ((canvas_w as f32) * 0.032).clamp(10.0, 32.0) as u32;
    let pad_y = ((canvas_h as f32) * 0.020).clamp(8.0, 22.0) as u32;

    let mut buf = layout_buffer(
        font_system,
        overlay.text.trim(),
        font_size,
        Weight::BOLD,
        max_text_w,
    );
    let (tw, th) = measure_buffer(&buf);
    let box_w = (tw + pad_x * 2).min(canvas_w);
    let box_h = (th + pad_y * 2).min(canvas_h);
    let margin_y = ((canvas_h as f32) * 0.08).round() as i32;
    let box_x = ((canvas_w as i32) - (box_w as i32)) / 2;
    let box_y = match overlay.position {
        TextPosition::Top => margin_y,
        TextPosition::Center => ((canvas_h as i32) - (box_h as i32)) / 2,
        TextPosition::Bottom => (canvas_h as i32 - box_h as i32 - margin_y).max(0),
    };

    let mut bg_img = RgbaImage::from_pixel(box_w, box_h, Rgba([0, 0, 0, 0]));
    let radius = (pad_y / 2).clamp(6, 16);
    fill_rounded_rect(&mut bg_img, [16, 18, 28, 186], radius);
    stroke_rounded_rect(&mut bg_img, palette.surface_border, radius);
    let backdrop = RasterLayer {
        x: box_x,
        y: box_y,
        image: bg_img,
    };
    let text = rasterize_animated_buffer(
        &mut buf,
        max_text_w,
        color,
        canvas_w,
        box_y + pad_y as i32,
        font_system,
        swash_cache,
    );
    Ok((backdrop, text))
}

fn draw_buffer_into(
    buf: &mut Buffer,
    ox: i32,
    oy: i32,
    color: Color,
    img: &mut RgbaImage,
    font_system: &mut FontSystem,
    swash_cache: &mut SwashCache,
) {
    let bw = img.width() as i32;
    let bh = img.height() as i32;
    buf.draw(font_system, swash_cache, color, |gx, gy, gw, gh, pixel| {
        let alpha = pixel.a();
        if alpha == 0 {
            return;
        }
        let x0 = (gx + ox).max(0);
        let y0 = (gy + oy).max(0);
        let x1 = (gx + ox + gw as i32).min(bw);
        let y1 = (gy + oy + gh as i32).min(bh);
        for py in y0..y1 {
            for px in x0..x1 {
                let dst = img.get_pixel_mut(px as u32, py as u32);
                blend_pixel(&mut dst.0, [pixel.r(), pixel.g(), pixel.b(), alpha]);
            }
        }
    });
}

fn normalize_word_token(word: &str) -> String {
    word.chars()
        .filter(|c| c.is_alphanumeric())
        .flat_map(char::to_lowercase)
        .collect()
}

#[allow(clippy::too_many_arguments)]
fn rasterize_animated_buffer_with_highlight(
    buf: &mut Buffer,
    max_text_w: f32,
    color: [u8; 4],
    highlight: Option<&str>,
    hero_color: [u8; 4],
    canvas_w: u32,
    canvas_y: i32,
    font_system: &mut FontSystem,
    swash_cache: &mut SwashCache,
) -> (AnimatedTextBlock, Vec<HighlightPill>) {
    let (content_w, content_h) = measure_buffer(buf);
    let pad = 10u32;
    let img_w = (content_w + pad * 2).min(canvas_w).max(1);
    let img_h = (content_h + pad * 2).max(1);
    let mut img = RgbaImage::from_pixel(img_w, img_h, Rgba([0, 0, 0, 0]));

    let ox = ((img_w as i32 - max_text_w.round() as i32) / 2)
        .max(pad as i32 - (max_text_w.round() as i32 - content_w as i32) / 2);
    let oy = pad as i32;

    let cosmic_color = Color::rgba(color[0], color[1], color[2], color[3]);
    draw_buffer_into(buf, ox, oy, cosmic_color, &mut img, font_system, swash_cache);

    let highlight_tokens: Vec<String> = highlight
        .map(|h| {
            h.split_whitespace()
                .map(normalize_word_token)
                .filter(|t| !t.is_empty())
                .collect()
        })
        .unwrap_or_default();

    let bw = img.width() as i32;
    let bh = img.height() as i32;
    let block_x = ((canvas_w as i32) - (img_w as i32)) / 2;
    let block_y = canvas_y - pad as i32;

    let mut lines = Vec::new();
    let mut words = Vec::new();
    let mut word_tokens: Vec<String> = Vec::new();

    for run in buf.layout_runs() {
        if run.glyphs.is_empty() {
            continue;
        }
        let line_y0 =
            ((oy as f32 + run.line_top).floor() as i32 - 2).clamp(0, bh.saturating_sub(1));
        let line_y1 = ((oy as f32 + run.line_top + run.line_height).ceil() as i32 + 2)
            .clamp(line_y0 + 1, bh);
        let line_h = (line_y1 - line_y0) as u32;

        let mut sorted_glyphs: Vec<_> = run.glyphs.iter().collect();
        sorted_glyphs.sort_by(|a, b| a.x.total_cmp(&b.x));

        let raw_min_x = sorted_glyphs
            .iter()
            .map(|g| g.x)
            .fold(f32::INFINITY, f32::min);
        let raw_max_x = sorted_glyphs
            .iter()
            .map(|g| g.x + g.w)
            .fold(f32::NEG_INFINITY, f32::max);
        if !raw_min_x.is_finite() || !raw_max_x.is_finite() {
            continue;
        }
        let line_x0 = ((ox as f32 + raw_min_x).floor() as i32 - 3).clamp(0, bw.saturating_sub(1));
        let line_x1 = ((ox as f32 + raw_max_x).ceil() as i32 + 3).clamp(line_x0 + 1, bw);
        let line_w = (line_x1 - line_x0) as u32;

        let mut char_stops = Vec::with_capacity(sorted_glyphs.len());
        for g in &sorted_glyphs {
            let stop = ((ox as f32 + g.x + g.w).ceil() as i32 + 2 - line_x0)
                .clamp(1, line_w as i32) as u32;
            if char_stops.last().copied() != Some(stop) {
                char_stops.push(stop);
            }
        }
        if char_stops.last().copied() != Some(line_w) {
            char_stops.push(line_w);
        }
        lines.push(TextLineSlice {
            src_x: line_x0 as u32,
            src_y: line_y0 as u32,
            width: line_w,
            height: line_h,
            char_stops,
        });

        let mut word_spans: Vec<(f32, f32, String)> = Vec::new();
        let mut current: Option<(f32, f32, usize, usize)> = None;
        for g in &sorted_glyphs {
            let is_space = run
                .text
                .get(g.start..g.end)
                .is_some_and(|s| s.chars().all(char::is_whitespace));
            if is_space {
                if let Some((a, b, s0, s1)) = current.take() {
                    let slice = run.text.get(s0..s1).unwrap_or("");
                    word_spans.push((a, b, normalize_word_token(slice)));
                }
            } else {
                let gx0 = ox as f32 + g.x;
                let gx1 = ox as f32 + g.x + g.w;
                current = Some(match current {
                    Some((a, b, s0, s1)) => (a.min(gx0), b.max(gx1), s0.min(g.start), s1.max(g.end)),
                    None => (gx0, gx1, g.start, g.end),
                });
            }
        }
        if let Some((a, b, s0, s1)) = current {
            let slice = run.text.get(s0..s1).unwrap_or("");
            word_spans.push((a, b, normalize_word_token(slice)));
        }

        for i in 0..word_spans.len() {
            let (ws, we, ref token) = word_spans[i];
            let left_bound = if i == 0 {
                (ws.floor() as i32 - 3).max(0)
            } else {
                let prev_end = word_spans[i - 1].1;
                let mid = ((prev_end + ws) * 0.5).floor() as i32;
                (ws.floor() as i32 - 2).max(mid).max(0)
            };
            let right_bound = if i + 1 == word_spans.len() {
                (we.ceil() as i32 + 3).min(bw)
            } else {
                let next_start = word_spans[i + 1].0;
                let mid = ((we + next_start) * 0.5).ceil() as i32;
                (we.ceil() as i32 + 2).min(mid).min(bw)
            };
            if right_bound > left_bound {
                words.push(TextWordSlice {
                    src_x: left_bound as u32,
                    src_y: line_y0 as u32,
                    width: (right_bound - left_bound) as u32,
                    height: line_h,
                });
                word_tokens.push(token.clone());
            }
        }
    }

    // Build glowing hero pill(s) for matched highlight token(s) and re-tint glyphs to crisp contrast.
    let mut highlight_pills = Vec::new();
    if !highlight_tokens.is_empty() {
        let hero_luma = (u32::from(hero_color[0]) * 299
            + u32::from(hero_color[1]) * 587
            + u32::from(hero_color[2]) * 114)
            / 1000;
        let contrast_ink: [u8; 3] = if hero_luma > 165 {
            [18, 18, 22]
        } else {
            [255, 255, 255]
        };

        for (w_idx, (word, token)) in words.iter().zip(word_tokens.iter()).enumerate() {
            if token.is_empty() || !highlight_tokens.iter().any(|ht| ht == token) {
                continue;
            }
            // Re-tint the highlighted word's pixels for crisp legibility over the hero pill.
            for py in word.src_y..(word.src_y + word.height).min(img.height()) {
                for px in word.src_x..(word.src_x + word.width).min(img.width()) {
                    let p = img.get_pixel_mut(px, py);
                    if p.0[3] > 0 {
                        p.0[0] = contrast_ink[0];
                        p.0[1] = contrast_ink[1];
                        p.0[2] = contrast_ink[2];
                    }
                }
            }

            let pad_px = 10i32;
            let pad_py = 3i32;
            let pill_w = (word.width as i32 + pad_px * 2).max(16);
            let pill_h = (word.height as i32 + pad_py * 2).max(16);
            let mut pill_sprite = RgbaImage::from_pixel(pill_w as u32, pill_h as u32, Rgba([0, 0, 0, 0]));
            let radius = ((pill_h as u32) / 4).clamp(6, 16);
            fill_rounded_rect(
                &mut pill_sprite,
                [hero_color[0], hero_color[1], hero_color[2], 238],
                radius,
            );

            let glow_d = (pill_w.max(pill_h) + 56).clamp(64, 240) as u32;
            let glow_sprite = make_glow_orb(glow_d, hero_color, 86);
            let glow_pad_x = ((glow_sprite.width() as i32) - pill_w) / 2;
            let glow_pad_y = ((glow_sprite.height() as i32) - pill_h) / 2;

            highlight_pills.push(HighlightPill {
                x: block_x + word.src_x as i32 - pad_px,
                y: block_y + word.src_y as i32 - pad_py,
                word_index: w_idx,
                pill_sprite,
                glow_sprite,
                glow_pad_x,
                glow_pad_y,
            });
        }
    }

    (
        AnimatedTextBlock {
            full: RasterLayer {
                x: block_x,
                y: block_y,
                image: img,
            },
            lines,
            words,
        },
        highlight_pills,
    )
}

fn rasterize_animated_buffer(
    buf: &mut Buffer,
    max_text_w: f32,
    color: [u8; 4],
    canvas_w: u32,
    canvas_y: i32,
    font_system: &mut FontSystem,
    swash_cache: &mut SwashCache,
) -> AnimatedTextBlock {
    rasterize_animated_buffer_with_highlight(
        buf,
        max_text_w,
        color,
        None,
        [255, 255, 255, 255],
        canvas_w,
        canvas_y,
        font_system,
        swash_cache,
    )
    .0
}

fn layout_buffer(
    font_system: &mut FontSystem,
    text: &str,
    size: f32,
    weight: Weight,
    max_width: f32,
) -> Buffer {
    layout_buffer_aligned(font_system, text, size, weight, max_width, Align::Center)
}

fn layout_buffer_aligned(
    font_system: &mut FontSystem,
    text: &str,
    size: f32,
    weight: Weight,
    max_width: f32,
    align: Align,
) -> Buffer {
    let metrics = Metrics::new(size, (size * 1.24).ceil());
    let mut buffer = Buffer::new(font_system, metrics);
    buffer.set_size(Some(max_width), None);
    let attrs = Attrs::new().family(Family::SansSerif).weight(weight);
    buffer.set_text(text, &attrs, Shaping::Advanced, Some(align));
    buffer.shape_until_scroll(font_system, false);
    buffer
}

fn measure_buffer(buffer: &Buffer) -> (u32, u32) {
    let mut width = 0.0f32;
    let mut height = 0.0f32;
    for run in buffer.layout_runs() {
        width = width.max(run.line_w);
        height = height.max(run.line_top + run.line_height);
    }
    (width.ceil().max(1.0) as u32, height.ceil().max(1.0) as u32)
}

fn fill_rounded_rect(img: &mut RgbaImage, color: [u8; 4], radius: u32) {
    let w = img.width();
    let h = img.height();
    let r = radius.min(w / 2).min(h / 2) as i32;
    let r2 = r * r;
    for y in 0..h {
        let yi = y as i32;
        for x in 0..w {
            let xi = x as i32;
            let dx = if xi < r {
                r - xi
            } else if xi >= w as i32 - r {
                xi - (w as i32 - r - 1)
            } else {
                0
            };
            let dy = if yi < r {
                r - yi
            } else if yi >= h as i32 - r {
                yi - (h as i32 - r - 1)
            } else {
                0
            };
            if dx == 0 || dy == 0 || dx * dx + dy * dy <= r2 {
                img.put_pixel(x, y, Rgba(color));
            }
        }
    }
}

fn stroke_rounded_rect(img: &mut RgbaImage, color: [u8; 4], radius: u32) {
    let w = img.width();
    let h = img.height();
    if w < 3 || h < 3 {
        return;
    }
    let r = radius.min(w / 2).min(h / 2) as i32;
    let r_out2 = r * r;
    let r_in = (r - 1).max(0);
    let r_in2 = r_in * r_in;
    for y in 0..h {
        let yi = y as i32;
        for x in 0..w {
            let xi = x as i32;
            let dx = if xi < r {
                r - xi
            } else if xi >= w as i32 - r {
                xi - (w as i32 - r - 1)
            } else {
                0
            };
            let dy = if yi < r {
                r - yi
            } else if yi >= h as i32 - r {
                yi - (h as i32 - r - 1)
            } else {
                0
            };
            let on_edge = if dx == 0 && dy == 0 {
                xi == 0 || yi == 0 || xi == w as i32 - 1 || yi == h as i32 - 1
            } else if dx == 0 {
                yi == 0 || yi == h as i32 - 1
            } else if dy == 0 {
                xi == 0 || xi == w as i32 - 1
            } else {
                let d2 = dx * dx + dy * dy;
                d2 <= r_out2 && d2 >= r_in2
            };
            if on_edge {
                let dst = img.get_pixel_mut(x, y);
                blend_pixel(&mut dst.0, color);
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn compose_frame(
    frame_idx: u32,
    time_ms: u32,
    total_duration_ms: u32,
    show_progress_bar: bool,
    film_pass: Option<&FilmPass>,
    width: u32,
    height: u32,
    default_bg: &[u8; 4],
    scenes: &[PreparedScene],
    overlays: &[PreparedOverlay],
    outgoing_buf: &mut [u8],
    incoming_buf: &mut [u8],
    output: &mut [u8],
) {
    let active_idx = scenes
        .iter()
        .position(|s| time_ms < s.end_ms)
        .unwrap_or(scenes.len().saturating_sub(1));
    let scene = &scenes[active_idx];
    let local_ms = time_ms.saturating_sub(scene.start_ms);

    let in_transition = scene.transition != Transition::None
        && scene.transition_ms > 0
        && local_ms < scene.transition_ms;

    if in_transition {
        let raw_t = (f32::from(local_ms as u16) / f32::from(scene.transition_ms.max(1) as u16))
            .clamp(0.0, 1.0);
        let t = smoothstep(raw_t);

        if active_idx > 0 {
            let prev = &scenes[active_idx - 1];
            render_scene_into(prev, prev.duration_ms, time_ms, width, height, outgoing_buf);
        } else {
            fill_solid(outgoing_buf, *default_bg);
        }
        render_scene_into(scene, local_ms, time_ms, width, height, incoming_buf);

        match scene.transition {
            Transition::None => output.copy_from_slice(incoming_buf),
            Transition::Fade => blend_frames(outgoing_buf, incoming_buf, t, output),
            Transition::SlideLeft => {
                slide_left(outgoing_buf, incoming_buf, width, height, t, output)
            }
            Transition::SlideUp => slide_up(outgoing_buf, incoming_buf, width, height, t, output),
            Transition::ScaleThrough => {
                scale_through(outgoing_buf, incoming_buf, width, height, t, output)
            }
            Transition::Wipe => {
                mask_wipe(outgoing_buf, incoming_buf, width, height, t, scene.hero_color, output)
            }
        }
    } else {
        render_scene_into(scene, local_ms, time_ms, width, height, output);
    }

    for overlay in overlays {
        if time_ms < overlay.start_ms || time_ms >= overlay.end_ms {
            continue;
        }
        let elapsed = time_ms.saturating_sub(overlay.start_ms);
        let span = overlay.end_ms.saturating_sub(overlay.start_ms);
        let bg_opacity = envelope(elapsed, span, overlay.fade_ms);
        let enter_ms = overlay.fade_ms.max(360).min(span / 2);
        let exit_ms = overlay.fade_ms.min(span / 3);
        let p = spring_eval(elapsed as f32 / 1000.0, SpringPreset::Snappy);
        let bg_dy = match overlay.animation {
            TextAnimation::SlideUp | TextAnimation::WordReveal => {
                ((1.0 - p) * ((height as f32) * 0.032)).round() as i32
            }
            _ => 0,
        };
        let bg_dx = match overlay.animation {
            TextAnimation::SlideLeft => ((1.0 - p) * ((width as f32) * 0.05)).round() as i32,
            _ => 0,
        };
        blit_layer_offset(output, width, height, &overlay.backdrop, bg_dx, bg_dy, bg_opacity);
        render_animated_text_block(
            output,
            width,
            height,
            &overlay.text,
            &[],
            overlay.animation,
            overlay.accent_color,
            elapsed,
            span,
            enter_ms,
            exit_ms,
            1.0,
        );
    }

    if show_progress_bar && total_duration_ms > 0 {
        let bar_h = (height / 160).clamp(3, 6) as i32;
        let bar_y = height as i32 - bar_h;
        let frac = (time_ms as f32 / total_duration_ms as f32).clamp(0.0, 1.0);
        let fill_w = ((width as f32) * frac).round() as i32;
        fill_rect_alpha(
            output,
            width,
            height,
            0,
            bar_y,
            width as i32,
            bar_h,
            [255, 255, 255, 255],
            0.16,
        );
        if fill_w > 0 {
            fill_rect_alpha(
                output,
                width,
                height,
                0,
                bar_y,
                fill_w,
                bar_h,
                scene.hero_color,
                0.94,
            );
        }
    }

    // Layers 4 & 5: Color grade + procedural film grain + vignette.
    if let Some(film) = film_pass
        && !scene.has_image
    {
        film.apply(frame_idx, output);
    }
}

fn render_scene_into(
    scene: &PreparedScene,
    local_ms: u32,
    global_time_ms: u32,
    width: u32,
    height: u32,
    dst: &mut [u8],
) {
    let progress = if scene.duration_ms == 0 {
        0.0
    } else {
        (local_ms as f32 / scene.duration_ms as f32).clamp(0.0, 1.0)
    };
    let eased_progress = smoothstep(progress);

    // Layer 1 & 2: Dynamic background or Ken Burns (scale + pan) on attached still images.
    match (scene.motion, &scene.overscan) {
        (CameraMotion::ZoomIn, Some(src)) => {
            sample_ken_burns(src, width, height, 1.0 + 0.08 * eased_progress, -0.35 * eased_progress, dst);
        }
        (CameraMotion::ZoomOut, Some(src)) => {
            sample_ken_burns(src, width, height, 1.08 - 0.08 * eased_progress, 0.35 * (eased_progress - 0.5), dst);
        }
        _ => {
            dst.copy_from_slice(&scene.base_frame);
        }
    }

    if !scene.ambient_orbs.is_empty() {
        let t = global_time_ms as f32 / 1000.0;
        for orb in &scene.ambient_orbs {
            let cx = orb.base_x + orb.amp_x * (t * orb.freq_x + orb.phase).sin();
            let cy = orb.base_y + orb.amp_y * (t * orb.freq_y + orb.phase * 1.3).cos();
            let x = (cx - (orb.sprite.width() as f32) * 0.5).round() as i32;
            let y = (cy - (orb.sprite.height() as f32) * 0.5).round() as i32;
            blit_image_at(dst, width, height, &orb.sprite, x, y, 1.0);
        }
    }

    let duration = scene.duration_ms.max(1);
    let exit_ms = 210.min(duration / 5);

    if !scene.shapes.is_empty() {
        render_shapes(
            &scene.shapes,
            ShapeLayer::BehindText,
            local_ms,
            global_time_ms,
            duration,
            exit_ms,
            width,
            height,
            dst,
        );
    }

    if let Some(text) = &scene.text {
        let text_camera_scale = if scene.overscan.is_none() {
            match scene.motion {
                CameraMotion::ZoomIn => 1.0 + 0.05 * eased_progress,
                CameraMotion::ZoomOut => 1.05 - 0.05 * eased_progress,
                CameraMotion::None => 1.0,
            }
        } else {
            1.0
        };

        // Subtle idle breathing for scenes on screen longer than 2 seconds.
        let idle_float_dy = if duration > 2000 && text.animation != TextAnimation::None {
            (((local_ms as f32) / 1000.0) * 1.9).sin() * ((height as f32) * 0.004)
        } else {
            0.0
        };

        if let Some(backdrop) = &text.backdrop {
            let enter_ms = 340.min(duration / 3);
            let opacity = entrance_exit_opacity(local_ms, duration, enter_ms, exit_ms);
            let p = spring_eval(local_ms as f32 / 1000.0, SpringPreset::Smooth);
            let dy = match text.animation {
                TextAnimation::SlideUp | TextAnimation::WordReveal => {
                    ((1.0 - p) * ((height as f32) * 0.032)).round() as i32
                }
                _ => 0,
            };
            blit_layer_offset(dst, width, height, backdrop, 0, dy, opacity);
        }

        // 1) Kicker badge enters first (t = 0) with snappy spring (opacity + rise + scale).
        let title_delay_ms = if text.kicker.is_some() && text.animation != TextAnimation::None {
            110.min(duration / 8)
        } else {
            0
        };
        if let Some(kicker) = &text.kicker {
            let exit_alpha = exit_opacity(local_ms, duration, exit_ms);
            let p = spring_eval(local_ms as f32 / 1000.0, SpringPreset::Snappy);
            let enter_alpha = p.clamp(0.0, 1.0);
            let dy = ((1.0 - p) * ((height as f32) * 0.032) + idle_float_dy * 0.6).round() as i32
                + exit_lift_px(exit_alpha, height, text.animation);
            let scale = (0.90 + 0.10 * p) * text_camera_scale;
            blit_layer_scaled(dst, width, height, kicker, 0, dy, scale, enter_alpha * exit_alpha);
        }

        // 2) Hero Title (with hero-word highlight pill + glow).
        let title_enter_ms = match text.animation {
            TextAnimation::Typewriter => 1100.min((duration * 48) / 100).max(260.min(duration)),
            TextAnimation::WordReveal => 880.min((duration * 44) / 100).max(260.min(duration)),
            TextAnimation::None => 0,
            _ => 560.min((duration * 36) / 100),
        };
        if let Some(title) = &text.title
            && local_ms >= title_delay_ms
        {
            let t_elapsed = local_ms - title_delay_ms;
            let t_span = duration.saturating_sub(title_delay_ms).max(1);
            render_animated_text_block(
                dst,
                width,
                height,
                title,
                &text.highlight_pills,
                text.animation,
                text.hero_color,
                t_elapsed,
                t_span,
                title_enter_ms,
                exit_ms,
                text_camera_scale,
            );
        }

        // 3) Animated hero accent divider bar (staggered right after title).
        if let Some(bar) = &text.accent_bar {
            let bar_delay = title_delay_ms.saturating_add(160).min(duration / 4);
            if local_ms >= bar_delay {
                let elapsed = local_ms - bar_delay;
                let bar_span = duration.saturating_sub(bar_delay);
                let p = spring_eval(elapsed as f32 / 1000.0, SpringPreset::Smooth).clamp(0.0, 1.1);
                let exit_alpha = exit_opacity(elapsed, bar_span, exit_ms);
                let cur_w = ((bar.width as f32) * p.min(1.0)).round() as i32;
                if cur_w > 0 && exit_alpha > 0.005 {
                    let x = bar.center_x - cur_w / 2;
                    let y = bar.y
                        + idle_float_dy.round() as i32
                        + exit_lift_px(exit_alpha, height, text.animation);
                    fill_rect_alpha(
                        dst,
                        width,
                        height,
                        x,
                        y,
                        cur_w,
                        bar.height,
                        bar.color,
                        exit_alpha * 0.95,
                    );
                }
            }
        }

        // 4) Subtitle enters staggered after title with multi-property spring.
        let sub_delay = if text.title.is_some() {
            let base = match text.animation {
                TextAnimation::Typewriter | TextAnimation::WordReveal => {
                    ((title_enter_ms as f32) * 0.55).round() as u32
                }
                TextAnimation::None => 0,
                _ => 220.min(duration / 5),
            };
            title_delay_ms.saturating_add(base)
        } else {
            title_delay_ms
        };
        if let Some(subtitle) = &text.subtitle
            && local_ms >= sub_delay
        {
            let sub_elapsed = local_ms - sub_delay;
            let sub_span = duration.saturating_sub(sub_delay).max(1);
            let sub_anim = match text.animation {
                TextAnimation::None => TextAnimation::None,
                TextAnimation::SlideLeft => TextAnimation::SlideLeft,
                TextAnimation::Fade => TextAnimation::Fade,
                _ => TextAnimation::SlideUp,
            };
            let sub_enter_ms = if sub_anim == TextAnimation::None {
                0
            } else {
                520.min((sub_span * 42) / 100)
            };
            render_animated_text_block(
                dst,
                width,
                height,
                subtitle,
                &[],
                sub_anim,
                text.hero_color,
                sub_elapsed,
                sub_span,
                sub_enter_ms,
                exit_ms,
                text_camera_scale,
            );
        }

        // 5) Animated numeric KPI counter with hero glow and spring count-up.
        let counter_delay = sub_delay.saturating_add(if text.subtitle.is_some() { 140 } else { 80 });
        if let Some(counter) = &text.counter
            && local_ms >= counter_delay
        {
            let c_elapsed = local_ms - counter_delay;
            let c_span = duration.saturating_sub(counter_delay).max(1);
            let exit_alpha = exit_opacity(c_elapsed, c_span, exit_ms);
            if exit_alpha > 0.005 && !counter.frames.is_empty() {
                let t_sec = c_elapsed as f32 / 1000.0;
                let count_p = spring_eval(t_sec, SpringPreset::Counter).clamp(0.0, 1.0);
                let enter_p = spring_eval(t_sec, SpringPreset::Bouncy);
                let idx = ((count_p * ((counter.frames.len() - 1) as f32)).round() as usize)
                    .min(counter.frames.len() - 1);
                let enter_alpha = enter_p.clamp(0.0, 1.0) * exit_alpha;
                let lift = exit_lift_px(exit_alpha, height, text.animation);
                let dy =
                    ((1.0 - enter_p) * ((height as f32) * 0.04) + idle_float_dy).round() as i32
                        + lift;
                let scale = (0.86 + 0.14 * enter_p) * text_camera_scale;

                blit_layer_offset(dst, width, height, &counter.glow, 0, dy, enter_alpha * 0.85);
                blit_layer_scaled(dst, width, height, &counter.frames[idx], 0, dy, scale, enter_alpha);

                if let Some(label) = &counter.label {
                    let lbl_delay = 160u32;
                    if c_elapsed >= lbl_delay {
                        let lp =
                            spring_eval((c_elapsed - lbl_delay) as f32 / 1000.0, SpringPreset::Smooth);
                        let ldy =
                            ((1.0 - lp) * ((height as f32) * 0.025) + idle_float_dy).round() as i32
                                + lift;
                        blit_layer_scaled(
                            dst,
                            width,
                            height,
                            label,
                            0,
                            ldy,
                            (0.95 + 0.05 * lp) * text_camera_scale,
                            lp.clamp(0.0, 1.0) * exit_alpha,
                        );
                    }
                }
            }
        }

        // 6) Staggered bullet cards (4-5 frame / ~150ms offsets, never simultaneous).
        if !text.bullets.is_empty() {
            let bullets_base =
                sub_delay.saturating_add(if text.subtitle.is_some() { 180 } else { 140 });
            let stagger_ms = 165u32.min(duration / (text.bullets.len() as u32 + 3)).max(70);
            for (i, card) in text.bullets.iter().enumerate() {
                let start = bullets_base.saturating_add((i as u32) * stagger_ms);
                if local_ms < start {
                    continue;
                }
                let b_elapsed = local_ms - start;
                let b_span = duration.saturating_sub(start).max(1);
                let exit_alpha = exit_opacity(b_elapsed, b_span, exit_ms);
                if exit_alpha <= 0.005 {
                    continue;
                }
                let p = spring_eval(b_elapsed as f32 / 1000.0, SpringPreset::Snappy);
                let alpha = p.clamp(0.0, 1.0) * exit_alpha;
                let dy = ((1.0 - p) * ((height as f32) * 0.048) + idle_float_dy * 0.7).round() as i32
                    + exit_lift_px(exit_alpha, height, text.animation);
                let scale = (0.93 + 0.07 * p) * text_camera_scale;
                blit_layer_scaled(dst, width, height, card, 0, dy, scale, alpha);
            }
        }
    }

    if !scene.shapes.is_empty() {
        render_shapes(
            &scene.shapes,
            ShapeLayer::AboveText,
            local_ms,
            global_time_ms,
            duration,
            exit_ms,
            width,
            height,
            dst,
        );
    }
}

fn exit_lift_px(exit_alpha: f32, dst_h: u32, animation: TextAnimation) -> i32 {
    if exit_alpha < 1.0 && animation != TextAnimation::None {
        -((1.0 - exit_alpha) * ((dst_h as f32) * 0.036)).round() as i32
    } else {
        0
    }
}

#[allow(clippy::too_many_arguments)]
fn render_animated_text_block(
    dst: &mut [u8],
    dst_w: u32,
    dst_h: u32,
    block: &AnimatedTextBlock,
    highlight_pills: &[HighlightPill],
    animation: TextAnimation,
    accent_color: [u8; 4],
    elapsed_ms: u32,
    span_ms: u32,
    enter_ms: u32,
    exit_ms: u32,
    camera_scale: f32,
) {
    let span = span_ms.max(1);
    let progress = (elapsed_ms as f32 / span as f32).clamp(0.0, 1.0);
    let exit_alpha = exit_opacity(elapsed_ms, span, exit_ms);
    if exit_alpha <= 0.002 {
        return;
    }

    let enter_t = if enter_ms == 0 {
        1.0
    } else {
        (elapsed_ms as f32 / enter_ms as f32).clamp(0.0, 1.0)
    };
    let exit_lift = exit_lift_px(exit_alpha, dst_h, animation);
    let float_dy = if animation == TextAnimation::None {
        0
    } else {
        let wave = (((elapsed_ms as f32) / 1000.0) * 1.8).sin() * ((dst_h as f32) * 0.004);
        let drift = -((dst_h as f32) * 0.007) * (progress - 0.5);
        (wave + drift).round() as i32
    };

    // Helper to draw glowing hero highlight pills behind the text (scaling in 120ms after word lands).
    let draw_pills = |dst: &mut [u8], base_dx: i32, base_dy: i32, base_scale: f32, pill_delay_ms: u32| {
        if elapsed_ms < pill_delay_ms || highlight_pills.is_empty() {
            return;
        }
        let pe = elapsed_ms - pill_delay_ms;
        let pp = spring_eval(pe as f32 / 1000.0, SpringPreset::Bouncy);
        let alpha = pp.clamp(0.0, 1.0) * exit_alpha;
        if alpha <= 0.005 {
            return;
        }
        let breathe = 1.0 + 0.015 * (((elapsed_ms as f32) / 1000.0) * 2.4).sin();
        let pill_scale = (0.76 + 0.24 * pp) * base_scale * breathe;
        for pill in highlight_pills {
            blit_image_at(
                dst,
                dst_w,
                dst_h,
                &pill.glow_sprite,
                pill.x - pill.glow_pad_x + base_dx,
                pill.y - pill.glow_pad_y + base_dy,
                alpha * 0.85,
            );
            blit_image_scaled(
                dst,
                dst_w,
                dst_h,
                &pill.pill_sprite,
                pill.x,
                pill.y,
                base_dx,
                base_dy,
                pill_scale,
                alpha,
            );
        }
    };

    match animation {
        TextAnimation::None => {
            draw_pills(dst, 0, 0, camera_scale, 0);
            blit_layer_scaled(dst, dst_w, dst_h, &block.full, 0, 0, camera_scale, exit_alpha);
        }
        TextAnimation::Fade => {
            // Multi-property entrance (never a bare fade): opacity + rise + subtle scale.
            let p = spring_eval(elapsed_ms as f32 / 1000.0, SpringPreset::Smooth);
            let enter_alpha = p.clamp(0.0, 1.0);
            let dy = ((1.0 - p) * ((dst_h as f32) * 0.032)).round() as i32 + float_dy + exit_lift;
            let scale = (0.95 + 0.05 * p) * camera_scale;
            draw_pills(dst, 0, dy, scale, 150);
            blit_layer_scaled(dst, dst_w, dst_h, &block.full, 0, dy, scale, enter_alpha * exit_alpha);
        }
        TextAnimation::SlideUp => {
            // Workhorse spring entrance: opacity + translateY + scale (0.94 -> 1.0).
            let p = spring_eval(elapsed_ms as f32 / 1000.0, SpringPreset::Smooth);
            let enter_alpha = (p * 1.25).clamp(0.0, 1.0);
            let dy = ((1.0 - p) * ((dst_h as f32) * 0.065)).round() as i32 + float_dy + exit_lift;
            let scale = (0.94 + 0.06 * p) * camera_scale;
            draw_pills(dst, 0, dy, scale, 160);
            blit_layer_scaled(dst, dst_w, dst_h, &block.full, 0, dy, scale, enter_alpha * exit_alpha);
        }
        TextAnimation::SlideLeft => {
            let p = spring_eval(elapsed_ms as f32 / 1000.0, SpringPreset::Snappy);
            let enter_alpha = (p * 1.25).clamp(0.0, 1.0);
            let dx = ((1.0 - p) * ((dst_w as f32) * 0.085)).round() as i32;
            let dy = float_dy + exit_lift;
            let scale = (0.95 + 0.05 * p) * camera_scale;
            draw_pills(dst, dx, dy, scale, 150);
            blit_layer_scaled(dst, dst_w, dst_h, &block.full, dx, dy, scale, enter_alpha * exit_alpha);
        }
        TextAnimation::Pop => {
            let p = spring_eval(elapsed_ms as f32 / 1000.0, SpringPreset::Bouncy);
            let pop_scale = 0.78 + 0.22 * p;
            let enter_alpha = (p * 1.45).clamp(0.0, 1.0);
            let breathe = 1.0 + 0.013 * (((elapsed_ms as f32) / 1000.0) * 2.2).sin();
            let dy = ((1.0 - p) * ((dst_h as f32) * 0.025)).round() as i32 + float_dy + exit_lift;
            let scale = pop_scale * breathe * camera_scale;
            draw_pills(dst, 0, dy, scale, 140);
            blit_layer_scaled(dst, dst_w, dst_h, &block.full, 0, dy, scale, enter_alpha * exit_alpha);
        }
        TextAnimation::WordReveal => {
            if block.words.is_empty() || ((camera_scale - 1.0).abs() > 0.002 && enter_t >= 1.0) {
                let p = spring_eval(elapsed_ms as f32 / 1000.0, SpringPreset::Smooth);
                let dy = ((1.0 - p) * ((dst_h as f32) * 0.05)).round() as i32 + float_dy + exit_lift;
                draw_pills(dst, 0, dy, camera_scale, 160);
                blit_layer_scaled(
                    dst,
                    dst_w,
                    dst_h,
                    &block.full,
                    0,
                    dy,
                    camera_scale,
                    p.clamp(0.0, 1.0) * exit_alpha,
                );
                return;
            }
            let word_count = block.words.len();
            let per_word_ms = 320u32.min(enter_ms.max(120));
            let stagger_span = enter_ms.saturating_sub(per_word_ms);
            let word_start_for = |idx: usize| -> u32 {
                if word_count <= 1 {
                    0
                } else {
                    (u64::from(stagger_span) * idx as u64 / (word_count - 1) as u64) as u32
                }
            };

            // Draw highlight pills 120ms after their target word starts entering.
            for pill in highlight_pills {
                let pill_start = word_start_for(pill.word_index).saturating_add(120);
                if elapsed_ms < pill_start {
                    continue;
                }
                let pp = spring_eval((elapsed_ms - pill_start) as f32 / 1000.0, SpringPreset::Bouncy);
                let p_alpha = pp.clamp(0.0, 1.0) * exit_alpha;
                let w_elapsed = elapsed_ms.saturating_sub(word_start_for(pill.word_index));
                let wp = spring_eval(w_elapsed as f32 / 1000.0, SpringPreset::Snappy);
                let word_dy =
                    ((1.0 - wp) * ((dst_h as f32) * 0.042)).round() as i32 + float_dy + exit_lift;
                blit_image_at(
                    dst,
                    dst_w,
                    dst_h,
                    &pill.glow_sprite,
                    pill.x - pill.glow_pad_x,
                    pill.y - pill.glow_pad_y + word_dy,
                    p_alpha * 0.85,
                );
                blit_image_scaled(
                    dst,
                    dst_w,
                    dst_h,
                    &pill.pill_sprite,
                    pill.x,
                    pill.y,
                    0,
                    word_dy,
                    0.78 + 0.22 * pp,
                    p_alpha,
                );
            }

            for (idx, word) in block.words.iter().enumerate() {
                let word_start = word_start_for(idx);
                if elapsed_ms < word_start {
                    continue;
                }
                let wp = spring_eval((elapsed_ms - word_start) as f32 / 1000.0, SpringPreset::Snappy);
                let word_dy =
                    ((1.0 - wp) * ((dst_h as f32) * 0.042)).round() as i32 + float_dy + exit_lift;
                let word_alpha = (wp * 1.3).clamp(0.0, 1.0) * exit_alpha;
                blit_subrect_offset(
                    dst,
                    dst_w,
                    dst_h,
                    &block.full.image,
                    word.src_x,
                    word.src_y,
                    word.width,
                    word.height,
                    block.full.x + word.src_x as i32,
                    block.full.y + word.src_y as i32 + word_dy,
                    word_alpha,
                );
            }
        }
        TextAnimation::Typewriter => {
            if block.lines.is_empty() {
                blit_layer_scaled(
                    dst,
                    dst_w,
                    dst_h,
                    &block.full,
                    0,
                    float_dy + exit_lift,
                    camera_scale,
                    exit_alpha,
                );
                return;
            }
            let base_y = block.full.y + float_dy + exit_lift;
            // Reveal highlight pills cleanly right as typing completes.
            if enter_t >= 0.82 {
                draw_pills(dst, 0, float_dy + exit_lift, 1.0, (enter_ms * 82) / 100);
            }

            let total_steps: usize = block
                .lines
                .iter()
                .map(|line| line.char_stops.len().max(1))
                .sum();
            let revealed_steps = if enter_t >= 1.0 {
                total_steps
            } else {
                ((total_steps as f32) * enter_t).ceil() as usize
            }
            .min(total_steps);

            let mut remaining = revealed_steps;
            let mut cursor_pos: Option<(i32, i32, i32)> = None;

            for line in &block.lines {
                let steps = line.char_stops.len().max(1);
                if remaining == 0 {
                    break;
                }
                let take_w = if remaining >= steps {
                    remaining -= steps;
                    line.width
                } else {
                    let w = line.char_stops[remaining.saturating_sub(1)];
                    remaining = 0;
                    w
                };
                let dx = block.full.x + line.src_x as i32;
                let dy = base_y + line.src_y as i32;
                blit_subrect_offset(
                    dst,
                    dst_w,
                    dst_h,
                    &block.full.image,
                    line.src_x,
                    line.src_y,
                    take_w,
                    line.height,
                    dx,
                    dy,
                    exit_alpha,
                );
                cursor_pos = Some((dx + take_w as i32 + 2, dy + 2, (line.height as i32 - 4).max(8)));
            }

            let cursor_end_ms = enter_ms.saturating_add(450);
            if elapsed_ms <= cursor_end_ms
                && let Some((cx, cy, ch)) = cursor_pos
            {
                let blink_on = elapsed_ms < enter_ms || (elapsed_ms / 180).is_multiple_of(2);
                if blink_on {
                    let cursor_w = (dst_w / 320).clamp(2, 5) as i32;
                    let fade_tail = if elapsed_ms > enter_ms {
                        1.0 - ((elapsed_ms - enter_ms) as f32 / 450.0).clamp(0.0, 1.0)
                    } else {
                        1.0
                    };
                    fill_rect_alpha(
                        dst,
                        dst_w,
                        dst_h,
                        cx,
                        cy,
                        cursor_w,
                        ch,
                        accent_color,
                        exit_alpha * fade_tail * 0.95,
                    );
                }
            }
        }
    }
}

fn sample_ken_burns(
    src: &RgbaImage,
    dst_w: u32,
    dst_h: u32,
    zoom: f32,
    pan_norm: f32,
    dst: &mut [u8],
) {
    let sw = src.width() as f32;
    let sh = src.height() as f32;
    let crop_w = (sw / zoom).clamp(1.0, sw);
    let crop_h = (sh / zoom).clamp(1.0, sh);
    let max_x0 = (sw - crop_w).max(0.0);
    let x0 = (max_x0 * (0.5 + pan_norm * 0.5)).clamp(0.0, max_x0);
    let y0 = (sh - crop_h) * 0.5;
    let step_x = crop_w / (dst_w as f32);
    let step_y = crop_h / (dst_h as f32);

    let src_raw = src.as_raw();
    let src_stride = src.width() as usize * 4;
    let max_sx = src.width().saturating_sub(1) as usize;
    let max_sy = src.height().saturating_sub(1) as usize;

    let mut x_offsets = Vec::with_capacity(dst_w as usize);
    for dx in 0..dst_w {
        let sx = ((x0 + dx as f32 * step_x) as usize).min(max_sx);
        x_offsets.push(sx * 4);
    }

    let row_bytes = dst_w as usize * 4;
    for dy in 0..dst_h {
        let sy = ((y0 + dy as f32 * step_y) as usize).min(max_sy);
        let src_row = &src_raw[sy * src_stride..sy * src_stride + src_stride];
        let dst_row = &mut dst[dy as usize * row_bytes..(dy as usize + 1) * row_bytes];
        for (dx, &sx_off) in x_offsets.iter().enumerate() {
            let d = dx * 4;
            dst_row[d..d + 4].copy_from_slice(&src_row[sx_off..sx_off + 4]);
        }
    }
}

fn fill_solid(buf: &mut [u8], color: [u8; 4]) {
    for chunk in buf.as_chunks_mut::<4>().0 {
        *chunk = color;
    }
}

fn blend_frames(a: &[u8], b: &[u8], t: f32, out: &mut [u8]) {
    let alpha = (t * 256.0).round().clamp(0.0, 256.0) as u16;
    let inv = 256 - alpha;
    for ((dst, &pa), &pb) in out.iter_mut().zip(a.iter()).zip(b.iter()) {
        *dst = ((u16::from(pa) * inv + u16::from(pb) * alpha) >> 8) as u8;
    }
}

fn scale_through(a: &[u8], b: &[u8], width: u32, height: u32, t: f32, out: &mut [u8]) {
    let w = width as usize;
    let h = height as usize;
    let stride = w * 4;
    let scale_a = 1.0 + 0.16 * t;
    let scale_b = 0.88 + 0.12 * t;
    let inv_a = 1.0 / scale_a;
    let inv_b = 1.0 / scale_b;
    let cx = (w as f32) * 0.5;
    let cy = (h as f32) * 0.5;
    let max_x = w.saturating_sub(1);
    let max_y = h.saturating_sub(1);
    let alpha = (t * 256.0).round().clamp(0.0, 256.0) as u16;
    let inv_alpha = 256 - alpha;

    let mut ax_map = Vec::with_capacity(w);
    let mut bx_map = Vec::with_capacity(w);
    for x in 0..w {
        let dx = (x as f32) - cx;
        let ax = ((cx + dx * inv_a).round() as isize).clamp(0, max_x as isize) as usize;
        let bx = ((cx + dx * inv_b).round() as isize).clamp(0, max_x as isize) as usize;
        ax_map.push(ax * 4);
        bx_map.push(bx * 4);
    }

    for y in 0..h {
        let dy = (y as f32) - cy;
        let ay = ((cy + dy * inv_a).round() as isize).clamp(0, max_y as isize) as usize;
        let by = ((cy + dy * inv_b).round() as isize).clamp(0, max_y as isize) as usize;
        let a_row = &a[ay * stride..(ay + 1) * stride];
        let b_row = &b[by * stride..(by + 1) * stride];
        let o_row = &mut out[y * stride..(y + 1) * stride];
        for x in 0..w {
            let d = x * 4;
            let ao = ax_map[x];
            let bo = bx_map[x];
            o_row[d] = ((u16::from(a_row[ao]) * inv_alpha + u16::from(b_row[bo]) * alpha) >> 8) as u8;
            o_row[d + 1] = ((u16::from(a_row[ao + 1]) * inv_alpha + u16::from(b_row[bo + 1]) * alpha) >> 8) as u8;
            o_row[d + 2] = ((u16::from(a_row[ao + 2]) * inv_alpha + u16::from(b_row[bo + 2]) * alpha) >> 8) as u8;
            o_row[d + 3] = 255;
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn mask_wipe(
    a: &[u8],
    b: &[u8],
    width: u32,
    height: u32,
    t: f32,
    hero: [u8; 4],
    out: &mut [u8],
) {
    let w = width as usize;
    let h = height as usize;
    let stride = w * 4;
    let bar_w = (w / 10).clamp(16, 120) as i32;
    let lead = ((w as i32 + bar_w) as f32 * t).round() as i32;
    let cut_x = (lead - bar_w / 2).clamp(0, w as i32) as usize;
    let bar_x0 = (lead - bar_w).clamp(0, w as i32) as usize;
    let bar_x1 = lead.clamp(0, w as i32) as usize;

    for y in 0..h {
        let row = y * stride;
        if cut_x > 0 {
            out[row..row + cut_x * 4].copy_from_slice(&b[row..row + cut_x * 4]);
        }
        if cut_x < w {
            out[row + cut_x * 4..row + stride].copy_from_slice(&a[row + cut_x * 4..row + stride]);
        }
        for x in bar_x0..bar_x1 {
            let d = row + x * 4;
            out[d] = hero[0];
            out[d + 1] = hero[1];
            out[d + 2] = hero[2];
            out[d + 3] = 255;
        }
    }
}

fn slide_left(a: &[u8], b: &[u8], width: u32, height: u32, t: f32, out: &mut [u8]) {
    let shift_px = ((width as f32) * t).round().clamp(0.0, width as f32) as usize;
    let w = width as usize;
    let stride = w * 4;
    let a_keep = (w - shift_px) * 4;
    let b_take = shift_px * 4;
    for y in 0..height as usize {
        let row = y * stride;
        if a_keep > 0 {
            out[row..row + a_keep].copy_from_slice(&a[row + b_take..row + stride]);
        }
        if b_take > 0 {
            out[row + a_keep..row + stride].copy_from_slice(&b[row..row + b_take]);
        }
    }
}

fn slide_up(a: &[u8], b: &[u8], width: u32, height: u32, t: f32, out: &mut [u8]) {
    let shift_rows = ((height as f32) * t).round().clamp(0.0, height as f32) as usize;
    let h = height as usize;
    let stride = width as usize * 4;
    let split = (h - shift_rows) * stride;
    if split > 0 {
        out[..split].copy_from_slice(&a[shift_rows * stride..]);
    }
    if shift_rows > 0 {
        out[split..].copy_from_slice(&b[..shift_rows * stride]);
    }
}

fn blit_image_at(
    dst: &mut [u8],
    dst_w: u32,
    dst_h: u32,
    img: &RgbaImage,
    dst_x: i32,
    dst_y: i32,
    opacity: f32,
) {
    blit_subrect_offset(
        dst,
        dst_w,
        dst_h,
        img,
        0,
        0,
        img.width(),
        img.height(),
        dst_x,
        dst_y,
        opacity,
    );
}

fn blit_layer_offset(
    dst: &mut [u8],
    dst_w: u32,
    dst_h: u32,
    layer: &RasterLayer,
    dx: i32,
    dy: i32,
    opacity: f32,
) {
    blit_image_at(
        dst,
        dst_w,
        dst_h,
        &layer.image,
        layer.x + dx,
        layer.y + dy,
        opacity,
    );
}

#[allow(clippy::too_many_arguments)]
fn blit_subrect_offset(
    dst: &mut [u8],
    dst_w: u32,
    dst_h: u32,
    img: &RgbaImage,
    src_x: u32,
    src_y: u32,
    src_w: u32,
    src_h: u32,
    dst_x: i32,
    dst_y: i32,
    opacity: f32,
) {
    let scale = (opacity * 255.0).round().clamp(0.0, 255.0) as u16;
    if scale == 0 || src_w == 0 || src_h == 0 {
        return;
    }
    let max_w = img.width().saturating_sub(src_x);
    let max_h = img.height().saturating_sub(src_y);
    let rw = src_w.min(max_w) as i32;
    let rh = src_h.min(max_h) as i32;
    if rw <= 0 || rh <= 0 {
        return;
    }
    let dw = dst_w as i32;
    let dh = dst_h as i32;

    let x0 = dst_x.max(0);
    let y0 = dst_y.max(0);
    let x1 = (dst_x + rw).min(dw);
    let y1 = (dst_y + rh).min(dh);
    if x0 >= x1 || y0 >= y1 {
        return;
    }

    let src_raw = img.as_raw();
    let src_stride = img.width() as usize * 4;
    let dst_stride = dw as usize * 4;

    for py in y0..y1 {
        let sy = (py - dst_y) as usize + src_y as usize;
        let dst_row = &mut dst[py as usize * dst_stride..];
        let src_row = &src_raw[sy * src_stride..];
        for px in x0..x1 {
            let sx = ((px - dst_x) as usize + src_x as usize) * 4;
            let sa = (u16::from(src_row[sx + 3]) * scale) / 255;
            if sa == 0 {
                continue;
            }
            let d = px as usize * 4;
            let inv = 255 - sa;
            dst_row[d] = ((u16::from(src_row[sx]) * sa + u16::from(dst_row[d]) * inv) / 255) as u8;
            dst_row[d + 1] =
                ((u16::from(src_row[sx + 1]) * sa + u16::from(dst_row[d + 1]) * inv) / 255) as u8;
            dst_row[d + 2] =
                ((u16::from(src_row[sx + 2]) * sa + u16::from(dst_row[d + 2]) * inv) / 255) as u8;
            dst_row[d + 3] = 255;
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn blit_layer_scaled(
    dst: &mut [u8],
    dst_w: u32,
    dst_h: u32,
    layer: &RasterLayer,
    dx: i32,
    dy: i32,
    scale_factor: f32,
    opacity: f32,
) {
    blit_image_scaled(
        dst,
        dst_w,
        dst_h,
        &layer.image,
        layer.x,
        layer.y,
        dx,
        dy,
        scale_factor,
        opacity,
    );
}

#[allow(clippy::too_many_arguments)]
fn blit_image_scaled(
    dst: &mut [u8],
    dst_w: u32,
    dst_h: u32,
    img: &RgbaImage,
    base_x: i32,
    base_y: i32,
    dx: i32,
    dy: i32,
    scale_factor: f32,
    opacity: f32,
) {
    if (scale_factor - 1.0).abs() < 0.002 {
        blit_image_at(dst, dst_w, dst_h, img, base_x + dx, base_y + dy, opacity);
        return;
    }
    let alpha_scale = opacity.clamp(0.0, 1.0);
    if alpha_scale <= 0.002 || scale_factor <= 0.05 {
        return;
    }
    let sw = img.width() as i32;
    let sh = img.height() as i32;
    if sw <= 0 || sh <= 0 {
        return;
    }
    let out_w = ((sw as f32) * scale_factor).round().max(1.0) as i32;
    let out_h = ((sh as f32) * scale_factor).round().max(1.0) as i32;
    let center_x = (base_x + dx) as f32 + (sw as f32) * 0.5;
    let center_y = (base_y + dy) as f32 + (sh as f32) * 0.5;
    let dst_x0 = (center_x - (out_w as f32) * 0.5).floor() as i32;
    let dst_y0 = (center_y - (out_h as f32) * 0.5).floor() as i32;

    let dw = dst_w as i32;
    let dh = dst_h as i32;
    let x0 = dst_x0.max(0);
    let y0 = dst_y0.max(0);
    let x1 = (dst_x0 + out_w).min(dw);
    let y1 = (dst_y0 + out_h).min(dh);
    if x0 >= x1 || y0 >= y1 {
        return;
    }

    let inv_scale = 1.0 / scale_factor;
    let src_raw = img.as_raw();
    let src_stride = sw as usize * 4;
    let dst_stride = dw as usize * 4;
    let max_sx = sw - 1;
    let max_sy = sh - 1;

    for py in y0..y1 {
        let fy = ((py - dst_y0) as f32 + 0.5) * inv_scale - 0.5;
        let sy0 = (fy.floor() as i32).clamp(0, max_sy);
        let sy1 = (sy0 + 1).min(max_sy);
        let ty = (fy - sy0 as f32).clamp(0.0, 1.0);
        let row0 = &src_raw[sy0 as usize * src_stride..];
        let row1 = &src_raw[sy1 as usize * src_stride..];
        let dst_row = &mut dst[py as usize * dst_stride..];

        for px in x0..x1 {
            let fx = ((px - dst_x0) as f32 + 0.5) * inv_scale - 0.5;
            let sx0 = (fx.floor() as i32).clamp(0, max_sx);
            let sx1 = (sx0 + 1).min(max_sx);
            let tx = (fx - sx0 as f32).clamp(0.0, 1.0);

            let i00 = sx0 as usize * 4;
            let i10 = sx1 as usize * 4;
            let w00 = (1.0 - tx) * (1.0 - ty);
            let w10 = tx * (1.0 - ty);
            let w01 = (1.0 - tx) * ty;
            let w11 = tx * ty;

            let a00 = f32::from(row0[i00 + 3]) * w00;
            let a10 = f32::from(row0[i10 + 3]) * w10;
            let a01 = f32::from(row1[i00 + 3]) * w01;
            let a11 = f32::from(row1[i10 + 3]) * w11;
            let a_sum = a00 + a10 + a01 + a11;
            if a_sum <= 0.5 {
                continue;
            }
            let sa = (a_sum * alpha_scale).round().clamp(0.0, 255.0) as u16;
            if sa == 0 {
                continue;
            }
            let inv_a = 1.0 / a_sum;
            let sr = ((f32::from(row0[i00]) * a00
                + f32::from(row0[i10]) * a10
                + f32::from(row1[i00]) * a01
                + f32::from(row1[i10]) * a11)
                * inv_a)
                .clamp(0.0, 255.0) as u16;
            let sg = ((f32::from(row0[i00 + 1]) * a00
                + f32::from(row0[i10 + 1]) * a10
                + f32::from(row1[i00 + 1]) * a01
                + f32::from(row1[i10 + 1]) * a11)
                * inv_a)
                .clamp(0.0, 255.0) as u16;
            let sb = ((f32::from(row0[i00 + 2]) * a00
                + f32::from(row0[i10 + 2]) * a10
                + f32::from(row1[i00 + 2]) * a01
                + f32::from(row1[i10 + 2]) * a11)
                * inv_a)
                .clamp(0.0, 255.0) as u16;

            let d = px as usize * 4;
            let inv = 255 - sa;
            dst_row[d] = ((sr * sa + u16::from(dst_row[d]) * inv) / 255) as u8;
            dst_row[d + 1] = ((sg * sa + u16::from(dst_row[d + 1]) * inv) / 255) as u8;
            dst_row[d + 2] = ((sb * sa + u16::from(dst_row[d + 2]) * inv) / 255) as u8;
            dst_row[d + 3] = 255;
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn fill_rect_alpha(
    dst: &mut [u8],
    dst_w: u32,
    dst_h: u32,
    x: i32,
    y: i32,
    w: i32,
    h: i32,
    color: [u8; 4],
    opacity: f32,
) {
    let sa = (f32::from(color[3]) * opacity.clamp(0.0, 1.0))
        .round()
        .clamp(0.0, 255.0) as u16;
    if sa == 0 || w <= 0 || h <= 0 {
        return;
    }
    let dw = dst_w as i32;
    let dh = dst_h as i32;
    let x0 = x.max(0);
    let y0 = y.max(0);
    let x1 = (x + w).min(dw);
    let y1 = (y + h).min(dh);
    if x0 >= x1 || y0 >= y1 {
        return;
    }
    let inv = 255 - sa;
    let sr = u16::from(color[0]) * sa;
    let sg = u16::from(color[1]) * sa;
    let sb = u16::from(color[2]) * sa;
    let dst_stride = dw as usize * 4;
    for py in y0..y1 {
        let dst_row = &mut dst[py as usize * dst_stride..];
        for px in x0..x1 {
            let d = px as usize * 4;
            dst_row[d] = ((sr + u16::from(dst_row[d]) * inv) / 255) as u8;
            dst_row[d + 1] = ((sg + u16::from(dst_row[d + 1]) * inv) / 255) as u8;
            dst_row[d + 2] = ((sb + u16::from(dst_row[d + 2]) * inv) / 255) as u8;
            dst_row[d + 3] = 255;
        }
    }
}

fn blend_pixel(dst: &mut [u8; 4], src: [u8; 4]) {
    let sa = u32::from(src[3]);
    if sa == 0 {
        return;
    }
    let da = u32::from(dst[3]);
    let inv = 255 - sa;
    let out_a = sa + (da * inv) / 255;
    if out_a == 0 {
        *dst = [0, 0, 0, 0];
        return;
    }
    for i in 0..3 {
        let num = u32::from(src[i]) * sa + (u32::from(dst[i]) * da * inv) / 255;
        dst[i] = (num / out_a).min(255) as u8;
    }
    dst[3] = out_a.min(255) as u8;
}

fn spring_eval(t_sec: f32, preset: SpringPreset) -> f32 {
    if t_sec <= 0.0 {
        return 0.0;
    }
    let (stiffness, damping): (f32, f32) = match preset {
        SpringPreset::Smooth => (125.0, 20.0),
        SpringPreset::Snappy => (220.0, 22.0),
        SpringPreset::Bouncy => (185.0, 12.5),
        SpringPreset::Counter => (58.0, 24.0),
    };
    let omega0 = stiffness.sqrt();
    let zeta = damping / (2.0 * omega0);
    if zeta < 1.0 {
        let omega_d = omega0 * (1.0 - zeta * zeta).sqrt();
        let env = (-zeta * omega0 * t_sec).exp();
        let val = 1.0
            - env
                * ((omega_d * t_sec).cos()
                    + (zeta * omega0 / omega_d) * (omega_d * t_sec).sin());
        if env < 0.001 { 1.0 } else { val }
    } else if (zeta - 1.0).abs() < 1e-4 {
        let env = (-omega0 * t_sec).exp();
        1.0 - env * (1.0 + omega0 * t_sec)
    } else {
        let s = (zeta * zeta - 1.0).sqrt();
        let r1 = -omega0 * (zeta - s);
        let r2 = -omega0 * (zeta + s);
        let c2 = r1 / (r1 - r2);
        let c1 = 1.0 - c2;
        let val = 1.0 - (c1 * (r1 * t_sec).exp() + c2 * (r2 * t_sec).exp());
        val.clamp(0.0, 1.0)
    }
}

fn smoothstep(t: f32) -> f32 {
    let t = t.clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

fn ease_in_cubic(t: f32) -> f32 {
    let t = t.clamp(0.0, 1.0);
    t * t * t
}

fn exit_opacity(elapsed_ms: u32, span_ms: u32, exit_ms: u32) -> f32 {
    if exit_ms == 0 || span_ms == 0 {
        return 1.0;
    }
    let remaining = span_ms.saturating_sub(elapsed_ms);
    if remaining >= exit_ms {
        1.0
    } else {
        1.0 - ease_in_cubic(1.0 - (remaining as f32 / exit_ms as f32).clamp(0.0, 1.0))
    }
}

fn entrance_exit_opacity(elapsed_ms: u32, span_ms: u32, enter_ms: u32, exit_ms: u32) -> f32 {
    let enter = if enter_ms == 0 {
        1.0
    } else {
        smoothstep((elapsed_ms as f32 / enter_ms as f32).clamp(0.0, 1.0))
    };
    enter.min(exit_opacity(elapsed_ms, span_ms, exit_ms))
}

fn envelope(elapsed_ms: u32, span_ms: u32, fade_ms: u32) -> f32 {
    if fade_ms == 0 || span_ms == 0 {
        return 1.0;
    }
    let fade_in = (elapsed_ms as f32 / fade_ms as f32).clamp(0.0, 1.0);
    let remaining = span_ms.saturating_sub(elapsed_ms);
    let fade_out = (remaining as f32 / fade_ms as f32).clamp(0.0, 1.0);
    smoothstep(fade_in.min(fade_out))
}

fn prepare_shapes(
    specs: &[ShapeSpec],
    hero_color: [u8; 4],
    canvas_w: u32,
    canvas_h: u32,
    scene_idx: usize,
) -> Result<Vec<PreparedShape>, BoxError> {
    let mut out = Vec::with_capacity(specs.len());
    for (i, spec) in specs.iter().enumerate() {
        let color = match spec.color.as_deref() {
            Some(c) => parse_color(c)?,
            None => hero_color,
        };
        let stroke_color = spec
            .stroke_color
            .as_deref()
            .map(parse_color)
            .transpose()?;
        let sprite = rasterize_shape_sprite(spec, color, stroke_color, canvas_w, canvas_h)?;
        let glow = spec.glow.then(|| {
            let d = sprite
                .width()
                .max(sprite.height())
                .saturating_add(72)
                .clamp(64, 340);
            make_glow_orb(d, color, 82)
        });

        let to_x_px = spec.x * canvas_w as f32;
        let to_y_px = spec.y * canvas_h as f32;
        let from_x_px = spec.from_x.unwrap_or(spec.x) * canvas_w as f32;
        let from_y_px = spec.from_y.unwrap_or(spec.y) * canvas_h as f32;
        let to_scale = spec.to_scale.unwrap_or(1.0);
        let default_from_scale = if spec.from_x.is_some() || spec.from_y.is_some() {
            0.92 * to_scale
        } else {
            0.68 * to_scale
        };
        let from_scale = spec.from_scale.unwrap_or(default_from_scale);
        let to_rotation_rad = spec.rotation.to_radians();
        let from_rotation_rad = spec.from_rotation.unwrap_or(spec.rotation).to_radians();

        out.push(PreparedShape {
            kind: spec.kind,
            layer: spec.layer,
            sprite,
            glow,
            from_x_px,
            to_x_px,
            from_y_px,
            to_y_px,
            from_scale,
            to_scale,
            from_rotation_rad,
            to_rotation_rad,
            base_opacity: spec.opacity.unwrap_or(1.0),
            delay_ms: spec.delay_ms,
            loop_motion: spec.loop_motion,
            phase: (scene_idx as f32) * 1.1 + (i as f32) * 0.85,
        });
    }
    Ok(out)
}

fn skia_paint(color: [u8; 4]) -> Paint<'static> {
    let mut paint = Paint::default();
    paint.set_color(SkiaColor::from_rgba8(
        color[0], color[1], color[2], color[3],
    ));
    paint.anti_alias = true;
    paint
}

fn pixmap_to_straight_rgba(pixmap: &Pixmap) -> RgbaImage {
    let w = pixmap.width();
    let h = pixmap.height();
    let mut out = vec![0u8; (w as usize) * (h as usize) * 4];
    for (src, dst) in pixmap
        .data()
        .as_chunks::<4>()
        .0
        .iter()
        .zip(out.as_chunks_mut::<4>().0.iter_mut())
    {
        let a = src[3];
        if a == 0 {
            *dst = [0, 0, 0, 0];
        } else if a == 255 {
            *dst = *src;
        } else {
            let a16 = u16::from(a);
            dst[0] = ((u16::from(src[0]) * 255) / a16).min(255) as u8;
            dst[1] = ((u16::from(src[1]) * 255) / a16).min(255) as u8;
            dst[2] = ((u16::from(src[2]) * 255) / a16).min(255) as u8;
            dst[3] = a;
        }
    }
    RgbaImage::from_raw(w, h, out).expect("pixmap dimensions always match output buffer")
}

fn build_rounded_rect_path(
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    r: f32,
) -> Option<resvg::tiny_skia::Path> {
    let r = r.clamp(0.0, (w * 0.5).min(h * 0.5));
    let k = r * 0.552_284_8;
    let mut pb = PathBuilder::new();
    pb.move_to(x + r, y);
    pb.line_to(x + w - r, y);
    if r > 0.0 {
        pb.cubic_to(x + w - r + k, y, x + w, y + r - k, x + w, y + r);
    }
    pb.line_to(x + w, y + h - r);
    if r > 0.0 {
        pb.cubic_to(x + w, y + h - r + k, x + w - r + k, y + h, x + w - r, y + h);
    }
    pb.line_to(x + r, y + h);
    if r > 0.0 {
        pb.cubic_to(x + r - k, y + h, x, y + h - r + k, x, y + h - r);
    }
    pb.line_to(x, y + r);
    if r > 0.0 {
        pb.cubic_to(x, y + r - k, x + r - k, y, x + r, y);
    }
    pb.close();
    pb.finish()
}

fn rasterize_shape_sprite(
    spec: &ShapeSpec,
    color: [u8; 4],
    stroke_color: Option<[u8; 4]>,
    canvas_w: u32,
    canvas_h: u32,
) -> Result<RgbaImage, BoxError> {
    let min_dim = canvas_w.min(canvas_h) as f32;
    let cw = canvas_w as f32;
    let ch = canvas_h as f32;

    if spec.kind == ShapeKind::Svg {
        let markup = spec
            .svg
            .as_deref()
            .ok_or("SVG shape requires non-empty 'svg' markup.")?;
        let opts = usvg::Options {
            resources_dir: None,
            ..usvg::Options::default()
        };
        let tree = usvg::Tree::from_str(markup, &opts)
            .map_err(|err| format!("Could not parse inline SVG: {err}"))?;
        let tree_size = tree.size();
        let src_w = tree_size.width();
        let src_h = tree_size.height();
        if !src_w.is_finite() || !src_h.is_finite() || src_w <= 0.0 || src_h <= 0.0 {
            return Err("Inline SVG must have positive finite dimensions or viewBox.".into());
        }
        let max_w = (spec.width.unwrap_or(0.20) * cw).clamp(16.0, cw);
        let max_h = (spec.height.unwrap_or(0.28) * ch).clamp(16.0, ch);
        let scale = (max_w / src_w).min(max_h / src_h);
        let out_w = ((src_w * scale).ceil() as u32).clamp(16, canvas_w);
        let out_h = ((src_h * scale).ceil() as u32).clamp(16, canvas_h);
        let mut pixmap =
            Pixmap::new(out_w, out_h).ok_or("Could not allocate pixmap for inline SVG.")?;
        let offset_x = ((out_w as f32) - src_w * scale) * 0.5;
        let offset_y = ((out_h as f32) - src_h * scale) * 0.5;
        let transform = Transform::from_translate(offset_x, offset_y).pre_scale(scale, scale);
        resvg::render(&tree, transform, &mut pixmap.as_mut());
        return Ok(pixmap_to_straight_rgba(&pixmap));
    }

    let stroke_w = spec.stroke_width.unwrap_or(match spec.kind {
        ShapeKind::Ring => (min_dim * 0.008).clamp(2.5, 6.0),
        ShapeKind::Line | ShapeKind::Arrow => (min_dim * 0.009).clamp(3.0, 7.0),
        _ => 2.0,
    });
    let pad = (stroke_w + 4.0).ceil();

    let (pw, ph): (u32, u32) = match spec.kind {
        ShapeKind::Circle | ShapeKind::Ring | ShapeKind::Spark => {
            let d = spec
                .width
                .map(|w| w * cw)
                .or_else(|| spec.height.map(|h| h * ch))
                .unwrap_or(min_dim * 0.18)
                .clamp(16.0, cw.max(ch));
            let side = (d + pad * 2.0).ceil() as u32;
            (side.clamp(16, canvas_w), side.clamp(16, canvas_h))
        }
        ShapeKind::Line | ShapeKind::Arrow => {
            let w = (spec.width.unwrap_or(0.22) * cw).clamp(24.0, cw);
            let h = spec
                .height
                .map(|h| h * ch)
                .unwrap_or((stroke_w * 5.2).max(28.0))
                .clamp(16.0, ch);
            (
                (w + pad * 2.0).ceil().clamp(24.0, cw) as u32,
                (h + pad * 2.0).ceil().clamp(16.0, ch) as u32,
            )
        }
        ShapeKind::Bar => {
            let w = (spec.width.unwrap_or(0.075) * cw).clamp(14.0, cw);
            let h = (spec.height.unwrap_or(0.28) * ch).clamp(20.0, ch);
            (w.ceil() as u32, h.ceil() as u32)
        }
        ShapeKind::Rect | ShapeKind::RoundedRect => {
            let w = (spec.width.unwrap_or(0.24) * cw).clamp(16.0, cw);
            let h = (spec.height.unwrap_or(0.16) * ch).clamp(16.0, ch);
            (
                (w + pad * 2.0).ceil().clamp(16.0, cw) as u32,
                (h + pad * 2.0).ceil().clamp(16.0, ch) as u32,
            )
        }
        ShapeKind::Svg => unreachable!("handled above"),
    };

    let mut pixmap = Pixmap::new(pw, ph).ok_or("Could not allocate pixmap for vector shape.")?;
    let fill_paint = skia_paint(color);
    let outline_paint = stroke_color.map(skia_paint);
    let mut stroke = Stroke {
        width: stroke_w,
        line_cap: LineCap::Round,
        line_join: LineJoin::Round,
        ..Stroke::default()
    };

    match spec.kind {
        ShapeKind::Circle => {
            let cx = (pw as f32) * 0.5;
            let cy = (ph as f32) * 0.5;
            let r = (cx.min(cy) - pad).max(4.0);
            if let Some(path) = PathBuilder::from_circle(cx, cy, r) {
                pixmap.fill_path(&path, &fill_paint, FillRule::Winding, Transform::identity(), None);
                if let Some(sp) = &outline_paint {
                    pixmap.stroke_path(&path, sp, &stroke, Transform::identity(), None);
                }
            }
        }
        ShapeKind::Ring => {
            let cx = (pw as f32) * 0.5;
            let cy = (ph as f32) * 0.5;
            let r = (cx.min(cy) - pad).max(4.0);
            let ring_paint = outline_paint.unwrap_or(fill_paint);
            if let Some(path) = PathBuilder::from_circle(cx, cy, r) {
                pixmap.stroke_path(&path, &ring_paint, &stroke, Transform::identity(), None);
            }
        }
        ShapeKind::Rect | ShapeKind::RoundedRect => {
            let rx = pad;
            let ry = pad;
            let rw = ((pw as f32) - pad * 2.0).max(4.0);
            let rh = ((ph as f32) - pad * 2.0).max(4.0);
            let radius = if spec.kind == ShapeKind::RoundedRect {
                (rw.min(rh) * 0.22).clamp(6.0, 28.0)
            } else {
                0.0
            };
            if let Some(path) = build_rounded_rect_path(rx, ry, rw, rh, radius) {
                pixmap.fill_path(&path, &fill_paint, FillRule::Winding, Transform::identity(), None);
                if let Some(sp) = &outline_paint {
                    pixmap.stroke_path(&path, sp, &stroke, Transform::identity(), None);
                }
            }
        }
        ShapeKind::Bar => {
            let rw = pw as f32;
            let rh = ph as f32;
            let radius = (rw * 0.28).clamp(4.0, 18.0);
            if let Some(path) = build_rounded_rect_path(0.0, 0.0, rw, rh, radius) {
                pixmap.fill_path(&path, &fill_paint, FillRule::Winding, Transform::identity(), None);
                if let Some(sp) = &outline_paint {
                    pixmap.stroke_path(&path, sp, &stroke, Transform::identity(), None);
                }
            }
        }
        ShapeKind::Line => {
            let cy = (ph as f32) * 0.5;
            let mut pb = PathBuilder::new();
            pb.move_to(pad, cy);
            pb.line_to((pw as f32) - pad, cy);
            if let Some(path) = pb.finish() {
                let line_paint = outline_paint.unwrap_or(fill_paint);
                pixmap.stroke_path(&path, &line_paint, &stroke, Transform::identity(), None);
            }
        }
        ShapeKind::Arrow => {
            let cy = (ph as f32) * 0.5;
            let head_len = ((ph as f32) * 0.42).clamp(10.0, (pw as f32) * 0.35);
            let head_half = ((ph as f32) * 0.34).clamp(7.0, (ph as f32) * 0.44);
            let tip_x = (pw as f32) - pad;
            let shaft_end = (tip_x - head_len * 0.65).max(pad + 2.0);
            let arrow_paint = outline_paint.unwrap_or(fill_paint);

            let mut shaft = PathBuilder::new();
            shaft.move_to(pad, cy);
            shaft.line_to(shaft_end, cy);
            if let Some(path) = shaft.finish() {
                pixmap.stroke_path(&path, &arrow_paint, &stroke, Transform::identity(), None);
            }

            let mut head = PathBuilder::new();
            head.move_to(tip_x, cy);
            head.line_to(tip_x - head_len, cy - head_half);
            head.line_to(tip_x - head_len, cy + head_half);
            head.close();
            if let Some(path) = head.finish() {
                pixmap.fill_path(&path, &arrow_paint, FillRule::Winding, Transform::identity(), None);
            }
        }
        ShapeKind::Spark => {
            // 12-ray radial spark mark (inspired by Remotion motion-patterns §10).
            let cx = (pw as f32) * 0.5;
            let cy = (ph as f32) * 0.5;
            let outer_r = (cx.min(cy) - pad).max(8.0);
            let inner_r = outer_r * 0.24;
            stroke.width = (outer_r * 0.16).clamp(2.5, 10.0);
            let rays = 12usize;
            for i in 0..rays {
                let angle = (i as f32) * std::f32::consts::TAU / (rays as f32);
                let (sin_a, cos_a) = angle.sin_cos();
                let mut pb = PathBuilder::new();
                pb.move_to(cx + cos_a * inner_r, cy + sin_a * inner_r);
                pb.line_to(cx + cos_a * outer_r, cy + sin_a * outer_r);
                if let Some(path) = pb.finish() {
                    pixmap.stroke_path(&path, &fill_paint, &stroke, Transform::identity(), None);
                }
            }
        }
        ShapeKind::Svg => unreachable!("handled above"),
    }

    Ok(pixmap_to_straight_rgba(&pixmap))
}

#[allow(clippy::too_many_arguments)]
fn render_shapes(
    shapes: &[PreparedShape],
    target_layer: ShapeLayer,
    local_ms: u32,
    global_time_ms: u32,
    duration_ms: u32,
    exit_ms: u32,
    width: u32,
    height: u32,
    dst: &mut [u8],
) {
    let t_global = global_time_ms as f32 / 1000.0;
    for shape in shapes {
        if shape.layer != target_layer || local_ms < shape.delay_ms {
            continue;
        }
        let elapsed = local_ms - shape.delay_ms;
        let span = duration_ms.saturating_sub(shape.delay_ms).max(1);
        let exit_alpha = exit_opacity(elapsed, span, exit_ms);
        if exit_alpha <= 0.004 {
            continue;
        }
        let t_sec = elapsed as f32 / 1000.0;
        let preset = match shape.kind {
            ShapeKind::Bar | ShapeKind::Line => SpringPreset::Smooth,
            ShapeKind::Spark | ShapeKind::Svg => SpringPreset::Bouncy,
            _ => SpringPreset::Snappy,
        };
        let p = spring_eval(t_sec, preset);
        let alpha = p.clamp(0.0, 1.0) * exit_alpha * shape.base_opacity;
        if alpha <= 0.004 {
            continue;
        }

        let mut cx = shape.from_x_px + (shape.to_x_px - shape.from_x_px) * p;
        let mut cy = shape.from_y_px + (shape.to_y_px - shape.from_y_px) * p;
        let mut scale = shape.from_scale + (shape.to_scale - shape.from_scale) * p;
        let mut rot = shape.from_rotation_rad + (shape.to_rotation_rad - shape.from_rotation_rad) * p;

        let lp = t_global + shape.phase;
        match shape.loop_motion {
            ShapeLoop::None => {}
            ShapeLoop::Float => {
                cy += (lp * 2.2).sin() * ((height as f32) * 0.015);
            }
            ShapeLoop::Pulse => {
                scale *= 1.0 + 0.065 * (lp * 3.0).sin();
            }
            ShapeLoop::Spin => {
                rot += t_sec * 0.95;
            }
            ShapeLoop::Orbit => {
                cx += (lp * 1.4).cos() * ((width as f32) * 0.024);
                cy += (lp * 1.4).sin() * ((height as f32) * 0.024);
            }
        }

        if let Some(glow) = &shape.glow {
            let gx = (cx - (glow.width() as f32) * 0.5).round() as i32;
            let gy = (cy - (glow.height() as f32) * 0.5).round() as i32;
            blit_image_at(dst, width, height, glow, gx, gy, alpha * 0.85);
        }

        if shape.kind == ShapeKind::Bar && rot.abs() < 0.002 {
            // Grow vertical bars cleanly upward from their bottom baseline.
            let full_w = shape.sprite.width();
            let full_h = shape.sprite.height();
            let cur_h = (((full_h as f32) * p.clamp(0.02, 1.08)).round() as u32).clamp(2, full_h);
            let bottom_y = (cy + (full_h as f32) * 0.5).round() as i32;
            let dst_x = (cx - (full_w as f32) * 0.5).round() as i32;
            let dst_y = bottom_y - cur_h as i32;
            blit_subrect_offset(
                dst,
                width,
                height,
                &shape.sprite,
                0,
                0,
                full_w,
                cur_h,
                dst_x,
                dst_y,
                alpha,
            );
        } else if rot.abs() < 0.002 {
            let base_x = (cx - (shape.sprite.width() as f32) * 0.5).round() as i32;
            let base_y = (cy - (shape.sprite.height() as f32) * 0.5).round() as i32;
            blit_image_scaled(dst, width, height, &shape.sprite, base_x, base_y, 0, 0, scale, alpha);
        } else {
            blit_image_transformed(dst, width, height, &shape.sprite, cx, cy, scale, rot, alpha);
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn blit_image_transformed(
    dst: &mut [u8],
    dst_w: u32,
    dst_h: u32,
    img: &RgbaImage,
    center_x: f32,
    center_y: f32,
    scale_factor: f32,
    rotation_rad: f32,
    opacity: f32,
) {
    let alpha_scale = opacity.clamp(0.0, 1.0);
    if alpha_scale <= 0.002 || scale_factor <= 0.05 {
        return;
    }
    let sw = img.width() as i32;
    let sh = img.height() as i32;
    if sw <= 0 || sh <= 0 {
        return;
    }

    let (sin_r, cos_r) = rotation_rad.sin_cos();
    let half_w = (sw as f32) * 0.5 * scale_factor;
    let half_h = (sh as f32) * 0.5 * scale_factor;
    let bound_x = (half_w * cos_r.abs() + half_h * sin_r.abs()).ceil() as i32 + 1;
    let bound_y = (half_w * sin_r.abs() + half_h * cos_r.abs()).ceil() as i32 + 1;

    let dw = dst_w as i32;
    let dh = dst_h as i32;
    let x0 = (center_x.floor() as i32 - bound_x).max(0);
    let y0 = (center_y.floor() as i32 - bound_y).max(0);
    let x1 = (center_x.ceil() as i32 + bound_x).min(dw);
    let y1 = (center_y.ceil() as i32 + bound_y).min(dh);
    if x0 >= x1 || y0 >= y1 {
        return;
    }

    let inv_scale = 1.0 / scale_factor;
    let src_cx = (sw as f32) * 0.5 - 0.5;
    let src_cy = (sh as f32) * 0.5 - 0.5;
    let src_raw = img.as_raw();
    let src_stride = sw as usize * 4;
    let dst_stride = dw as usize * 4;
    let max_sx = sw - 1;
    let max_sy = sh - 1;

    for py in y0..y1 {
        let dy = (py as f32) + 0.5 - center_y;
        let dst_row = &mut dst[py as usize * dst_stride..];
        for px in x0..x1 {
            let dx = (px as f32) + 0.5 - center_x;
            let fx = (dx * cos_r + dy * sin_r) * inv_scale + src_cx;
            let fy = (-dx * sin_r + dy * cos_r) * inv_scale + src_cy;
            if fx < -0.5 || fy < -0.5 || fx > (sw as f32) - 0.5 || fy > (sh as f32) - 0.5 {
                continue;
            }
            let sx0 = (fx.floor() as i32).clamp(0, max_sx);
            let sy0 = (fy.floor() as i32).clamp(0, max_sy);
            let sx1 = (sx0 + 1).min(max_sx);
            let sy1 = (sy0 + 1).min(max_sy);
            let tx = (fx - sx0 as f32).clamp(0.0, 1.0);
            let ty = (fy - sy0 as f32).clamp(0.0, 1.0);

            let row0 = &src_raw[sy0 as usize * src_stride..];
            let row1 = &src_raw[sy1 as usize * src_stride..];
            let i00 = sx0 as usize * 4;
            let i10 = sx1 as usize * 4;
            let w00 = (1.0 - tx) * (1.0 - ty);
            let w10 = tx * (1.0 - ty);
            let w01 = (1.0 - tx) * ty;
            let w11 = tx * ty;

            let a00 = f32::from(row0[i00 + 3]) * w00;
            let a10 = f32::from(row0[i10 + 3]) * w10;
            let a01 = f32::from(row1[i00 + 3]) * w01;
            let a11 = f32::from(row1[i10 + 3]) * w11;
            let a_sum = a00 + a10 + a01 + a11;
            if a_sum <= 0.5 {
                continue;
            }
            let sa = (a_sum * alpha_scale).round().clamp(0.0, 255.0) as u16;
            if sa == 0 {
                continue;
            }
            let inv_a = 1.0 / a_sum;
            let sr = ((f32::from(row0[i00]) * a00
                + f32::from(row0[i10]) * a10
                + f32::from(row1[i00]) * a01
                + f32::from(row1[i10]) * a11)
                * inv_a)
                .clamp(0.0, 255.0) as u16;
            let sg = ((f32::from(row0[i00 + 1]) * a00
                + f32::from(row0[i10 + 1]) * a10
                + f32::from(row1[i00 + 1]) * a01
                + f32::from(row1[i10 + 1]) * a11)
                * inv_a)
                .clamp(0.0, 255.0) as u16;
            let sb = ((f32::from(row0[i00 + 2]) * a00
                + f32::from(row0[i10 + 2]) * a10
                + f32::from(row1[i00 + 2]) * a01
                + f32::from(row1[i10 + 2]) * a11)
                * inv_a)
                .clamp(0.0, 255.0) as u16;

            let d = px as usize * 4;
            let inv = 255 - sa;
            dst_row[d] = ((sr * sa + u16::from(dst_row[d]) * inv) / 255) as u8;
            dst_row[d + 1] = ((sg * sa + u16::from(dst_row[d + 1]) * inv) / 255) as u8;
            dst_row[d + 2] = ((sb * sa + u16::from(dst_row[d + 2]) * inv) / 255) as u8;
            dst_row[d + 3] = 255;
        }
    }
}
