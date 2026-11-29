//! Profile pictures at the pixels they cover. WinUI shrinks a large bitmap on the GPU without
//! filtering it first, so a photo in a 15 DIP disc comes out jagged. WIC scales it here instead,
//! and the circle is baked into the alpha. A fetched picture is cut to [`HELD_PX`] once on the
//! fetch thread ([`held`]); each disc is cut from that on the UI thread ([`disc`]).

use std::cell::RefCell;
use std::collections::HashMap;
use windows::core::{w, Error, Interface, Result};
use windows::Win32::combaseapi::{
    CoCreateInstance, CoInitializeEx, CoUninitialize, CreateStreamOnHGlobal,
};
use windows::Win32::objbase::COINIT_MULTITHREADED;
use windows::Win32::objidlbase::{STREAM_SEEK_END, STREAM_SEEK_SET};
use windows::Win32::ocidl::IPropertyBag2;
use windows::Win32::propidlbase::PROPVARIANT;
use windows::Win32::shared::PropVariantClear;
use windows::Win32::wincodec::*;
use windows::Win32::winerror::E_FAIL;
use windows::Win32::winnt::{LARGE_INTEGER, ULARGE_INTEGER};
use windows::Win32::wtypes::VT_UI2;
use windows::Win32::wtypesbase::CLSCTX_INPROC_SERVER;
use windows_reactor::EncodedImage;

/// The square a fetched picture is held at: the picker's 60 DIP disc up to 400 %.
const HELD_PX: u32 = 256;

/// A fetched picture upright, cropped to its centre square and scaled to [`HELD_PX`], as PNG.
/// `None` when WIC can't read it. Decodes the whole picture, so it runs off the UI thread.
pub(crate) fn held(bytes: &[u8]) -> Option<EncodedImage> {
    cut(bytes, HELD_PX, false).map(EncodedImage::new)
}

/// Discs cut this run, by picture allocation and pixel size. An entry keeps its picture alive,
/// so no later picture takes the address; the same disc keeps a control's source.
type Discs = HashMap<(usize, u32), (EncodedImage, Option<EncodedImage>)>;

thread_local! {
    static DISCS: RefCell<Discs> = RefCell::default();
}

/// `picture` as a disc `size` DIPs across, cut at the shell window's display scale.
pub(crate) fn disc(picture: &EncodedImage, size: f64) -> Option<EncodedImage> {
    let px = (size * crate::shell_window::scale()).round().max(1.0) as u32;
    let key = (picture.as_bytes().as_ptr() as usize, px);
    DISCS.with_borrow_mut(|discs| {
        let (_, disc) = discs.entry(key).or_insert_with(|| {
            let disc = cut(picture.as_bytes(), px, true).map(EncodedImage::new);
            (picture.clone(), disc)
        });
        disc.clone()
    })
}

/// `bytes` upright, cropped to its centre square and scaled to `px` across, as PNG. With
/// `round`, transparent outside the inscribed circle.
fn cut(bytes: &[u8], px: u32, round: bool) -> Option<Vec<u8>> {
    // SAFETY: no pointer arguments. The UI thread is already apartment-threaded and answers
    // RPC_E_CHANGED_MODE, which leaves its apartment as it was.
    let joined = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED as u32) }.is_ok();
    let cut = (|| {
        // SAFETY: an in-process COM create with no outer object; the result is owned.
        let wic: IWICImagingFactory = unsafe {
            CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER as u32)
        }?;
        let mut rows = pixels(&wic, bytes, px)?;
        if round {
            clear_corners(&mut rows, px);
        }
        png(&wic, &rows, px, px)
    })();
    if joined {
        // SAFETY: balances this thread's successful CoInitializeEx above; the closure has
        // dropped every COM object it made.
        unsafe { CoUninitialize() };
    }
    cut.ok()
}

