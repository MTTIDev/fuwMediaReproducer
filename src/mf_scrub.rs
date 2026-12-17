//! In-process Windows Media Foundation millisecond video scrub decoder.
//!
//! Opens a single `IMFSourceReader` with hardware transforms enabled and keeps it
//! ready for interactive hover/drag seeks without spawning `ffmpeg.exe` per seek.
//! Directly subsamples decoded NV12 / RGB32 planes into compact RGB24 previews
//! (honouring display aperture crop, negative stride, SAR, and rotation).

use crate::scrub_preview::preview_dims;

/// Decoded downscaled preview frame in packed `rgb24`.
#[derive(Debug, Clone)]
pub struct MfFrame {
    pub rgb: Vec<u8>,
    pub width: u32,
    pub height: u32,
    pub pts: f64,
}

#[derive(Debug, Clone, Copy)]
pub(crate) struct PlaneGeom {
    pub coded_w: u32,
    pub coded_h: u32,
    pub crop_x: u32,
    pub crop_y: u32,
    pub crop_w: u32,
    pub crop_h: u32,
    pub rotation: u32,
    pub is_bt709: bool,
    pub is_full_range: bool,
}

#[inline]
fn clamp_u8(v: i32) -> u8 {
    v.clamp(0, 255) as u8
}

fn build_axis_maps(
    out_w: u32,
    out_h: u32,
    geom: &PlaneGeom,
) -> (Vec<usize>, Vec<usize>, bool) {
    let cw = geom.crop_w.max(1) as f64;
    let ch = geom.crop_h.max(1) as f64;
    let max_x = geom.coded_w.saturating_sub(1) as usize;
    let max_y = geom.coded_h.saturating_sub(1) as usize;
    let cx = geom.crop_x as f64;
    let cy = geom.crop_y as f64;

    let sample_x = |u: f64| -> usize {
        ((cx + u * cw).floor() as isize).clamp(0, max_x as isize) as usize
    };
    let sample_y = |v: f64| -> usize {
        ((cy + v * ch).floor() as isize).clamp(0, max_y as isize) as usize
    };

    match geom.rotation % 360 {
        90 => {
            let sx_by_oy = (0..out_h)
                .map(|oy| sample_x((oy as f64 + 0.5) / out_h.max(1) as f64))
                .collect();
            let sy_by_ox = (0..out_w)
                .map(|ox| sample_y(1.0 - (ox as f64 + 0.5) / out_w.max(1) as f64))
                .collect();
            (sx_by_oy, sy_by_ox, true)
        }
        180 => {
            let sx_by_ox = (0..out_w)
                .map(|ox| sample_x(1.0 - (ox as f64 + 0.5) / out_w.max(1) as f64))
                .collect();
            let sy_by_oy = (0..out_h)
                .map(|oy| sample_y(1.0 - (oy as f64 + 0.5) / out_h.max(1) as f64))
                .collect();
            (sx_by_ox, sy_by_oy, false)
        }
        270 => {
            let sx_by_oy = (0..out_h)
                .map(|oy| sample_x(1.0 - (oy as f64 + 0.5) / out_h.max(1) as f64))
                .collect();
            let sy_by_ox = (0..out_w)
                .map(|ox| sample_y((ox as f64 + 0.5) / out_w.max(1) as f64))
                .collect();
            (sx_by_oy, sy_by_ox, true)
        }
        _ => {
            let sx_by_ox = (0..out_w)
                .map(|ox| sample_x((ox as f64 + 0.5) / out_w.max(1) as f64))
                .collect();
            let sy_by_oy = (0..out_h)
                .map(|oy| sample_y((oy as f64 + 0.5) / out_h.max(1) as f64))
                .collect();
            (sx_by_ox, sy_by_oy, false)
        }
    }
}

#[inline]
fn yuv_to_rgb(y: u8, u: u8, v: u8, bt709: bool, full_range: bool) -> [u8; 3] {
    let cb = u as i32 - 128;
    let cr = v as i32 - 128;
    let (r, g, b) = if full_range {
        let c = (y as i32) << 10;
        if bt709 {
            (
                (c + 1613 * cr + 512) >> 10,
                (c - 192 * cb - 479 * cr + 512) >> 10,
                (c + 1900 * cb + 512) >> 10,
            )
        } else {
            (
                (c + 1436 * cr + 512) >> 10,
                (c - 352 * cb - 731 * cr + 512) >> 10,
                (c + 1815 * cb + 512) >> 10,
            )
        }
    } else {
        let y_lim = (y as i32 - 16).max(0);
        let c = 1192 * y_lim;
        if bt709 {
            (
                (c + 1836 * cr + 512) >> 10,
                (c - 218 * cb - 546 * cr + 512) >> 10,
                (c + 2163 * cb + 512) >> 10,
            )
        } else {
            (
                (c + 1634 * cr + 512) >> 10,
                (c - 401 * cb - 833 * cr + 512) >> 10,
                (c + 2066 * cb + 512) >> 10,
            )
        }
    };
    [clamp_u8(r), clamp_u8(g), clamp_u8(b)]
}

