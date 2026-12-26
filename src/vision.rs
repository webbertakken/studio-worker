//! Pictures a chat model reads with its messages (the studio's `images` on an `llm` task).
//!
//! A model reads images when its model source carries a vision projector: a file with the
//! `text-encoder-vision` role (llama.cpp's `mmproj`).  Every other model refuses a chat task
//! that carries images, so a picture is never silently dropped and answered about unseen.
//! The pictures arrive inline (`crate::job_input` brought them in); each is decoded to RGB here,
//! before any engine sees it.

use std::path::{Path, PathBuf};

use anyhow::{bail, Context, Result};
use image::{DynamicImage, ImageDecoder, ImageReader, Limits};
use tracing::{info, warn};

use crate::types::{ChatMessage, ModelFileRole, ModelSource, Task};

/// Tracing target for image inputs.
const TRACE_TARGET: &str = "studio_worker::vision";

/// Most pictures one chat reads.  The Glimpse pre-screen sends six (the full picture and five
/// styles' state 0); each costs several hundred context tokens.  Safe range 1..=64.
pub const MAX_IMAGES: usize = 16;

/// Largest picture a model reads whole (a chat's, a mesh's, a drawing's), in bytes.  Safe range
/// 1 MiB..=256 MiB.
pub const MAX_IMAGE_BYTES: u64 = 25 * 1024 * 1024;

/// What the pictures of one chat may unfold to together, in bytes: sixteen of 21 megapixels.  One
/// alone has the picture library's own ceiling, half of this.  Safe range 128 MiB..=4 GiB.
pub const MAX_UNFOLDED_BYTES: u64 = 1024 * 1024 * 1024;

/// Why a chat task with images is refused before it runs.  Permanent: no retry or other worker
/// can make the same model read them.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ImageRefusal {
    #[error(
        "model `{model}` reads no images: its model source has no vision projector \
         (a `text-encoder-vision` file)"
    )]
    Unsupported { model: String },
    #[error("the task carries {count} images; a chat reads at most {MAX_IMAGES}")]
    TooMany { count: usize },
    #[error("a picture is too large to unfold: it says it is {width}x{height} pixels")]
    TooLarge { width: u32, height: u32 },
}

/// Whether a model with `source` reads images: it carries a vision projector.
pub fn reads_images(source: &ModelSource) -> bool {
    source
        .files
        .iter()
        .any(|f| f.role == ModelFileRole::TextEncoderVision)
}

/// The images a task carries: the `llm` task's, none for any other kind.
pub fn images_of(task: &Task) -> &[String] {
    match task {
        Task::Llm(p) => &p.images,
        _ => &[],
    }
}

/// Refuse `task` on `model` when it carries images the model cannot read (`source` is `None`
/// for a model known only by a local file, which has no projector), or too many of them.
pub fn check(model: &str, task: &Task, source: Option<&ModelSource>) -> Result<(), ImageRefusal> {
    let count = images_of(task).len();
    if count == 0 {
        return Ok(());
    }
    if !source.is_some_and(reads_images) {
        return Err(ImageRefusal::Unsupported {
            model: model.to_string(),
        });
    }
    if count > MAX_IMAGES {
        return Err(ImageRefusal::TooMany { count });
    }
    Ok(())
}

/// The vision projector among a model's downloaded files: the `text-encoder-vision` file.
pub fn projector(files: &[(ModelFileRole, PathBuf)]) -> Option<&Path> {
    files
        .iter()
        .find(|(role, _)| *role == ModelFileRole::TextEncoderVision)
        .map(|(_, path)| path.as_path())
}

/// A decoded picture: `pixels` holds `width * height` RGB triples, row by row.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RgbImage {
    pub width: u32,
    pub height: u32,
    pub pixels: Vec<u8>,
}

