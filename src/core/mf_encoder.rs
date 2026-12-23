//! Zero-copy hardware H.264 encoding with Windows Media Foundation.
//!
//! Path of a frame:
//! 1. The compositor (wgpu / D3D12) copies the Program canvas into a ring of
//!    textures that we create here on a D3D11 device and share by NT handle.
//! 2. The D3D11 video processor converts that RGBA texture to NV12
//!    (Settings → Video colour space and range) on the GPU.
//! 3. The GPU's hardware H.264 encoder MFT (NVENC / AMF / QuickSync, whichever
//!    the adapter has) encodes the NV12 texture directly from video memory.
//! 4. Only the compressed bitstream (~MB/s) reaches the CPU; FFmpeg just muxes
//!    it (`-c:v copy`) into FLV/MKV.
//!
//! All D3D11/MF objects live here and use `windows` 0.62; the rest of the app
//! only sees raw handle values (`SharedTextures`).

use super::capture::SharedTextures;
use std::ffi::c_void;
use std::io::Write;
use std::mem::ManuallyDrop;
use std::sync::mpsc::{sync_channel, Receiver, SyncSender};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use win62::core::{Interface, GUID};
use win62::Win32::Foundation::{HMODULE, LUID};
use win62::Win32::Graphics::Direct3D::{
    D3D_DRIVER_TYPE_UNKNOWN, D3D_FEATURE_LEVEL_11_0, D3D_FEATURE_LEVEL_11_1,
};
use win62::Win32::Graphics::Direct3D11::{
    D3D11CreateDevice, ID3D11Device, ID3D11DeviceContext, ID3D11Multithread, ID3D11Texture2D,
    ID3D11VideoContext, ID3D11VideoContext1, ID3D11VideoDevice, ID3D11VideoProcessor,
    ID3D11VideoProcessorEnumerator, ID3D11VideoProcessorInputView, ID3D11VideoProcessorOutputView,
    D3D11_BIND_RENDER_TARGET, D3D11_BIND_SHADER_RESOURCE, D3D11_BIND_VIDEO_ENCODER,
    D3D11_CREATE_DEVICE_BGRA_SUPPORT, D3D11_CREATE_DEVICE_VIDEO_SUPPORT,
    D3D11_RESOURCE_MISC_SHARED, D3D11_RESOURCE_MISC_SHARED_NTHANDLE, D3D11_SDK_VERSION,
    D3D11_TEX2D_VPIV, D3D11_TEX2D_VPOV, D3D11_TEXTURE2D_DESC, D3D11_USAGE_DEFAULT,
    D3D11_VIDEO_FRAME_FORMAT_PROGRESSIVE, D3D11_VIDEO_PROCESSOR_CONTENT_DESC,
    D3D11_VIDEO_PROCESSOR_INPUT_VIEW_DESC, D3D11_VIDEO_PROCESSOR_INPUT_VIEW_DESC_0,
    D3D11_VIDEO_PROCESSOR_OUTPUT_VIEW_DESC, D3D11_VIDEO_PROCESSOR_OUTPUT_VIEW_DESC_0,
    D3D11_VIDEO_PROCESSOR_STREAM, D3D11_VIDEO_USAGE_OPTIMAL_SPEED, D3D11_VPIV_DIMENSION_TEXTURE2D,
    D3D11_VPOV_DIMENSION_TEXTURE2D,
};
use win62::Win32::Graphics::Dxgi::Common::{
    DXGI_COLOR_SPACE_RGB_FULL_G22_NONE_P709, DXGI_COLOR_SPACE_YCBCR_FULL_G22_LEFT_P601,
    DXGI_COLOR_SPACE_YCBCR_FULL_G22_LEFT_P709, DXGI_COLOR_SPACE_YCBCR_STUDIO_G22_LEFT_P601,
    DXGI_COLOR_SPACE_YCBCR_STUDIO_G22_LEFT_P709, DXGI_FORMAT_NV12, DXGI_FORMAT_R8G8B8A8_UNORM,
    DXGI_RATIONAL, DXGI_SAMPLE_DESC,
};
use win62::Win32::Graphics::Dxgi::{
    CreateDXGIFactory1, IDXGIAdapter, IDXGIFactory4, IDXGIResource1,
};
use win62::Win32::Media::MediaFoundation::{
    eAVEncCommonRateControlMode_CBR, eAVEncH264VProfile_High, eAVEncH265VProfile_Main_420_8,
    CODECAPI_AVEncCommonMeanBitRate, CODECAPI_AVEncCommonRateControlMode,
    CODECAPI_AVEncMPVDefaultBPictureCount, CODECAPI_AVEncMPVGOPSize, CODECAPI_AVLowLatencyMode,
    ICodecAPI, IMFActivate, IMFMediaEventGenerator, IMFMediaType, IMFTransform,
    MFCreateDXGIDeviceManager, MFCreateDXGISurfaceBuffer, MFCreateMediaType, MFCreateSample,
    MFMediaType_Video, MFNominalRange_0_255, MFNominalRange_16_235, MFStartup, MFTEnumEx,
    MFVideoFormat_H264, MFVideoFormat_HEVC, MFVideoFormat_NV12, MFVideoInterlace_Progressive,
    MFVideoPrimaries_BT709, MFVideoPrimaries_SMPTE170M, MFVideoTransFunc_709,
    MFVideoTransFunc_sRGB, MFVideoTransferMatrix_BT601, MFVideoTransferMatrix_BT709,
    MEDIA_EVENT_GENERATOR_GET_EVENT_FLAGS, MFT_CATEGORY_VIDEO_ENCODER, MFT_ENUM_FLAG_HARDWARE,
    MFT_ENUM_FLAG_SORTANDFILTER, MFT_MESSAGE_COMMAND_DRAIN, MFT_MESSAGE_NOTIFY_BEGIN_STREAMING,
    MFT_MESSAGE_NOTIFY_END_OF_STREAM, MFT_MESSAGE_NOTIFY_START_OF_STREAM,
    MFT_MESSAGE_SET_D3D_MANAGER, MFT_OUTPUT_DATA_BUFFER, MFT_REGISTER_TYPE_INFO,
    MF_E_TRANSFORM_STREAM_CHANGE, MF_MT_AVG_BITRATE, MF_MT_FRAME_RATE, MF_MT_FRAME_SIZE,
    MF_MT_INTERLACE_MODE, MF_MT_MAJOR_TYPE, MF_MT_MPEG2_PROFILE, MF_MT_MPEG_SEQUENCE_HEADER,
    MF_MT_PIXEL_ASPECT_RATIO, MF_MT_SUBTYPE, MF_MT_TRANSFER_FUNCTION, MF_MT_VIDEO_NOMINAL_RANGE,
    MF_MT_VIDEO_PRIMARIES, MF_MT_YUV_MATRIX, MF_TRANSFORM_ASYNC_UNLOCK,
};
use win62::Win32::System::Com::{CoInitializeEx, CoTaskMemFree, COINIT_MULTITHREADED};
use win62::Win32::System::Variant::VARIANT;