/// Directly subsamples an NV12 frame into packed `rgb24` at `[out_w, out_h]` without
/// allocating an intermediate full-resolution RGBA buffer.
#[allow(clippy::too_many_arguments)]
pub(crate) fn subsample_nv12_to_rgb24(
    raw: &[u8],
    y_base: isize,
    uv_base: isize,
    pitch: i32,
    geom: &PlaneGeom,
    out_w: u32,
    out_h: u32,
    dst: &mut Vec<u8>,
) -> Result<(), String> {
    let needed = (out_w as usize) * (out_h as usize) * 3;
    dst.resize(needed, 0);
    if needed == 0 || geom.coded_w == 0 || geom.coded_h == 0 {
        return Err("empty NV12 frame".into());
    }
    let pitch_is = pitch as isize;
    let cw = geom.coded_w as usize;
    let ch = geom.coded_h as usize;
    let uv_max_y = (ch / 2).saturating_sub(1);
    let uv_max_x_pair = (cw / 2).saturating_sub(1);

    let (map_a, map_b, transposed) = build_axis_maps(out_w, out_h, geom);

    for oy in 0..out_h as usize {
        let row_dst = &mut dst[oy * (out_w as usize) * 3..(oy + 1) * (out_w as usize) * 3];
        if !transposed {
            let sy = map_b[oy];
            let y_row_off = y_base + (sy as isize) * pitch_is;
            let uv_row_off = uv_base + ((sy / 2).min(uv_max_y) as isize) * pitch_is;
            if y_row_off < 0
                || uv_row_off < 0
                || (y_row_off as usize) + cw > raw.len()
                || (uv_row_off as usize) + (uv_max_x_pair * 2 + 2) > raw.len()
            {
                return Err("NV12 plane out of bounds".into());
            }
            let y_row = &raw[y_row_off as usize..(y_row_off as usize) + cw];
            let uv_row = &raw[uv_row_off as usize..(uv_row_off as usize) + uv_max_x_pair * 2 + 2];
            for (ox, &sx) in map_a.iter().enumerate() {
                let uvx = (sx / 2).min(uv_max_x_pair) * 2;
                let rgb = yuv_to_rgb(
                    y_row[sx],
                    uv_row[uvx],
                    uv_row[uvx + 1],
                    geom.is_bt709,
                    geom.is_full_range,
                );
                let di = ox * 3;
                row_dst[di..di + 3].copy_from_slice(&rgb);
            }
        } else {
            let sx = map_a[oy];
            let uvx = (sx / 2).min(uv_max_x_pair) * 2;
            for (ox, &sy) in map_b.iter().enumerate() {
                let y_off = y_base + (sy as isize) * pitch_is + (sx as isize);
                let uv_off =
                    uv_base + ((sy / 2).min(uv_max_y) as isize) * pitch_is + (uvx as isize);
                if y_off < 0
                    || uv_off < 0
                    || (y_off as usize) >= raw.len()
                    || (uv_off as usize) + 1 >= raw.len()
                {
                    return Err("NV12 rotated sample out of bounds".into());
                }
                let rgb = yuv_to_rgb(
                    raw[y_off as usize],
                    raw[uv_off as usize],
                    raw[uv_off as usize + 1],
                    geom.is_bt709,
                    geom.is_full_range,
                );
                let di = ox * 3;
                row_dst[di..di + 3].copy_from_slice(&rgb);
            }
        }
    }
    Ok(())
}

/// Directly subsamples an `MFVideoFormat_RGB32` (`BGRA` / `BGRx` in little-endian memory,
/// supporting positive or negative stride) into packed `rgb24`.
#[allow(clippy::too_many_arguments)]
pub(crate) fn subsample_rgb32_to_rgb24(
    raw: &[u8],
    scanline0_off: isize,
    pitch: i32,
    geom: &PlaneGeom,
    out_w: u32,
    out_h: u32,
    dst: &mut Vec<u8>,
) -> Result<(), String> {
    let needed = (out_w as usize) * (out_h as usize) * 3;
    dst.resize(needed, 0);
    if needed == 0 || geom.coded_w == 0 || geom.coded_h == 0 {
        return Err("empty RGB32 frame".into());
    }
    let pitch_is = pitch as isize;
    let cw_bytes = (geom.coded_w as usize) * 4;
    let (map_a, map_b, transposed) = build_axis_maps(out_w, out_h, geom);

    for oy in 0..out_h as usize {
        let row_dst = &mut dst[oy * (out_w as usize) * 3..(oy + 1) * (out_w as usize) * 3];
        if !transposed {
            let sy = map_b[oy];
            let row_off = scanline0_off + (sy as isize) * pitch_is;
            if row_off < 0 || (row_off as usize) + cw_bytes > raw.len() {
                return Err("RGB32 row out of bounds".into());
            }
            let row = &raw[row_off as usize..(row_off as usize) + cw_bytes];
            for (ox, &sx) in map_a.iter().enumerate() {
                let si = sx * 4;
                let di = ox * 3;
                // Windows MFVideoFormat_RGB32 memory order is B, G, R, x.
                row_dst[di] = row[si + 2];
                row_dst[di + 1] = row[si + 1];
                row_dst[di + 2] = row[si];
            }
        } else {
            let sx = map_a[oy];
            for (ox, &sy) in map_b.iter().enumerate() {
                let px_off = scanline0_off + (sy as isize) * pitch_is + (sx as isize) * 4;
                if px_off < 0 || (px_off as usize) + 3 >= raw.len() {
                    return Err("RGB32 rotated sample out of bounds".into());
                }
                let p = px_off as usize;
                let di = ox * 3;
                row_dst[di] = raw[p + 2];
                row_dst[di + 1] = raw[p + 1];
                row_dst[di + 2] = raw[p];
            }
        }
    }
    Ok(())
}

