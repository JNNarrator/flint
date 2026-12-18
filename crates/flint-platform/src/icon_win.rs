//! File icons on Windows: a program's or a shortcut's own artwork, as PNG.
//!
//! `SHGetFileInfoW` asks the shell for the icon a file shows in Explorer -
//! for a shortcut, the target program's icon. Turning the `HICON` into
//! pixels is plain GDI: the colour bitmap's BGRA becomes RGBA and goes
//! through the PNG encoder, the one form every image path in the UI takes.
//!
//! Not quick enough for the UI thread - the shell may load the whole file
//! to find its icon - so the UI asks a worker for these.

use std::io;
use std::os::windows::ffi::OsStrExt;
use std::path::Path;

use windows_sys::Win32::Graphics::Gdi::{
    BITMAP, BITMAPINFO, BITMAPINFOHEADER, CreateCompatibleDC, DIB_RGB_COLORS, DeleteDC,
    DeleteObject, GetDIBits, GetObjectW, HBITMAP, HDC, RGBQUAD,
};
use windows_sys::Win32::System::Com::{
    COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE, CoInitializeEx,
};
use windows_sys::Win32::UI::Shell::{SHFILEINFOW, SHGFI_ICON, SHGFI_LARGEICON, SHGetFileInfoW};
use windows_sys::Win32::UI::WindowsAndMessaging::{DestroyIcon, GetIconInfo, HICON, ICONINFO};

/// The icon the shell shows for `path`, as PNG. `None` when the shell has
/// no icon for it (a broken shortcut, a file that is gone).
pub fn file_icon_png(path: &Path) -> Option<Vec<u8>> {
    let wide: Vec<u16> = path
        .as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    // SAFETY: `SHFILEINFOW` is plain old data and fully written by a
    // successful call.
    let mut info: SHFILEINFOW = unsafe { std::mem::zeroed() };
    // SAFETY: `wide` is NUL-terminated; `info` outlives the call.
    let found = unsafe {
        SHGetFileInfoW(
            wide.as_ptr(),
            0,
            &mut info,
            std::mem::size_of::<SHFILEINFOW>() as u32,
            SHGFI_ICON | SHGFI_LARGEICON,
        )
    };
    if found == 0 || info.hIcon.is_null() {
        return None;
    }
    // From here the icon is this function's to destroy, whatever happens.
    struct Owned(HICON);
    impl Drop for Owned {
        fn drop(&mut self) {
            // SAFETY: the handle came from `SHGetFileInfoW` and is destroyed once.
            unsafe { DestroyIcon(self.0) };
        }
    }
    let icon = Owned(info.hIcon);
    let (pixels, width, height) = icon_rgba(icon.0)?;
    crate::encode_png(&pixels, width, height)
}

/// Prepare the calling thread for shell calls. The icon worker calls this
/// once: `SHGetFileInfoW` wants an initialised apartment for some icons.
pub fn init_icon_thread() -> io::Result<()> {
    // SAFETY: no pointers involved. A thread that is already initialised
    // gets `S_FALSE`, which is a success.
    let result = unsafe {
        CoInitializeEx(
            std::ptr::null(),
            (COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE) as u32,
        )
    };
    if result < 0 {
        return Err(io::Error::other(format!(
            "CoInitializeEx failed: {result:#x}"
        )));
    }
    Ok(())
}

fn dib_header(width: i32, height: i32, depth: u16) -> BITMAPINFOHEADER {
    BITMAPINFOHEADER {
        biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
        biWidth: width,
        biHeight: height,
        biPlanes: 1,
        biBitCount: depth,
        biCompression: 0,
        biSizeImage: 0,
        biXPelsPerMeter: 0,
        biYPelsPerMeter: 0,
        biClrUsed: 0,
        biClrImportant: 0,
    }
}

/// What `GetDIBits` is asked for: top-down rows (a negative height), at
/// `depth` bits per pixel.
fn dib_info(width: i32, height: i32, depth: u16) -> BITMAPINFO {
    BITMAPINFO {
        bmiHeader: dib_header(width, -height, depth),
        bmiColors: [RGBQUAD {
            rgbBlue: 0,
            rgbGreen: 0,
            rgbRed: 0,
            rgbReserved: 0,
        }; 1],
    }
}

/// A bitmap's dimensions.
fn bitmap_size(bitmap: HBITMAP) -> Option<(i32, i32)> {
    // SAFETY: `BITMAP` is plain old data and only read after a successful
    // `GetObjectW`.
    unsafe {
        let mut header: BITMAP = std::mem::zeroed();
        let read = GetObjectW(
            bitmap,
            std::mem::size_of::<BITMAP>() as i32,
            (&mut header as *mut BITMAP).cast(),
        );
        (read > 0).then_some((header.bmWidth, header.bmHeight))
    }
}

/// The bitmap's pixels the way a DIB stores them: rows top-down, each
/// padded to a 32-bit boundary.
fn bitmap_bits(hdc: HDC, bitmap: HBITMAP, width: i32, height: i32, depth: u16) -> Option<Vec<u8>> {
    let stride = (width as usize * depth as usize).div_ceil(32) * 4;
    let mut bits = vec![0u8; stride * height as usize];
    let mut info = dib_info(width, height, depth);
    // SAFETY: `bits` holds exactly `height` rows of the stride asked for.
    let lines = unsafe {
        GetDIBits(
            hdc,
            bitmap,
            0,
            height as u32,
            bits.as_mut_ptr().cast(),
            &mut info,
            DIB_RGB_COLORS,
        )
    };
    (lines == height).then_some(bits)
}

