use std::{
    collections::HashMap,
    fs::{self, File},
    io::{BufReader, BufWriter, Read, Write},
    path::Path,
    process::{Child, Command, Stdio},
    thread,
    time::{Duration, Instant},
};

use cosmic_text::{
    Align, Attrs, Buffer, Color, Family, FontSystem, Metrics, Shaping, SwashCache, Weight,
};
use image::{
    AnimationDecoder, DynamicImage, ImageFormat, Rgba, RgbaImage, codecs::gif::GifDecoder, imageops,
};
use tokio_util::sync::CancellationToken;

use super::{
    BoxError, CameraMotion, ImageFit, MAX_OUTPUT_BYTES, MotionClip, MotionSpec, PendingMotion,
    Scene, Store, TextOverlay, TextPosition, Transition, ValidatedSpec, VideoFormat, parse_color,
};
use crate::artifacts::{ImageFile, ImageStore};

const RENDER_TIMEOUT: Duration = Duration::from_secs(120);
const PROBE_TIMEOUT: Duration = Duration::from_secs(15);
const PREVIEW_MAX_WIDTH: u32 = 480;
const PREVIEW_MAX_FPS: u32 = 12;

struct PreparedScene {
    start_ms: u32,
    end_ms: u32,
    duration_ms: u32,
    transition: Transition,
    transition_ms: u32,
    motion: CameraMotion,
    base_frame: Vec<u8>,
    overscan: Option<RgbaImage>,
    text_layer: Option<RasterLayer>,
}

struct PreparedOverlay {
    start_ms: u32,
    end_ms: u32,
    fade_ms: u32,
    layer: RasterLayer,
}

struct RasterLayer {
    x: i32,
    y: i32,
    image: RgbaImage,
}

