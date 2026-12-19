use image::{
    DynamicImage, ImageDecoder, ImageEncoder, ImageFormat, ImageReader, ImageResult,
    codecs::{
        avif::AvifEncoder, jpeg::JpegEncoder, png::PngEncoder, tiff::TiffEncoder, webp::WebPEncoder,
    },
    metadata::Orientation,
};
use std::{
    ffi::OsString,
    fs::{self, File, OpenOptions},
    io::{self, Cursor, Seek, SeekFrom, Write},
    path::{Path, PathBuf},
    process,
};

const JPEG_QUALITY: u8 = 95;

pub fn save_image(image: &DynamicImage, source: Option<&Path>, path: &Path) -> ImageResult<()> {
    let format = ImageFormat::from_path(path)?;
    let (icc, exif) = source.map(read_metadata).unwrap_or_default();
    let mut bytes = Cursor::new(Vec::new());
    match format {
        ImageFormat::Jpeg => encode(
            image,
            JpegEncoder::new_with_quality(&mut bytes, JPEG_QUALITY),
            icc,
            exif,
        )?,
        ImageFormat::Png => encode(image, PngEncoder::new(&mut bytes), icc, exif)?,
        ImageFormat::WebP => encode(image, WebPEncoder::new_lossless(&mut bytes), icc, exif)?,
        ImageFormat::Tiff => encode(image, TiffEncoder::new(&mut bytes), icc, exif)?,
        ImageFormat::Avif => encode(image, AvifEncoder::new(&mut bytes), icc, exif)?,
        _ => image.write_to(&mut bytes, format)?,
    }
    write_file(path, bytes.get_ref())?;
    Ok(())
}

fn encode(
    image: &DynamicImage,
    mut encoder: impl ImageEncoder,
    icc: Option<Vec<u8>>,
    exif: Option<Vec<u8>>,
) -> ImageResult<()> {
    if let Some(icc) = icc {
        let _ = encoder.set_icc_profile(icc);
    }
    if let Some(exif) = exif {
        let _ = encoder.set_exif_metadata(exif);
    }
    image.write_with_encoder(encoder)
}

fn read_metadata(source: &Path) -> (Option<Vec<u8>>, Option<Vec<u8>>) {
    let Ok(mut decoder) = ImageReader::open(source)
        .and_then(ImageReader::with_guessed_format)
        .map_err(Into::into)
        .and_then(ImageReader::into_decoder)
    else {
        return (None, None);
    };
    let icc = decoder.icc_profile().ok().flatten();
    let exif = decoder.exif_metadata().ok().flatten().map(|mut exif| {
        let _ = Orientation::remove_from_exif_chunk(&mut exif);
        fix_exif(&mut exif);
        exif
    });
    (icc, exif)
}

fn fix_exif(exif: &mut [u8]) -> Option<()> {
    let big_endian = match exif.get(..2)? {
        b"MM" => true,
        b"II" => false,
        _ => return None,
    };
    let ifd0 = usize::try_from(read_u32(exif, 4, big_endian)?).ok()?;
    let now = jiff::ZonedDateTime::now();
    set_ascii(
        exif,
        ifd0,
        0x0132,
        &now.strftime("%Y:%m:%d %H:%M:%S").to_string(),
        big_endian,
    );
    if let Some(entry) = find_entry(exif, ifd0, 0x8769, big_endian)
        && let Some(exif_ifd) = read_u32(exif, entry + 8, big_endian)
        && let Ok(exif_ifd) = usize::try_from(exif_ifd)
    {
        set_ascii(
            exif,
            exif_ifd,
            0x9010,
            &now.strftime("%:z").to_string(),
            big_endian,
        );
    }
    let count = usize::from(read_u16(exif, ifd0, big_endian)?);
    let next = ifd0 + 2 + count * 12;
    exif.get_mut(next..next + 4)?.fill(0);
    Some(())
}

fn find_entry(exif: &[u8], ifd: usize, tag: u16, big_endian: bool) -> Option<usize> {
    let count = usize::from(read_u16(exif, ifd, big_endian)?);
    (0..count)
        .map(|i| ifd + 2 + i * 12)
        .find(|&entry| read_u16(exif, entry, big_endian) == Some(tag))
}