/// A decoder of a PNG, JPEG or WebP picture, once `room` holds what it unfolds to: a file of some
/// hundred bytes may say it is 65,000 pixels wide.
pub fn decoder_within<'a>(bytes: &'a [u8], room: &mut Limits) -> Result<impl ImageDecoder + 'a> {
    let decoder = ImageReader::new(std::io::Cursor::new(bytes))
        .with_guessed_format()
        .context("reading the picture")?
        .into_decoder()
        .context("the picture is no PNG, JPEG or WebP")?;
    let (width, height) = decoder.dimensions();
    room.reserve(decoder.total_bytes())
        .map_err(|_| ImageRefusal::TooLarge { width, height })?;
    Ok(decoder)
}

/// Decode a PNG, JPEG or WebP picture to RGB (alpha dropped).
pub fn decode_rgb(bytes: &[u8]) -> Result<RgbImage> {
    decode_rgb_within(bytes, &mut Limits::default())
}

fn decode_rgb_within(bytes: &[u8], room: &mut Limits) -> Result<RgbImage> {
    let image = decoder_within(bytes, room)
        .and_then(|decoder| Ok(DynamicImage::from_decoder(decoder)?))
        .context("decoding an input image")?;
    let rgb = image.to_rgb8();
    Ok(RgbImage {
        width: rgb.width(),
        height: rgb.height(),
        pixels: rgb.into_raw(),
    })
}

/// The bytes of one inline picture (`data:image/...;base64,`), at most [`MAX_IMAGE_BYTES`].
pub fn picture_bytes(url: &str) -> Result<Vec<u8>> {
    let bytes = crate::job_input::picture(url)?;
    if bytes.len() as u64 > MAX_IMAGE_BYTES {
        bail!(
            "the inline input image is {} bytes; at most {MAX_IMAGE_BYTES}",
            bytes.len()
        );
    }
    Ok(bytes)
}

/// Decode every inline picture, in order; the first failure fails them all.
pub fn load_all(urls: &[String]) -> Result<Vec<RgbImage>> {
    let started = std::time::Instant::now();
    let mut images = Vec::with_capacity(urls.len());
    let mut room = Limits::default();
    room.max_alloc = Some(MAX_UNFOLDED_BYTES);
    for (index, url) in urls.iter().enumerate() {
        let image = picture_bytes(url)
            .and_then(|bytes| decode_rgb_within(&bytes, &mut room))
            .with_context(|| format!("input image {} of {}", index + 1, urls.len()))
            .inspect_err(|e| {
                warn!(
                    target: TRACE_TARGET,
                    op = "images",
                    index,
                    count = urls.len(),
                    error = %format!("{e:#}"),
                    "an input image could not be read"
                );
            })?;
        images.push(image);
    }
    let sizes: Vec<String> = images
        .iter()
        .map(|i| format!("{}x{}", i.width, i.height))
        .collect();
    info!(
        target: TRACE_TARGET,
        op = "images",
        count = images.len(),
        sizes = %sizes.join(","),
        elapsed_ms = started.elapsed().as_millis() as u64,
        "input images read"
    );
    Ok(images)
}