/// The centre `px` square of `bytes`, upright and scaled with Fant, as straight BGRA rows.
fn pixels(wic: &IWICImagingFactory, bytes: &[u8], px: u32) -> Result<Vec<u8>> {
    let mut rows = vec![0u8; px as usize * px as usize * 4];
    // SAFETY: `stream` reads `bytes`, which outlives every object built on it here. The
    // metadata read fills a PROPVARIANT this block owns and clears. `CopyPixels` writes at most
    // `rows.len()` bytes, the buffer's length, at a stride of one `px`-pixel row.
    unsafe {
        let stream = wic.CreateStream()?;
        stream.InitializeFromMemory(bytes).ok()?;
        let frame = wic
            .CreateDecoderFromStream(&stream, None, WICDecodeMetadataCacheOnDemand)?
            .GetFrame(0)?;
        let (mut w, mut h) = (0, 0);
        frame.GetSize(&mut w, &mut h).ok()?;
        // Scaled premultiplied, so a transparent edge doesn't bleed its hidden colour.
        let premultiplied = wic.CreateFormatConverter()?;
        premultiplied
            .Initialize(
                &frame,
                &GUID_WICPixelFormat32bppPBGRA,
                WICBitmapDitherTypeNone,
                None::<&IWICPalette>,
                0.0,
                WICBitmapPaletteTypeCustom,
            )
            .ok()?;
        let (sw, sh) = short_side_to(w, h, px);
        let scaler = wic.CreateBitmapScaler()?;
        scaler
            .Initialize(&premultiplied, sw, sh, WICBitmapInterpolationModeFant)
            .ok()?;

        // A camera's EXIF quarter turn. Mirrored orientations draw as stored.
        let mut tag = PROPVARIANT::default();
        let read = frame.GetMetadataQueryReader().and_then(|q| {
            q.GetMetadataByName(w!("/app1/ifd/{ushort=274}"), Some(&raw mut tag))
                .ok()
        });
        let value = &tag.Anonymous.Anonymous;
        let orientation = match read.is_ok() && value.vt == VT_UI2 as u16 {
            true => value.Anonymous.uiVal,
            false => 1,
        };
        let _ = PropVariantClear(&raw mut tag);
        let turn = match orientation {
            3 => WICBitmapTransformRotate180,
            6 => WICBitmapTransformRotate90,
            8 => WICBitmapTransformRotate270,
            _ => WICBitmapTransformRotate0,
        };
        let (upright, ow, oh): (IWICBitmapSource, u32, u32) = if turn == WICBitmapTransformRotate0 {
            (scaler.cast()?, sw, sh)
        } else {
            let rotator = wic.CreateBitmapFlipRotator()?;
            rotator.Initialize(&scaler, turn).ok()?;
            match turn == WICBitmapTransformRotate180 {
                true => (rotator.cast()?, sw, sh),
                false => (rotator.cast()?, sh, sw),
            }
        };

        let straight = wic.CreateFormatConverter()?;
        straight
            .Initialize(
                &upright,
                &GUID_WICPixelFormat32bppBGRA,
                WICBitmapDitherTypeNone,
                None::<&IWICPalette>,
                0.0,
                WICBitmapPaletteTypeCustom,
            )
            .ok()?;
        let centre = WICRect {
            X: ((ow - px) / 2) as i32,
            Y: ((oh - px) / 2) as i32,
            Width: px as i32,
            Height: px as i32,
        };
        straight
            .CopyPixels(
                Some(&raw const centre),
                px * 4,
                rows.len() as u32,
                rows.as_mut_ptr(),
            )
            .ok()?;
    }
    Ok(rows)
}

/// `w` × `h` scaled evenly so its short side is `px`; neither side ends below `px`.
fn short_side_to(w: u32, h: u32, px: u32) -> (u32, u32) {
    let (short, long) = (w.min(h).max(1) as u64, w.max(h) as u64);
    let long = ((long * px as u64 + short / 2) / short).max(px as u64) as u32;
    match w <= h {
        true => (px, long),
        false => (long, px),
    }
}

/// Clears `rows` (`px` square, straight BGRA) outside the inscribed circle, over a one-pixel
/// ramp at the edge.
fn clear_corners(rows: &mut [u8], px: u32) {
    let r = px as f32 / 2.0;
    for (i, pixel) in rows.chunks_exact_mut(4).enumerate() {
        let x = (i as u32 % px) as f32 + 0.5 - r;
        let y = (i as u32 / px) as f32 + 0.5 - r;
        let cover = (r - x.hypot(y) + 0.5).clamp(0.0, 1.0);
        pixel[3] = (pixel[3] as f32 * cover).round() as u8;
    }
}

