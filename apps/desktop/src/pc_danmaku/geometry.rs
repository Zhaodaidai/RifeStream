//! The only reference-to-screen conversion used by native danmaku.
//! Video geometry establishes scale; area establishes capacity and clip bounds.
use crate::danmaku::layout::{Layout, REFERENCE_HEIGHT};
use serde_json::Value;

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Viewport {
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
}
impl Viewport {
    pub fn from_osd(w: u32, h: u32, d: &Value) -> Self {
        let sx = w as f32 / d["w"].as_f64().unwrap_or(w as f64).max(1.) as f32;
        let sy = h as f32 / d["h"].as_f64().unwrap_or(h as f64).max(1.) as f32;
        let n = |key: &str| d[key].as_f64().unwrap_or(0.).max(0.) as f32;
        Self {
            x: n("ml") * sx,
            y: n("mt") * sy,
            width: (w as f32 - (n("ml") + n("mr")) * sx).max(1.),
            height: (h as f32 - (n("mt") + n("mb")) * sy).max(1.),
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub struct ScreenLayout {
    pub video: Viewport,
    pub clip: Viewport,
    pub font: f32,
    reference: Layout,
    scale: f32,
    font_key: u32,
    area_key: u32,
}
impl ScreenLayout {
    pub fn new(video: Viewport, font_size: f32, area: u32) -> Self {
        let reference = Layout::new(f64::from(font_size), area);
        let scale = video.height / REFERENCE_HEIGHT as f32;
        Self {
            video,
            clip: Viewport {
                height: reference.area_height() as f32 * scale,
                ..video
            },
            font: (reference.font_size() as f32 * scale).max(1.),
            reference,
            scale,
            font_key: font_size.to_bits(),
            area_key: area,
        }
    }
    pub fn matches(self, video: Viewport, font_size: f32, area: u32) -> bool {
        self.video == video && self.font_key == font_size.to_bits() && self.area_key == area
    }
    pub fn row_origin(self, reference_y: f32, ink_top: f32, ink_bottom: f32) -> Option<f32> {
        if !self.reference.contains_row(f64::from(reference_y)) {
            return None;
        }
        let y = self.video.y + reference_y * self.scale;
        // Ink bounds include the outline. Reserve one physical pixel of AA
        // coverage inside integral clip edges, independent of video scaling.
        (ink_top.is_finite()
            && ink_bottom.is_finite()
            && ink_bottom >= ink_top
            && y + ink_top - 1. >= self.clip.y.ceil()
            && y + ink_bottom + 1. <= (self.clip.y + self.clip.height).floor())
        .then_some(y)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::danmaku::layout::AREA_PRESETS;
    use serde_json::json;
    #[test]
    fn video_letterbox_and_dpi_define_scale_not_area() {
        let video = Viewport::from_osd(1920, 1080, &json!({"w":960,"h":540,"mt":67.5,"mb":67.5}));
        assert_eq!(
            video,
            Viewport {
                x: 0.,
                y: 135.,
                width: 1920.,
                height: 810.
            }
        );
        for area in AREA_PRESETS {
            let screen = ScreenLayout::new(video, 24., area);
            assert_eq!(screen.font, 27.);
            assert_eq!(screen.clip.y, video.y);
            assert_eq!(screen.clip.height, video.height * area as f32 / 100.);
            assert_eq!(screen.clip.width, video.width);
        }
    }
    #[test]
    fn scheduler_rows_and_screen_coordinates_share_one_contract() {
        for (width, height, osd) in [
            (1280, 720, json!({})),
            (1920, 1080, json!({})),
            (2560, 1600, json!({"w":1280,"h":800,"mt":40,"mb":40})),
        ] {
            let video = Viewport::from_osd(width, height, &osd);
            for area in AREA_PRESETS {
                for size in 12..=36 {
                    let reference = Layout::new(size as f64, area);
                    let screen = ScreenLayout::new(video, size as f32, area);
                    assert!(screen.matches(video, size as f32, area));
                    assert!(!screen.matches(video, size as f32 + 1., area));
                    assert!((screen.font - size as f32 * video.height / 720.).abs() < 0.001);
                    for mode in [1, 4, 5] {
                        for lane in 0..reference.lane_count() {
                            let y = reference.row_y(mode, lane).unwrap() as f32;
                            // A known bounded ink box: outlines and AA fit the row.
                            let mapped = screen.row_origin(y, 2., screen.font);
                            assert!(
                                (mapped.expect("complete row")
                                    - (video.y + y * video.height / 720.))
                                    .abs()
                                    < 0.001
                            );
                        }
                    }
                    assert_eq!(screen.row_origin(-1., 2., screen.font), None);
                    assert_eq!(
                        screen.row_origin(reference.area_height() as f32 - 1., 2., screen.font),
                        None
                    );
                    assert_eq!(screen.row_origin(0., 2., screen.clip.height), None);
                }
            }
        }
    }
    #[test]
    fn scheduled_native_entries_use_the_same_screen_layout_contract() {
        use crate::danmaku::{Comment, ass};
        let video = Viewport {
            x: 20.,
            y: 135.,
            width: 1920.,
            height: 810.,
        };
        for area in AREA_PRESETS {
            for font_size in [12., 24., 36.] {
                let reference = Layout::new(font_size, area);
                let screen = ScreenLayout::new(video, font_size as f32, area);
                for mode in [1, 4, 5] {
                    let comments: Vec<_> = (0..100)
                        .map(|i| Comment {
                            time: 1.,
                            text: format!("layout row {i}"),
                            mode,
                            color: 0xffffff,
                        })
                        .collect();
                    let (_, entries) = ass(&comments, &json!({"fontSize":font_size,"area":area}));
                    assert_eq!(entries.len(), reference.lane_count());
                    for (lane, entry) in entries.iter().enumerate() {
                        let y = entry["y"].as_f64().unwrap();
                        assert_eq!(y, reference.row_y(mode, lane).unwrap());
                        assert!(screen.row_origin(y as f32, 2., screen.font).is_some());
                    }
                }
            }
        }
    }
    #[test]
    fn placement_cache_tracks_area_resize_and_origin_without_coupling_font_size() {
        let video = Viewport {
            x: 20.,
            y: 30.,
            width: 1920.,
            height: 1080.,
        };
        let screen = ScreenLayout::new(video, 24., 50);
        let larger_area = ScreenLayout::new(video, 24., 100);
        assert_eq!(screen.font, larger_area.font);
        assert!(!screen.matches(video, 24., 100));
        assert!(!screen.matches(Viewport { y: 31., ..video }, 24., 50));
        assert!(!screen.matches(
            Viewport {
                width: 1919.,
                ..video
            },
            24.,
            50
        ));
        assert!(!screen.matches(
            Viewport {
                height: 1079.,
                ..video
            },
            24.,
            50
        ));
        let resized = ScreenLayout::new(
            Viewport {
                height: 720.,
                ..video
            },
            24.,
            50,
        );
        assert_eq!(resized.font, 24.);
        assert_ne!(resized.font, screen.font);
    }
    #[test]
    fn complete_ink_must_fit_even_when_the_logical_row_fits() {
        let screen = ScreenLayout::new(
            Viewport {
                x: 0.,
                y: 10.25,
                width: 960.,
                height: 540.,
            },
            24.,
            10,
        );
        assert!(screen.row_origin(0., 2., 27.).is_some());
        assert!(screen.row_origin(33.6, 2., 27.).is_some());
        assert!(screen.row_origin(33.6, 2., 29.).is_none());
        assert!(screen.row_origin(0., -1., 27.).is_none());
        assert!(screen.row_origin(0., 2., f32::NAN).is_none());
        assert!(screen.row_origin(0., 27., 2.).is_none());
    }
}