/// `messages` with `count` media markers at the start of the last user message, one line each,
/// so the backend puts the pictures there in order.  Refused when no user message exists.
pub fn with_markers(
    mut messages: Vec<ChatMessage>,
    marker: &str,
    count: usize,
) -> Result<Vec<ChatMessage>> {
    if count == 0 {
        return Ok(messages);
    }
    let Some(last_user) = messages.iter_mut().rev().find(|m| m.role == "user") else {
        bail!("the task carries images but no user message to read them with");
    };
    let mut content = format!("{marker}\n").repeat(count);
    content.push_str(&last_user.content);
    last_user.content = content;
    Ok(messages)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::{LlmParams, ModelCliDefaults, ModelEngine, ModelFile};

    #[test]
    fn the_pictures_of_one_chat_share_what_they_may_unfold_to() {
        let mut png = Vec::new();
        image::RgbImage::new(10, 10)
            .write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png)
            .unwrap();
        let mut room = Limits::default();
        room.max_alloc = Some(2 * 300 + 299);
        assert_eq!(decode_rgb_within(&png, &mut room).unwrap().width, 10);
        decode_rgb_within(&png, &mut room).unwrap();
        let err = decode_rgb_within(&png, &mut room).unwrap_err();
        assert!(format!("{err:#}").contains("too large"), "{err:#}");
        assert!(crate::runtime::is_permanent_failure(&err), "{err}");
    }

    fn file(role: ModelFileRole, name: &str) -> ModelFile {
        ModelFile {
            role,
            url: format!("https://models.invalid/{name}"),
            filename: name.into(),
            approx_bytes: None,
            sha256: None,
        }
    }

    fn source(files: Vec<ModelFile>) -> ModelSource {
        ModelSource {
            engine: ModelEngine::LlamaCpp,
            files,
            cli_defaults: ModelCliDefaults::default(),
        }
    }

    fn vision_source() -> ModelSource {
        source(vec![
            file(ModelFileRole::Model, "m.gguf"),
            file(ModelFileRole::TextEncoderVision, "m-mmproj.gguf"),
        ])
    }

    fn chat(images: usize) -> Task {
        Task::Llm(LlmParams {
            messages: vec![ChatMessage {
                role: "user".into(),
                content: "what is it?".into(),
            }],
            images: (0..images)
                .map(|i| format!("data:image/png;base64,{i}"))
                .collect(),
            ..Default::default()
        })
    }

    fn png(width: u32, height: u32) -> Vec<u8> {
        let image = image::RgbaImage::from_pixel(width, height, image::Rgba([10, 20, 30, 255]));
        let mut out = std::io::Cursor::new(Vec::new());
        image.write_to(&mut out, image::ImageFormat::Png).unwrap();
        out.into_inner()
    }

    fn data_url(bytes: &[u8]) -> String {
        use base64::Engine as _;
        format!(
            "data:image/png;base64,{}",
            base64::engine::general_purpose::STANDARD.encode(bytes)
        )
    }

    #[test]
    fn a_model_reads_images_only_with_a_vision_projector() {
        assert!(reads_images(&vision_source()));
        assert!(!reads_images(&source(vec![file(
            ModelFileRole::Model,
            "m.gguf"
        )])));
    }

    #[test]
    fn a_chat_without_images_passes_on_any_model() {
        assert_eq!(check("m", &chat(0), None), Ok(()));
        assert_eq!(check("m", &chat(0), Some(&source(vec![]))), Ok(()));
    }

    #[test]
    fn images_are_refused_on_a_model_without_a_projector() {
        let refusal = check("text-only", &chat(1), Some(&source(vec![]))).unwrap_err();
        assert_eq!(
            refusal,
            ImageRefusal::Unsupported {
                model: "text-only".into()
            }
        );
        assert!(refusal.to_string().contains("reads no images"), "{refusal}");
    }

    #[test]
    fn images_are_refused_on_a_model_known_only_by_its_file() {
        assert!(matches!(
            check("local", &chat(2), None),
            Err(ImageRefusal::Unsupported { .. })
        ));
    }

    #[test]
    fn images_are_read_on_a_model_with_a_projector() {
        assert_eq!(
            check("vl", &chat(MAX_IMAGES), Some(&vision_source())),
            Ok(())
        );
    }

    #[test]
    fn more_than_the_most_images_is_refused() {
        assert_eq!(
            check("vl", &chat(MAX_IMAGES + 1), Some(&vision_source())),
            Err(ImageRefusal::TooMany {
                count: MAX_IMAGES + 1
            })
        );
    }

    #[test]
    fn other_kinds_carry_no_images() {
        let image = Task::Image(Default::default());
        assert!(images_of(&image).is_empty());
        assert_eq!(check("m", &image, None), Ok(()));
    }

    #[test]
    fn the_projector_is_the_text_encoder_vision_file() {
        let files = vec![
            (ModelFileRole::Model, PathBuf::from("/m/m.gguf")),
            (ModelFileRole::TextEncoderVision, PathBuf::from("/m/p.gguf")),
        ];
        assert_eq!(projector(&files), Some(Path::new("/m/p.gguf")));
        assert_eq!(projector(&files[..1]), None);
    }

    #[test]
    fn a_png_decodes_to_rgb_triples() {
        let rgb = decode_rgb(&png(3, 2)).unwrap();
        assert_eq!((rgb.width, rgb.height), (3, 2));
        assert_eq!(rgb.pixels.len(), 3 * 2 * 3);
        assert_eq!(&rgb.pixels[..3], &[10, 20, 30]);
    }

    #[test]
    fn a_webp_decodes_to_rgb_triples() {
        let bytes = std::fs::read(
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/lossy-vp8.webp"),
        )
        .unwrap();
        let rgb = decode_rgb(&bytes).unwrap();
        assert_eq!(
            rgb.pixels.len(),
            (rgb.width * rgb.height * 3) as usize,
            "{}x{}",
            rgb.width,
            rgb.height
        );
    }

    #[test]
    fn bytes_that_are_no_picture_are_refused() {
        let err = decode_rgb(b"not a picture").unwrap_err();
        assert!(err.to_string().contains("decoding an input image"), "{err}");
    }

    #[test]
    fn an_inline_picture_is_read_without_a_request() {
        let bytes = png(1, 1);
        assert_eq!(picture_bytes(&data_url(&bytes)).unwrap(), bytes);
    }

    #[test]
    fn an_address_is_never_opened() {
        let err = picture_bytes("https://example.invalid/a.png").unwrap_err();
        assert!(err.to_string().contains("inline"), "{err}");
    }

    #[test]
    fn an_inline_picture_past_the_bound_is_refused() {
        let huge = data_url(&vec![0; MAX_IMAGE_BYTES as usize + 1]);
        let err = picture_bytes(&huge).unwrap_err();
        assert!(err.to_string().contains("at most"), "{err}");
    }

    #[test]
    fn markers_lead_the_last_user_message_in_order() {
        let messages = vec![
            ChatMessage {
                role: "user".into(),
                content: "first".into(),
            },
            ChatMessage {
                role: "assistant".into(),
                content: "ok".into(),
            },
            ChatMessage {
                role: "user".into(),
                content: "what are these?".into(),
            },
        ];
        let out = with_markers(messages, "<m>", 2).unwrap();
        assert_eq!(out[0].content, "first");
        assert_eq!(out[1].content, "ok");
        assert_eq!(out[2].content, "<m>\n<m>\nwhat are these?");
    }

    #[test]
    fn no_images_leave_the_messages_alone() {
        let messages = vec![ChatMessage {
            role: "system".into(),
            content: "s".into(),
        }];
        assert_eq!(
            with_markers(messages.clone(), "<m>", 0).unwrap()[0].content,
            "s"
        );
    }

    #[test]
    fn images_without_a_user_message_are_refused() {
        let messages = vec![ChatMessage {
            role: "system".into(),
            content: "s".into(),
        }];
        let err = with_markers(messages, "<m>", 1).unwrap_err();
        assert!(err.to_string().contains("no user message"), "{err}");
    }

    #[test]
    fn every_picture_is_read_in_order() {
        let images = load_all(&[data_url(&png(2, 1)), data_url(&png(1, 3))]).unwrap();
        let sizes: Vec<(u32, u32)> = images.iter().map(|i| (i.width, i.height)).collect();
        assert_eq!(sizes, vec![(2, 1), (1, 3)]);
    }

    #[test]
    fn one_unreadable_picture_fails_them_all_and_says_which() {
        let logs = crate::test_support::capture(|| {
            let err = load_all(&[data_url(&png(1, 1)), data_url(b"junk")]).unwrap_err();
            assert!(format!("{err:#}").contains("input image 2 of 2"), "{err:#}");
        });
        assert!(logs.contains("WARN"), "{logs}");
        assert!(logs.contains("op=\"images\""), "{logs}");
    }
}
