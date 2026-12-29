//! From screen pictures to H.264.

use crate::platform::Raw;
use anyhow::{Context, Result};
use sidekid_proto::Quality;
use sidekid_codec::openh264::encoder::*;
use sidekid_codec::openh264::formats::YUVSlices;
use yuv::{
    YuvChromaSubsampling, YuvConversionMode, YuvPlanarImageMut, YuvRange, YuvStandardMatrix, bgra_to_yuv420,
};

pub struct Video {
    quality: Quality,
    size: (u32, u32),
    encoder: Encoder,
    planes: YuvPlanarImageMut<'static, u8>,
    small: Vec<u8>,
}

pub struct Packet {
    pub key: bool,
    pub data: Vec<u8>,
}

/// How many times smaller the picture has to be, and how big it is then (always even numbers).
fn fit(w: u32, h: u32, quality: Quality) -> (u32, u32, u32) {
    let step = w.div_ceil(quality.max_width()).max(1);
    (step, (w / step) & !1, (h / step) & !1)
}

impl Video {
    /// Does this stream still match the screen and the requested quality?
    pub fn fits(&self, raw: &Raw, quality: Quality) -> bool {
        let (_, w, h) = fit(raw.w, raw.h, quality);
        self.quality == quality && self.size == (w, h)
    }

    pub fn new(raw: &Raw, quality: Quality) -> Result<Self> {
        let (_, w, h) = fit(raw.w, raw.h, quality);
        // Only in this mode does the codec follow the sharpness (qp); the bitrate is just a ceiling.
        let config = EncoderConfig::new()
            .usage_type(UsageType::CameraVideoRealTime)
            .rate_control_mode(RateControlMode::Bitrate)
            .bitrate(BitRate::from_bps(150_000_000))
            .qp(QpRange::new(quality.qp(), quality.qp()))
            .max_frame_rate(FrameRate::from_hz(quality.fps() as f32))
            .skip_frames(false)
            .complexity(Complexity::Low)
            .adaptive_quantization(false)
            .background_detection(false)
            .scene_change_detect(false)
            .vui(VuiConfig::bt709());
        Ok(Self {
            quality,
            size: (w, h),
            encoder: sidekid_codec::encoder(config)?,
            planes: YuvPlanarImageMut::alloc(w, h, YuvChromaSubsampling::Yuv420),
            small: vec![],
        })
    }

    /// Takes over a new screen picture, scaled down if needed.
    pub fn load(&mut self, raw: &Raw) -> Result<()> {
        let (step, w, h) = fit(raw.w, raw.h, self.quality);
        let (pixels, stride) = if step == 1 {
            (raw.bgra, raw.stride)
        } else {
            shrink(raw, step as usize, w as usize, h as usize, &mut self.small);
            (&self.small[..], w as usize * 4)
        };
        let need = stride * (h as usize - 1) + w as usize * 4;
        let pixels = pixels.get(..need).context("not enough pixels")?;
        bgra_to_yuv420(
            &mut self.planes,
            pixels,
            stride as u32,
            YuvRange::Limited,
            YuvStandardMatrix::Bt709,
            YuvConversionMode::Balanced,
        )?;
        Ok(())
    }

    /// Encodes the last loaded picture; `key` makes it a starting point where anyone can join.
    pub fn encode(&mut self, key: bool) -> Result<Option<Packet>> {
        if key {
            self.encoder.force_intra_frame();
        }
        let (w, h) = (self.size.0 as usize, self.size.1 as usize);
        let p = &self.planes;
        let strides = (p.y_stride as usize, p.u_stride as usize, p.v_stride as usize);
        let source = YUVSlices::new((p.y_plane.borrow(), p.u_plane.borrow(), p.v_plane.borrow()), (w, h), strides);
        let out = self.encoder.encode(&source)?;
        let key = matches!(out.frame_type(), FrameType::IDR);
        let data = out.to_vec();
        Ok((!data.is_empty()).then_some(Packet { key, data }))
    }
}

