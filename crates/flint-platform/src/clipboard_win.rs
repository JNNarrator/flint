//! Native clipboard access on Windows: `CF_UNICODETEXT`, `CF_DIB` and the
//! registered `PNG` format.
//!
//! The previous implementation went through PowerShell (`GetText`) and
//! `clip.exe`, which move text in the console code page: Chinese came back
//! as mojibake, and a round trip through the clipboard changed the bytes,
//! so nothing that compared content before and after a write could match.
//! Spawning a process from the UI thread also pumps the Win32 message loop
//! (GPUI's own platform code notes this about `CreateProcessW`), which
//! re-entered the app's borrow and dropped the keystroke in flight.

use std::io;
use std::time::Duration;

use windows_sys::Win32::Foundation::{GlobalFree, HANDLE};
use windows_sys::Win32::Graphics::Gdi::BITMAPINFOHEADER;
use windows_sys::Win32::System::DataExchange::{
    CloseClipboard, EmptyClipboard, GetClipboardData, IsClipboardFormatAvailable, OpenClipboard,
    RegisterClipboardFormatW, SetClipboardData,
};
use windows_sys::Win32::System::Memory::{
    GMEM_MOVEABLE, GlobalAlloc, GlobalLock, GlobalSize, GlobalUnlock,
};

use crate::{ClipboardContent, ClipboardImage};

// The standard format numbers. (windows-sys types them `u16`; every
// function takes a `u32`.)
/// A `BITMAPINFOHEADER` followed by the pixel rows.
const CF_DIB: u32 = 8;
/// `CF_DIB` with a V5 header: masks and color space are explicit.
const CF_DIBV5: u32 = 17;
/// UTF-16LE text, NUL-terminated.
const CF_UNICODETEXT: u32 = 13;

/// Another process may hold the clipboard for a moment; give it a few tries.
const OPEN_ATTEMPTS: u32 = 20;
const OPEN_RETRY: Duration = Duration::from_millis(10);

/// `BI_RGB`: the pixel data is uncompressed.
const BI_RGB: u32 = 0;
/// `BI_BITFIELDS`: three channel masks follow (in the header from V4 on).
const BI_BITFIELDS: u32 = 3;

/// Run `f` with the clipboard open, retrying while another process has it.
fn with_clipboard<T>(f: impl FnOnce() -> T) -> io::Result<T> {
    let mut attempt = 0;
    loop {
        // SAFETY: `OpenClipboard(NULL)` associates the clipboard with the
        // calling task; no pointer arguments.
        if unsafe { OpenClipboard(std::ptr::null_mut()) } != 0 {
            let value = f();
            unsafe { CloseClipboard() };
            return Ok(value);
        }
        attempt += 1;
        if attempt >= OPEN_ATTEMPTS {
            return Err(io::Error::last_os_error());
        }
        std::thread::sleep(OPEN_RETRY);
    }
}

fn available(format: u32) -> bool {
    // SAFETY: plain query.
    (unsafe { IsClipboardFormatAvailable(format) }) != 0
}

/// The clipboard's handle for `format`, when it holds one.
fn data_handle(format: u32) -> Option<HANDLE> {
    // SAFETY: the handle stays valid until `CloseClipboard`.
    let handle = unsafe { GetClipboardData(format) };
    if handle.is_null() { None } else { Some(handle) }
}

/// A copy of the bytes behind a clipboard memory handle.
fn locked_bytes(handle: HANDLE) -> Option<Vec<u8>> {
    // SAFETY: the lock is held only across the copy.
    unsafe {
        let size = GlobalSize(handle);
        let pointer = GlobalLock(handle) as *const u8;
        if pointer.is_null() || size == 0 {
            if !pointer.is_null() {
                GlobalUnlock(handle);
            }
            return None;
        }
        let bytes = std::slice::from_raw_parts(pointer, size).to_vec();
        GlobalUnlock(handle);
        Some(bytes)
    }
}

