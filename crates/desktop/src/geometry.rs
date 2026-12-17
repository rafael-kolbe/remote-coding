//! Points and areas on the screen, and the mapping between a scaled image of
//! the screen and the screen itself.
//!
//! Scaling is the classic bug of screen-control tools: Claude sees a smaller
//! image than the real screen and clicks where the image says. Two point
//! types keep the spaces apart, so the compiler refuses a click with image
//! coordinates that were never converted: [`Point`] is a pixel of the screen
//! (the X root window), [`ImagePoint`] a pixel of an image of it, and
//! [`ScaledView`] is the only way from one to the other.

use std::fmt;

use crate::{Error, Result};

/// A pixel of the screen, in root-window coordinates (the top-left corner of
/// the whole desktop is `(0, 0)`; with several monitors each has an offset).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Point {
    /// Pixels from the left edge of the desktop.
    pub x: i32,
    /// Pixels from the top edge of the desktop.
    pub y: i32,
}

impl Point {
    /// A point of the screen.
    #[must_use]
    pub const fn new(x: i32, y: i32) -> Self {
        Self { x, y }
    }
}

impl fmt::Display for Point {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "({}, {})", self.x, self.y)
    }
}

/// A pixel of an image of the screen, counted from its top-left corner.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ImagePoint {
    /// Pixels from the left edge of the image.
    pub x: u32,
    /// Pixels from the top edge of the image.
    pub y: u32,
}

impl ImagePoint {
    /// A point of an image.
    #[must_use]
    pub const fn new(x: u32, y: u32) -> Self {
        Self { x, y }
    }
}

impl fmt::Display for ImagePoint {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "({}, {})", self.x, self.y)
    }
}

/// Width and height in pixels; never zero, so every [`Rect`] and image has at
/// least one pixel and scale factors never divide by zero.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Size {
    width: u32,
    height: u32,
}

impl Size {
    /// A size, or an error when either side is zero.
    ///
    /// # Errors
    ///
    /// [`Error::Invalid`] when `width` or `height` is zero.
    pub fn new(width: u32, height: u32) -> Result<Self> {
        if width == 0 || height == 0 {
            return Err(Error::invalid(format!(
                "a size needs at least one pixel each way, got {width}x{height}"
            )));
        }
        Ok(Self { width, height })
    }

    /// A size with each side raised to at least one pixel, for sizes that
    /// come from arithmetic or from outside and need no error.
    #[must_use]
    pub fn at_least_one(width: u32, height: u32) -> Self {
        Self {
            width: width.max(1),
            height: height.max(1),
        }
    }

    /// Width in pixels (at least 1).
    #[must_use]
    pub const fn width(self) -> u32 {
        self.width
    }

    /// Height in pixels (at least 1).
    #[must_use]
    pub const fn height(self) -> u32 {
        self.height
    }

    /// Number of pixels.
    #[must_use]
    pub fn area(self) -> u64 {
        u64::from(self.width) * u64::from(self.height)
    }
}

impl fmt::Display for Size {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}x{}", self.width, self.height)
    }
}

/// An area of the screen: a monitor, a window, the whole desktop.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Rect {
    /// Top-left pixel.
    pub origin: Point,
    /// Width and height.
    pub size: Size,
}

impl Rect {
    /// The area with top-left pixel `origin` and the given size.
    #[must_use]
    pub const fn new(origin: Point, size: Size) -> Self {
        Self { origin, size }
    }

    /// One past the rightmost column. `i64` because a rectangle near the edge
    /// of the `i32` range would overflow.
    fn right(self) -> i64 {
        i64::from(self.origin.x) + i64::from(self.size.width)
    }

    /// One past the bottom row.
    fn bottom(self) -> i64 {
        i64::from(self.origin.y) + i64::from(self.size.height)
    }

