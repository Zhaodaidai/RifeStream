//! Persistent, independently scrolling playback queue. Only visible rows are rendered.
use super::{Action, Desktop, queue_title};
use crate::design as d;
use cpui::{IconName, Ui};
use serde_json::Value;

const ROW_HEIGHT: f32 = 68.;
const ROW_CONTENT_HEIGHT: f32 = 62.;

#[derive(Default)]
pub(super) struct QueueView {
    observed_current: Option<(String, usize)>,
    requested_source: Option<String>,
    center_pending: bool,
    centering_height: Option<f32>,
    pub(super) viewport: Option<cpui::Rect>,
}

impl QueueView {
    pub(super) fn request_source(&mut self, source: &str) {
        // Wait for the asynchronous playback worker to publish the selected episode.
        self.requested_source = Some(source.to_owned());
    }

    fn observe(&mut self, item: Option<(usize, &Value)>) {
        let current =
            item.map(|(index, item)| (item["id"].as_str().unwrap_or("").to_owned(), index));
        let requested = self.requested_source.as_deref().is_some_and(|source| {
            item.is_some_and(|(_, item)| item["source"].as_str() == Some(source))
        });
        if requested {
            self.requested_source = None;
        }
        if self.observed_current != current || requested {
            self.observed_current = current;
            self.center_pending = self.observed_current.is_some();
            self.centering_height = None;
        }
    }

    fn center(&mut self) {
        self.center_pending = true;
        self.centering_height = None;
    }
}

fn centered_offset(index: usize, count: usize, viewport_height: f32) -> f32 {
    let center = (index as f32 + 0.5) * ROW_HEIGHT;
    let max_offset = (count as f32 * ROW_HEIGHT - viewport_height).max(0.);
    (center - viewport_height / 2.).clamp(0., max_offset)
}
fn source_label(item: &Value) -> &'static str {
    match item["online_work"]["provider"].as_str() {
        Some("hongguo") => "红果短剧",
        Some("sorani") => "青空动漫",
        Some("bilibili") => "哔哩哔哩",
        Some("tencent") => "腾讯视频",
        Some("iqiyi") => "爱奇艺",
        Some("youku") => "优酷",
        Some("mango") => "芒果 TV",
        _ if item["kind"] == "file"
            || std::path::Path::new(item["source"].as_str().unwrap_or("")).is_absolute() =>
        {
            "本地文件"
        }
        _ => "媒体链接",
    }
}

fn playback_status(state: &Value) -> (&'static str, cpui::Color) {
    match state["phase"].as_str() {
        Some("preparing") => ("正在准备", d::WARNING),
        Some("failed") => ("播放失败", d::ERROR),
        Some("ready") if state["paused"] == true => ("已暂停", d::SECONDARY),
        Some("ready") => ("正在播放", d::ACCENT),
        _ => ("当前媒体", d::SECONDARY),
    }
}

fn progress(state: &Value) -> (f64, f64, f64) {
    let finite = |key: &str| {
        state[key]
            .as_f64()
            .filter(|n| n.is_finite())
            .unwrap_or(0.)
            .max(0.)
    };
    let duration = finite("duration");
    let position = finite("position");
    let fraction = if duration > 0. {
        (position / duration).clamp(0., 1.)
    } else {
        0.
    };
    (position, duration, fraction)
}

impl Desktop {
    pub(super) fn queue_width(window_width: f32) -> i32 {
        if window_width >= 1440. {
            344
        } else if window_width >= 1120. {
            312
        } else if window_width >= 960. {
            256
        } else {
            216
        }
    }

    pub(super) fn clear_menu(ui: &mut Ui<'_>, label: &str) {
        let trigger = ui
            .button(label)
            .ghost()
            .small()
            .icon(IconName::Trash)
            .icon_only()
            .tooltip("清空播放列表")
            .response();
        ui.dropdown_menu(&trigger).children(|ui| {
            if ui
                .menu_item("清空播放列表")
                .icon(IconName::Trash)
                .danger()
                .clicked()
            {
                ui.open_dialog("clear-playlist");
            }
        });
    }

