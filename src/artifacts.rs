use std::{
    fs::{self, File},
    io::{self, Cursor, Read, Write},
    path::{Path, PathBuf},
};

use image::{
    DynamicImage, ImageDecoder, ImageFormat, ImageReader, Limits, Rgba, RgbaImage, imageops,
};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

const MAX_DIMENSION: u32 = 8192;
const MAX_PIXELS: u64 = 24_000_000;
const MAX_INPUT_BYTES: u64 = 32 * 1024 * 1024;
type BoxError = Box<dyn std::error::Error + Send + Sync>;

#[derive(Clone, Debug)]
pub struct ImageStore {
    directory: PathBuf,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ImageFile {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub qa: Option<crate::design_review::visual::Report>,
    id: Uuid,
    pub name: String,
    pub width: u32,
    pub height: u32,
    format: OutputFormat,
}

#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
enum OutputFormat {
    #[default]
    Png,
    Jpeg,
}

impl OutputFormat {
    fn extension(self) -> &'static str {
        match self {
            Self::Png => "png",
            Self::Jpeg => "jpg",
        }
    }

    fn image_format(self) -> ImageFormat {
        match self {
            Self::Png => ImageFormat::Png,
            Self::Jpeg => ImageFormat::Jpeg,
        }
    }
}

#[derive(Deserialize)]
#[serde(tag = "operation", rename_all = "snake_case")]
enum Operation {
    Resize {
        width: u32,
        height: u32,
    },
    Pad {
        width: u32,
        height: u32,
        background: Option<String>,
    },
    Crop {
        x: u32,
        y: u32,
        width: u32,
        height: u32,
    },
    Convert,
}

#[derive(Deserialize)]
pub struct Edit {
    #[serde(flatten)]
    operation: Operation,
    #[serde(default)]
    format: OutputFormat,
}

#[derive(Clone)]
pub struct ImageJob {
    pub store: ImageStore,
    pub input: ImageFile,
}

#[derive(Debug)]
pub struct PendingImage {
    store: ImageStore,
    file: Option<ImageFile>,
}

impl PendingImage {
    pub fn new(store: ImageStore, file: ImageFile) -> Self {
        Self {
            store,
            file: Some(file),
        }
    }

    pub fn file(&self) -> &ImageFile {
        self.file.as_ref().expect("pending image is present")
    }

    pub fn keep(mut self) -> ImageFile {
        self.file.take().expect("pending image is present")
    }
}

impl Drop for PendingImage {
    fn drop(&mut self) {
        if let Some(file) = &self.file {
            self.store.discard(file);
        }
    }
}

impl ImageStore {
    pub fn new(directory: PathBuf) -> Self {
        Self { directory }
    }

    pub fn path(&self, image: &ImageFile) -> PathBuf {
        self.directory
            .join(format!("{}.{}", image.id, image.format.extension()))
    }

    pub fn import(&self, source: &Path) -> Result<ImageFile, BoxError> {
        let name = source
            .file_name()
            .ok_or("Select an image file.")?
            .to_string_lossy()
            .into_owned();
        let image = decode(source, true)?;
        self.write(image, name, OutputFormat::Png)
    }

    pub fn import_clipboard(&self, bytes: Vec<u8>) -> Result<ImageFile, BoxError> {
        if bytes.len() as u64 > MAX_INPUT_BYTES {
            return Err("Clipboard image is too large.".into());
        }
        self.write(
            decode_bytes(bytes)?,
            "Clipboard image.png".into(),
            OutputFormat::Png,
        )
    }

    pub fn read_upload(
        &self,
        image: &ImageFile,
    ) -> Result<(Vec<u8>, &'static str, &'static str), BoxError> {
        let file = File::open(self.path(image))?;
        let mut bytes = Vec::new();
        file.take(MAX_INPUT_BYTES + 1).read_to_end(&mut bytes)?;
        if bytes.len() as u64 > MAX_INPUT_BYTES {
            return Err("The stored attachment exceeds the 32 MiB upload limit.".into());
        }
        let (mime, name) = match image.format {
            OutputFormat::Png => ("image/png", "attachment.png"),
            OutputFormat::Jpeg => ("image/jpeg", "attachment.jpg"),
        };
        Ok((bytes, mime, name))
    }