/// Canvas copies in flight between the compositor and the encoders.
pub const RING_SLOTS: usize = 4;
/// NV12 textures per encoder (the MFT may hold a few while encoding).
const NV12_POOL: usize = 8;
/// MF_VERSION (MF_SDK_VERSION 0x0002 << 16 | MF_API_VERSION 0x0070).
const MF_VERSION: u32 = 0x0002_0070;
// Media event types (MediaEventType values).
const ME_TRANSFORM_NEED_INPUT: u32 = 601;
const ME_TRANSFORM_HAVE_OUTPUT: u32 = 602;
const ME_TRANSFORM_DRAIN_COMPLETE: u32 = 603;

type Res<T> = Result<T, String>;

fn e(err: win62::core::Error) -> String {
    err.to_string()
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|p| p.into_inner())
}

struct VideoInner {
    vdev: ID3D11VideoDevice,
    vctx: ID3D11VideoContext,
    /// One converter per encoded size (outputs can have their own size).
    scalers: std::collections::HashMap<(u32, u32), Scaler>,
    ring: Vec<ID3D11Texture2D>,
    /// Ring (canvas) size and frame rate, for new scalers.
    in_size: (u32, u32),
    rate: DXGI_RATIONAL,
    _ctx: ID3D11DeviceContext,
}

/// Canvas (RGBA) → NV12 at one output size, with views of the ring.
struct Scaler {
    venum: ID3D11VideoProcessorEnumerator,
    vp: ID3D11VideoProcessor,
    ring_views: Vec<ID3D11VideoProcessorInputView>,
}

impl VideoInner {
    /// The converter for `size`, made on first use.
    fn scaler(&mut self, size: (u32, u32)) -> Res<&Scaler> {
        if !self.scalers.contains_key(&size) {
            let s = unsafe { self.make_scaler(size)? };
            self.scalers.insert(size, s);
        }
        self.scalers
            .get(&size)
            .ok_or_else(|| "no scaler".to_string())
    }