#[cfg(windows)]
mod win_impl {
    use std::mem::ManuallyDrop;
    use std::path::Path;

    use eframe::egui::ColorImage;
    use windows::core::{Interface, GUID, HSTRING};
    use windows::Win32::Foundation::RPC_E_CHANGED_MODE;
    use windows::Win32::Media::MediaFoundation::{
        IMF2DBuffer, IMF2DBuffer2, IMFAttributes, IMFMediaBuffer, IMFMediaType, IMFSample,
        IMFSourceReader, MF2DBuffer_LockFlags_Read, MFCreateAttributes, MFCreateMediaType,
        MFCreateSourceReaderFromURL, MFMediaType_Video, MFShutdown, MFStartup, MFVideoArea,
        MFVideoFormat_NV12, MFVideoFormat_RGB32, MFSTARTUP_LITE, MF_LOW_LATENCY,
        MF_MT_DEFAULT_STRIDE, MF_MT_FRAME_RATE, MF_MT_FRAME_SIZE, MF_MT_MAJOR_TYPE,
        MF_MT_MINIMUM_DISPLAY_APERTURE, MF_MT_PIXEL_ASPECT_RATIO, MF_MT_SUBTYPE,
        MF_MT_VIDEO_NOMINAL_RANGE, MF_MT_VIDEO_ROTATION, MF_MT_YUV_MATRIX, MF_PD_DURATION,
        MF_READWRITE_ENABLE_HARDWARE_TRANSFORMS, MF_SOURCE_READERF_CURRENTMEDIATYPECHANGED,
        MF_SOURCE_READERF_ENDOFSTREAM, MF_SOURCE_READER_ALL_STREAMS,
        MF_SOURCE_READER_ENABLE_VIDEO_PROCESSING, MF_SOURCE_READER_FIRST_VIDEO_STREAM,
        MF_SOURCE_READER_MEDIASOURCE, MF_VERSION,
    };
    use windows::Win32::System::Com::StructuredStorage::{
        PropVariantClear, PROPVARIANT, PROPVARIANT_0, PROPVARIANT_0_0,
    };
    use windows::Win32::System::Com::{CoInitializeEx, CoUninitialize, COINIT_MULTITHREADED};
    use windows::Win32::System::Variant::{VT_I4, VT_I8, VT_UI4, VT_UI8};

    use super::{
        preview_dims, subsample_nv12_to_rgb24, subsample_rgb32_to_rgb24, MfFrame, PlaneGeom,
    };

    const VIDEO_STREAM: u32 = MF_SOURCE_READER_FIRST_VIDEO_STREAM.0 as u32;
    const ALL_STREAMS: u32 = MF_SOURCE_READER_ALL_STREAMS.0 as u32;
    const MEDIA_SOURCE: u32 = MF_SOURCE_READER_MEDIASOURCE.0 as u32;

    /// Initializes COM (MTA) + Windows Media Foundation on the owning worker thread.
    pub struct MfThreadGuard {
        co_init: bool,
        mf_started: bool,
    }

    impl MfThreadGuard {
        pub fn new() -> Result<Self, String> {
            let hr = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
            let co_init = if hr.is_ok() {
                true
            } else if hr == RPC_E_CHANGED_MODE {
                false
            } else {
                return Err(format!("CoInitializeEx failed: {hr:?}"));
            };
            if let Err(e) = unsafe { MFStartup(MF_VERSION, MFSTARTUP_LITE) } {
                if co_init {
                    unsafe { CoUninitialize() };
                }
                return Err(format!("MFStartup failed: {e}"));
            }
            Ok(Self {
                co_init,
                mf_started: true,
            })
        }
    }

