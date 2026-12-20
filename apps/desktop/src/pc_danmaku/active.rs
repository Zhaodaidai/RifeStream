//! Visible comments are ordered by their start time, just like Scene::entries.
use super::Scene;

#[derive(Default)]
pub(super) struct ActiveWindow {
    pub(super) indices: Vec<usize>,
    pub(super) rolling: bool,
    // Source time, before the user-specified display delay.
    from: f64,
    until: f64,
    next: usize,
    initialized: bool,
    #[cfg(test)]
    rebuilds: u64,
}

impl ActiveWindow {
    // Returns true when the renderer should refresh its layout working set.
    pub(super) fn update(&mut self, scene: &Scene, time: f64) -> bool {
        let source = time - scene.settings.delay;
        if self.initialized && source >= self.from && source < self.until {
            return false;
        }
        let entries = &scene.entries;
        let next = entries.partition_point(|e| e.time <= source);
        // Rebuild on rewind or a long jump. Never replay a whole episode on seek.
        if !self.initialized || source < self.from || source - self.from > 80. {
            scene.active(time, &mut self.indices);
            self.initialized = true;
            #[cfg(test)]
            {
                self.rebuilds += 1;
            }
        } else {
            self.indices.retain(|&i| entries[i].end > source);
            if scene.settings.enabled {
                self.indices
                    .extend((self.next..next).filter(|&i| entries[i].end > source));
            }
        }
        self.next = next;
        self.from = source;
        self.until = entries.get(next).map_or(f64::INFINITY, |e| e.time);
        self.rolling = false;
        for &i in &self.indices {
            self.until = self.until.min(entries[i].end);
            self.rolling |= entries[i].mode == 1;
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    #[test]
    fn cached_membership_matches_full_scan_and_reuses_stable_intervals() {
        let scene: Scene = serde_json::from_value(json!({"settings":{"delay":2},"entries":[
            {"time":1.,"end":9.,"text":"中文","mode":1,"color":0,"width":48.,"y":0.},
            {"time":4.,"end":6.,"text":"固定","mode":5,"color":0,"width":48.,"y":0.}]}))
        .unwrap();
        let mut window = ActiveWindow::default();
        let mut expected = vec![];
        for i in 0..10000 {
            let t = 3. + i as f64 / 10000.;
            window.update(&scene, t);
            scene.active(t, &mut expected);
            assert_eq!(window.indices, expected);
        }
        assert_eq!(window.rebuilds, 1);
        for t in [6., 8., 11., 0., 3., 100., 4.] {
            window.update(&scene, t);
            scene.active(t, &mut expected);
            assert_eq!(window.indices, expected);
        }
        println!(
            "ACTIVE_WINDOW stable_frames=10000 full_scans_before=10000 cached_scans=1 boundaries_and_rewind=match"
        );
    }

    #[test]
    fn dense_comments_match_full_scan_after_jumps_and_rewinds() {
        let mut scene = Scene::default();
        scene.settings.delay = -0.375;
        for i in 0..8000 {
            let time = (i / 4) as f64 * 0.05;
            scene.entries.push(crate::pc_danmaku::Entry {
                time,
                end: time + 0.1 + f64::from(i % 37) * 0.1,
                mode: if i % 5 == 0 { 1 } else { 5 },
                text: String::new(),
                color: 0,
                width: 10.,
                y: 0.,
            });
        }
        let mut window = ActiveWindow::default();
        let mut expected = Vec::new();
        for i in 0..3000 {
            let time = i as f64 / 60.;
            window.update(&scene, time);
            scene.active(time, &mut expected);
            assert_eq!(window.indices, expected);
            assert_eq!(
                window.rolling,
                expected.iter().any(|&i| scene.entries[i].mode == 1)
            );
        }
        assert_eq!(window.rebuilds, 1);
        for time in [180., 82., 82.5, 0., 95., 170.] {
            window.update(&scene, time);
            scene.active(time, &mut expected);
            assert_eq!(window.indices, expected);
        }
    }
}
