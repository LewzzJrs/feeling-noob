use crate::app::App;
use crate::lang::{tr, trf};
use crate::timeline::{automation_label, device_effect, device_params};
use crate::ui_kit::hint;
use eframe::egui::{self, Align2, Color32, FontId, Pos2, Rect, Sense, Stroke, Ui, vec2};
use fnoob_core::clip_envelope as envelope;
use fnoob_core::edit;
use fnoob_core::model::{AutomationParam, Id, Region, RegionContent, Track, value_at};

const LINE: Color32 = Color32::from_rgb(250, 210, 90);

#[derive(Default)]
pub struct EnvelopeView {
    pub open: bool,
    param: AutomationParam,
    drag: Option<(Region, AutomationParam, usize)>,
}

enum Change {
    Add(u64, f32),
    Curve(usize, f32),
    Delete(usize),
}

fn text(param: AutomationParam, value: f32) -> String {
    match param {
        AutomationParam::Volume | AutomationParam::Send(_) if value <= envelope::LOWEST_DB => {
            tr("silent").to_owned()
        }
        AutomationParam::Volume | AutomationParam::Send(_) => format!("{value:+.1} dB"),
        AutomationParam::Pan => format!("Pan {value:+.2}"),
        AutomationParam::Device(..) => format!("{:+.0}%", value * 100.0),
    }
}

fn rounded(param: AutomationParam, value: f32) -> f32 {
    match param {
        AutomationParam::Volume | AutomationParam::Send(_) => (value * 2.0).round() / 2.0,
        AutomationParam::Pan | AutomationParam::Device(..) => (value * 100.0).round() / 100.0,
    }
}

fn params(track: &Track, returns: usize) -> Vec<AutomationParam> {
    let mut all = AutomationParam::with_sends(returns);
    all.extend(
        device_params(track, &Default::default())
            .into_iter()
            .filter(|p| match p {
                AutomationParam::Device(slot, _) => device_effect(track, *slot).is_some(),
                _ => true,
            }),
    );
    all
}

impl App {
    fn envelope_param(&self, track: &Track) -> AutomationParam {
        let param = self.envelopes.param;
        if params(track, self.project.returns.len()).contains(&param) {
            param
        } else {
            AutomationParam::Volume
        }
    }

    pub(crate) fn envelope_header(&mut self, ui: &mut Ui, id: Id) {
        ui.separator();
        if hint(
            ui.selectable_label(self.envelopes.open, tr("Envelopes")),
            "Clip envelopes: change volume, pan, sends or effects inside this clip only.",
        )
        .clicked()
        {
            self.envelopes.open = !self.envelopes.open;
        }
        if !self.envelopes.open {
            return;
        }
        let Some((track, region)) = self.project.find_region(id) else {
            return;
        };
        let current = self.envelope_param(track);
        let name = |param| automation_label(track, param, &self.plugins.params);
        let mut picked = current;
        egui::ComboBox::from_id_salt("envelope_param")
            .width(190.0)
            .selected_text(name(current))
            .show_ui(ui, |ui| {
                for param in params(track, self.project.returns.len()) {
                    let used = !region.envelopes.lane(param).is_empty();
                    let label = if used {
                        egui::RichText::new(name(param)).color(LINE)
                    } else {
                        egui::RichText::new(name(param))
                    };
                    ui.selectable_value(&mut picked, param, label);
                }
            });
        let used = !region.envelopes.lane(current).is_empty();
        let clear = ui
            .add_enabled(used, egui::Button::new(tr("Clear")))
            .on_hover_text(tr("Delete every point of this envelope"))
            .clicked();
        self.envelopes.param = picked;
        if clear {
            self.edit(|p| {
                if let Some(r) = edit::region_mut(p, id) {
                    r.envelopes.lane_mut(current).clear();
                }
            });
        }
    }