/// A 1-bpp DIB as one `bool` per pixel (a set bit), row by row.
fn unpack_mask(bits: &[u8], width: usize, height: usize) -> Option<Vec<bool>> {
    let stride = width.div_ceil(32) * 4;
    let mut mask = Vec::with_capacity(width * height);
    for row in bits.chunks_exact(stride).take(height) {
        for x in 0..width {
            mask.push(((row[x / 8] >> (7 - x % 8)) & 0x01) == 1);
        }
    }
    (mask.len() == width * height).then_some(mask)
}

/// An icon as top-down RGBA rows: `(pixels, width, height)`.
fn icon_rgba(icon: HICON) -> Option<(Vec<u8>, u32, u32)> {
    // SAFETY: `ICONINFO` is plain old data; every handle it hands out is
    // released below, on every path.
    unsafe {
        let mut info: ICONINFO = std::mem::zeroed();
        if GetIconInfo(icon, &mut info) == 0 {
            return None;
        }
        let hdc = CreateCompatibleDC(std::ptr::null_mut());
        let rgba = if hdc.is_null() {
            None
        } else if !info.hbmColor.is_null() {
            color_rgba(hdc, info.hbmColor, info.hbmMask)
        } else {
            mono_rgba(hdc, info.hbmMask)
        };
        DeleteDC(hdc);
        if !info.hbmColor.is_null() {
            DeleteObject(info.hbmColor);
        }
        if !info.hbmMask.is_null() {
            DeleteObject(info.hbmMask);
        }
        rgba
    }
}

/// A colour icon. A 32-bit one carries its transparency as alpha; when the
/// bitmap has no alpha at all, an older icon is saying it with its AND mask
/// instead (a set bit means see-through).
fn color_rgba(hdc: HDC, color: HBITMAP, mask: HBITMAP) -> Option<(Vec<u8>, u32, u32)> {
    let (width, height) = bitmap_size(color)?;
    if width <= 0 || height <= 0 {
        return None;
    }
    let mut bits = bitmap_bits(hdc, color, width, height, 32)?;
    {
        let (pixels, _) = bits.as_chunks_mut::<4>();
        for pixel in pixels {
            pixel.swap(0, 2);
        }
    }
    let (width, height) = (width as usize, height as usize);
    let has_alpha = {
        let (pixels, _) = bits.as_chunks::<4>();
        pixels.iter().any(|pixel| pixel[3] != 0)
    };
    if has_alpha {
        return Some((bits, width as u32, height as u32));
    }
    let transparent = unpack_mask(
        &bitmap_bits(hdc, mask, width as i32, height as i32, 1)?,
        width,
        height,
    )?;
    {
        let (pixels, _) = bits.as_chunks_mut::<4>();
        for (pixel, transparent) in pixels.iter_mut().zip(transparent) {
            pixel[3] = if transparent { 0 } else { 255 };
        }
    }
    Some((bits, width as u32, height as u32))
}

/// An icon with no colour bitmap: black and white, from a mask that is
/// twice as tall (the AND rows over the XOR rows).
fn mono_rgba(hdc: HDC, mask: HBITMAP) -> Option<(Vec<u8>, u32, u32)> {
    let (width, full_height) = bitmap_size(mask)?;
    let height = full_height / 2;
    if width <= 0 || height <= 0 {
        return None;
    }
    let bits = bitmap_bits(hdc, mask, width, full_height, 1)?;
    let (width, height) = (width as usize, height as usize);
    let planes = unpack_mask(&bits, width, full_height as usize)?;
    let (and, xor) = planes.split_at(width * height);
    let mut rgba = Vec::with_capacity(width * height * 4);
    for (transparent, white) in and.iter().zip(xor) {
        let shade = if *white { 255 } else { 0 };
        let alpha = if *transparent { 0 } else { 255 };
        rgba.extend_from_slice(&[shade, shade, shade, alpha]);
    }
    Some((rgba, width as u32, height as u32))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_mask_is_one_bool_per_pixel() {
        // Two rows of nine pixels: the first byte of each row is 0b10101010,
        // so odd columns are set; the ninth pixel is the last bit of the
        // second byte, which is 0.
        let stride = 9usize.div_ceil(32) * 4;
        let mut bits = vec![0u8; stride * 2];
        bits[0] = 0b1010_1010;
        bits[stride] = 0b1010_1010;
        let mask = unpack_mask(&bits, 9, 2).unwrap();
        assert_eq!(mask.len(), 18);
        let set_at = |x: usize| x < 8 && x.is_multiple_of(2);
        assert!(
            mask.iter()
                .enumerate()
                .all(|(i, set)| *set == set_at(i % 9))
        );
    }

    #[test]
    fn a_short_mask_is_rejected() {
        assert!(unpack_mask(&[0u8; 3], 40, 1).is_none());
    }

    #[test]
    fn a_system_program_yields_a_decodable_icon() {
        init_icon_thread().expect("the test thread can initialise COM");
        let system32 = std::env::var_os("SystemRoot")
            .map(std::path::PathBuf::from)
            .unwrap_or_else(|| std::path::PathBuf::from(r"C:\Windows"))
            .join("System32");
        let png = file_icon_png(&system32.join("notepad.exe"))
            .or_else(|| file_icon_png(&system32.join("explorer.exe")))
            .expect("a system program has an icon");
        assert_eq!(&png[..4], &[0x89, b'P', b'N', b'G']);
        let decoded = image::load_from_memory(&png).expect("the icon is a valid PNG");
        assert!(decoded.width() >= 16 && decoded.width() == decoded.height());
        // A real icon is not a blank square.
        assert!(decoded.to_rgba8().pixels().any(|pixel| pixel[3] > 0));
    }
}
