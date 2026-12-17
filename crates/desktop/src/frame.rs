//! A captured image of the screen, and turning it into what is sent away:
//! scaled to a [`ScaledView`] and encoded as PNG or JPEG.

use std::io::Cursor;

use image::{ImageBuffer, Rgb, RgbImage, imageops};

use crate::{Error, Result, ScaledView, Size};

/// Pixels of a screen area, 8-bit RGB, row by row from the top-left corner.
#[derive(Clone, PartialEq, Eq)]
pub struct Frame {
    image: RgbImage,
    /// The image's size, kept as a [`Size`] so it is known to be non-zero.
    size: Size,
}

/// Image file formats a [`Frame`] can be encoded to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ImageFormat {
    /// Lossless: keeps small text readable, the default for Claude.
    Png,
    /// Lossy at the given quality (1–100): much smaller, for the live view.
    Jpeg {
        /// 1 (smallest) to 100 (best); out-of-range values are clamped.
        quality: u8,
    },
}

impl ImageFormat {
    /// The MIME type of the encoded bytes.
    #[must_use]
    pub const fn mime_type(self) -> &'static str {
        match self {
            Self::Png => "image/png",
            Self::Jpeg { .. } => "image/jpeg",
        }
    }
}

impl Frame {
    /// A frame from raw RGB bytes (`3 * width * height` of them).
    ///
    /// # Errors
    ///
    /// [`Error::Invalid`] when the byte count does not match the size.
    pub fn from_rgb(size: Size, rgb: Vec<u8>) -> Result<Self> {
        let length = rgb.len();
        ImageBuffer::from_raw(size.width(), size.height(), rgb)
            .map(|image| Self { image, size })
            .ok_or_else(|| {
                Error::invalid(format!("{length} bytes cannot be an RGB image of {size}"))
            })
    }

    /// A frame whose pixel `(x, y)` is `pixel(x, y)`.
    pub fn from_fn(size: Size, pixel: impl Fn(u32, u32) -> [u8; 3]) -> Self {
        Self {
            image: ImageBuffer::from_fn(size.width(), size.height(), |x, y| Rgb(pixel(x, y))),
            size,
        }
    }

    /// Width and height.
    #[must_use]
    pub fn size(&self) -> Size {
        self.size
    }

    /// The colour of pixel `(x, y)`, or `None` outside the frame.
    #[must_use]
    pub fn pixel(&self, x: u32, y: u32) -> Option<[u8; 3]> {
        self.image.get_pixel_checked(x, y).map(|pixel| pixel.0)
    }

    /// This frame resized to the image size of `view`. A frame already that
    /// size is returned as is.
    #[must_use]
    pub fn scaled_to(self, view: ScaledView) -> Self {
        let target = view.image();
        if self.size() == target {
            return self;
        }
        // Catmull-Rom keeps text edges sharper than a box or bilinear filter
        // at a fraction of the cost of Lanczos.
        let image = imageops::resize(
            &self.image,
            target.width(),
            target.height(),
            imageops::FilterType::CatmullRom,
        );
        Self {
            image,
            size: target,
        }
    }

    /// The frame as a file of the given format.
    ///
    /// # Errors
    ///
    /// [`Error::Encode`] if the encoder fails: on I/O errors, which an
    /// in-memory buffer does not have, or for a side over 65535 pixels
    /// (JPEG's limit).
    pub fn encode(&self, format: ImageFormat) -> Result<Vec<u8>> {
        let encode_error = |error: &dyn std::fmt::Display| Error::Encode(error.to_string());
        match format {
            ImageFormat::Png => {
                let mut bytes = Cursor::new(Vec::new());
                self.image
                    .write_to(&mut bytes, image::ImageFormat::Png)
                    .map_err(|error| encode_error(&error))?;
                Ok(bytes.into_inner())
            }
            ImageFormat::Jpeg { quality } => {
                let side = |value: u32| {
                    u16::try_from(value)
                        .map_err(|_| Error::Encode(format!("{value} px is too big for a JPEG")))
                };
                let (width, height) = (side(self.size.width())?, side(self.size.height())?);
                // jpeg-encoder with SIMD: about 3 times faster than the
                // `image` crate's encoder, which made encoding most of the
                // time of a streamed frame. 4:2:0 chroma: text is mostly
                // brightness edges, which keep full resolution, and frames
                // come out smaller and faster than 4:4:4.
                let mut bytes = Vec::new();
                let mut encoder = jpeg_encoder::Encoder::new(&mut bytes, quality.clamp(1, 100));
                encoder.set_sampling_factor(jpeg_encoder::SamplingFactor::F_2_2);
                encoder
                    .encode(
                        self.image.as_raw(),
                        width,
                        height,
                        jpeg_encoder::ColorType::Rgb,
                    )
                    .map_err(|error| encode_error(&error))?;
                Ok(bytes)
            }
        }
    }
}

impl std::fmt::Debug for Frame {
    // The pixels would flood any log or assertion message.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Frame({})", self.size())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Point, Rect};

    fn size(width: u32, height: u32) -> Size {
        Size::new(width, height).unwrap()
    }

    #[test]
    fn from_rgb_checks_the_byte_count() {
        assert!(Frame::from_rgb(size(2, 2), vec![0; 12]).is_ok());
        assert!(Frame::from_rgb(size(2, 2), vec![0; 11]).is_err());
    }

    #[test]
    fn scaled_to_produces_the_view_size() {
        let frame = Frame::from_fn(size(1920, 1080), |_, _| [10, 20, 30]);
        let view = ScaledView::fit(
            Rect::new(Point::new(0, 0), size(1920, 1080)),
            size(640, 640),
        );
        let scaled = frame.scaled_to(view);
        assert_eq!(scaled.size(), size(640, 360));
        assert_eq!(scaled.pixel(100, 100), Some([10, 20, 30]));
    }

    #[test]
    fn encodes_png_and_jpeg_with_their_signatures() {
        let frame = Frame::from_fn(size(16, 8), |x, y| {
            [x, y, 0].map(|c| u8::try_from(c).unwrap())
        });
        let png = frame.encode(ImageFormat::Png).unwrap();
        assert!(png.starts_with(b"\x89PNG"));
        let jpeg = frame.encode(ImageFormat::Jpeg { quality: 0 }).unwrap();
        assert!(jpeg.starts_with(&[0xFF, 0xD8]));
        assert_eq!(ImageFormat::Png.mime_type(), "image/png");
    }

    #[test]
    fn png_round_trips_losslessly() {
        let frame = Frame::from_fn(size(5, 3), |x, y| {
            [x * 40, y * 80, 7].map(|c| u8::try_from(c).unwrap())
        });
        let png = frame.encode(ImageFormat::Png).unwrap();
        let decoded = image::load_from_memory(&png).unwrap().to_rgb8();
        assert_eq!(decoded, frame.image);
    }
}
