use gif::{DecodeOptions, Encoder};
use image::{
    AnimationDecoder, ExtendedColorType, GrayImage, ImageBuffer, ImageDecoder, ImageEncoder,
    ImageFormat, Pixel,
    codecs::webp::{WebPDecoder, WebPEncoder},
    imageops,
    metadata::Orientation,
};
use std::{borrow::Cow, error::Error, fs, io::Cursor, iter, mem, path::Path};

type Result<T> = std::result::Result<T, Box<dyn Error>>;

pub fn save(source: &Path, path: &Path, turns: u32) -> Result<()> {
    let data = fs::read(source)?;
    let data = match image::guess_format(&data)? {
        _ if turns == 0 => data,
        ImageFormat::Gif => rotate_gif(&data, turns)?,
        ImageFormat::WebP => rotate_webp(&data, turns)?,
        format => return Err(format!("{format:?} images can't be animated").into()),
    };
    fs::write(path, data)?;
    Ok(())
}

fn rotate<P: Pixel + 'static>(
    image: ImageBuffer<P, Vec<P::Subpixel>>,
    turns: u32,
) -> ImageBuffer<P, Vec<P::Subpixel>> {
    match turns {
        1 => imageops::rotate90(&image),
        2 => imageops::rotate180(&image),
        3 => imageops::rotate270(&image),
        _ => image,
    }
}

fn rotate_gif(data: &[u8], turns: u32) -> Result<Vec<u8>> {
    let mut options = DecodeOptions::new();
    options.check_frame_consistency(true);
    let mut decoder = options.read_info(data)?;
    let mut frames = Vec::new();
    while let Some(frame) = decoder.read_next_frame()? {
        frames.push(frame.clone());
    }

    let (width, height) = (decoder.width(), decoder.height());
    let (canvas_width, canvas_height) = if turns.is_multiple_of(2) {
        (width, height)
    } else {
        (height, width)
    };
    let palette = decoder.global_palette().unwrap_or_default();
    let mut encoder = Encoder::new(Vec::new(), canvas_width, canvas_height, palette)?;
    encoder.set_repeat(decoder.repeat())?;

    for mut frame in frames {
        let indices = GrayImage::from_raw(
            frame.width.into(),
            frame.height.into(),
            mem::take(&mut frame.buffer).into_owned(),
        )
        .ok_or("truncated GIF frame")?;
        let (left, top) = (frame.left, frame.top);
        let right = width - left - frame.width;
        let bottom = height - top - frame.height;
        (frame.left, frame.top) = match turns {
            1 => (bottom, left),
            2 => (right, bottom),
            3 => (top, right),
            _ => (left, top),
        };
        if !turns.is_multiple_of(2) {
            (frame.width, frame.height) = (frame.height, frame.width);
        }
        frame.buffer = Cow::Owned(rotate(indices, turns).into_raw());
        frame.interlaced = false;
        encoder.write_frame(&frame)?;
    }

    Ok(encoder.into_inner()?)
}

fn rotate_webp(data: &[u8], turns: u32) -> Result<Vec<u8>> {
    let mut alpha = 0;
    let mut anim: &[u8] = &[0; 6];
    let (mut iccp, mut exif, mut xmp) = (None, None, None);
    for (fourcc, payload) in chunks(data) {
        match fourcc {
            b"VP8X" => alpha = payload.first().map_or(0, |flags| flags & 0b1_0000),
            b"ICCP" => iccp = Some(payload),
            b"ANIM" => anim = payload,
            b"EXIF" => exif = Some(payload.to_vec()),
            b"XMP " => xmp = Some(payload),
            _ => {}
        }
    }

    let decoder = WebPDecoder::new(Cursor::new(data))?;
    let (width, height) = match decoder.dimensions() {
        (width, height) if turns.is_multiple_of(2) => (width, height),
        (width, height) => (height, width),
    };
    let mut vp8x = vec![
        alpha
            | (u8::from(iccp.is_some()) << 5)
            | (u8::from(exif.is_some()) << 3)
            | (u8::from(xmp.is_some()) << 2)
            | 0b10,
        0,
        0,
        0,
    ];
    vp8x.extend_from_slice(&(width - 1).to_le_bytes()[..3]);
    vp8x.extend_from_slice(&(height - 1).to_le_bytes()[..3]);

    let mut body = b"WEBP".to_vec();
    chunk(&mut body, b"VP8X", &vp8x)?;
    if let Some(iccp) = iccp {
        chunk(&mut body, b"ICCP", iccp)?;
    }
    chunk(&mut body, b"ANIM", anim)?;

    for frame in decoder.into_frames() {
        let frame = frame?;
        let (numerator, denominator) = frame.delay().numer_denom_ms();
        let image = rotate(frame.into_buffer(), turns);
        let mut encoded = Vec::new();
        WebPEncoder::new_lossless(&mut encoded).write_image(
            &image,
            image.width(),
            image.height(),
            ExtendedColorType::Rgba8,
        )?;
        let (_, bitstream) = chunks(&encoded)
            .find(|(fourcc, _)| *fourcc == b"VP8L")
            .ok_or("no VP8L chunk")?;

        let mut anmf = vec![0; 6];
        anmf.extend_from_slice(&(image.width() - 1).to_le_bytes()[..3]);
        anmf.extend_from_slice(&(image.height() - 1).to_le_bytes()[..3]);
        anmf.extend_from_slice(&(numerator / denominator).to_le_bytes()[..3]);
        anmf.push(0b10);
        chunk(&mut anmf, b"VP8L", bitstream)?;
        chunk(&mut body, b"ANMF", &anmf)?;
    }

    if let Some(mut exif) = exif {
        let tiff = if exif.starts_with(b"Exif\0\0") { 6 } else { 0 };
        let _ = Orientation::remove_from_exif_chunk(&mut exif[tiff..]);
        chunk(&mut body, b"EXIF", &exif)?;
    }
    if let Some(xmp) = xmp {
        chunk(&mut body, b"XMP ", xmp)?;
    }

    let mut riff = Vec::new();
    chunk(&mut riff, b"RIFF", &body)?;
    Ok(riff)
}

fn chunks(riff: &[u8]) -> impl Iterator<Item = (&[u8], &[u8])> {
    let mut rest = riff.get(12..).unwrap_or_default();
    iter::from_fn(move || {
        let (header, tail) = rest.split_at_checked(8)?;
        let size = usize::try_from(u32::from_le_bytes(header[4..].try_into().ok()?)).ok()?;
        let payload = tail.get(..size)?;
        rest = tail.get(size + size % 2..).unwrap_or_default();
        Some((&header[..4], payload))
    })
}

fn chunk(output: &mut Vec<u8>, fourcc: &[u8], payload: &[u8]) -> Result<()> {
    output.extend_from_slice(fourcc);
    output.extend_from_slice(&u32::try_from(payload.len())?.to_le_bytes());
    output.extend_from_slice(payload);
    if payload.len() % 2 == 1 {
        output.push(0);
    }
    Ok(())
}