/// A movable global block holding `bytes`, ready for `SetClipboardData`.
fn alloc_bytes(bytes: &[u8]) -> io::Result<HANDLE> {
    // SAFETY: the block is sized for the copy and unlocked before it is
    // returned.
    unsafe {
        let handle = GlobalAlloc(GMEM_MOVEABLE, bytes.len().max(1));
        if handle.is_null() {
            return Err(io::Error::last_os_error());
        }
        let target = GlobalLock(handle) as *mut u8;
        if target.is_null() {
            let error = io::Error::last_os_error();
            GlobalFree(handle);
            return Err(error);
        }
        std::ptr::copy_nonoverlapping(bytes.as_ptr(), target, bytes.len());
        GlobalUnlock(handle);
        Ok(handle)
    }
}

/// Empty the clipboard and hand every block to it, in order. On success the
/// system owns the blocks; on failure the clipboard is left empty and this
/// side frees everything.
fn set_formats(blocks: Vec<(u32, Vec<u8>)>) -> io::Result<()> {
    let mut handles = Vec::with_capacity(blocks.len());
    for (format, bytes) in blocks {
        handles.push((format, alloc_bytes(&bytes)?));
    }
    // SAFETY: every handle came from `alloc_bytes` on this thread and is
    // handed over exactly once.
    unsafe {
        if EmptyClipboard() == 0 {
            let error = io::Error::last_os_error();
            for (_, handle) in handles {
                GlobalFree(handle);
            }
            return Err(error);
        }
        let mut remaining = handles.into_iter();
        while let Some((format, handle)) = remaining.next() {
            if SetClipboardData(format, handle).is_null() {
                let error = io::Error::last_os_error();
                GlobalFree(handle);
                EmptyClipboard();
                for (_, rest) in remaining {
                    GlobalFree(rest);
                }
                return Err(error);
            }
        }
    }
    Ok(())
}

/// The registered format number of `PNG` (0 when it could not be registered).
fn png_format() -> u32 {
    const NAME: &[u16] = &[b'P' as u16, b'N' as u16, b'G' as u16, 0];
    // SAFETY: `NAME` is NUL-terminated and outlives the call.
    unsafe { RegisterClipboardFormatW(NAME.as_ptr()) }
}

fn read_u16(bytes: &[u8], offset: usize) -> Option<u16> {
    Some(u16::from_le_bytes(
        bytes.get(offset..offset + 2)?.try_into().ok()?,
    ))
}

fn read_u32(bytes: &[u8], offset: usize) -> Option<u32> {
    Some(u32::from_le_bytes(
        bytes.get(offset..offset + 4)?.try_into().ok()?,
    ))
}

/// One channel of a masked pixel, scaled to 0..=255. A zero mask means the
/// channel is absent and reads as opaque.
fn channel(pixel: u32, mask: u32) -> u8 {
    if mask == 0 {
        return 255;
    }
    let shift = mask.trailing_zeros();
    let max = mask >> shift;
    ((((pixel & mask) >> shift) * 255 + max / 2) / max) as u8
}