    impl Drop for MfThreadGuard {
        fn drop(&mut self) {
            if self.mf_started {
                let _ = unsafe { MFShutdown() };
            }
            if self.co_init {
                unsafe { CoUninitialize() };
            }
        }
    }

    fn propvariant_i64(val: i64) -> PROPVARIANT {
        let mut inner = PROPVARIANT_0_0 {
            vt: VT_I8,
            ..Default::default()
        };
        inner.Anonymous.hVal = val;
        PROPVARIANT {
            Anonymous: PROPVARIANT_0 {
                Anonymous: ManuallyDrop::new(inner),
            },
        }
    }

    unsafe fn propvariant_to_u64(pv: &mut PROPVARIANT) -> Option<u64> {
        let out = {
            let inner = &*pv.Anonymous.Anonymous;
            match inner.vt {
                VT_UI8 => Some(inner.Anonymous.uhVal),
                VT_I8 => u64::try_from(inner.Anonymous.hVal).ok(),
                VT_UI4 => Some(inner.Anonymous.ulVal as u64),
                VT_I4 => u64::try_from(inner.Anonymous.lVal).ok(),
                _ => None,
            }
        };
        let _ = PropVariantClear(pv);
        out
    }

    #[inline]
    fn unpack_u64_pair(packed: u64) -> (u32, u32) {
        ((packed >> 32) as u32, (packed & 0xFFFF_FFFF) as u32)
    }

    #[derive(Clone, Copy)]
    struct StreamMeta {
        geom: PlaneGeom,
        display_w: u32,
        display_h: u32,
        default_stride: i32,
        fps: f64,
        is_nv12: bool,
    }

    fn read_stream_meta(mt: &IMFMediaType, is_nv12: bool) -> Result<StreamMeta, String> {
        let size_u64 = unsafe { mt.GetUINT64(&MF_MT_FRAME_SIZE) }
            .map_err(|e| format!("MF_MT_FRAME_SIZE missing: {e}"))?;
        let (coded_w, coded_h) = unpack_u64_pair(size_u64);
        if coded_w == 0 || coded_h == 0 {
            return Err("MF zero frame dimensions".into());
        }

        let mut crop = (0u32, 0u32, coded_w, coded_h);
        if let Ok(blob_len) = unsafe { mt.GetBlobSize(&MF_MT_MINIMUM_DISPLAY_APERTURE) } {
            if blob_len as usize >= std::mem::size_of::<MFVideoArea>() {
                let mut buf = vec![0u8; blob_len as usize];
                if unsafe { mt.GetBlob(&MF_MT_MINIMUM_DISPLAY_APERTURE, &mut buf, None) }.is_ok() {
                    let area: MFVideoArea =
                        unsafe { std::ptr::read_unaligned(buf.as_ptr().cast::<MFVideoArea>()) };
                    let ox = area.OffsetX.value.clamp(0, coded_w.saturating_sub(2) as i16) as u32;
                    let oy = area.OffsetY.value.clamp(0, coded_h.saturating_sub(2) as i16) as u32;
                    let aw = (area.Area.cx.max(2) as u32).min(coded_w.saturating_sub(ox));
                    let ah = (area.Area.cy.max(2) as u32).min(coded_h.saturating_sub(oy));
                    if aw >= 2 && ah >= 2 {
                        crop = (ox, oy, aw, ah);
                    }
                }
            }
        }

        let mut disp_w = crop.2;
        let mut disp_h = crop.3;
        if let Ok(sar_u64) = unsafe { mt.GetUINT64(&MF_MT_PIXEL_ASPECT_RATIO) } {
            let (sn, sd) = unpack_u64_pair(sar_u64);
            if sn > 0 && sd > 0 && sn != sd {
                let ratio = sn as f64 / sd as f64;
                if ratio > 1.005 {
                    disp_w = (((disp_w as f64 * ratio) / 2.0).round() as u32 * 2).max(2);
                } else if ratio < 0.995 {
                    disp_h = (((disp_h as f64 / ratio) / 2.0).round() as u32 * 2).max(2);
                }
            }
        }

        let rotation = unsafe { mt.GetUINT32(&MF_MT_VIDEO_ROTATION) }.unwrap_or(0);
        if rotation.rem_euclid(180) == 90 {
            std::mem::swap(&mut disp_w, &mut disp_h);
        }

        let default_stride = match unsafe { mt.GetUINT32(&MF_MT_DEFAULT_STRIDE) } {
            Ok(raw_s) => raw_s as i32,
            Err(_) => {
                if is_nv12 {
                    coded_w as i32
                } else {
                    (coded_w * 4) as i32
                }
            }
        };

        let fps = match unsafe { mt.GetUINT64(&MF_MT_FRAME_RATE) } {
            Ok(fr) => {
                let (num, den) = unpack_u64_pair(fr);
                if den > 0 && num > 0 {
                    (num as f64 / den as f64).clamp(1.0, 240.0)
                } else {
                    30.0
                }
            }
            Err(_) => 30.0,
        };

        let is_bt709 = match unsafe { mt.GetUINT32(&MF_MT_YUV_MATRIX) } {
            Ok(1) => true,  // MFVideoTransferMatrix_BT709
            Ok(2) => false, // MFVideoTransferMatrix_BT601
            Ok(3) => true,  // MFVideoTransferMatrix_SMPTE240M
            _ => crop.2 >= 1280 || crop.3 >= 720,
        };

        let is_full_range = unsafe { mt.GetUINT32(&MF_MT_VIDEO_NOMINAL_RANGE) }.ok() == Some(1);

        Ok(StreamMeta {
            geom: PlaneGeom {
                coded_w,
                coded_h,
                crop_x: crop.0,
                crop_y: crop.1,
                crop_w: crop.2,
                crop_h: crop.3,
                rotation,
                is_bt709,
                is_full_range,
            },
            display_w: disp_w,
            display_h: disp_h,
            default_stride,
            fps,
            is_nv12,
        })
    }