    fn queue_current(&self, ui: &mut Ui<'_>, state: &Value, item: &Value, width: i32) {
        let (status, color) = playback_status(state);
        ui.column()
            .w_fill()
            .p(12)
            .gap(10)
            .rounded(12)
            .bg(d::QUEUE_CARD)
            .border(1, d::LINE)
            .children(|ui| {
                ui.row().w_fill().gap(6).items_center().children(|ui| {
                    ui.icon(IconName::Circle).size(7).text_color(color);
                    ui.text(status).text_sm().font_semibold().text_color(color);
                    ui.spacer();
                    ui.icon(if state["active_output"] == "mobile" {
                        IconName::Smartphone
                    } else {
                        IconName::Monitor
                    })
                    .size(12)
                    .text_color(d::QUIET);
                });
                ui.row().w_fill().gap(10).items_center().children(|ui| {
                    if width >= 256 {
                        self.poster(ui, item, 38, 52);
                    }
                    ui.column().w_fill().gap(6).children(|ui| {
                        // Keep the full title here, reserving the short episode label for the list.
                        ui.text(item["title"].as_str().unwrap_or("未命名媒体"))
                            .font_semibold()
                            .w_fill()
                            .truncate();
                        ui.text(source_label(item)).text_sm().text_color(d::QUIET);
                    });
                });
                let (position, duration, fraction) = progress(state);
                ui.progress(fraction);
                ui.row().w_fill().items_center().children(|ui| {
                    ui.text(d::clock(position))
                        .text_sm()
                        .text_color(d::SECONDARY);
                    ui.spacer();
                    ui.text(if duration > 0. {
                        d::clock(duration)
                    } else {
                        "时长待获取".into()
                    })
                    .text_sm()
                    .text_color(d::QUIET);
                });
            });
    }