fn set_ascii(exif: &mut [u8], ifd: usize, tag: u16, value: &str, big_endian: bool) -> Option<()> {
    let entry = find_entry(exif, ifd, tag, big_endian)?;
    let count = usize::try_from(read_u32(exif, entry + 4, big_endian)?).ok()?;
    if read_u16(exif, entry + 2, big_endian)? != 2 || count != value.len() + 1 {
        return None;
    }
    let at = if count <= 4 {
        entry + 8
    } else {
        usize::try_from(read_u32(exif, entry + 8, big_endian)?).ok()?
    };
    exif.get_mut(at..at + value.len())?
        .copy_from_slice(value.as_bytes());
    Some(())
}

fn read_u16(bytes: &[u8], at: usize, big_endian: bool) -> Option<u16> {
    let bytes = bytes.get(at..at + 2)?.try_into().ok()?;
    Some(if big_endian {
        u16::from_be_bytes(bytes)
    } else {
        u16::from_le_bytes(bytes)
    })
}

fn read_u32(bytes: &[u8], at: usize, big_endian: bool) -> Option<u32> {
    let bytes = bytes.get(at..at + 4)?.try_into().ok()?;
    Some(if big_endian {
        u32::from_be_bytes(bytes)
    } else {
        u32::from_le_bytes(bytes)
    })
}

fn sibling(path: &Path, extension: &str) -> PathBuf {
    let mut name = OsString::from(".");
    name.push(path.file_name().unwrap_or_default());
    name.push(format!(".{}.{extension}", process::id()));
    path.with_file_name(name)
}

fn write_file(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let path = fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    let tmp = sibling(&path, "tmp");
    let file = match File::create_new(&tmp) {
        Ok(file) => file,
        Err(err)
            if matches!(
                err.kind(),
                io::ErrorKind::PermissionDenied | io::ErrorKind::AlreadyExists
            ) && path.exists() =>
        {
            return overwrite(&path, bytes);
        }
        Err(err) => return Err(err),
    };
    match replace(file, &tmp, &path, bytes) {
        Ok(true) => Ok(()),
        Ok(false) => {
            let _ = fs::remove_file(&tmp);
            overwrite(&path, bytes)
        }
        Err(err) => {
            let _ = fs::remove_file(&tmp);
            Err(err)
        }
    }
}

fn replace(mut file: File, tmp: &Path, path: &Path, bytes: &[u8]) -> io::Result<bool> {
    if let Ok(metadata) = fs::metadata(path) {
        if !can_replace(&metadata, &file.metadata()?) {
            return Ok(false);
        }
        file.set_permissions(metadata.permissions())?;
    }
    file.write_all(bytes)?;
    file.sync_all()?;
    fs::rename(tmp, path)?;
    Ok(true)
}

#[cfg(unix)]
fn can_replace(metadata: &fs::Metadata, tmp_metadata: &fs::Metadata) -> bool {
    use std::os::unix::fs::MetadataExt;

    metadata.uid() == tmp_metadata.uid()
        && metadata.gid() == tmp_metadata.gid()
        && metadata.nlink() == 1
}

#[cfg(not(unix))]
fn can_replace(_metadata: &fs::Metadata, _tmp_metadata: &fs::Metadata) -> bool {
    true
}

fn overwrite(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let original = fs::read(path)?;
    let mut file = OpenOptions::new().write(true).open(path)?;
    let backup = sibling(path, "bak");
    let backup = match File::create_new(&backup) {
        Ok(mut backup_file) => {
            if let Err(err) = backup_file
                .write_all(&original)
                .and_then(|()| backup_file.sync_all())
            {
                let _ = fs::remove_file(&backup);
                return Err(err);
            }
            Some(backup)
        }
        Err(err)
            if matches!(
                err.kind(),
                io::ErrorKind::PermissionDenied | io::ErrorKind::AlreadyExists
            ) =>
        {
            None
        }
        Err(err) => return Err(err),
    };
    let result = replace_contents(&mut file, bytes);
    if (result.is_ok() || replace_contents(&mut file, &original).is_ok())
        && let Some(backup) = backup
    {
        let _ = fs::remove_file(backup);
    }
    result
}

fn replace_contents(file: &mut File, bytes: &[u8]) -> io::Result<()> {
    file.set_len(0)?;
    file.seek(SeekFrom::Start(0))?;
    file.write_all(bytes)?;
    file.sync_all()
}