/// `rows` (`w` × `h`, straight BGRA) as PNG.
fn png(wic: &IWICImagingFactory, rows: &[u8], w: u32, h: u32) -> Result<Vec<u8>> {
    // SAFETY: COM calls on objects this block owns. `WritePixels` reads `h` rows of `w * 4`
    // bytes from `rows`; `Read` writes at most `out.len()` bytes into `out`.
    unsafe {
        let stream = CreateStreamOnHGlobal(core::ptr::null_mut(), true)?;
        let encoder = wic.CreateEncoder(&GUID_ContainerFormatPng, None)?;
        encoder.Initialize(&stream, WICBitmapEncoderNoCache).ok()?;
        let mut frame = None;
        encoder.CreateNewFrame(&mut frame, None).ok()?;
        let frame = frame.ok_or_else(|| Error::from(E_FAIL))?;
        frame.Initialize(None::<&IPropertyBag2>).ok()?;
        frame.SetSize(w, h).ok()?;
        let mut format = GUID_WICPixelFormat32bppBGRA;
        frame.SetPixelFormat(&mut format).ok()?;
        if format != GUID_WICPixelFormat32bppBGRA || rows.len() != (w * h * 4) as usize {
            return Err(Error::from(E_FAIL));
        }
        frame.WritePixels(h, w * 4, rows).ok()?;
        frame.Commit().ok()?;
        encoder.Commit().ok()?;

        let mut end = ULARGE_INTEGER::default();
        stream
            .Seek(
                LARGE_INTEGER::default(),
                STREAM_SEEK_END as u32,
                Some(&raw mut end),
            )
            .ok()?;
        stream
            .Seek(LARGE_INTEGER::default(), STREAM_SEEK_SET as u32, None)
            .ok()?;
        let mut out = vec![0u8; end.QuadPart as usize];
        let mut read = 0;
        stream
            .Read(
                out.as_mut_ptr().cast(),
                out.len() as u32,
                Some(&raw mut read),
            )
            .ok()?;
        out.truncate(read as usize);
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The pixel size of the first frame in `bytes`.
    fn size(wic: &IWICImagingFactory, bytes: &[u8]) -> Result<(u32, u32)> {
        // SAFETY: `stream` reads `bytes`, which outlives every object built on it here; `GetSize`
        // writes two integers this frame owns.
        unsafe {
            let stream = wic.CreateStream()?;
            stream.InitializeFromMemory(bytes).ok()?;
            let frame = wic
                .CreateDecoderFromStream(&stream, None, WICDecodeMetadataCacheOnDemand)?
                .GetFrame(0)?;
            let (mut w, mut h) = (0, 0);
            frame.GetSize(&mut w, &mut h).ok()?;
            Ok((w, h))
        }
    }

    /// The pixel at `x`, `y` of a `px`-square disc, as BGRA.
    fn at(rows: &[u8], px: u32, x: u32, y: u32) -> [u8; 4] {
        let i = ((y * px + x) * 4) as usize;
        rows[i..i + 4].try_into().unwrap()
    }

    /// A 40 × 20 picture, red on the left half and blue on the right, comes back as its centre
    /// square: red then blue across, opaque in the middle and clear in the corners.
    #[test]
    fn cuts_the_centre_square_into_a_disc() {
        let (red, blue) = ([0, 0, 255, 255], [255, 0, 0, 255]);
        let rows: Vec<u8> = (0..40 * 20)
            .flat_map(|i| if i % 40 < 20 { red } else { blue })
            .collect();
        // SAFETY: no pointer arguments.
        let _ = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED as u32) };
        // SAFETY: an in-process COM create with no outer object; the result is owned.
        let wic: IWICImagingFactory = unsafe {
            CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER as u32)
        }
        .unwrap();
        let wide = png(&wic, &rows, 40, 20).unwrap();
        assert_eq!(size(&wic, &wide).unwrap(), (40, 20));

        let disc = cut(&wide, 10, true).expect("a disc");
        assert_eq!(size(&wic, &disc).unwrap(), (10, 10));
        let rows = pixels(&wic, &disc, 10).unwrap();
        assert_eq!(at(&rows, 10, 2, 5), red);
        assert_eq!(at(&rows, 10, 7, 5), blue);
        assert_eq!(at(&rows, 10, 0, 0)[3], 0);
        assert_eq!(at(&rows, 10, 9, 9)[3], 0);

        assert_eq!(short_side_to(40, 20, 10), (20, 10));
        assert_eq!(short_side_to(3, 1000, 7), (7, 2333));
        assert!(cut(b"not a picture", 10, true).is_none());
    }
}