    /// Whether the pixel `point` lies inside.
    #[must_use]
    pub fn contains(self, point: Point) -> bool {
        point.x >= self.origin.x
            && point.y >= self.origin.y
            && i64::from(point.x) < self.right()
            && i64::from(point.y) < self.bottom()
    }

    /// The part of `self` that is also inside `other`, if any. Used to clip a
    /// window that hangs off the screen before capturing it.
    #[must_use]
    pub fn intersection(self, other: Self) -> Option<Self> {
        let left = self.origin.x.max(other.origin.x);
        let top = self.origin.y.max(other.origin.y);
        let right = self.right().min(other.right());
        let bottom = self.bottom().min(other.bottom());
        let width = u32::try_from(right - i64::from(left)).ok()?;
        let height = u32::try_from(bottom - i64::from(top)).ok()?;
        Some(Self::new(
            Point::new(left, top),
            Size::new(width, height).ok()?,
        ))
    }
}

impl fmt::Display for Rect {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} at {}", self.size, self.origin)
    }
}

/// An image of an area of the screen, possibly scaled down: the bridge
/// between [`ImagePoint`] (what Claude or the phone points at) and [`Point`]
/// (where the input really goes).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ScaledView {
    area: Rect,
    image: Size,
}

impl ScaledView {
    /// The largest image of `area` that fits in `max`, keeping the aspect
    /// ratio. Never scales up: an area smaller than `max` keeps its size, so
    /// one image pixel is never more than one screen pixel.
    #[must_use]
    pub fn fit(area: Rect, max: Size) -> Self {
        let (width, height) = (u64::from(area.size.width), u64::from(area.size.height));
        let (max_width, max_height) = (u64::from(max.width), u64::from(max.height));
        let image = if width <= max_width && height <= max_height {
            area.size
        } else if width * max_height >= height * max_width {
            // Width is the tighter limit; the height follows the ratio,
            // rounded to the nearest pixel and never below one.
            let scaled = (height * max_width + width / 2) / width;
            Size {
                width: max.width,
                height: clamp_to_side(scaled, max.height),
            }
        } else {
            let scaled = (width * max_height + height / 2) / height;
            Size {
                width: clamp_to_side(scaled, max.width),
                height: max.height,
            }
        };
        Self { area, image }
    }

    /// The screen area the image shows.
    #[must_use]
    pub const fn area(self) -> Rect {
        self.area
    }

    /// The size of the image.
    #[must_use]
    pub const fn image(self) -> Size {
        self.image
    }

    /// Screen pixels per image pixel, horizontally (the vertical factor
    /// differs only by rounding). Shown to Claude next to each screenshot.
    #[must_use]
    pub fn scale(self) -> f64 {
        f64::from(self.area.size.width) / f64::from(self.image.width)
    }

    /// The screen pixel under the centre of image pixel `point`.
    ///
    /// # Errors
    ///
    /// [`Error::Invalid`] when `point` is outside the image: clamping it to
    /// the edge would click somewhere nobody pointed at.
    pub fn to_screen(self, point: ImagePoint) -> Result<Point> {
        if point.x >= self.image.width || point.y >= self.image.height {
            return Err(Error::invalid(format!(
                "{point} is outside the {} image; valid x is 0..{} and y is 0..{}",
                self.image, self.image.width, self.image.height
            )));
        }
        let x = scale_axis(point.x, self.image.width, self.area.size.width);
        let y = scale_axis(point.y, self.image.height, self.area.size.height);
        Ok(Point::new(
            offset(self.area.origin.x, x)?,
            offset(self.area.origin.y, y)?,
        ))
    }