    unsafe fn make_scaler(&self, (width, height): (u32, u32)) -> Res<Scaler> {
        let content = D3D11_VIDEO_PROCESSOR_CONTENT_DESC {
            InputFrameFormat: D3D11_VIDEO_FRAME_FORMAT_PROGRESSIVE,
            InputFrameRate: self.rate,
            InputWidth: self.in_size.0,
            InputHeight: self.in_size.1,
            OutputFrameRate: self.rate,
            OutputWidth: width,
            OutputHeight: height,
            Usage: D3D11_VIDEO_USAGE_OPTIMAL_SPEED,
        };
        let venum = self
            .vdev
            .CreateVideoProcessorEnumerator(&content)
            .map_err(e)?;
        let vp = self.vdev.CreateVideoProcessor(&venum, 0).map_err(e)?;
        // sRGB full-range RGB in → YCbCr out in Settings → Video's colour
        // space and range (BT.709 limited by default).
        if let Ok(vctx1) = self.vctx.cast::<ID3D11VideoContext1>() {
            vctx1.VideoProcessorSetStreamColorSpace1(
                &vp,
                0,
                DXGI_COLOR_SPACE_RGB_FULL_G22_NONE_P709,
            );
            let full = super::video::color_range().is_full();
            let out = match (super::video::color_space(), full) {
                (super::video::ColorSpace::Rec601, false) => {
                    DXGI_COLOR_SPACE_YCBCR_STUDIO_G22_LEFT_P601
                }
                (super::video::ColorSpace::Rec601, true) => {
                    DXGI_COLOR_SPACE_YCBCR_FULL_G22_LEFT_P601
                }
                (_, false) => DXGI_COLOR_SPACE_YCBCR_STUDIO_G22_LEFT_P709,
                (_, true) => DXGI_COLOR_SPACE_YCBCR_FULL_G22_LEFT_P709,
            };
            vctx1.VideoProcessorSetOutputColorSpace1(&vp, out);
        }
        let ivd = D3D11_VIDEO_PROCESSOR_INPUT_VIEW_DESC {
            FourCC: 0,
            ViewDimension: D3D11_VPIV_DIMENSION_TEXTURE2D,
            Anonymous: D3D11_VIDEO_PROCESSOR_INPUT_VIEW_DESC_0 {
                Texture2D: D3D11_TEX2D_VPIV {
                    MipSlice: 0,
                    ArraySlice: 0,
                },
            },
        };
        let mut ring_views = Vec::new();
        for tex in &self.ring {
            let mut view = None;
            self.vdev
                .CreateVideoProcessorInputView(tex, &venum, &ivd, Some(&mut view))
                .map_err(e)?;
            ring_views.push(view.ok_or("no input view")?);
        }
        Ok(Scaler {
            venum,
            vp,
            ring_views,
        })
    }
}

/// What a hardware session encodes.
#[derive(Clone, Copy, Debug)]
pub struct SessionParams {
    /// Encoded size (even numbers).
    pub size: (u32, u32),
    pub bitrate_kbps: u32,
    pub keyint_sec: u32,
    /// HEVC (H.265) instead of H.264.
    pub hevc: bool,
}

/// Shared D3D11 device, video processor and canvas ring for all hardware
/// encoder sessions (one stream + one recording can share it).
pub struct HwVideo {
    device: ID3D11Device,
    inner: Mutex<VideoInner>,
    /// What the compositor needs to copy the canvas into the ring.
    pub ring: Arc<SharedTextures>,
    /// Encoded size (output resolution); the ring is canvas-sized and the
    /// video processor scales between them.
    width: u32,
    height: u32,
    /// Frame rate as a fraction.
    fps_num: u32,
    fps_den: u32,
}

// D3D11 devices are free-threaded and the device is multithread-protected;
// the immediate/video context is only used under `inner`'s lock.
unsafe impl Send for HwVideo {}
unsafe impl Sync for HwVideo {}

