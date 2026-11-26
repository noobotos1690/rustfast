//! Low-latency H.264 encoding via `ffmpeg-next` (libx264).
//!
//! Tuned for remote desktop: `zerolatency` tune, no B-frames, scenecut
//! disabled, and a small VBV buffer so the encoder never builds a deep
//! pipeline. Input frames are converted from the capture [`PixelFormat`] to
//! YUV420P with swscale — the eventual zero-copy path feeds NV12/DMA-BUF
//! frames straight into the encoder.

use ffmpeg_next::codec::encoder;
use ffmpeg_next::format::Pixel as FfPixel;
use ffmpeg_next::software::scaling::{self, Flags as ScaleFlags};
use ffmpeg_next::util::frame;
use ffmpeg_next::Dictionary;

use crate::capture::{Frame, PixelFormat};

/// Encoder tuning knobs.
#[derive(Debug, Clone)]
pub struct EncoderConfig {
    pub width: u32,
    pub height: u32,
    /// Target bitrate in bits per second.
    pub bitrate: u32,
    /// Peak bitrate in bits per second (0 = same as `bitrate`).
    pub max_bitrate: u32,
    /// VBV buffer size in bits (0 = auto, ~2 frames at `bitrate`/`framerate`).
    pub buffer_size: u32,
    /// Frames per second; drives PTS stepping.
    pub framerate: u32,
    /// Maximum keyframe interval in frames (0 = encoder default).
    pub keyframe_interval: u32,
    /// x264 preset (`ultrafast`, `superfast`, `veryfast`, ...).
    pub preset: String,
    /// Threads for libx264 (`0` = auto).
    pub threads: u32,
}

impl Default for EncoderConfig {
    fn default() -> Self {
        Self {
            width: 1920,
            height: 1080,
            bitrate: 8_000_000,
            max_bitrate: 0,
            buffer_size: 0,
            framerate: 60,
            keyframe_interval: 120,
            preset: "superfast".to_string(),
            threads: 0,
        }
    }
}

/// One encoded access unit (Annex-B bytestream).
#[derive(Debug, Clone)]
pub struct EncodedFrame {
    /// H.264 NAL units, start-code prefixed.
    pub data: Vec<u8>,
    /// Whether this packet is a keyframe (IDR).
    pub is_keyframe: bool,
    /// Presentation timestamp in stream time_base units.
    pub pts: i64,
}

#[derive(Debug, thiserror::Error)]
pub enum EncoderError {
    #[error("ffmpeg error: {0}")]
    Ffmpeg(#[from] ffmpeg_next::Error),
    #[error("libx264 encoder not found — build FFmpeg with libx264 support")]
    EncoderNotFound,
    #[error("unsupported pixel format for H.264 input: {0:?}")]
    UnsupportedPixelFormat(PixelFormat),
    #[error("frame size {w}x{h} does not match encoder {ew}x{eh}")]
    SizeMismatch { w: u32, h: u32, ew: u32, eh: u32 },
    #[error("ffmpeg not initialized: {0}")]
    Init(String),
    #[error("encoder already flushed")]
    Flushed,
}

/// A live H.264 encoder.
///
/// Not `Sync` — drive it from a single thread (the capture/encode loop).
pub struct H264Encoder {
    encoder: encoder::Video,
    /// Pixel format the codec context was opened with (YUV420P or NV12).
    encoder_format: FfPixel,
    /// Reusable YUV420P staging frame (intermediate for NV12 codecs).
    yuv_frame: frame::Video,
    /// Reusable NV12 output frame (QSV only).
    nv12_frame: Option<frame::Video>,
    /// Lazily-created RGB→YUV420P converter, keyed by source pixel format.
    scaler: Option<scaling::Context>,
    src_format: Option<FfPixel>,
    /// Lazily-created YUV420P→NV12 converter for QSW.
    nv12_scaler: Option<scaling::Context>,
    /// Duration of the last frame's swscale conversion work.
    last_convert: std::time::Duration,
    /// SPS/PPS extracted from the codec context after `open`.
    codec_extradata: Vec<u8>,
    /// PTS counter in stream time_base units.
    pts: i64,
    flushed: bool,
}

impl H264Encoder {
    /// Create an encoder for `config`.
    ///
    /// # Errors
    /// Returns [`EncoderError::EncoderNotFound`] when libx264 is unavailable,
    /// or an ffmpeg error if the codec context cannot be configured.
    pub fn new(config: EncoderConfig) -> Result<Self, EncoderError> {
        Self::with_codec("libx264", config)
    }