    /// The image pixel under the centre of screen pixel `point`, or `None`
    /// when the image does not cover it. Centre to centre, like
    /// [`ScaledView::to_screen`], so the two are inverses: a point converted
    /// to the screen and back lands on the same image pixel.
    #[must_use]
    pub fn to_image(self, point: Point) -> Option<ImagePoint> {
        if !self.area.contains(point) {
            return None;
        }
        let dx = u32::try_from(i64::from(point.x) - i64::from(self.area.origin.x)).ok()?;
        let dy = u32::try_from(i64::from(point.y) - i64::from(self.area.origin.y)).ok()?;
        let x = scale_axis(dx, self.area.size.width, self.image.width);
        let y = scale_axis(dy, self.area.size.height, self.image.height);
        Some(ImagePoint::new(
            u32::try_from(x).ok()?,
            u32::try_from(y).ok()?,
        ))
    }
}

/// `value` as an image side: at least one pixel and at most `max`.
fn clamp_to_side(value: u64, max: u32) -> u32 {
    u32::try_from(value).unwrap_or(max).clamp(1, max)
}

/// The pixel under the centre of pixel `index` when a side of `from` pixels
/// is stretched to `to` pixels: `floor((index + 0.5) * to / from)`, in
/// integers so it is exact. With `index < from` the result is always below
/// `to`, so it never leaves the side.
fn scale_axis(index: u32, from: u32, to: u32) -> u64 {
    (2 * u64::from(index) + 1) * u64::from(to) / (2 * u64::from(from))
}