    pub fn store_provider_png(&self, bytes: Vec<u8>, name: String) -> Result<ImageFile, BoxError> {
        if bytes.len() as u64 > MAX_INPUT_BYTES {
            return Err("The provider returned an image larger than 32 MiB.".into());
        }
        if !bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
            return Err("The image provider did not return a PNG.".into());
        }
        self.write(decode_bytes(bytes)?, name, OutputFormat::Png)
    }

    pub fn edit(&self, source: &ImageFile, edit: Edit) -> Result<ImageFile, BoxError> {
        let image = decode(&self.path(source), false)?;
        let image = match edit.operation {
            Operation::Resize { width, height } => {
                dimensions(width, height)?;
                image.resize_exact(width, height, imageops::FilterType::Lanczos3)
            }
            Operation::Pad {
                width,
                height,
                background,
            } => {
                dimensions(width, height)?;
                let color = background
                    .as_deref()
                    .map(parse_color)
                    .transpose()?
                    .unwrap_or([255; 4]);
                let mut canvas = RgbaImage::from_pixel(width, height, Rgba(color));
                let fitted = image
                    .resize(width, height, imageops::FilterType::Lanczos3)
                    .into_rgba8();
                imageops::overlay(
                    &mut canvas,
                    &fitted,
                    i64::from((width - fitted.width()) / 2),
                    i64::from((height - fitted.height()) / 2),
                );
                canvas.into()
            }
            Operation::Crop {
                x,
                y,
                width,
                height,
            } => {
                dimensions(width, height)?;
                if x.saturating_add(width) > image.width()
                    || y.saturating_add(height) > image.height()
                {
                    return Err("Crop exceeds the boundaries of the image.".into());
                }
                image.crop_imm(x, y, width, height)
            }
            Operation::Convert => image,
        };
        let stem = Path::new(&source.name)
            .file_stem()
            .and_then(|part| part.to_str())
            .unwrap_or("image");
        let stem: String = stem.chars().take(64).collect();
        let name = format!("{stem}-edited.{}", edit.format.extension());
        self.write(image, name, edit.format)
    }

    fn write(
        &self,
        image: DynamicImage,
        name: String,
        format: OutputFormat,
    ) -> Result<ImageFile, BoxError> {
        let file = ImageFile {
            qa: None,
            id: Uuid::new_v4(),
            name,
            width: image.width(),
            height: image.height(),
            format,
        };
        fs::create_dir_all(&self.directory)?;
        let mut staged = tempfile::NamedTempFile::new_in(&self.directory)?;
        match format {
            OutputFormat::Png => image.write_to(staged.as_file_mut(), ImageFormat::Png)?,
            OutputFormat::Jpeg => {
                let mut canvas =
                    RgbaImage::from_pixel(image.width(), image.height(), Rgba([255; 4]));
                imageops::overlay(&mut canvas, &image.into_rgba8(), 0, 0);
                DynamicImage::from(canvas)
                    .into_rgb8()
                    .write_to(staged.as_file_mut(), format.image_format())?;
            }
        }
        staged.as_file().sync_all()?;
        staged.persist_noclobber(self.path(&file))?;
        Ok(file)
    }

    fn discard(&self, image: &ImageFile) {
        let _ = fs::remove_file(self.path(image));
    }

    pub fn export(
        &self,
        file: &ImageFile,
        destination: &Path,
        project: Option<&Path>,
    ) -> Result<(), BoxError> {
        export_copy(
            &self.path(file),
            file.format.extension(),
            destination,
            project,
        )
    }
}

pub(crate) fn export_copy(
    source: &Path,
    expected_extension: &str,
    destination: &Path,
    project: Option<&Path>,
) -> Result<(), BoxError> {
    let name = destination.file_name().ok_or("Enter a file name.")?;
    let directory = destination
        .parent()
        .ok_or("Choose a destination folder.")?
        .canonicalize()?;
    if let Some(root) = project
        && !directory.starts_with(root.canonicalize()?)
    {
        return Err("Save project results inside the registered folder.".into());
    }
    let destination = directory.join(name);

    if !destination
        .extension()
        .and_then(|part| part.to_str())
        .is_some_and(|actual| {
            actual.eq_ignore_ascii_case(expected_extension)
                || expected_extension == "jpg" && actual.eq_ignore_ascii_case("jpeg")
        })
    {
        return Err(format!("Use the .{expected_extension} extension for this result.").into());
    }
    let mut staged = tempfile::NamedTempFile::new_in(directory)?;
    io::copy(&mut File::open(source)?, staged.as_file_mut())?;
    staged.flush()?;
    staged.as_file().sync_all()?;
    match staged.persist_noclobber(destination) {
        Ok(_) => Ok(()),
        Err(error) if error.error.kind() == io::ErrorKind::AlreadyExists => {
            Err("That file already exists. Choose a new name.".into())
        }
        Err(error) => Err(error.into()),
    }
}

