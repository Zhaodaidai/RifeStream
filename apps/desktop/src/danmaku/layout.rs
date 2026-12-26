//! Shared reference-space contract for scheduling and native presentation.
//! Area controls row capacity, never font scale; coordinates start at video top.
pub const REFERENCE_WIDTH: f64 = 1280.;
pub const REFERENCE_HEIGHT: f64 = 720.;
pub const AREA_PRESETS: [u32; 5] = [10, 25, 50, 75, 100];
const LINE_SPACING: f64 = 1.4;
const COORDINATE_EPSILON: f64 = 0.001;

pub fn normalize_area(requested: f64) -> u32 {
    let requested = if requested.is_finite() {
        requested
    } else {
        50.
    };
    AREA_PRESETS
        .into_iter()
        .min_by(|a, b| {
            (f64::from(*a) - requested)
                .abs()
                .total_cmp(&(f64::from(*b) - requested).abs())
        })
        .unwrap_or(50)
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Layout {
    font_size: f64,
    area_height: f64,
    line_height: f64,
    lane_count: usize,
}
impl Layout {
    pub fn new(font_size: f64, area: u32) -> Self {
        let font_size = if font_size.is_finite() {
            font_size.clamp(12., 36.)
        } else {
            24.
        };
        let area_height = REFERENCE_HEIGHT * f64::from(normalize_area(f64::from(area))) / 100.;
        let line_height = font_size * LINE_SPACING;
        Self {
            font_size,
            area_height,
            line_height,
            lane_count: (area_height / line_height).floor() as usize,
        }
    }
    pub fn font_size(self) -> f64 {
        self.font_size
    }
    pub fn area_height(self) -> f64 {
        self.area_height
    }
    pub fn lane_count(self) -> usize {
        self.lane_count
    }
    pub fn row_y(self, mode: u32, lane: usize) -> Option<f64> {
        (lane < self.lane_count).then(|| {
            if mode == 4 {
                self.area_height - self.line_height * (lane + 1) as f64
            } else {
                self.line_height * lane as f64
            }
        })
    }
    pub fn contains_row(self, y: f64) -> bool {
        y.is_finite() && y >= 0. && y + self.line_height <= self.area_height + COORDINATE_EPSILON
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn all_presets_and_fonts_allocate_only_complete_top_anchored_rows() {
        for area in AREA_PRESETS {
            for size in 12..=36 {
                let layout = Layout::new(size as f64, area);
                assert_eq!(layout.font_size(), size as f64);
                assert_eq!(layout.area_height(), 720. * area as f64 / 100.);
                for mode in [1, 4, 5] {
                    for lane in 0..layout.lane_count() {
                        assert!(layout.contains_row(layout.row_y(mode, lane).unwrap()));
                    }
                    assert_eq!(layout.row_y(mode, layout.lane_count()), None);
                }
                assert_eq!(layout.row_y(1, 0), Some(0.));
                assert_eq!(layout.row_y(5, 0), Some(0.));
                assert!(!layout.contains_row(-0.01));
                assert!(!layout.contains_row(layout.area_height() - size as f64));
                assert!(!layout.contains_row(f64::NAN));
            }
        }
    }
    #[test]
    fn migration_and_layout_share_the_same_preset_policy() {
        assert_eq!(normalize_area(63.), 75);
        assert_eq!(normalize_area(f64::NAN), 50);
        assert_eq!(Layout::new(24., 63), Layout::new(24., 75));
        assert_eq!(Layout::new(f64::NAN, 50).font_size(), 24.);
    }
}