/// `origin + delta` as a screen coordinate.
fn offset(origin: i32, delta: u64) -> Result<i32> {
    i64::try_from(delta)
        .ok()
        .and_then(|delta| i32::try_from(i64::from(origin) + delta).ok())
        .ok_or_else(|| Error::invalid("the point is beyond the coordinate range of the screen"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn size(width: u32, height: u32) -> Size {
        Size::new(width, height).unwrap()
    }

    fn rect(x: i32, y: i32, width: u32, height: u32) -> Rect {
        Rect::new(Point::new(x, y), size(width, height))
    }

    #[test]
    fn size_rejects_zero_sides() {
        assert!(Size::new(0, 10).is_err());
        assert!(Size::new(10, 0).is_err());
        assert_eq!(size(3, 4).area(), 12);
        assert_eq!(Size::at_least_one(0, 5), size(1, 5));
    }

    #[test]
    fn rect_contains_its_pixels_and_not_the_edge_past_them() {
        let r = rect(10, 20, 5, 5);
        assert!(r.contains(Point::new(10, 20)));
        assert!(r.contains(Point::new(14, 24)));
        assert!(!r.contains(Point::new(15, 24)));
        assert!(!r.contains(Point::new(14, 25)));
        assert!(!r.contains(Point::new(9, 20)));
    }

    #[test]
    fn intersection_clips_and_detects_disjoint_areas() {
        let screen = rect(0, 0, 1920, 1080);
        assert_eq!(
            rect(-100, 1000, 300, 300).intersection(screen),
            Some(rect(0, 1000, 200, 80))
        );
        assert_eq!(rect(2000, 0, 10, 10).intersection(screen), None);
        // Touching edges share no pixel.
        assert_eq!(rect(1920, 0, 10, 10).intersection(screen), None);
    }

    #[test]
    fn fit_keeps_small_areas_at_full_size() {
        let view = ScaledView::fit(rect(0, 0, 800, 600), size(1280, 800));
        assert_eq!(view.image(), size(800, 600));
        assert!((view.scale() - 1.0).abs() < f64::EPSILON);
    }

    #[test]
    fn fit_keeps_the_aspect_ratio_on_varied_screens() {
        let max = size(1280, 800);
        for (w, h, expected) in [
            (1920, 1080, size(1280, 720)),
            (2560, 1440, size(1280, 720)),
            (3840, 2160, size(1280, 720)),
            (1920, 1200, size(1280, 800)),
            (1080, 1920, size(450, 800)),
            (3440, 1440, size(1280, 536)),
            (5120, 1440, size(1280, 360)),
            (1366, 768, size(1280, 720)),
            (10000, 1, size(1280, 1)),
        ] {
            let view = ScaledView::fit(rect(0, 0, w, h), max);
            assert_eq!(view.image(), expected, "screen {w}x{h}");
        }
    }

    #[test]
    fn image_corners_map_to_screen_corners_on_varied_screens() {
        for (w, h) in [
            (1920, 1080),
            (3840, 2160),
            (1366, 768),
            (1080, 1920),
            (3440, 1440),
        ] {
            let view = ScaledView::fit(rect(0, 0, w, h), size(1280, 800));
            let image = view.image();
            let top_left = view.to_screen(ImagePoint::new(0, 0)).unwrap();
            let bottom_right = view
                .to_screen(ImagePoint::new(image.width() - 1, image.height() - 1))
                .unwrap();
            let scale = view.scale();
            // The centre of the first image pixel is within one image pixel
            // of the screen's corner, and the last one within the screen.
            assert!(f64::from(top_left.x) < scale && f64::from(top_left.y) < scale + 1.0);
            assert!(bottom_right.x < i32::try_from(w).unwrap());
            assert!(bottom_right.y < i32::try_from(h).unwrap());
            assert!(
                f64::from(bottom_right.x) >= f64::from(w) - scale - 1.0,
                "{w}x{h}"
            );
        }
    }

    #[test]
    fn to_screen_scales_from_the_pixel_centre() {
        // 1920 wide shown in 1280: 1.5 screen pixels per image pixel.
        let view = ScaledView::fit(rect(0, 0, 1920, 1080), size(1280, 800));
        assert_eq!(
            view.to_screen(ImagePoint::new(0, 0)).unwrap(),
            Point::new(0, 0)
        );
        assert_eq!(
            view.to_screen(ImagePoint::new(1, 1)).unwrap(),
            Point::new(2, 2)
        );
        assert_eq!(
            view.to_screen(ImagePoint::new(640, 360)).unwrap(),
            Point::new(960, 540)
        );
        assert_eq!(
            view.to_screen(ImagePoint::new(1279, 719)).unwrap(),
            Point::new(1919, 1079)
        );
    }

    #[test]
    fn to_screen_adds_the_area_origin() {
        // A second monitor to the right of the first, shown at full size.
        let view = ScaledView::fit(rect(1920, 0, 1280, 1024), size(1280, 1024));
        assert_eq!(
            view.to_screen(ImagePoint::new(10, 20)).unwrap(),
            Point::new(1930, 20)
        );
        // A window partly left of the screen origin.
        let view = ScaledView::fit(rect(-50, -10, 100, 100), size(1280, 800));
        assert_eq!(
            view.to_screen(ImagePoint::new(0, 0)).unwrap(),
            Point::new(-50, -10)
        );
    }

    #[test]
    fn to_screen_rejects_points_outside_the_image() {
        let view = ScaledView::fit(rect(0, 0, 1920, 1080), size(1280, 800));
        assert!(view.to_screen(ImagePoint::new(1280, 0)).is_err());
        assert!(view.to_screen(ImagePoint::new(0, 720)).is_err());
        // The screen size is not a valid image point: the classic mix-up.
        assert!(view.to_screen(ImagePoint::new(1900, 1000)).is_err());
    }

    #[test]
    fn to_image_inverts_to_screen() {
        for (w, h) in [
            (1920, 1080),
            (3840, 2160),
            (1366, 768),
            (1080, 1920),
            (800, 600),
        ] {
            let view = ScaledView::fit(rect(100, 50, w, h), size(1280, 800));
            for (x, y) in [(0, 0), (17, 33), (400, 300), (449, 799)] {
                let point = ImagePoint::new(x, y);
                if x >= view.image().width() || y >= view.image().height() {
                    continue;
                }
                let screen = view.to_screen(point).unwrap();
                assert_eq!(view.to_image(screen), Some(point), "{w}x{h} at {point}");
            }
            assert_eq!(view.to_image(Point::new(99, 50)), None);
        }
    }
}