    pub(crate) fn envelope_view(&mut self, ui: &mut Ui, region: &Region) {
        let id = region.id;
        let Some((track, _)) = self.project.find_region(id) else {
            return;
        };
        let param = self.envelope_param(track);
        let (low, high) = envelope::range(param);
        let span = envelope::span(region);
        let (rect, background) =
            ui.allocate_exact_size(ui.available_size(), Sense::click_and_drag());
        let painter = ui.painter_at(rect);
        painter.rect_filled(rect, 2.0, ui.visuals().extreme_bg_color);
        let body = Rect::from_min_max(
            egui::pos2(rect.left() + 8.0, rect.top() + 18.0),
            egui::pos2(rect.right() - 8.0, rect.bottom() - 8.0),
        );
        if body.width() < 20.0 || body.height() < 20.0 {
            return;
        }
        let x_of = |tick: f64| body.left() + (tick / span as f64) as f32 * body.width();
        let tick_of =
            |x: f32| f64::from((x - body.left()) / body.width()).clamp(0.0, 1.0) * span as f64;
        let y_of = |value: f32| {
            body.bottom() - (value.clamp(low, high) - low) / (high - low) * body.height()
        };
        let value_of = |y: f32| {
            let t = ((body.bottom() - y) / body.height()).clamp(0.0, 1.0);
            rounded(param, low + (high - low) * t)
        };
        let beat = fnoob_core::time::ticks_per_beat(self.project.time_signature).max(1);
        let per_bar = u64::from(self.project.time_signature.numerator.max(1));
        let step =
            (span / beat / 200 + 1).next_multiple_of(if span / beat > 200 { per_bar } else { 1 });
        for index in (0..=span / beat).step_by(step as usize) {
            let x = x_of((index * beat) as f64);
            let strong = index.is_multiple_of(per_bar);
            let alpha = if strong { 40 } else { 14 };
            painter.vline(
                x,
                body.y_range(),
                Stroke::new(1.0, Color32::from_white_alpha(alpha)),
            );
            if strong && index * beat < span {
                painter.text(
                    egui::pos2(x + 3.0, rect.top() + 9.0),
                    Align2::LEFT_CENTER,
                    format!("{}", index / per_bar + 1),
                    FontId::proportional(10.0),
                    ui.visuals().weak_text_color(),
                );
            }
        }
        self.envelope_backdrop(&painter, body, region, span);
        painter.hline(
            body.x_range(),
            y_of(0.0),
            Stroke::new(1.0, Color32::from_white_alpha(70)),
        );
        let points = region.envelopes.lane(param);
        if points.is_empty() {
            painter.hline(
                body.x_range(),
                y_of(0.0),
                Stroke::new(1.5, LINE.gamma_multiply(0.5)),
            );
            painter.text(
                body.center_top() + vec2(0.0, 6.0),
                Align2::CENTER_TOP,
                tr("Click to add a point. The line shown now means no change to the track."),
                FontId::proportional(12.0),
                ui.visuals().weak_text_color(),
            );
        } else {
            let mut ticks: Vec<u64> = (0..=(body.width() / 3.0) as u64)
                .map(|i| tick_of(body.left() + i as f32 * 3.0) as u64)
                .chain(points.iter().map(|p| p.tick))
                .chain([span])
                .filter(|t| *t <= span)
                .collect();
            ticks.sort_unstable();
            let line: Vec<Pos2> = ticks
                .into_iter()
                .map(|t| egui::pos2(x_of(t as f64), y_of(value_at(points, t, 0.0))))
                .collect();
            painter.add(egui::Shape::line(line, Stroke::new(2.0, LINE)));
        }
        let snapped = |x: f32| {
            let tick = tick_of(x).round() as u64;
            self.snapped(region.start_tick + tick)
                .saturating_sub(region.start_tick)
                .min(span)
        };
        let mut change = None;
        let mut grabbed = None;
        for (index, point) in points.iter().enumerate().filter(|(_, p)| p.tick <= span) {
            let center = egui::pos2(x_of(point.tick as f64), y_of(point.value));
            let response = ui.interact(
                Rect::from_center_size(center, vec2(14.0, 14.0)),
                ui.scope_id().with(("envelope_point", id, param, index)),
                Sense::click_and_drag(),
            );
            let hot = response.hovered() || response.dragged();
            painter.circle_filled(center, if hot { 5.5 } else { 4.5 }, LINE);
            let response = response.on_hover_text(trf!(
                "{}. Right-click for the curve or to delete.",
                text(param, point.value)
            ));
            if response.drag_started() {
                grabbed = Some(index);
            }
            response.context_menu(|ui| {
                for (label, curve) in [
                    (tr("Straight"), 0.0),
                    (tr("Slow start"), 0.6),
                    (tr("Fast start"), -0.6),
                ] {
                    if ui
                        .selectable_label((point.curve - curve).abs() < 0.01, label)
                        .on_hover_text(tr("Shape of the line from this point to the next"))
                        .clicked()
                    {
                        change = Some(Change::Curve(index, curve));
                        ui.close();
                    }
                }
                ui.separator();
                if ui.button(tr("Delete point")).clicked() {
                    change = Some(Change::Delete(index));
                    ui.close();
                }
            });
        }
        if background.clicked()
            && let Some(pos) = background.interact_pointer_pos()
        {
            change = Some(Change::Add(snapped(pos.x), value_of(pos.y)));
        }
        let pointer = ui.input(|i| i.pointer.latest_pos().filter(|_| i.pointer.primary_down()));
        let target = pointer.map(|pos| (snapped(pos.x), value_of(pos.y)));
        if let (Some(pos), true) = (pointer, self.envelopes.drag.is_some()) {
            painter.text(
                egui::pos2(
                    pos.x.clamp(body.left() + 30.0, body.right() - 30.0),
                    (pos.y - 12.0).max(body.top() + 12.0),
                ),
                Align2::CENTER_BOTTOM,
                text(param, value_of(pos.y)),
                FontId::proportional(12.0),
                Color32::WHITE,
            );
        }
        hint(
            background,
            "Clip envelope: click to add a point, drag points to shape it. Values are added to the track setting.",
        );
        if let Some(index) = grabbed {
            self.history.record(self.project.clone());
            self.envelopes.drag = Some((region.clone(), param, index));
        }
        self.drag_envelope(id, target);
        if let Some(change) = change {
            self.edit(|p| {
                if let Some(r) = edit::region_mut(p, id) {
                    match change {
                        Change::Add(tick, value) => {
                            envelope::add_point(r, param, tick, value);
                        }
                        Change::Curve(index, curve) => {
                            envelope::set_curve(r, param, index, curve);
                        }
                        Change::Delete(index) => {
                            envelope::delete_point(r, param, index);
                        }
                    }
                }
            });
        }
    }