/// Decode a `CF_DIB` / `CF_DIBV5` block into top-down RGBA rows.
///
/// Returns `(rgba, width, height)`. Covers the uncompressed layouts an app
/// puts on the clipboard (1/4/8-bit palettised, 16/24/32-bit); a compressed
/// one (`BI_RLE8` and friends) is not something clipboard owners produce.
/// A 32-bit `BI_RGB` block has a reserved fourth byte, so it is read as
/// opaque; alpha is honoured only where a mask declares it.
fn dib_to_rgba(bytes: &[u8]) -> Option<(Vec<u8>, u32, u32)> {
    let header_size = read_u32(bytes, 0)? as usize;
    if header_size < 40 || bytes.len() < header_size {
        return None;
    }
    let width = read_u32(bytes, 4)? as i32;
    let raw_height = read_u32(bytes, 8)? as i32;
    let bit_count = read_u16(bytes, 14)?;
    let compression = read_u32(bytes, 16)?;
    let colors_used = read_u32(bytes, 32)?;
    if width <= 0 || raw_height == 0 {
        return None;
    }
    let (width, height) = (width as usize, raw_height.unsigned_abs() as usize);

    // Channel masks: explicit for 16/32-bit `BI_BITFIELDS`, implied by
    // `BI_RGB`, absent for palettised and 24-bit data.
    let mut offset = header_size;
    let (red, green, blue, alpha) = match compression {
        BI_RGB => match bit_count {
            32 => (0x00FF_0000, 0x0000_FF00, 0x0000_00FF, 0),
            16 => (0x7C00, 0x03E0, 0x001F, 0),
            _ => (0, 0, 0, 0),
        },
        BI_BITFIELDS => {
            // From a V4 header on the masks live inside it; a V3 header
            // is followed by three masks and says nothing about alpha.
            let (start, in_header) = if header_size >= 52 {
                (40, true)
            } else {
                (offset, false)
            };
            let red = read_u32(bytes, start)?;
            let green = read_u32(bytes, start + 4)?;
            let blue = read_u32(bytes, start + 8)?;
            let alpha = if in_header {
                read_u32(bytes, start + 12)?
            } else {
                offset += 12;
                0
            };
            (red, green, blue, alpha)
        }
        _ => return None,
    };

    // The palette follows the header (and the out-of-header masks).
    let palette_entries = if colors_used != 0 {
        colors_used as usize
    } else if bit_count <= 8 {
        1usize << bit_count
    } else {
        0
    };
    let palette_offset = offset;
    offset += palette_entries * 4;
    if bytes.len() < offset {
        return None;
    }
    let stride = (width * bit_count as usize).div_ceil(32) * 4;

    let mut rgba = Vec::with_capacity(width * height * 4);
    for y in 0..height {
        // A positive height stores the rows bottom-up.
        let row = if raw_height > 0 { height - 1 - y } else { y };
        let start = offset.checked_add(row.checked_mul(stride)?)?;
        let line = bytes.get(start..start + stride)?;
        for x in 0..width {
            let (r, g, b, a) = match bit_count {
                32 => {
                    let pixel = read_u32(line, x * 4)?;
                    (
                        channel(pixel, red),
                        channel(pixel, green),
                        channel(pixel, blue),
                        channel(pixel, alpha),
                    )
                }
                16 => {
                    let pixel = read_u16(line, x * 2)? as u32;
                    (
                        channel(pixel, red),
                        channel(pixel, green),
                        channel(pixel, blue),
                        255,
                    )
                }
                24 => {
                    let at = x * 3;
                    (line[at + 2], line[at + 1], line[at], 255)
                }
                8 | 4 | 1 => {
                    let index = match bit_count {
                        8 => line[x] as usize,
                        4 => ((line[x / 2] >> if x % 2 == 0 { 4 } else { 0 }) & 0x0F) as usize,
                        _ => ((line[x / 8] >> (7 - x % 8)) & 0x01) as usize,
                    };
                    if index >= palette_entries {
                        return None;
                    }
                    let entry = &bytes[palette_offset + index * 4..palette_offset + index * 4 + 4];
                    (entry[2], entry[1], entry[0], 255)
                }
                _ => return None,
            };
            rgba.extend_from_slice(&[r, g, b, a]);
        }
    }
    Some((rgba, width as u32, height as u32))
}

/// A 40-byte `BITMAPINFOHEADER` for a 32-bit uncompressed bottom-up image.
fn dib_header(width: i32, height: i32) -> BITMAPINFOHEADER {
    BITMAPINFOHEADER {
        biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
        biWidth: width,
        biHeight: height,
        biPlanes: 1,
        biBitCount: 32,
        biCompression: BI_RGB,
        biSizeImage: (width * height * 4) as u32,
        biXPelsPerMeter: 0,
        biYPelsPerMeter: 0,
        biClrUsed: 0,
        biClrImportant: 0,
    }
}