/// Each new pixel is the average of a block of `step` by `step`.
/// Summed row by row, so the processor can handle many pixels at once.
fn shrink(raw: &Raw, step: usize, w: usize, h: usize, out: &mut Vec<u8>) {
    out.resize(w * h * 4, 255);
    let row_len = w * step * 4;
    if step == 2 {
        for (y, to) in out.chunks_exact_mut(w * 4).enumerate() {
            let top = &raw.bgra[y * 2 * raw.stride..][..row_len];
            let below = &raw.bgra[(y * 2 + 1) * raw.stride..][..row_len];
            for ((o, a), b) in to.as_chunks_mut::<4>().0.iter_mut().zip(top.as_chunks::<8>().0).zip(below.as_chunks::<8>().0) {
                for c in 0..4 {
                    o[c] = ((a[c] as u16 + a[c + 4] as u16 + b[c] as u16 + b[c + 4] as u16) / 4) as u8;
                }
            }
        }
        return;
    }
    let area = (step * step) as u32;
    let mut sums = vec![0u32; w * 4];
    for (y, to) in out.chunks_exact_mut(w * 4).enumerate() {
        sums.fill(0);
        for sy in 0..step {
            let row = &raw.bgra[(y * step + sy) * raw.stride..][..row_len];
            for (sum, block) in sums.chunks_exact_mut(4).zip(row.chunks_exact(step * 4)) {
                for px in block.chunks_exact(4) {
                    for c in 0..4 {
                        sum[c] += px[c] as u32;
                    }
                }
            }
        }
        for (o, sum) in to.iter_mut().zip(&sums) {
            *o = (sum / area) as u8;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use sidekid_codec::openh264::formats::YUVSource;

    #[test]
    fn scaling_down_takes_the_average() {
        // Four columns of 10, 20, 30, 40 with padding at the end of each row.
        for step in [2usize, 3] {
            let (w, h) = (step * 2, step * 2);
            let stride = w * 4 + 16;
            let mut bgra = vec![0u8; stride * h];
            for y in 0..h {
                for x in 0..w {
                    let v = if x < step { 10 } else { 40 } + if y < step { 0 } else { 100 };
                    bgra[y * stride + x * 4..][..4].fill(v);
                }
            }
            let mut out = vec![];
            shrink(&Raw { w: w as u32, h: h as u32, stride, bgra: &bgra }, step, 2, 2, &mut out);
            assert_eq!(out.chunks(4).map(|p| p[0]).collect::<Vec<_>>(), [10, 40, 110, 140]);
        }
    }

    /// What one frame costs when only watching. Run with `--release -- --ignored --nocapture`.
    #[test]
    #[ignore]
    fn measure_watching() {
        for (w, h) in [(1920u32, 1080u32), (2560, 1440)] {
            let bgra: Vec<u8> = (0..w * h * 4).map(|i| (i / 7 * 31 >> 3) as u8).collect();
            let raw = Raw { w, h, stride: w as usize * 4, bgra: &bgra };
            let mut v = Video::new(&raw, Quality::Look).unwrap();
            v.load(&raw).unwrap();
            v.encode(true).unwrap();
            let t = std::time::Instant::now();
            for _ in 0..20 {
                v.load(&raw).unwrap();
            }
            let load = t.elapsed().as_secs_f64() * 50.0;
            let t = std::time::Instant::now();
            for _ in 0..20 {
                v.encode(false).unwrap();
            }
            println!("{w}x{h}: scaling {load:.2} ms, encoding {:.2} ms", t.elapsed().as_secs_f64() * 50.0);
        }
    }

    #[test]
    fn every_screen_size_comes_out_readable() {
        for (w, h, q, want) in [
            (1920, 1080, Quality::Sharp, (1920, 1080)),
            (1366, 768, Quality::Look, (682, 384)),
            (1920, 1080, Quality::Look, (960, 540)),
            (2560, 1440, Quality::Sharp, (2560, 1440)),
            (2560, 1440, Quality::Look, (1280, 720)),
            (3840, 2160, Quality::Sharp, (1920, 1080)),
            (1367, 767, Quality::Fast, (1366, 766)),
        ] {
            // With padding per row, as a graphics card delivers it; the last row does not always have it.
            let stride = (w as usize * 4).next_multiple_of(256);
            let bgra = vec![180u8; stride * h as usize];
            let raw = Raw { w, h, stride, bgra: &bgra };
            let mut v = Video::new(&raw, q).unwrap();
            assert!(v.fits(&raw, q));
            v.load(&raw).unwrap();
            let first = v.encode(true).unwrap().unwrap();
            assert!(first.key);
            v.load(&raw).unwrap();
            let next = v.encode(false).unwrap().unwrap();
            assert!(!next.key && next.data.len() < first.data.len());
            let mut d = sidekid_codec::decoder().unwrap();
            assert_eq!(d.decode(&first.data).unwrap().unwrap().dimensions(), want, "{w}x{h}");
            assert!(d.decode(&next.data).unwrap().is_some());
        }
    }
}