    /// Create an encoder using a specific ffmpeg encoder name
    /// (`libx264`, `h264_nvenc`, `h264_amf`, `h264_qsv`, ...).
    pub fn with_codec(codec_name: &str, config: EncoderConfig) -> Result<Self, EncoderError> {
        ffmpeg_next::init().map_err(|e| EncoderError::Init(e.to_string()))?;

        let codec = encoder::find_by_name(codec_name).ok_or(EncoderError::EncoderNotFound)?;

        // Codec-aware latency options. FFmpeg 9 exposes hw-encoder
        // preset/tune/rc as int enums (named constants also accepted, but
        // numeric strings are unambiguous across builds).
        //
        // NVENC `p1`-`p7` presets require Turing+; on Pascal and older use
        // preset=fast(2) + tune=ll(2) + rc=cbr(2) + zerolatency=1.
        let mut extra: Vec<(&str, String)> = Vec::new();
        let preset: Option<&str> = match codec_name {
            "h264_nvenc" => {
                extra.extend([
                    ("preset", "2".into()),   // fast (hp 1-pass, all GPU gens)
                    ("tune", "2".into()),     // ll (low latency)
                    ("rc", "2".into()),       // cbr
                    ("zerolatency", "1".into()),
                ]);
                None
            }
            "h264_amf" => {
                extra.extend([
                    ("usage", "1".into()),    // ultralowlatency
                    ("quality", "1".into()),  // speed
                    ("preset", "1".into()),   // speed
                ]);
                None
            }
            "h264_qsv" => {
                extra.extend([
                    ("preset", "veryfast".into()),
                    ("low_power", "1".into()),
                ]);
                None
            }
            "h264_videotoolbox" => {
                extra.push(("realtime", "1".into()));
                None
            }
            _ => Some("ultrafast"),
        };

        // QSV only accepts NV12 (or opaque `qsv` surfaces) — feed it NV12
        // via a second swscale pass; everything else takes YUV420P.
        let encoder_format = if codec_name == "h264_qsv" {
            FfPixel::NV12
        } else {
            FfPixel::YUV420P
        };

        let context = ffmpeg_next::codec::context::Context::new_with_codec(codec);
        let mut builder = context.encoder().video()?;
        builder.set_width(config.width);
        builder.set_height(config.height);
        builder.set_format(encoder_format);
        builder.set_time_base((1, config.framerate.max(1) as i32));
        builder.set_frame_rate(Some((config.framerate.max(1) as i32, 1)));
        builder.set_gop(config.keyframe_interval);
        builder.set_max_b_frames(0);

        let mut options = Dictionary::new();
        if let Some(p) = preset {
            options.set("preset", p);
        }
        if codec_name == "libx264" || codec_name == "h264" {
            options.set("tune", "zerolatency");
        }
        for (k, v) in extra {
            options.set(k, &v);
        }
        options.set("b", &config.bitrate.to_string());
        let maxrate = if config.max_bitrate == 0 {
            config.bitrate
        } else {
            config.max_bitrate
        };
        options.set("maxrate", &maxrate.to_string());
        let bufsize = if config.buffer_size == 0 {
            // ~2 frames at the target bitrate.
            config.bitrate / config.framerate.max(1) * 2
        } else {
            config.buffer_size
        };
        options.set("bufsize", &bufsize.to_string());
        options.set("rc-lookahead", "0");
        options.set("sc_threshold", "0");
        options.set("bf", "0");
        options.set("threads", &config.threads.to_string());
        if config.keyframe_interval > 0 {
            options.set("g", &config.keyframe_interval.to_string());
            options.set("keyint_min", "12");
        }
        // Annex-B start codes: simplest for a custom transport.
        options.set("annexb", "1");

        let encoder = builder.open_with(options)?;

        let codec_extradata = encoder
            .extradata()
            .map(|d| d.to_vec())
            .unwrap_or_default();

        let yuv_frame = frame::Video::new(FfPixel::YUV420P, config.width, config.height);
        let nv12_frame = (encoder_format == FfPixel::NV12)
            .then(|| frame::Video::new(FfPixel::NV12, config.width, config.height));

        Ok(Self {
            encoder,
            encoder_format,
            yuv_frame,
            nv12_frame,
            scaler: None,
            src_format: None,
            nv12_scaler: None,
            last_convert: std::time::Duration::ZERO,
            codec_extradata,
            pts: 0,
            flushed: false,
        })
    }