/// The image on the clipboard, as PNG. The registered `PNG` format wins (a
/// browser puts the original file there); otherwise the DIB is converted.
fn image_on_clipboard() -> Option<ClipboardImage> {
    let format = png_format();
    if format != 0
        && available(format)
        && let Some(bytes) = data_handle(format).and_then(locked_bytes)
        && bytes.starts_with(&[0x89, b'P', b'N', b'G'])
        && let Ok(decoded) = image::load_from_memory(&bytes)
    {
        return Some(ClipboardImage {
            png: bytes,
            width: decoded.width(),
            height: decoded.height(),
        });
    }
    let dib = if available(CF_DIBV5) {
        CF_DIBV5
    } else if available(CF_DIB) {
        CF_DIB
    } else {
        return None;
    };
    let bytes = data_handle(dib).and_then(locked_bytes)?;
    let (rgba, width, height) = dib_to_rgba(&bytes)?;
    let png = crate::encode_png(&rgba, width, height)?;
    Some(ClipboardImage { png, width, height })
}

/// The clipboard's text: UTF-16, up to the terminator.
fn text_on_clipboard() -> Option<String> {
    let bytes = locked_bytes(data_handle(CF_UNICODETEXT)?)?;
    let (pairs, _) = bytes.as_chunks::<2>();
    let units: Vec<u16> = pairs.iter().map(|pair| u16::from_le_bytes(*pair)).collect();
    let end = units
        .iter()
        .position(|&unit| unit == 0)
        .unwrap_or(units.len());
    if end == 0 {
        return None;
    }
    Some(String::from_utf16_lossy(&units[..end]))
}

/// The current clipboard as text and/or image.
pub fn read() -> io::Result<ClipboardContent> {
    // Image first: a browser copying an image often also leaves a URL or alt
    // text behind; the image is what the user copied (same rule as macOS).
    with_clipboard(|| {
        if let Some(image) = image_on_clipboard() {
            return ClipboardContent {
                text: None,
                image: Some(image),
            };
        }
        ClipboardContent {
            text: text_on_clipboard(),
            image: None,
        }
    })
}

/// Write text to the clipboard.
pub fn write_text(text: &str) -> io::Result<()> {
    let bytes: Vec<u8> = text
        .encode_utf16()
        .chain(std::iter::once(0))
        .flat_map(u16::to_le_bytes)
        .collect();
    with_clipboard(|| set_formats(vec![(CF_UNICODETEXT, bytes)]))?
}

/// Write a PNG image to the clipboard.
///
/// Both a DIB (what nearly every app pastes) and the original PNG (what
/// keeps the alpha channel and the exact bytes) are offered.
pub fn write_image(png: &[u8]) -> io::Result<()> {
    let decoded = image::load_from_memory(png)
        .map_err(|error| io::Error::other(format!("bad clipboard image: {error}")))?;
    let rgba = decoded.to_rgba8();
    let (width, height) = (rgba.width() as i32, rgba.height() as i32);
    // 32-bit bottom-up `BI_RGB`: the header, then rows of BGRA.
    let header = dib_header(width, height);
    let mut dib =
        Vec::with_capacity(std::mem::size_of::<BITMAPINFOHEADER>() + (width * height * 4) as usize);
    // SAFETY: `BITMAPINFOHEADER` is plain old data.
    dib.extend_from_slice(unsafe {
        std::slice::from_raw_parts(
            (&header as *const BITMAPINFOHEADER).cast::<u8>(),
            std::mem::size_of::<BITMAPINFOHEADER>(),
        )
    });
    for y in (0..rgba.height()).rev() {
        for x in 0..rgba.width() {
            let pixel = rgba.get_pixel(x, y);
            dib.extend_from_slice(&[pixel[2], pixel[1], pixel[0], pixel[3]]);
        }
    }
    let png_format = png_format();
    with_clipboard(|| {
        let mut blocks = Vec::with_capacity(2);
        if png_format != 0 {
            blocks.push((png_format, png.to_vec()));
        }
        blocks.push((CF_DIB, dib));
        set_formats(blocks)
    })?
}

#[cfg(test)]
mod tests {
    use super::*;