impl HwVideo {
    /// Create on the same GPU as the compositor (`luid` from its D3D12 device),
    /// otherwise shared handles can't be opened.
    /// `canvas`: ring size (what the compositor copies); `output`: encoded
    /// size; `fps`: (numerator, denominator).
    pub fn new(
        luid: (u32, i32),
        canvas: (u32, u32),
        output: (u32, u32),
        fps: (u32, u32),
    ) -> Res<Self> {
        let (in_w, in_h) = canvas;
        let (width, height) = output;
        let (fps_num, fps_den) = (fps.0.max(1), fps.1.max(1));
        static GENERATION: std::sync::atomic::AtomicU64 =
            std::sync::atomic::AtomicU64::new(1 << 40);
        unsafe {
            let factory: IDXGIFactory4 = CreateDXGIFactory1().map_err(e)?;
            let adapter: IDXGIAdapter = factory
                .EnumAdapterByLuid(LUID {
                    LowPart: luid.0,
                    HighPart: luid.1,
                })
                .map_err(e)?;

            let mut device = None;
            let mut ctx = None;
            D3D11CreateDevice(
                &adapter,
                D3D_DRIVER_TYPE_UNKNOWN,
                HMODULE::default(),
                D3D11_CREATE_DEVICE_BGRA_SUPPORT | D3D11_CREATE_DEVICE_VIDEO_SUPPORT,
                Some(&[D3D_FEATURE_LEVEL_11_1, D3D_FEATURE_LEVEL_11_0]),
                D3D11_SDK_VERSION,
                Some(&mut device),
                None,
                Some(&mut ctx),
            )
            .map_err(e)?;
            let device: ID3D11Device = device.ok_or("D3D11CreateDevice returned no device")?;
            let ctx: ID3D11DeviceContext = ctx.ok_or("D3D11CreateDevice returned no context")?;
            // Media Foundation uses the device from its own threads.
            if let Ok(mt) = device.cast::<ID3D11Multithread>() {
                let _ = mt.SetMultithreadProtected(true);
            }

            let vdev: ID3D11VideoDevice = device.cast().map_err(e)?;
            let vctx: ID3D11VideoContext = ctx.cast().map_err(e)?;
            let rate = DXGI_RATIONAL {
                Numerator: fps_num,
                Denominator: fps_den,
            };

            // Canvas ring, shared with the compositor.
            let desc = D3D11_TEXTURE2D_DESC {
                Width: in_w,
                Height: in_h,
                MipLevels: 1,
                ArraySize: 1,
                Format: DXGI_FORMAT_R8G8B8A8_UNORM,
                SampleDesc: DXGI_SAMPLE_DESC {
                    Count: 1,
                    Quality: 0,
                },
                Usage: D3D11_USAGE_DEFAULT,
                BindFlags: (D3D11_BIND_SHADER_RESOURCE.0 | D3D11_BIND_RENDER_TARGET.0) as u32,
                CPUAccessFlags: 0,
                MiscFlags: (D3D11_RESOURCE_MISC_SHARED.0 | D3D11_RESOURCE_MISC_SHARED_NTHANDLE.0)
                    as u32,
            };
            let mut ring = Vec::new();
            let mut handles = Vec::new();
            for _ in 0..RING_SLOTS {
                let mut tex = None;
                device
                    .CreateTexture2D(&desc, None, Some(&mut tex))
                    .map_err(e)?;
                let tex: ID3D11Texture2D = tex.ok_or("CreateTexture2D returned nothing")?;
                let res: IDXGIResource1 = tex.cast().map_err(e)?;
                let handle = res
                    .CreateSharedHandle(None, 0x8000_0001, win62::core::PCWSTR::null())
                    .map_err(e)?;
                handles.push(handle.0 as isize);
                ring.push(tex);
            }

            let mut inner = VideoInner {
                vdev,
                vctx,
                scalers: std::collections::HashMap::new(),
                ring,
                in_size: (in_w, in_h),
                rate,
                _ctx: ctx,
            };
            // The usual size now, so a GPU that can't convert fails early.
            inner.scaler((width, height))?;

            Ok(Self {
                device,
                inner: Mutex::new(inner),
                ring: Arc::new(SharedTextures {
                    generation: GENERATION.fetch_add(1, std::sync::atomic::Ordering::Relaxed),
                    width: in_w,
                    height: in_h,
                    handles,
                }),
                width,
                height,
                fps_num,
                fps_den,
            })
        }
    }

    /// Settings → Video's output size (sessions may use another).
    pub fn output_size(&self) -> (u32, u32) {
        (self.width, self.height)
    }

    fn nv12_texture(
        &self,
        (width, height): (u32, u32),
    ) -> Res<(ID3D11Texture2D, ID3D11VideoProcessorOutputView)> {
        unsafe {
            let desc = D3D11_TEXTURE2D_DESC {
                Width: width,
                Height: height,
                MipLevels: 1,
                ArraySize: 1,
                Format: DXGI_FORMAT_NV12,
                SampleDesc: DXGI_SAMPLE_DESC {
                    Count: 1,
                    Quality: 0,
                },
                Usage: D3D11_USAGE_DEFAULT,
                BindFlags: (D3D11_BIND_RENDER_TARGET.0 | D3D11_BIND_VIDEO_ENCODER.0) as u32,
                CPUAccessFlags: 0,
                MiscFlags: 0,
            };
            let mut tex = None;
            self.device
                .CreateTexture2D(&desc, None, Some(&mut tex))
                .map_err(e)?;
            let tex: ID3D11Texture2D = tex.ok_or("CreateTexture2D returned nothing")?;

            let mut inner = lock(&self.inner);
            let vdev = inner.vdev.clone();
            let venum = inner.scaler((width, height))?.venum.clone();
            let ovd = D3D11_VIDEO_PROCESSOR_OUTPUT_VIEW_DESC {
                ViewDimension: D3D11_VPOV_DIMENSION_TEXTURE2D,
                Anonymous: D3D11_VIDEO_PROCESSOR_OUTPUT_VIEW_DESC_0 {
                    Texture2D: D3D11_TEX2D_VPOV { MipSlice: 0 },
                },
            };
            let mut view = None;
            vdev.CreateVideoProcessorOutputView(&tex, &venum, &ovd, Some(&mut view))
                .map_err(e)?;
            Ok((tex, view.ok_or("no output view")?))
        }
    }