    enum LockedKind {
        Buffer2D2(IMF2DBuffer2),
        Buffer2D(IMF2DBuffer),
        Contiguous(IMFMediaBuffer),
    }

    struct LockedSample {
        kind: LockedKind,
        raw_ptr: *const u8,
        raw_len: usize,
        scanline0: *const u8,
        pitch: i32,
    }

    impl LockedSample {
        fn lock(sample: &IMFSample, default_stride: i32, coded_h: u32) -> Result<Self, String> {
            let buf: IMFMediaBuffer = unsafe { sample.ConvertToContiguousBuffer() }
                .map_err(|e| format!("ConvertToContiguousBuffer: {e}"))?;

            if let Ok(b2) = buf.cast::<IMF2DBuffer2>() {
                let mut scan0 = std::ptr::null_mut();
                let mut pitch = 0i32;
                let mut start = std::ptr::null_mut();
                let mut len = 0u32;
                if unsafe {
                    b2.Lock2DSize(
                        MF2DBuffer_LockFlags_Read,
                        &mut scan0,
                        &mut pitch,
                        &mut start,
                        &mut len,
                    )
                }
                .is_ok()
                    && !start.is_null()
                    && len > 0
                {
                    return Ok(Self {
                        kind: LockedKind::Buffer2D2(b2),
                        raw_ptr: start as *const u8,
                        raw_len: len as usize,
                        scanline0: scan0 as *const u8,
                        pitch,
                    });
                }
            }

            if let Ok(b2) = buf.cast::<IMF2DBuffer>() {
                let mut scan0 = std::ptr::null_mut();
                let mut pitch = 0i32;
                if unsafe { b2.Lock2D(&mut scan0, &mut pitch) }.is_ok() && !scan0.is_null() {
                    let abs_p = pitch.unsigned_abs() as usize;
                    let total_bytes = abs_p * ((coded_h as usize) * 2).max(1);
                    let raw_ptr = if pitch < 0 {
                        unsafe {
                            (scan0 as *const u8).offset(-((coded_h.saturating_sub(1) as isize) * (-pitch as isize)))
                        }
                    } else {
                        scan0 as *const u8
                    };
                    return Ok(Self {
                        kind: LockedKind::Buffer2D(b2),
                        raw_ptr,
                        raw_len: total_bytes,
                        scanline0: scan0 as *const u8,
                        pitch,
                    });
                }
            }

            let mut ptr = std::ptr::null_mut();
            let mut cur_len = 0u32;
            unsafe { buf.Lock(&mut ptr, None, Some(&mut cur_len)) }
                .map_err(|e| format!("IMFMediaBuffer::Lock: {e}"))?;
            if ptr.is_null() || cur_len == 0 {
                let _ = unsafe { buf.Unlock() };
                return Err("empty locked buffer".into());
            }
            let pitch = default_stride;
            let scanline0 = if pitch < 0 {
                let abs_p = (-pitch) as isize;
                unsafe { (ptr as *const u8).offset((coded_h.saturating_sub(1) as isize) * abs_p) }
            } else {
                ptr as *const u8
            };
            Ok(Self {
                kind: LockedKind::Contiguous(buf),
                raw_ptr: ptr as *const u8,
                raw_len: cur_len as usize,
                scanline0,
                pitch,
            })
        }

        fn as_slice(&self) -> &[u8] {
            unsafe { std::slice::from_raw_parts(self.raw_ptr, self.raw_len) }
        }

        fn scanline0_offset(&self) -> isize {
            unsafe { self.scanline0.offset_from(self.raw_ptr) }
        }
    }

    impl Drop for LockedSample {
        fn drop(&mut self) {
            unsafe {
                match &self.kind {
                    LockedKind::Buffer2D2(b) => {
                        let _ = b.Unlock2D();
                    }
                    LockedKind::Buffer2D(b) => {
                        let _ = b.Unlock2D();
                    }
                    LockedKind::Contiguous(b) => {
                        let _ = b.Unlock();
                    }
                }
            }
        }
    }