pub(super) struct RenderContext<'a> {
    pub store: &'a Store,
    pub image_store: &'a ImageStore,
    pub images: &'a [ImageFile],
    pub spec: ValidatedSpec,
    pub ffmpeg_bin: &'a str,
    pub ffprobe_bin: &'a str,
    pub mp4_encoder: &'a str,
    pub cancel: &'a CancellationToken,
    pub on_progress: &'a (dyn Fn(&'static str) + Send + Sync),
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
        &ctx.spec.spec,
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
    let mut child = spawn_encoder(
        ctx.ffmpeg_bin,
        ctx.mp4_encoder,
        width,
        height,
        fps,
        ctx.spec.spec.format,
        &staged_video,
    )?;
    let stderr_handle = spawn_stderr_collector(&mut child);
    let mut stdin = BufWriter::with_capacity(
        (width as usize * height as usize * 4).min(4 * 1024 * 1024),
        child
            .stdin
            .take()
            .ok_or("Could not open FFmpeg stdin pipe.")?,
    );

    let frame_bytes = width as usize * height as usize * 4;
    let mut current_frame = vec![0u8; frame_bytes];
    let mut outgoing_frame = vec![0u8; frame_bytes];
    let mut incoming_frame = vec![0u8; frame_bytes];
    let poster_frame_index = (total_frames / 5).min(total_frames.saturating_sub(1));
    let mut poster_saved = false;

    for frame_idx in 0..total_frames {
        if let Err(err) = check_cancelled(ctx.cancel, deadline) {
            drop(stdin);
            kill_child(&mut child);
            let _ = stderr_handle.join();
            return Err(err);
        }

        let time_ms = ((u64::from(frame_idx) * 1000) / u64::from(fps)) as u32;
        compose_frame(
            time_ms,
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

        if let Err(err) = stdin.write_all(&current_frame) {
            drop(stdin);
            kill_child(&mut child);
            let stderr = stderr_handle.join().unwrap_or_default();
            return Err(format!("FFmpeg stopped accepting frames: {err}. {stderr}").into());
        }
    }

    if let Err(err) = stdin.flush() {
        drop(stdin);
        kill_child(&mut child);
        let _ = stderr_handle.join();
        return Err(format!("Could not flush frames to FFmpeg: {err}").into());
    }
    drop(stdin);

    let status = wait_child_cancellable(&mut child, ctx.cancel, deadline)?;
    let stderr = stderr_handle.join().unwrap_or_default();
    if !status.success() {
        let detail = stderr.trim();
        let detail = if detail.is_empty() {
            format!("exit status {status}")
        } else {
            detail.to_owned()
        };
        return Err(format!("FFmpeg failed to encode clip: {detail}").into());
    }

    if !poster_saved {
        save_poster(&staged_poster, width, height, &current_frame)?;
    }

    check_cancelled(ctx.cancel, deadline)?;
    (ctx.on_progress)("Validating motion output…");
    validate_output(
        &staged_video,
        &ctx.spec,
        ctx.ffprobe_bin,
        ctx.cancel,
        deadline,
    )?;

    if let Some(preview_path) = &staged_preview {
        check_cancelled(ctx.cancel, deadline)?;
        (ctx.on_progress)("Generating motion preview…");
        generate_preview_gif(
            ctx.ffmpeg_bin,
            &staged_video,
            preview_path,
            width,
            fps,
            ctx.cancel,
            deadline,
        )?;
    }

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

fn kill_child(child: &mut Child) {
    let _ = child.kill();
    let _ = child.wait();
}

fn wait_child_cancellable(
    child: &mut Child,
    cancel: &CancellationToken,
    deadline: Instant,
) -> Result<std::process::ExitStatus, BoxError> {
    loop {
        if let Some(status) = child.try_wait()? {
            return Ok(status);
        }
        if let Err(err) = check_cancelled(cancel, deadline) {
            kill_child(child);
            return Err(err);
        }
        thread::sleep(Duration::from_millis(20));
    }
}

fn spawn_stderr_collector(child: &mut Child) -> thread::JoinHandle<String> {
    let stderr = child.stderr.take();
    thread::spawn(move || {
        let mut out = Vec::new();
        if let Some(pipe) = stderr {
            let _ = pipe.take(8192).read_to_end(&mut out);
        }
        String::from_utf8_lossy(&out).into_owned()
    })
}

fn spawn_encoder(
    ffmpeg_bin: &str,
    mp4_encoder: &str,
    width: u32,
    height: u32,
    fps: u32,
    format: VideoFormat,
    output: &Path,
) -> Result<Child, BoxError> {
    let mut cmd = Command::new(ffmpeg_bin);
    cmd.args([
        "-hide_banner",
        "-loglevel",
        "error",
        "-y",
        "-f",
        "rawvideo",
        "-pixel_format",
        "rgba",
        "-video_size",
        &format!("{width}x{height}"),
        "-framerate",
        &fps.to_string(),
        "-i",
        "pipe:0",
        "-an",
    ]);

    match format {
        VideoFormat::Mp4 => {
            match mp4_encoder {
                "libx264" => {
                    cmd.args(["-c:v", "libx264", "-preset", "fast", "-crf", "20"]);
                }
                "libopenh264" => {
                    cmd.args(["-c:v", "libopenh264"]);
                }
                _ => {
                    cmd.args(["-c:v", "mpeg4", "-q:v", "4"]);
                }
            }
            cmd.args([
                "-pix_fmt",
                "yuv420p",
                "-movflags",
                "+faststart",
                "-f",
                "mp4",
            ]);
        }
        VideoFormat::Gif => {
            cmd.args([
                "-vf",
                "split[s0][s1];[s0]palettegen=stats_mode=diff[p];[s1][p]paletteuse=dither=bayer",
                "-loop",
                "0",
                "-f",
                "gif",
            ]);
        }
    }

    cmd.arg(output)
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::piped());

    cmd.spawn()
        .map_err(|err| format!("Could not launch FFmpeg ({ffmpeg_bin}): {err}").into())
}