    /// SPS/PPS for decoder initialization (Annex-B extradata from libx264).
    pub fn codec_parameters(&self) -> &[u8] {
        &self.codec_extradata
    }

    /// Time spent in swscale conversion during the last [`Self::encode`] call.
    pub fn last_convert_time(&self) -> std::time::Duration {
        self.last_convert
    }

    /// Feed one captured frame; returns any packets the encoder produced.
    ///
    /// Packed RGB formats (RGBA/BGRA/RGB/BGR) are converted to YUV420P via
    /// swscale. Planar inputs (NV12, YUV420P) are not yet supported — they
    /// will arrive through the zero-copy path.
    pub fn encode(&mut self, frame: &Frame) -> Result<Vec<EncodedFrame>, EncoderError> {
        if self.flushed {
            return Err(EncoderError::Flushed);
        }
        if frame.width != self.encoder.width() || frame.height != self.encoder.height() {
            return Err(EncoderError::SizeMismatch {
                w: frame.width,
                h: frame.height,
                ew: self.encoder.width(),
                eh: self.encoder.height(),
            });
        }

        let src_pix = ff_pixel_for(frame.format).ok_or(EncoderError::UnsupportedPixelFormat(frame.format))?;
        self.ensure_scaler(src_pix)?;

        // Repack into a tightly packed source frame (stride may differ).
        let src = self.packed_source(frame, src_pix)?;

        let t_convert = std::time::Instant::now();

        self.yuv_frame.set_pts(Some(self.pts));
        self.pts += 1;

        if let Some(scaler) = self.scaler.as_mut() {
            scaler.run(&src, &mut self.yuv_frame)?;
        }

        // Second conversion stage for NV12-input codecs (QSV): YUV420P→NV12.
        if self.encoder_format == FfPixel::NV12 {
            let (w, h) = (self.encoder.width(), self.encoder.height());
            if self.nv12_scaler.is_none() {
                self.nv12_scaler = Some(scaling::Context::get(
                    FfPixel::YUV420P,
                    w,
                    h,
                    FfPixel::NV12,
                    w,
                    h,
                    ScaleFlags::BILINEAR,
                )?);
            }
            let nv12 = self.nv12_frame.as_mut().unwrap();
            nv12.set_pts(Some(self.pts - 1));
            self.nv12_scaler.as_mut().unwrap().run(&self.yuv_frame, nv12)?;
            self.encoder.send_frame(nv12)?;
        } else {
            self.encoder.send_frame(&self.yuv_frame)?;
        }

        self.last_convert = t_convert.elapsed();
        self.drain_packets()
    }

    /// Signal end of stream and drain remaining packets.
    pub fn flush(&mut self) -> Result<Vec<EncodedFrame>, EncoderError> {
        if self.flushed {
            return Ok(Vec::new());
        }
        self.flushed = true;
        self.encoder.send_eof()?;
        self.drain_packets()
    }