    /// GPU colour conversion: ring slot (RGBA) → NV12 texture of `size`.
    fn convert(
        &self,
        slot: usize,
        out: &ID3D11VideoProcessorOutputView,
        size: (u32, u32),
    ) -> Res<()> {
        let mut inner = lock(&self.inner);
        let (vp, input) = {
            let sc = inner.scaler(size)?;
            let input = sc.ring_views.get(slot).ok_or("bad ring slot")?.clone();
            (sc.vp.clone(), input)
        };
        let mut streams = [D3D11_VIDEO_PROCESSOR_STREAM {
            Enable: true.into(),
            OutputIndex: 0,
            InputFrameOrField: 0,
            PastFrames: 0,
            FutureFrames: 0,
            ppPastSurfaces: std::ptr::null_mut(),
            pInputSurface: ManuallyDrop::new(Some(input)),
            ppFutureSurfaces: std::ptr::null_mut(),
            ppPastSurfacesRight: std::ptr::null_mut(),
            pInputSurfaceRight: ManuallyDrop::new(None),
            ppFutureSurfacesRight: std::ptr::null_mut(),
        }];
        let result = unsafe { inner.vctx.VideoProcessorBlt(&vp, out, 0, &streams) };
        unsafe {
            ManuallyDrop::drop(&mut streams[0].pInputSurface);
            ManuallyDrop::drop(&mut streams[0].pInputSurfaceRight);
        }
        result.map_err(e)
    }
}

/// Start a hardware encoder session on its own thread.
///
/// Frames arrive as ring-slot indices (one per output frame). Encoded H.264
/// (Annex B) is written to `out`. `on_first_input` fires when the first frame
/// is submitted, which starts the session's A/V clock. Returns once the
/// encoder is configured (or with the reason it couldn't be).
///
/// `rate` (kbps) can be changed while it runs: the encoder follows it
/// (adaptive bitrate), if the encoder supports changing it on the fly.
pub fn spawn_session(
    hw: Arc<HwVideo>,
    params: SessionParams,
    rate: Arc<std::sync::atomic::AtomicU32>,
    out: Box<dyn Write + Send>,
    on_first_input: Box<dyn FnOnce() + Send>,
) -> Res<SyncSender<usize>> {
    let (tx, rx) = sync_channel::<usize>(2);
    let (ready_tx, ready_rx) = sync_channel::<Res<()>>(1);
    std::thread::Builder::new()
        .name("mf-encoder".into())
        .spawn(move || {
            if let Err(err) = run_session(hw, params, rate, out, on_first_input, rx, &ready_tx) {
                // Setup errors are reported through `ready_tx`; runtime errors here.
                let _ = ready_tx.try_send(Err(err.clone()));
                eprintln!("hardware encoder stopped: {err}");
            }
        })
        .map_err(|err| err.to_string())?;
    match ready_rx.recv_timeout(Duration::from_secs(10)) {
        Ok(Ok(())) => Ok(tx),
        Ok(Err(err)) => Err(err),
        Err(_) => Err("hardware encoder didn't start in time".into()),
    }
}

fn set_codec(api: &ICodecAPI, key: &GUID, value: VARIANT) {
    // Best effort: not every encoder supports every knob.
    unsafe {
        let _ = api.SetValue(key, &value);
    }
}