fn generate_preview_gif(
    ffmpeg_bin: &str,
    source_mp4: &Path,
    output_gif: &Path,
    width: u32,
    fps: u32,
    cancel: &CancellationToken,
    deadline: Instant,
) -> Result<(), BoxError> {
    let preview_width = (width.min(PREVIEW_MAX_WIDTH) & !1).max(64);
    let preview_fps = fps.clamp(1, PREVIEW_MAX_FPS);
    let filter = format!(
        "fps={preview_fps},scale={preview_width}:-2:flags=lanczos,split[s0][s1];[s0]palettegen[p];[s1][p]paletteuse=dither=bayer"
    );
    let mut child = Command::new(ffmpeg_bin)
        .args(["-hide_banner", "-loglevel", "error", "-y", "-i"])
        .arg(source_mp4)
        .args(["-vf", &filter, "-loop", "0", "-f", "gif"])
        .arg(output_gif)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|err| format!("Could not launch FFmpeg for preview: {err}"))?;
    let stderr_handle = spawn_stderr_collector(&mut child);
    let status = wait_child_cancellable(&mut child, cancel, deadline)?;
    let stderr = stderr_handle.join().unwrap_or_default();
    if !status.success() {
        return Err(format!("Could not generate preview GIF: {}", stderr.trim()).into());
    }
    let meta = fs::metadata(output_gif)?;
    if meta.len() == 0 {
        return Err("Generated preview GIF is empty.".into());
    }
    Ok(())
}