    fn set_subtype_type(reader: &IMFSourceReader, subtype: &GUID) -> Result<(), String> {
        let mt = unsafe { MFCreateMediaType() }.map_err(|e| e.to_string())?;
        unsafe { mt.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video) }.map_err(|e| e.to_string())?;
        unsafe { mt.SetGUID(&MF_MT_SUBTYPE, subtype) }.map_err(|e| e.to_string())?;
        unsafe { reader.SetCurrentMediaType(VIDEO_STREAM, None, &mt) }.map_err(|e| e.to_string())
    }

    /// Persistent in-process Windows Media Foundation decoder kept open per video during scrub.
    pub struct MfScrubDecoder {
        reader: IMFSourceReader,
        meta: StreamMeta,
        duration: f64,
        last_pts: Option<f64>,
        scratch_rgb: Vec<u8>,
    }

    impl MfScrubDecoder {
        pub fn open(path: &Path) -> Result<Self, String> {
            let mut attrs: Option<IMFAttributes> = None;
            unsafe { MFCreateAttributes(&mut attrs, 4) }
                .map_err(|e| format!("MFCreateAttributes: {e}"))?;
            let attrs = attrs.ok_or("MFCreateAttributes returned null")?;
            unsafe {
                let _ = attrs.SetUINT32(&MF_READWRITE_ENABLE_HARDWARE_TRANSFORMS, 1);
                let _ = attrs.SetUINT32(&MF_SOURCE_READER_ENABLE_VIDEO_PROCESSING, 1);
                let _ = attrs.SetUINT32(&MF_LOW_LATENCY, 1);
            }

            let url = HSTRING::from(path.as_os_str());
            let reader = unsafe { MFCreateSourceReaderFromURL(&url, &attrs) }
                .map_err(|e| format!("MFCreateSourceReaderFromURL: {e}"))?;

            unsafe {
                reader
                    .SetStreamSelection(ALL_STREAMS, false)
                    .map_err(|e| format!("deselect all streams: {e}"))?;
                reader
                    .SetStreamSelection(VIDEO_STREAM, true)
                    .map_err(|e| format!("select video stream: {e}"))?;
            }

            let is_nv12 = if set_subtype_type(&reader, &MFVideoFormat_NV12).is_ok() {
                true
            } else {
                set_subtype_type(&reader, &MFVideoFormat_RGB32)
                    .map_err(|e| format!("set MF RGB32 fallback: {e}"))?;
                false
            };

            let negotiated = unsafe { reader.GetCurrentMediaType(VIDEO_STREAM) }
                .map_err(|e| format!("GetCurrentMediaType: {e}"))?;
            let meta = read_stream_meta(&negotiated, is_nv12)?;

            let duration = match unsafe { reader.GetPresentationAttribute(MEDIA_SOURCE, &MF_PD_DURATION) } {
                Ok(mut pv) => unsafe { propvariant_to_u64(&mut pv) }
                    .map(|ns100| ns100 as f64 / 10_000_000.0)
                    .filter(|d| d.is_finite() && *d > 0.0)
                    .unwrap_or(0.0),
                Err(_) => 0.0,
            };

            Ok(Self {
                reader,
                meta,
                duration,
                last_pts: None,
                scratch_rgb: Vec::new(),
            })
        }

        pub fn duration(&self) -> f64 {
            self.duration
        }

        pub fn display_dims(&self) -> [u32; 2] {
            [self.meta.display_w, self.meta.display_h]
        }

        fn refresh_media_type(&mut self) {
            if let Ok(mt) = unsafe { self.reader.GetCurrentMediaType(VIDEO_STREAM) } {
                let is_nv12 = unsafe { mt.GetGUID(&MF_MT_SUBTYPE) }
                    .map(|g| g == MFVideoFormat_NV12)
                    .unwrap_or(self.meta.is_nv12);
                if let Ok(new_meta) = read_stream_meta(&mt, is_nv12) {
                    self.meta = new_meta;
                }
            }
        }

        /// Seeks and decodes one downscaled preview frame at `target_t` seconds.
        ///
        /// When `exact` is `false`, stops on the first post-seek decoded frame (fast
        /// keyframe seek, or glides forward without seeking when within `+0.50 s` of
        /// the previous cursor timestamp). When `exact` is `true`, advances to the
        /// closest frame within half a frame period of `target_t`.
        pub fn decode_at(
            &mut self,
            target_t: f64,
            max_long_side: u32,
            exact: bool,
            cancel_check: &dyn Fn() -> bool,
        ) -> Result<MfFrame, String> {
            if cancel_check() {
                return Err("canceled".into());
            }
            let target = if self.duration > 0.02 {
                target_t.clamp(0.0, (self.duration - 0.015).max(0.0))
            } else {
                target_t.max(0.0)
            };

            let glide_window = if exact { 3.5 } else { 0.50 };
            let can_glide = self
                .last_pts
                .is_some_and(|lp| target >= lp && (target - lp) <= glide_window);

            if !can_glide {
                let pos_100ns = (target * 10_000_000.0).round().max(0.0) as i64;
                let pv = propvariant_i64(pos_100ns);
                unsafe { self.reader.SetCurrentPosition(&GUID::zeroed(), &pv) }
                    .map_err(|e| format!("SetCurrentPosition: {e}"))?;
                self.last_pts = None;
            }

            let half_frame = (0.5 / self.meta.fps.max(1.0)).clamp(0.004, 0.025);
            let max_reads = if exact {
                150usize
            } else if can_glide {
                18usize
            } else {
                4usize
            };

            let mut best_sample: Option<(f64, IMFSample)> = None;
            let mut best_err = f64::MAX;

            for _ in 0..max_reads {
                if cancel_check() {
                    return Err("canceled".into());
                }
                let mut flags = 0u32;
                let mut ts_100ns = 0i64;
                let mut sample: Option<IMFSample> = None;
                unsafe {
                    self.reader.ReadSample(
                        VIDEO_STREAM,
                        0,
                        None,
                        Some(&mut flags),
                        Some(&mut ts_100ns),
                        Some(&mut sample),
                    )
                }
                .map_err(|e| format!("ReadSample: {e}"))?;

                if (flags & MF_SOURCE_READERF_CURRENTMEDIATYPECHANGED.0 as u32) != 0 {
                    self.refresh_media_type();
                }

                if let Some(s) = sample {
                    let pts = (ts_100ns.max(0) as f64) / 10_000_000.0;
                    self.last_pts = Some(pts);
                    let err = (pts - target).abs();
                    if err <= best_err {
                        best_err = err;
                        best_sample = Some((pts, s));
                    }
                    if (!exact && (!can_glide || pts >= target - half_frame))
                        || (exact && pts >= target - half_frame)
                    {
                        break;
                    }
                }

                if (flags & MF_SOURCE_READERF_ENDOFSTREAM.0 as u32) != 0 {
                    break;
                }
            }

            let (pts, sample) = best_sample.ok_or_else(|| "MF produced no sample".to_string())?;
            if cancel_check() {
                return Err("canceled".into());
            }

            let locked = LockedSample::lock(&sample, self.meta.default_stride, self.meta.geom.coded_h)?;
            let raw = locked.as_slice();
            let scan0 = locked.scanline0_offset();
            let [out_w, out_h] =
                preview_dims(self.meta.display_w, self.meta.display_h, max_long_side);

            if self.meta.is_nv12 {
                let pitch = if locked.pitch != 0 {
                    locked.pitch
                } else {
                    self.meta.default_stride
                };
                let abs_p = pitch.unsigned_abs() as usize;
                let avail = raw.len().saturating_sub(scan0.max(0) as usize);
                let total_rows = avail.checked_div(abs_p).unwrap_or(0);
                let ch = self.meta.geom.coded_h as usize;
                let y_rows = if avail == total_rows * abs_p
                    && total_rows >= ch + ch / 2
                    && total_rows.is_multiple_of(3)
                {
                    (total_rows * 2 / 3).min(total_rows.saturating_sub(ch.div_ceil(2)))
                } else {
                    ch
                };
                let uv_base = scan0 + (y_rows as isize) * (pitch as isize);
                subsample_nv12_to_rgb24(
                    raw,
                    scan0,
                    uv_base,
                    pitch,
                    &self.meta.geom,
                    out_w,
                    out_h,
                    &mut self.scratch_rgb,
                )?;
            } else {
                let pitch = if locked.pitch != 0 {
                    locked.pitch
                } else {
                    self.meta.default_stride
                };
                subsample_rgb32_to_rgb24(
                    raw,
                    scan0,
                    pitch,
                    &self.meta.geom,
                    out_w,
                    out_h,
                    &mut self.scratch_rgb,
                )?;
            }

            drop(locked);
            Ok(MfFrame {
                rgb: self.scratch_rgb.clone(),
                width: out_w,
                height: out_h,
                pts,
            })
        }
    }

    /// Fast in-process single video thumbnail + duration extraction via Media Foundation.
    pub fn mf_decode_thumbnail(
        path: &Path,
        max_long_side: u32,
    ) -> Option<(ColorImage, Option<f64>)> {
        let _guard = MfThreadGuard::new().ok()?;
        let mut dec = MfScrubDecoder::open(path).ok()?;
        let dur = dec.duration();
        let seek_t = if dur > 3.0 {
            (dur * 0.1).clamp(0.5, 5.0)
        } else if dur > 0.5 {
            0.25
        } else {
            0.0
        };
        let never = || false;
        let frame = dec
            .decode_at(seek_t, max_long_side, false, &never)
            .or_else(|_| dec.decode_at(0.0, max_long_side, false, &never))
            .ok()?;
        let ci = ColorImage::from_rgb([frame.width as usize, frame.height as usize], &frame.rgb);
        let dur_opt = (dur.is_finite() && dur > 0.0).then_some(dur);
        Some((ci, dur_opt))
    }
}