fn media_type(subtype: &GUID, w: u32, h: u32, fps: (u32, u32)) -> Res<IMFMediaType> {
    unsafe {
        let t = MFCreateMediaType().map_err(e)?;
        t.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)
            .map_err(e)?;
        t.SetGUID(&MF_MT_SUBTYPE, subtype).map_err(e)?;
        t.SetUINT64(&MF_MT_FRAME_SIZE, ((w as u64) << 32) | h as u64)
            .map_err(e)?;
        t.SetUINT64(&MF_MT_FRAME_RATE, ((fps.0 as u64) << 32) | fps.1 as u64)
            .map_err(e)?;
        t.SetUINT64(&MF_MT_PIXEL_ASPECT_RATIO, (1u64 << 32) | 1)
            .map_err(e)?;
        t.SetUINT32(&MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive.0 as u32)
            .map_err(e)?;
        // Colour space and range, matching the video processor's output.
        let (primaries, transfer, matrix) = match super::video::color_space() {
            super::video::ColorSpace::Rec709 => (
                MFVideoPrimaries_BT709.0,
                MFVideoTransFunc_709.0,
                MFVideoTransferMatrix_BT709.0,
            ),
            super::video::ColorSpace::Rec601 => (
                MFVideoPrimaries_SMPTE170M.0,
                MFVideoTransFunc_709.0,
                MFVideoTransferMatrix_BT601.0,
            ),
            super::video::ColorSpace::Srgb => (
                MFVideoPrimaries_BT709.0,
                MFVideoTransFunc_sRGB.0,
                MFVideoTransferMatrix_BT709.0,
            ),
        };
        let range = if super::video::color_range().is_full() {
            MFNominalRange_0_255.0
        } else {
            MFNominalRange_16_235.0
        };
        let _ = t.SetUINT32(&MF_MT_VIDEO_PRIMARIES, primaries as u32);
        let _ = t.SetUINT32(&MF_MT_TRANSFER_FUNCTION, transfer as u32);
        let _ = t.SetUINT32(&MF_MT_YUV_MATRIX, matrix as u32);
        let _ = t.SetUINT32(&MF_MT_VIDEO_NOMINAL_RANGE, range as u32);
        Ok(t)
    }
}

/// The encoded format's subtype and name.
fn codec_of(params: &SessionParams) -> (GUID, &'static str) {
    if params.hevc {
        (MFVideoFormat_HEVC, "HEVC")
    } else {
        (MFVideoFormat_H264, "H.264")
    }
}

/// Activate the first hardware H.264 / HEVC encoder that accepts our
/// D3D11 device.
fn create_encoder(hw: &HwVideo, params: SessionParams) -> Res<IMFTransform> {
    let (subtype, name) = codec_of(&params);
    unsafe {
        let input = MFT_REGISTER_TYPE_INFO {
            guidMajorType: MFMediaType_Video,
            guidSubtype: MFVideoFormat_NV12,
        };
        let output = MFT_REGISTER_TYPE_INFO {
            guidMajorType: MFMediaType_Video,
            guidSubtype: subtype,
        };
        let mut list: *mut Option<IMFActivate> = std::ptr::null_mut();
        let mut count = 0u32;
        MFTEnumEx(
            MFT_CATEGORY_VIDEO_ENCODER,
            MFT_ENUM_FLAG_HARDWARE | MFT_ENUM_FLAG_SORTANDFILTER,
            Some(&input),
            Some(&output),
            &mut list,
            &mut count,
        )
        .map_err(e)?;
        let mut activates = Vec::new();
        if !list.is_null() {
            for i in 0..count as usize {
                if let Some(a) = (*list.add(i)).take() {
                    activates.push(a);
                }
            }
            CoTaskMemFree(Some(list as *const c_void));
        }
        if activates.is_empty() {
            return Err(format!("no hardware {name} encoder found"));
        }

        let mut last_err = String::new();
        for act in activates {
            match configure(&act, hw, params) {
                Ok(t) => return Ok(t),
                Err(err) => last_err = err,
            }
        }
        Err(format!("hardware encoder setup failed: {last_err}"))
    }
}