    pub(super) fn queue(&mut self, ui: &mut Ui<'_>, state: &Value) {
        let width = Self::queue_width(ui.window_size().0);
        let height = (ui.window_size().1 - 49.).max(1.);
        let items = state["items"].as_array().map(Vec::as_slice).unwrap_or(&[]);
        let current_id = state["current_id"].as_str();
        let current = current_id.and_then(|id| {
            items
                .iter()
                .position(|item| item["id"].as_str() == Some(id))
        });
        self.queue_view.observe(current.map(|i| (i, &items[i])));
        ui.column()
            .w(width)
            .h(height)
            .bg(d::QUEUE)
            .p(14)
            .gap(12)
            .children(|ui| {
                ui.row().w_fill().gap(6).items_center().children(|ui| {
                    ui.icon(IconName::List).size(16).text_color(d::ACCENT);
                    ui.text("播放队列").text_size(14).font_semibold();
                    ui.spacer();
                    if d::icon_button(ui, IconName::Plus, "添加媒体") {
                        ui.open_dialog("add-media");
                    }
                    Self::clear_menu(ui, "队列操作");
                });
                ui.row().w_fill().gap(6).items_center().children(|ui| {
                    ui.text(format!("{} 项媒体", items.len()))
                        .text_sm()
                        .text_color(d::QUIET);
                    ui.spacer();
                    ui.text("顺序播放").text_sm().text_color(d::SECONDARY);
                });
                if items.is_empty() {
                    self.queue_view.viewport = None;
                    // Flex centering keeps the empty state balanced at every window height.
                    ui.column()
                        .w_fill()
                        .h_fill()
                        .gap(12)
                        .items_center()
                        .justify_center()
                        .children(|ui| {
                            ui.column()
                                .w(64)
                                .h(64)
                                .rounded(20)
                                .bg(d::QUEUE_CARD)
                                .items_center()
                                .justify_center()
                                .children(|ui| {
                                    ui.icon(IconName::List).size(26).text_color(d::ACCENT);
                                });
                            ui.text("好内容，即将登场").font_semibold();
                            ui.text("添加文件或链接，开始播放").text_sm().muted();
                            if ui
                                .button("添加文件或链接")
                                .small()
                                .primary()
                                .icon(IconName::Plus)
                                .clicked()
                            {
                                ui.open_dialog("add-media");
                            }
                        });
                    return;
                }
                if let Some(index) = current {
                    self.queue_current(ui, state, &items[index], width);
                }
                let mut locate = false;
                ui.row().w_fill().gap(6).items_center().children(|ui| {
                    ui.text("播放列表")
                        .text_sm()
                        .font_semibold()
                        .text_color(d::SECONDARY);
                    ui.spacer();
                    if current.is_some() {
                        locate = ui
                            .button("定位当前项")
                            .small()
                            .ghost()
                            .tooltip("将当前媒体居中显示，不切换播放")
                            .clicked();
                    }
                });
                if locate {
                    self.queue_view.center();
                }
                ui.key("queue-list", |ui| {
                    let list =
                        ui.list(items.len())
                            .row_height(ROW_HEIGHT)
                            .h_fill()
                            .show(|ui, index| {
                                let item = &items[index];
                                let id = item["id"].as_str().unwrap_or("");
                                let selected = current == Some(index);
                                let next = current.is_some_and(|i| index == i + 1);
                                let (title, series) = queue_title(item);
                                let mut remove = false;
                                let (_, response) = ui
                                    .row()
                                    .w_fill()
                                    .h(ROW_CONTENT_HEIGHT)
                                    .px(8)
                                    .gap(8)
                                    .items_center()
                                    .rounded(10)
                                    .bg(if selected { d::SELECTED } else { d::QUEUE })
                                    .hover(|s| {
                                        s.bg(if selected {
                                            d::QUEUE_ACTIVE_HOVER
                                        } else {
                                            d::PANEL
                                        })
                                    })
                                    .children_with_response(|ui| {
                                        ui.column()
                                            .w(24)
                                            .h(30)
                                            .items_center()
                                            .justify_center()
                                            .children(|ui| {
                                                if selected {
                                                    ui.icon(if state["paused"] == true {
                                                        IconName::Pause
                                                    } else {
                                                        IconName::Play
                                                    })
                                                    .size(14)
                                                    .text_color(d::ACCENT);
                                                } else {
                                                    ui.text(format!("{:02}", index + 1))
                                                        .text_sm()
                                                        .text_color(d::QUIET);
                                                }
                                            });
                                        ui.column().w_fill().gap(5).children(|ui| {
                                            ui.text(title)
                                                .w_fill()
                                                .truncate()
                                                .font_medium()
                                                .text_color(if selected {
                                                    d::ACCENT
                                                } else {
                                                    d::TEXT
                                                });
                                            let subtitle = if selected {
                                                playback_status(state).0
                                            } else if next {
                                                "下一项 · 即将播放"
                                            } else {
                                                series.unwrap_or_else(|| source_label(item))
                                            };
                                            ui.text(subtitle)
                                                .text_sm()
                                                .w_fill()
                                                .truncate()
                                                .text_color(if selected || next {
                                                    d::ACCENT
                                                } else {
                                                    d::QUIET
                                                });
                                        });
                                        // Stable hit targets also remain accessible without hover.
                                        remove =
                                            d::icon_button(ui, IconName::Close, "删除队列媒体");
                                    });
                                ui.tooltip(&response, item["title"].as_str().unwrap_or(title));
                                if response.hovered() {
                                    ui.set_cursor(cpui::CursorIcon::Pointer);
                                }
                                if remove {
                                    self.send(Action::Remove(id.into()));
                                } else if response.clicked() {
                                    self.send(Action::Play(Some(id.into()), 0));
                                }
                            });
                    let viewport = list.rect();
                    self.queue_view.viewport = Some(viewport);
                    if self.queue_view.center_pending
                        && let Some(index) = current
                    {
                        if viewport.h > 0. {
                            ui.set_scroll_offset(
                                &list,
                                centered_offset(index, items.len(), viewport.h),
                            );
                            // Response geometry is from the previous layout. Confirm its height once
                            // more so adding/removing the current-media card cannot misalign the row.
                            if self.queue_view.centering_height == Some(viewport.h) {
                                self.queue_view.center_pending = false;
                            } else {
                                self.queue_view.centering_height = Some(viewport.h);
                                ui.request_repaint();
                            }
                        } else {
                            ui.request_repaint();
                        }
                    }
                });
                ui.separator();
                ui.column().w_fill().gap(6).children(|ui| {
                    let remaining =
                        current.map_or(items.len(), |i| items.len().saturating_sub(i + 1));
                    ui.row().w_fill().items_center().children(|ui| {
                        ui.text(format!("共 {} 项", items.len()))
                            .text_sm()
                            .text_color(d::QUIET);
                        ui.spacer();
                        ui.text(format!("待播 {remaining} 项"))
                            .text_sm()
                            .text_color(d::QUIET);
                    });
                    let (hint, color) = match state["next_preload"]["phase"].as_str() {
                        Some("loading") => ("正在预缓冲下一集…", d::WARNING),
                        Some("ready") => ("下一集已准备就绪", d::ACCENT),
                        Some("failed") => ("预缓冲不可用 · 切集时重试", d::QUIET),
                        _ if remaining == 0 => ("已到队列末尾", d::QUIET),
                        _ => ("按列表顺序连续播放", d::QUIET),
                    };
                    ui.text(hint)
                        .text_sm()
                        .w_fill()
                        .truncate()
                        .text_color(color);
                });
            });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn centered_position_clamps_at_queue_boundaries() {
        assert_eq!(
            centered_offset(56, 120, 400.),
            56. * ROW_HEIGHT + 34. - 200.
        );
        assert_eq!(centered_offset(0, 120, 400.), 0.);
        assert_eq!(centered_offset(119, 120, 400.), 120. * ROW_HEIGHT - 400.);
        assert_eq!(centered_offset(1, 2, 400.), 0.);
    }

    #[test]
    fn current_changes_center_once_and_same_episode_requests_center_again() {
        let first = json!({"id":"a","source":"https://test/1"});
        let second = json!({"id":"b","source":"https://test/2"});
        let mut view = QueueView::default();
        view.observe(Some((0, &first)));
        assert!(view.center_pending);
        view.center_pending = false;
        view.observe(Some((0, &first)));
        assert!(
            !view.center_pending,
            "progress updates must not undo manual scrolling"
        );
        view.request_source("https://test/2");
        view.observe(Some((0, &first)));
        assert!(
            !view.center_pending,
            "wait for the requested episode to become current"
        );
        view.observe(Some((1, &second)));
        assert!(view.center_pending);
        view.center_pending = false;
        view.request_source("https://test/2");
        view.observe(Some((1, &second)));
        assert!(
            view.center_pending,
            "selecting the same episode must locate it again"
        );
        view.observe(None);
        assert!(!view.center_pending);
    }

    #[test]
    fn playback_labels_and_progress_are_honest_and_bounded() {
        assert_eq!(
            playback_status(&json!({"phase":"ready","paused":true})).0,
            "已暂停"
        );
        assert_eq!(playback_status(&json!({"phase":"ready"})).0, "正在播放");
        assert_eq!(playback_status(&json!({"phase":"stopped"})).0, "当前媒体");
        assert_eq!(playback_status(&json!({"phase":"failed"})).0, "播放失败");
        assert_eq!(progress(&json!({"position":150,"duration":100})).2, 1.);
        assert_eq!(progress(&json!({"position":-50,"duration":100})).2, 0.);
        assert_eq!(progress(&json!({"position":50,"duration":0})).2, 0.);
    }
}