    fn header_bytes(header: &BITMAPINFOHEADER) -> Vec<u8> {
        // SAFETY: `BITMAPINFOHEADER` is plain old data.
        unsafe {
            std::slice::from_raw_parts(
                (header as *const BITMAPINFOHEADER).cast::<u8>(),
                std::mem::size_of::<BITMAPINFOHEADER>(),
            )
        }
        .to_vec()
    }

    #[test]
    fn a_32_bit_dib_is_opaque_even_with_a_zero_reserved_byte() {
        let header = dib_header(2, 1);
        let mut dib = header_bytes(&header);
        dib.extend_from_slice(&[0xFF, 0x00, 0x00, 0x00, 0x00, 0x00, 0xFF, 0x00]);
        let (rgba, width, height) = dib_to_rgba(&dib).unwrap();
        assert_eq!((width, height), (2, 1));
        // DIB pixels are B, G, R, reserved: the first is blue.
        assert_eq!(rgba, vec![0, 0, 255, 255, 255, 0, 0, 255]);
    }

    #[test]
    fn a_top_down_16_bit_dib_applies_its_masks() {
        let mut dib = Vec::new();
        dib.extend_from_slice(&40u32.to_le_bytes()); // biSize
        dib.extend_from_slice(&1i32.to_le_bytes()); // biWidth
        dib.extend_from_slice(&(-1i32).to_le_bytes()); // biHeight: top-down
        dib.extend_from_slice(&1u16.to_le_bytes()); // biPlanes
        dib.extend_from_slice(&16u16.to_le_bytes()); // biBitCount
        dib.extend_from_slice(&BI_BITFIELDS.to_le_bytes());
        dib.extend_from_slice(&[0; 20]); // biSizeImage .. biClrImportant
        dib.extend_from_slice(&0xF800u32.to_le_bytes()); // red
        dib.extend_from_slice(&0x07E0u32.to_le_bytes()); // green
        dib.extend_from_slice(&0x001Fu32.to_le_bytes()); // blue
        dib.extend_from_slice(&[0x1F, 0x04, 0, 0]); // one pixel: blue + mid green
        let (rgba, width, height) = dib_to_rgba(&dib).unwrap();
        assert_eq!((width, height), (1, 1));
        assert_eq!(rgba, vec![0, 130, 255, 255]);
    }

    #[test]
    fn a_v4_header_reads_alpha_from_its_masks() {
        let mut dib = Vec::new();
        dib.extend_from_slice(&108u32.to_le_bytes()); // biSize: V5
        dib.extend_from_slice(&1i32.to_le_bytes()); // biWidth
        dib.extend_from_slice(&1i32.to_le_bytes()); // biHeight: bottom-up
        dib.extend_from_slice(&1u16.to_le_bytes()); // biPlanes
        dib.extend_from_slice(&32u16.to_le_bytes()); // biBitCount
        dib.extend_from_slice(&BI_BITFIELDS.to_le_bytes());
        dib.extend_from_slice(&[0; 20]);
        dib.extend_from_slice(&0x00FF_0000u32.to_le_bytes()); // red
        dib.extend_from_slice(&0x0000_FF00u32.to_le_bytes()); // green
        dib.extend_from_slice(&0x0000_00FFu32.to_le_bytes()); // blue
        dib.extend_from_slice(&0xFF00_0000u32.to_le_bytes()); // alpha
        dib.extend_from_slice(&[0; 108 - 56]); // CSTYPE .. up to V5's end
        dib.extend_from_slice(&[0x00, 0x00, 0xFF, 0x40]); // red at 25% alpha
        let (rgba, _, _) = dib_to_rgba(&dib).unwrap();
        assert_eq!(rgba, vec![255, 0, 0, 64]);
    }

    #[test]
    fn a_truncated_dib_is_rejected() {
        let mut dib = 40u32.to_le_bytes().to_vec();
        dib.extend_from_slice(&2i32.to_le_bytes());
        assert!(dib_to_rgba(&dib).is_none());
    }
}