fn validate_output(
    path: &Path,
    spec: &ValidatedSpec,
    ffprobe_bin: &str,
    cancel: &CancellationToken,
    deadline: Instant,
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

    if let Ok(mut child) = Command::new(ffprobe_bin)
        .args([
            "-v",
            "error",
            "-select_streams",
            "v:0",
            "-show_entries",
            "stream=width,height,codec_name",
            "-show_entries",
            "format=duration",
            "-of",
            "json",
        ])
        .arg(path)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
    {
        let probe_deadline = deadline.min(Instant::now() + PROBE_TIMEOUT);
        let stdout_pipe = child.stdout.take();
        let stdout_handle = thread::spawn(move || {
            let mut out = Vec::new();
            if let Some(pipe) = stdout_pipe {
                let _ = pipe.take(32_768).read_to_end(&mut out);
            }
            out
        });
        let stderr_handle = spawn_stderr_collector(&mut child);
        let status = wait_child_cancellable(&mut child, cancel, probe_deadline)?;
        let stdout = stdout_handle.join().unwrap_or_default();
        let stderr = stderr_handle.join().unwrap_or_default();
        if !status.success() {
            return Err(format!("Output validation failed: {}", stderr.trim()).into());
        }
        let info: serde_json::Value = serde_json::from_slice(&stdout)
            .map_err(|_| "Could not parse ffprobe output metadata.")?;
        let stream = info["streams"]
            .as_array()
            .and_then(|arr| arr.first())
            .ok_or("Rendered file contains no video stream.")?;
        let probed_w = stream["width"].as_u64().unwrap_or(0) as u32;
        let probed_h = stream["height"].as_u64().unwrap_or(0) as u32;
        if probed_w != spec.spec.width || probed_h != spec.spec.height {
            return Err(format!(
                "Rendered clip resolution ({probed_w}×{probed_h}) did not match {}×{}.",
                spec.spec.width, spec.spec.height
            )
            .into());
        }
        if let Some(duration) = info["format"]["duration"]
            .as_str()
            .and_then(|s| s.parse::<f64>().ok())
        {
            let expected = f64::from(spec.total_duration_ms) / 1000.0;
            let tolerance = (2.0 / f64::from(spec.fps)).max(0.25);
            if (duration - expected).abs() > tolerance {
                return Err(format!(
                    "Rendered clip duration ({duration:.2}s) did not match expected {expected:.2}s."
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

    for (idx, scene) in validated.spec.scenes.iter().enumerate() {
        check_cancelled(cancel, deadline)?;
        let bg = scene
            .background
            .as_deref()
            .map(parse_color)
            .transpose()?
            .unwrap_or(validated.default_bg);

        let (base_image, overscan) = match scene.image.as_deref() {
            Some(asset_id) => {
                let src = &decoded_images[asset_id];
                let base = fit_image(src, width, height, scene.fit, bg);
                let overscan = (scene.motion != CameraMotion::None).then(|| {
                    let ow = ((u64::from(width) * 110) / 100) as u32;
                    let oh = ((u64::from(height) * 110) / 100) as u32;
                    fit_image(src, ow.max(width + 2), oh.max(height + 2), scene.fit, bg)
                });
                (base, overscan)
            }
            None => (RgbaImage::from_pixel(width, height, Rgba(bg)), None),
        };

        let text_layer = render_scene_text(scene, width, height, font_system, swash_cache)?;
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
                .unwrap_or(400)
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
            base_frame: base_image.into_raw(),
            overscan,
            text_layer,
        });
    }

    Ok(prepared)
}

fn prepare_overlays(
    spec: &MotionSpec,
    font_system: &mut FontSystem,
    swash_cache: &mut SwashCache,
    cancel: &CancellationToken,
    deadline: Instant,
) -> Result<Vec<PreparedOverlay>, BoxError> {
    let mut out = Vec::with_capacity(spec.overlays.len());
    for overlay in &spec.overlays {
        check_cancelled(cancel, deadline)?;
        let layer =
            render_overlay_text(overlay, spec.width, spec.height, font_system, swash_cache)?;
        let span = overlay.end_ms.saturating_sub(overlay.start_ms);
        let fade_ms = overlay.fade_ms.unwrap_or(250).min(span / 2);
        out.push(PreparedOverlay {
            start_ms: overlay.start_ms,
            end_ms: overlay.end_ms,
            fade_ms,
            layer,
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

fn render_scene_text(
    scene: &Scene,
    canvas_w: u32,
    canvas_h: u32,
    font_system: &mut FontSystem,
    swash_cache: &mut SwashCache,
) -> Result<Option<RasterLayer>, BoxError> {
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
    if title.is_none() && subtitle.is_none() {
        return Ok(None);
    }

    let color = scene
        .text_color
        .as_deref()
        .map(parse_color)
        .transpose()?
        .unwrap_or([255, 255, 255, 255]);
    let position = scene.text_position.unwrap_or(if scene.image.is_some() {
        TextPosition::Bottom
    } else {
        TextPosition::Center
    });
    let has_backdrop = scene.image.is_some();
    let title_size = ((canvas_h as f32) * 0.068).clamp(16.0, 76.0);
    let subtitle_size = ((canvas_h as f32) * 0.036).clamp(12.0, 42.0);

    let layer = rasterize_text_block(
        title,
        subtitle,
        title_size,
        subtitle_size,
        color,
        position,
        has_backdrop,
        canvas_w,
        canvas_h,
        font_system,
        swash_cache,
    );
    Ok(Some(layer))
}

fn render_overlay_text(
    overlay: &TextOverlay,
    canvas_w: u32,
    canvas_h: u32,
    font_system: &mut FontSystem,
    swash_cache: &mut SwashCache,
) -> Result<RasterLayer, BoxError> {
    let color = overlay
        .color
        .as_deref()
        .map(parse_color)
        .transpose()?
        .unwrap_or([255, 255, 255, 255]);
    let font_size = overlay
        .font_size
        .map(|s| s as f32)
        .unwrap_or_else(|| ((canvas_h as f32) * 0.056).clamp(14.0, 72.0));
    Ok(rasterize_text_block(
        Some(overlay.text.trim()),
        None,
        font_size,
        font_size * 0.65,
        color,
        overlay.position,
        true,
        canvas_w,
        canvas_h,
        font_system,
        swash_cache,
    ))
}

#[allow(clippy::too_many_arguments)]
fn rasterize_text_block(
    title: Option<&str>,
    subtitle: Option<&str>,
    title_size: f32,
    subtitle_size: f32,
    color: [u8; 4],
    position: TextPosition,
    backdrop: bool,
    canvas_w: u32,
    canvas_h: u32,
    font_system: &mut FontSystem,
    swash_cache: &mut SwashCache,
) -> RasterLayer {
    let max_text_w = ((canvas_w as f32) * 0.82).max(48.0);
    let pad_x = ((canvas_w as f32) * 0.035).clamp(10.0, 36.0) as u32;
    let pad_y = ((canvas_h as f32) * 0.025).clamp(8.0, 26.0) as u32;
    let gap = if title.is_some() && subtitle.is_some() {
        (subtitle_size * 0.45).round() as u32
    } else {
        0
    };

    let mut title_buf =
        title.map(|text| layout_buffer(font_system, text, title_size, Weight::BOLD, max_text_w));
    let mut subtitle_buf = subtitle
        .map(|text| layout_buffer(font_system, text, subtitle_size, Weight::NORMAL, max_text_w));

    let (tw, th) = title_buf.as_ref().map_or((0, 0), measure_buffer);
    let (sw, sh) = subtitle_buf.as_ref().map_or((0, 0), measure_buffer);

    let content_w = tw.max(sw).max(1);
    let content_h = th + gap + sh;
    let box_w = (content_w + pad_x * 2).min(canvas_w);
    let box_h = (content_h + pad_y * 2).min(canvas_h);

    let mut img = RgbaImage::from_pixel(box_w, box_h, Rgba([0, 0, 0, 0]));
    if backdrop {
        fill_rounded_rect(&mut img, [16, 18, 28, 172], (pad_y / 2).clamp(4, 16));
    }

    let cosmic_color = Color::rgba(color[0], color[1], color[2], color[3]);
    let sub_color = Color::rgba(
        color[0],
        color[1],
        color[2],
        (u16::from(color[3]) * 220 / 255) as u8,
    );

    let draw_buf = |buf: &mut Buffer,
                    offset_x: i32,
                    offset_y: i32,
                    col: Color,
                    target: &mut RgbaImage,
                    fs: &mut FontSystem,
                    cache: &mut SwashCache| {
        let bw = target.width() as i32;
        let bh = target.height() as i32;
        buf.draw(fs, cache, col, |gx, gy, gw, gh, pixel| {
            let alpha = pixel.a();
            if alpha == 0 {
                return;
            }
            let x0 = (gx + offset_x).max(0);
            let y0 = (gy + offset_y).max(0);
            let x1 = (gx + offset_x + gw as i32).min(bw);
            let y1 = (gy + offset_y + gh as i32).min(bh);
            for py in y0..y1 {
                for px in x0..x1 {
                    let dst = target.get_pixel_mut(px as u32, py as u32);
                    blend_pixel(&mut dst.0, [pixel.r(), pixel.g(), pixel.b(), alpha]);
                }
            }
        });
    };

    if let Some(buf) = title_buf.as_mut() {
        let ox = ((box_w as i32 - max_text_w.round() as i32) / 2)
            .max(pad_x as i32 - (max_text_w.round() as i32 - content_w as i32) / 2);
        draw_buf(
            buf,
            ox,
            pad_y as i32,
            cosmic_color,
            &mut img,
            font_system,
            swash_cache,
        );
    }
    if let Some(buf) = subtitle_buf.as_mut() {
        let ox = ((box_w as i32 - max_text_w.round() as i32) / 2)
            .max(pad_x as i32 - (max_text_w.round() as i32 - content_w as i32) / 2);
        draw_buf(
            buf,
            ox,
            (pad_y + th + gap) as i32,
            sub_color,
            &mut img,
            font_system,
            swash_cache,
        );
    }

    let margin_y = ((canvas_h as f32) * 0.08).round() as i32;
    let x = ((canvas_w as i32) - (box_w as i32)) / 2;
    let y = match position {
        TextPosition::Top => margin_y,
        TextPosition::Center => ((canvas_h as i32) - (box_h as i32)) / 2,
        TextPosition::Bottom => (canvas_h as i32 - box_h as i32 - margin_y).max(0),
    };

    RasterLayer { x, y, image: img }
}

fn layout_buffer(
    font_system: &mut FontSystem,
    text: &str,
    size: f32,
    weight: Weight,
    max_width: f32,
) -> Buffer {
    let metrics = Metrics::new(size, (size * 1.28).ceil());
    let mut buffer = Buffer::new(font_system, metrics);
    buffer.set_size(Some(max_width), None);
    let attrs = Attrs::new().family(Family::SansSerif).weight(weight);
    buffer.set_text(text, &attrs, Shaping::Advanced, Some(Align::Center));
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

#[allow(clippy::too_many_arguments)]
fn compose_frame(
    time_ms: u32,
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
            render_scene_into(prev, prev.duration_ms, width, height, outgoing_buf);
        } else {
            fill_solid(outgoing_buf, *default_bg);
        }
        render_scene_into(scene, local_ms, width, height, incoming_buf);

        match scene.transition {
            Transition::None => output.copy_from_slice(incoming_buf),
            Transition::Fade => blend_frames(outgoing_buf, incoming_buf, t, output),
            Transition::SlideLeft => {
                slide_left(outgoing_buf, incoming_buf, width, height, t, output)
            }
            Transition::SlideUp => slide_up(outgoing_buf, incoming_buf, width, height, t, output),
        }
    } else {
        render_scene_into(scene, local_ms, width, height, output);
    }

    for overlay in overlays {
        if time_ms < overlay.start_ms || time_ms >= overlay.end_ms {
            continue;
        }
        let opacity = envelope(
            time_ms.saturating_sub(overlay.start_ms),
            overlay.end_ms.saturating_sub(overlay.start_ms),
            overlay.fade_ms,
        );
        blit_layer(output, width, height, &overlay.layer, opacity);
    }
}

fn render_scene_into(
    scene: &PreparedScene,
    local_ms: u32,
    width: u32,
    height: u32,
    dst: &mut [u8],
) {
    let progress = if scene.duration_ms == 0 {
        0.0
    } else {
        (local_ms as f32 / scene.duration_ms as f32).clamp(0.0, 1.0)
    };

    match (scene.motion, &scene.overscan) {
        (CameraMotion::ZoomIn, Some(src)) => {
            sample_zoom(src, width, height, 1.0 + 0.08 * progress, dst);
        }
        (CameraMotion::ZoomOut, Some(src)) => {
            sample_zoom(src, width, height, 1.08 - 0.08 * progress, dst);
        }
        _ => {
            dst.copy_from_slice(&scene.base_frame);
        }
    }

    if let Some(layer) = &scene.text_layer {
        let fade_ms = 250.min(scene.duration_ms / 4);
        let opacity = envelope(local_ms, scene.duration_ms, fade_ms);
        blit_layer(dst, width, height, layer, opacity);
    }
}

fn sample_zoom(src: &RgbaImage, dst_w: u32, dst_h: u32, zoom: f32, dst: &mut [u8]) {
    let sw = src.width() as f32;
    let sh = src.height() as f32;
    let crop_w = (sw / zoom).clamp(1.0, sw);
    let crop_h = (sh / zoom).clamp(1.0, sh);
    let x0 = (sw - crop_w) * 0.5;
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

fn blit_layer(dst: &mut [u8], dst_w: u32, dst_h: u32, layer: &RasterLayer, opacity: f32) {
    let scale = (opacity * 255.0).round().clamp(0.0, 255.0) as u16;
    if scale == 0 {
        return;
    }
    let lw = layer.image.width() as i32;
    let lh = layer.image.height() as i32;
    let dw = dst_w as i32;
    let dh = dst_h as i32;

    let x0 = layer.x.max(0);
    let y0 = layer.y.max(0);
    let x1 = (layer.x + lw).min(dw);
    let y1 = (layer.y + lh).min(dh);
    if x0 >= x1 || y0 >= y1 {
        return;
    }

    let src_raw = layer.image.as_raw();
    let src_stride = lw as usize * 4;
    let dst_stride = dw as usize * 4;

    for py in y0..y1 {
        let sy = (py - layer.y) as usize;
        let dst_row = &mut dst[py as usize * dst_stride..];
        let src_row = &src_raw[sy * src_stride..];
        for px in x0..x1 {
            let sx = (px - layer.x) as usize * 4;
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

fn smoothstep(t: f32) -> f32 {
    let t = t.clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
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