#[cfg(not(windows))]
mod win_impl {
    use std::path::Path;

    use eframe::egui::ColorImage;

    use super::MfFrame;

    pub struct MfThreadGuard;

    impl MfThreadGuard {
        pub fn new() -> Result<Self, String> {
            Err("Media Foundation is only available on Windows".into())
        }
    }

    pub struct MfScrubDecoder;

    impl MfScrubDecoder {
        pub fn open(_path: &Path) -> Result<Self, String> {
            Err("Media Foundation is only available on Windows".into())
        }

        pub fn duration(&self) -> f64 {
            0.0
        }

        pub fn display_dims(&self) -> [u32; 2] {
            [0, 0]
        }

        pub fn decode_at(
            &mut self,
            _target_t: f64,
            _max_long_side: u32,
            _exact: bool,
            _cancel_check: &dyn Fn() -> bool,
        ) -> Result<MfFrame, String> {
            Err("Media Foundation is only available on Windows".into())
        }
    }

    pub fn mf_decode_thumbnail(
        _path: &Path,
        _max_long_side: u32,
    ) -> Option<(ColorImage, Option<f64>)> {
        None
    }
}

pub use win_impl::{mf_decode_thumbnail, MfScrubDecoder, MfThreadGuard};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn subsample_nv12_handles_crop_colorimetry_and_rotation() {
        let mut raw = vec![0u8; 8 * 8 + 8 * 4];
        for y in 0..8 {
            for x in 0..8 {
                raw[y * 8 + x] = if x >= 4 { 180 } else { 24 };
            }
        }
        let uv_off = 64;
        for y in 0..4 {
            for x in 0..4 {
                let i = uv_off + y * 8 + x * 2;
                if x >= 2 {
                    raw[i] = 90;
                    raw[i + 1] = 200;
                } else {
                    raw[i] = 128;
                    raw[i + 1] = 128;
                }
            }
        }
        let geom = PlaneGeom {
            coded_w: 8,
            coded_h: 8,
            crop_x: 0,
            crop_y: 0,
            crop_w: 8,
            crop_h: 8,
            rotation: 0,
            is_bt709: true,
            is_full_range: false,
        };
        let mut dst = Vec::new();
        subsample_nv12_to_rgb24(&raw, 0, uv_off as isize, 8, &geom, 4, 4, &mut dst).unwrap();
        assert_eq!(dst.len(), 4 * 4 * 3);
        let left_r = dst[0];
        let right_r = dst[3 * 3];
        assert!(right_r > left_r + 120, "left={left_r}, right={right_r}");

        let rot90 = PlaneGeom {
            rotation: 90,
            ..geom
        };
        subsample_nv12_to_rgb24(&raw, 0, uv_off as isize, 8, &rot90, 4, 4, &mut dst).unwrap();
        let top_left_r = dst[0];
        let bot_left_r = dst[(3 * 4) * 3];
        assert!(bot_left_r > top_left_r + 120, "top_left={top_left_r}, bot_left={bot_left_r}");
    }

    #[test]
    fn subsample_rgb32_handles_positive_and_negative_stride() {
        let (w, h) = (4usize, 4usize);
        let mut top_down = vec![0u8; w * h * 4];
        for y in 0..2 {
            for x in 0..w {
                let p = (y * w + x) * 4;
                top_down[p] = 255; // B
                top_down[p + 3] = 255;
            }
        }
        for y in 2..4 {
            for x in 0..w {
                let p = (y * w + x) * 4;
                top_down[p + 2] = 255; // R
                top_down[p + 3] = 255;
            }
        }
        let geom = PlaneGeom {
            coded_w: 4,
            coded_h: 4,
            crop_x: 0,
            crop_y: 0,
            crop_w: 4,
            crop_h: 4,
            rotation: 0,
            is_bt709: true,
            is_full_range: true,
        };
        let mut dst = Vec::new();
        subsample_rgb32_to_rgb24(&top_down, 0, (w * 4) as i32, &geom, 2, 2, &mut dst).unwrap();
        assert_eq!(&dst[0..3], &[0, 0, 255]);
        assert_eq!(&dst[6..9], &[255, 0, 0]);

        let scan0 = ((h - 1) * w * 4) as isize;
        subsample_rgb32_to_rgb24(&top_down, scan0, -((w * 4) as i32), &geom, 2, 2, &mut dst)
            .unwrap();
        assert_eq!(&dst[0..3], &[255, 0, 0]);
        assert_eq!(&dst[6..9], &[0, 0, 255]);
    }
}