impl ImageFile {
    pub fn id(&self) -> Uuid {
        self.id
    }
}

fn decode(path: &Path, external: bool) -> Result<DynamicImage, BoxError> {
    if !path.metadata()?.is_file() {
        return Err("Select a regular image file.".into());
    }
    let file = File::open(path)?;
    let max_bytes = if external {
        MAX_INPUT_BYTES
    } else {
        MAX_PIXELS * 8
    };
    let mut bytes = Vec::new();
    file.take(max_bytes + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > max_bytes {
        return Err("Image file is too large.".into());
    }
    decode_bytes(bytes)
}

fn decode_bytes(bytes: Vec<u8>) -> Result<DynamicImage, BoxError> {
    let mut reader = ImageReader::new(Cursor::new(bytes)).with_guessed_format()?;
    if !matches!(
        reader.format(),
        Some(ImageFormat::Png | ImageFormat::Jpeg | ImageFormat::WebP)
    ) {
        return Err("Choose a PNG, JPEG, or WebP image.".into());
    }
    let mut limits = Limits::default();
    limits.max_image_width = Some(MAX_DIMENSION);
    limits.max_image_height = Some(MAX_DIMENSION);
    limits.max_alloc = Some(MAX_PIXELS * 8);
    reader.limits(limits);
    let mut decoder = reader.into_decoder()?;
    let (width, height) = decoder.dimensions();
    dimensions(width, height)?;
    let orientation = decoder.orientation()?;
    let mut image = DynamicImage::from_decoder(decoder)?;
    image.apply_orientation(orientation);
    Ok(image)
}

fn dimensions(width: u32, height: u32) -> Result<(), BoxError> {
    if width == 0
        || height == 0
        || width > MAX_DIMENSION
        || height > MAX_DIMENSION
        || u64::from(width) * u64::from(height) > MAX_PIXELS
    {
        return Err("Use dimensions up to 8192 pixels per side and 24 megapixels.".into());
    }
    Ok(())
}

fn parse_color(value: &str) -> Result<[u8; 4], BoxError> {
    let hex = value.strip_prefix('#').unwrap_or(value);
    if hex.len() != 6 || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err("Use a background color in #RRGGBB format.".into());
    }
    let rgb = u32::from_str_radix(hex, 16)?.to_be_bytes();
    Ok([rgb[1], rgb[2], rgb[3], 255])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn imports_pads_and_exports_a_copy_in_chat_and_project() {
        let workspace = tempfile::tempdir().unwrap();
        let dir = workspace.path();
        let project = dir.join("project");
        fs::create_dir(&project).unwrap();
        let original = dir.join("source.png");
        RgbaImage::from_pixel(12, 6, Rgba([255, 0, 0, 255]))
            .save(&original)
            .unwrap();
        let original_bytes = fs::read(&original).unwrap();
        let store = ImageStore::new(dir.join("assets"));
        let input = store.import(&original).unwrap();
        let output = store
            .edit(
                &input,
                serde_json::from_value(serde_json::json!({
                    "operation":"pad","width":1080,"height":1080
                }))
                .unwrap(),
            )
            .unwrap();
        let restored: ImageFile =
            serde_json::from_slice(&serde_json::to_vec(&output).unwrap()).unwrap();
        let image = image::open(store.path(&restored)).unwrap().into_rgba8();
        assert_eq!(image.dimensions(), (1080, 1080));
        assert_eq!(image.get_pixel(0, 0).0, [255; 4]);
        assert_eq!(image.get_pixel(540, 540).0, [255, 0, 0, 255]);
        let chat_export = dir.join("chat-output.png");
        let project_export = project.join("project-output.png");
        store.export(&restored, &chat_export, None).unwrap();
        store
            .export(&restored, &project_export, Some(&project))
            .unwrap();
        assert!(store.export(&restored, &original, None).is_err());
        assert!(
            store
                .export(&restored, &dir.join("outside.png"), Some(&project))
                .is_err()
        );
        assert_eq!(fs::read(&original).unwrap(), original_bytes);
        assert_eq!(
            fs::read(chat_export).unwrap(),
            fs::read(project_export).unwrap()
        );
    }
}