    fn drag_envelope(&mut self, id: Id, target: Option<(u64, f32)>) {
        let Some((origin, param, index)) = &self.envelopes.drag else {
            return;
        };
        let (Some((tick, value)), true) = (target, origin.id == id) else {
            self.envelopes.drag = None;
            return;
        };
        let mut moved = origin.clone();
        envelope::move_point(&mut moved, *param, *index, tick, value);
        if let Some(region) = edit::region_mut(&mut self.project, id)
            && region.envelopes != moved.envelopes
        {
            region.envelopes = moved.envelopes;
            self.sync_plan();
        }
    }

    fn envelope_backdrop(&self, painter: &egui::Painter, body: Rect, region: &Region, span: u64) {
        match &region.content {
            RegionContent::Midi { notes } => {
                let shown = || notes.iter().filter(|n| n.start_tick < span);
                let (Some(low), Some(high)) = (
                    shown().map(|n| n.pitch).min(),
                    shown().map(|n| n.pitch).max(),
                ) else {
                    return;
                };
                let rows = f32::from(high - low) + 1.0;
                let height = (body.height() / rows).min(12.0);
                let top = body.center().y - height * rows / 2.0;
                let scale = body.width() / span as f32;
                for note in shown() {
                    let left = body.left() + note.start_tick as f32 * scale;
                    let right = (left + note.length_tick as f32 * scale).min(body.right());
                    let y = top + f32::from(high - note.pitch) * height;
                    painter.rect_filled(
                        Rect::from_min_max(
                            egui::pos2(left, y + 0.5),
                            egui::pos2(right.max(left + 1.0), y + height - 0.5),
                        ),
                        1.0,
                        Color32::from_rgb(120, 190, 230).gamma_multiply(0.35),
                    );
                }
            }
            RegionContent::Audio {
                file_id,
                offset_frames,
                ..
            } => {
                let Some(data) = self.pool.get(file_id) else {
                    return;
                };
                let map = edit::warp_map(&self.project, region);
                let offset = *offset_frames as f64;
                let origin = map.as_ref().map_or(0.0, |m| m.tick(offset));
                let frames =
                    edit::region_frames(&self.project, region, region.start_tick, span) as f64;
                crate::waveform::paint(
                    painter,
                    body,
                    body,
                    data,
                    1.0,
                    crate::waveform::Style::on_dark(
                        Color32::from_rgb(120, 190, 230).gamma_multiply(0.4),
                    ),
                    |x| {
                        let part = f64::from((x - body.left()) / body.width());
                        match &map {
                            Some(map) => map.frame(origin + part * span as f64),
                            None => offset + part * frames,
                        }
                    },
                );
            }
        }
    }
}