unsafe fn configure(act: &IMFActivate, hw: &HwVideo, params: SessionParams) -> Res<IMFTransform> {
    let SessionParams {
        size: (width, height),
        bitrate_kbps,
        keyint_sec,
        hevc,
    } = params;
    let (subtype, _) = codec_of(&params);
    let t: IMFTransform = act.ActivateObject().map_err(e)?;
    // Hardware MFTs are asynchronous and must be unlocked explicitly.
    let attrs = t.GetAttributes().map_err(e)?;
    attrs.SetUINT32(&MF_TRANSFORM_ASYNC_UNLOCK, 1).map_err(e)?;

    let mut token = 0u32;
    let mut manager = None;
    MFCreateDXGIDeviceManager(&mut token, &mut manager).map_err(e)?;
    let manager = manager.ok_or("no DXGI device manager")?;
    manager.ResetDevice(&hw.device, token).map_err(e)?;
    t.ProcessMessage(MFT_MESSAGE_SET_D3D_MANAGER, manager.as_raw() as usize)
        .map_err(e)?;

    // Encoders want the output type first.
    let rate = (hw.fps_num, hw.fps_den);
    let out_type = media_type(&subtype, width, height, rate)?;
    out_type
        .SetUINT32(&MF_MT_AVG_BITRATE, bitrate_kbps * 1000)
        .map_err(e)?;
    if hevc {
        // Main (8-bit 4:2:0): what NV12 input makes anyway.
        out_type
            .SetUINT32(&MF_MT_MPEG2_PROFILE, eAVEncH265VProfile_Main_420_8.0 as u32)
            .map_err(e)?;
    } else {
        out_type
            .SetUINT32(&MF_MT_MPEG2_PROFILE, eAVEncH264VProfile_High.0 as u32)
            .map_err(e)?;
    }
    t.SetOutputType(0, &out_type, 0).map_err(e)?;
    let in_type = media_type(&MFVideoFormat_NV12, width, height, rate)?;
    t.SetInputType(0, &in_type, 0).map_err(e)?;

    if let Ok(api) = t.cast::<ICodecAPI>() {
        set_codec(
            &api,
            &CODECAPI_AVEncCommonRateControlMode,
            VARIANT::from(eAVEncCommonRateControlMode_CBR.0 as u32),
        );
        set_codec(
            &api,
            &CODECAPI_AVEncCommonMeanBitRate,
            VARIANT::from(bitrate_kbps * 1000),
        );
        // Keyframe every `keyint_sec` (Twitch / YouTube want 2 s), no
        // B-frames (keeps decode order = display order for raw H.264 muxing).
        let gop = (keyint_sec.clamp(1, 20) * hw.fps_num)
            .div_ceil(hw.fps_den.max(1))
            .max(1);
        set_codec(&api, &CODECAPI_AVEncMPVGOPSize, VARIANT::from(gop));
        set_codec(
            &api,
            &CODECAPI_AVEncMPVDefaultBPictureCount,
            VARIANT::from(0u32),
        );
        set_codec(&api, &CODECAPI_AVLowLatencyMode, VARIANT::from(true));
    }

    t.ProcessMessage(MFT_MESSAGE_NOTIFY_BEGIN_STREAMING, 0)
        .map_err(e)?;
    t.ProcessMessage(MFT_MESSAGE_NOTIFY_START_OF_STREAM, 0)
        .map_err(e)?;
    Ok(t)
}

/// True if the Annex B buffer starts with the stream's headers: an SPS
/// NAL unit (H.264), or a VPS (HEVC).
fn starts_with_header(data: &[u8], hevc: bool) -> bool {
    let nal = if data.starts_with(&[0, 0, 0, 1]) {
        data.get(4)
    } else if data.starts_with(&[0, 0, 1]) {
        data.get(3)
    } else {
        None
    };
    if hevc {
        nal.is_some_and(|b| (b >> 1) & 0x3f == 32)
    } else {
        nal.is_some_and(|b| b & 0x1f == 7)
    }
}