    fn drain_packets(&mut self) -> Result<Vec<EncodedFrame>, EncoderError> {
        let mut out = Vec::new();
        loop {
            let mut packet = ffmpeg_next::Packet::empty();
            match self.encoder.receive_packet(&mut packet) {
                Ok(()) => {
                    let is_key = packet.is_key();
                    let data = packet.data().map(|d| d.to_vec()).unwrap_or_default();
                    let pts = packet.pts().unwrap_or(self.pts);
                    out.push(EncodedFrame {
                        data,
                        is_keyframe: is_key,
                        pts,
                    });
                }
                Err(e) if is_would_block(&e) => break,
                Err(e) => return Err(e.into()),
            }
        }
        Ok(out)
    }

    fn ensure_scaler(&mut self, src_pix: FfPixel) -> Result<(), EncoderError> {
        if self.src_format == Some(src_pix) && self.scaler.is_some() {
            return Ok(());
        }
        let (w, h) = (self.encoder.width(), self.encoder.height());
        self.scaler = Some(scaling::Context::get(
            src_pix,
            w,
            h,
            FfPixel::YUV420P,
            w,
            h,
            ScaleFlags::BILINEAR,
        )?);
        self.src_format = Some(src_pix);
        Ok(())
    }

    /// Build a tightly packed ffmpeg source frame from the capture frame.
    fn packed_source(&self, frame: &Frame, src_pix: FfPixel) -> Result<frame::Video, EncoderError> {
        let bpp = ff_pixel_bytes(src_pix);
        let row_bytes = frame.width as usize * bpp as usize;
        let src_stride = frame.stride as usize;
        let height = frame.height as usize;

        if src_stride == row_bytes && frame.data.len() >= row_bytes * height {
            let mut src = frame::Video::new(src_pix, frame.width, frame.height);
            copy_rows(&mut src, 0, &frame.data, row_bytes, height);
            return Ok(src);
        }

        // Strided or padded source: repack row by row.
        let mut packed = Vec::with_capacity(row_bytes * height);
        for y in 0..height {
            let start = y * src_stride;
            let end = start + row_bytes;
            if end > frame.data.len() {
                return Err(EncoderError::Ffmpeg(ffmpeg_next::Error::InvalidData));
            }
            packed.extend_from_slice(&frame.data[start..end]);
        }
        let mut src = frame::Video::new(src_pix, frame.width, frame.height);
        copy_rows(&mut src, 0, &packed, row_bytes, height);
        Ok(src)
    }
}

/// Copy `rows` rows of `row_bytes` from `src` into plane `index` of `dst`.
fn copy_rows(dst: &mut frame::Video, index: usize, src: &[u8], row_bytes: usize, rows: usize) {
    if row_bytes == 0 || rows == 0 {
        return;
    }
    let dst_stride = dst.stride(index);
    let plane = dst.data_mut(index);
    for y in 0..rows {
        let s = &src[y * row_bytes..(y + 1) * row_bytes];
        let d = &mut plane[y * dst_stride..y * dst_stride + row_bytes];
        d.copy_from_slice(s);
    }
}

fn ff_pixel_for(format: PixelFormat) -> Option<FfPixel> {
    Some(match format {
        PixelFormat::Rgba => FfPixel::RGBA,
        PixelFormat::Bgra => FfPixel::BGRA,
        PixelFormat::Rgb => FfPixel::RGB24,
        PixelFormat::Bgr => FfPixel::BGR24,
        // Planar formats need the zero-copy path; see module docs.
        PixelFormat::Nv12 | PixelFormat::Yuv420p => return None,
    })
}

fn ff_pixel_bytes(pix: FfPixel) -> u32 {
    match pix {
        FfPixel::RGBA | FfPixel::BGRA => 4,
        FfPixel::RGB24 | FfPixel::BGR24 => 3,
        _ => 0,
    }
}

fn is_would_block(err: &ffmpeg_next::Error) -> bool {
    matches!(
        err,
        ffmpeg_next::Error::Other {
            errno: ffmpeg_next::error::EAGAIN
        }
    )
}