fn run_session(
    hw: Arc<HwVideo>,
    params: SessionParams,
    rate: Arc<std::sync::atomic::AtomicU32>,
    mut out: Box<dyn Write + Send>,
    on_first_input: Box<dyn FnOnce() + Send>,
    rx: Receiver<usize>,
    ready: &SyncSender<Res<()>>,
) -> Res<()> {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        MFStartup(MF_VERSION, 0).map_err(e)?;
    }

    // Setup: encoder + NV12 pool.
    let setup = (|| -> Res<_> {
        let t = create_encoder(&hw, params)?;
        let pool = (0..NV12_POOL)
            .map(|_| hw.nv12_texture(params.size))
            .collect::<Res<Vec<_>>>()?;
        let events: IMFMediaEventGenerator = t.cast().map_err(e)?;
        Ok((t, pool, events))
    })();
    let (transform, pool, events) = match setup {
        Ok(v) => {
            let _ = ready.send(Ok(()));
            v
        }
        Err(err) => {
            let _ = ready.send(Err(err.clone()));
            return Ok(()); // already reported
        }
    };

    // Bitrate changes (adaptive bitrate) go through the codec API.
    let codec_api: Option<ICodecAPI> = transform.cast().ok();
    let mut current_kbps = params.bitrate_kbps;

    // 100 ns units; times are computed from the index so 29.97 fps doesn't drift.
    let (num, den) = (hw.fps_num as i64, hw.fps_den as i64);
    let frame_duration = 10_000_000 * den / num;
    let time_of = |index: i64| index * 10_000_000 * den / num;
    let mut frame_index: i64 = 0;
    let mut next_tex = 0usize;
    let mut on_first_input = Some(on_first_input);
    let mut wrote_header = false;
    let mut draining = false;

    loop {
        let event =
            unsafe { events.GetEvent(MEDIA_EVENT_GENERATOR_GET_EVENT_FLAGS(0)) }.map_err(e)?;
        let kind = unsafe { event.GetType() }.map_err(e)?;
        match kind {
            ME_TRANSFORM_NEED_INPUT => {
                if draining {
                    continue;
                }
                match rx.recv() {
                    Ok(slot) => {
                        let want = rate.load(std::sync::atomic::Ordering::Relaxed);
                        if want != current_kbps && want > 0 {
                            if let Some(api) = &codec_api {
                                set_codec(
                                    api,
                                    &CODECAPI_AVEncCommonMeanBitRate,
                                    VARIANT::from(want * 1000),
                                );
                            }
                            current_kbps = want;
                        }
                        let (tex, view) = &pool[next_tex];
                        next_tex = (next_tex + 1) % pool.len();
                        hw.convert(slot, view, params.size)?;
                        unsafe {
                            let buffer =
                                MFCreateDXGISurfaceBuffer(&ID3D11Texture2D::IID, tex, 0, false)
                                    .map_err(e)?;
                            let sample = MFCreateSample().map_err(e)?;
                            sample.AddBuffer(&buffer).map_err(e)?;
                            sample.SetSampleTime(time_of(frame_index)).map_err(e)?;
                            sample.SetSampleDuration(frame_duration).map_err(e)?;
                            transform.ProcessInput(0, &sample, 0).map_err(e)?;
                        }
                        frame_index += 1;
                        if let Some(f) = on_first_input.take() {
                            f();
                        }
                    }
                    Err(_) => {
                        // Session stopped: flush what's left, then finish.
                        draining = true;
                        unsafe {
                            let _ = transform.ProcessMessage(MFT_MESSAGE_NOTIFY_END_OF_STREAM, 0);
                            let _ = transform.ProcessMessage(MFT_MESSAGE_COMMAND_DRAIN, 0);
                        }
                    }
                }
            }
            ME_TRANSFORM_HAVE_OUTPUT => {
                let mut buffers = [MFT_OUTPUT_DATA_BUFFER {
                    dwStreamID: 0,
                    pSample: ManuallyDrop::new(None),
                    dwStatus: 0,
                    pEvents: ManuallyDrop::new(None),
                }];
                let mut status = 0u32;
                let result = unsafe { transform.ProcessOutput(0, &mut buffers, &mut status) };
                let sample = unsafe { ManuallyDrop::take(&mut buffers[0].pSample) };
                let _events = unsafe { ManuallyDrop::take(&mut buffers[0].pEvents) };
                match result {
                    Ok(()) => {
                        let Some(sample) = sample else { continue };
                        let mut bytes = unsafe { sample_bytes(&sample)? };
                        if !wrote_header {
                            wrote_header = true;
                            // Make sure the stream opens with its headers
                            // (SPS/PPS, plus VPS for HEVC).
                            if !starts_with_header(&bytes, params.hevc) {
                                if let Some(header) = unsafe { sequence_header(&transform) } {
                                    let mut with_header = header;
                                    with_header.extend_from_slice(&bytes);
                                    bytes = with_header;
                                }
                            }
                        }
                        if out.write_all(&bytes).is_err() {
                            return Ok(()); // FFmpeg went away
                        }
                    }
                    Err(err) if err.code() == MF_E_TRANSFORM_STREAM_CHANGE => unsafe {
                        if let Ok(t) = transform.GetOutputAvailableType(0, 0) {
                            let _ = transform.SetOutputType(0, &t, 0);
                        }
                    },
                    Err(err) => return Err(err.to_string()),
                }
            }
            ME_TRANSFORM_DRAIN_COMPLETE => break,
            _ => {}
        }
    }
    let _ = out.flush();
    Ok(())
}

unsafe fn sample_bytes(sample: &win62::Win32::Media::MediaFoundation::IMFSample) -> Res<Vec<u8>> {
    let buffer = sample.ConvertToContiguousBuffer().map_err(e)?;
    let mut ptr: *mut u8 = std::ptr::null_mut();
    let mut len = 0u32;
    buffer.Lock(&mut ptr, None, Some(&mut len)).map_err(e)?;
    let bytes = if ptr.is_null() {
        Vec::new()
    } else {
        std::slice::from_raw_parts(ptr, len as usize).to_vec()
    };
    let _ = buffer.Unlock();
    Ok(bytes)
}

/// SPS/PPS from the encoder's output type, if it publishes them.
unsafe fn sequence_header(t: &IMFTransform) -> Option<Vec<u8>> {
    let ty = t.GetOutputCurrentType(0).ok()?;
    let size = ty.GetBlobSize(&MF_MT_MPEG_SEQUENCE_HEADER).ok()? as usize;
    if size == 0 {
        return None;
    }
    let mut buf = vec![0u8; size];
    ty.GetBlob(&MF_MT_MPEG_SEQUENCE_HEADER, &mut buf, None)
        .ok()?;
    Some(buf)
}
