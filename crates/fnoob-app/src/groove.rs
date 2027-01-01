use crate::app::App;
use crate::lang::tr;
use crate::ui_kit::hint;
use eframe::egui::{self, Color32, Sense, Stroke, Ui, vec2};
use fnoob_core::edit;
use fnoob_core::groove::{self, Groove, MAX_AMOUNT, Preset};
use fnoob_core::model::{Id, Region, RegionContent};

const LEVEL_WINDOW: u64 = 2400;

enum Pick {
    None,
    Pool(Id),
    Preset(Preset),
}

fn preview(ui: &mut Ui, groove: &Groove) {
    let (rect, response) = ui.allocate_exact_size(vec2(170.0, 28.0), Sense::hover());
    let painter = ui.painter_at(rect);
    painter.rect_filled(rect, 2.0, ui.visuals().extreme_bg_color);
    let repeats = 8usize.div_ceil(groove.offsets.len()).max(1);
    let count = (groove.offsets.len() * repeats).min(16);
    let width = rect.width() / count as f32;
    let step = groove.step_ticks as f32;
    for index in 0..count {
        let x = rect.left() + (index as f32 + 0.5) * width;
        painter.vline(
            x,
            rect.y_range(),
            Stroke::new(1.0, Color32::from_white_alpha(22)),
        );
        let source = index % groove.offsets.len();
        let shift = groove.offsets[source] as f32 / step * f32::from(groove.timing) / 100.0;
        let accent = f32::from(groove.accents[source]) * f32::from(groove.velocity) / 100.0;
        let height = (0.6 + accent / 60.0).clamp(0.15, 1.0) * (rect.height() - 4.0);
        let x = x + shift * width;
        painter.vline(
            x,
            rect.bottom() - 2.0 - height..=rect.bottom() - 2.0,
            Stroke::new(
                (width * 0.4).clamp(1.5, 4.0),
                Color32::from_rgb(120, 190, 230),
            ),
        );
    }
    hint(
        response,
        "Groove shape: thin lines are the straight grid, bars show where notes land and how loud they are.",
    );
}

impl App {
    fn groove_targets(&self) -> Vec<Id> {
        if self.session.open || self.selection.regions.is_empty() {
            self.detail_target().into_iter().collect()
        } else {
            self.selection.regions.clone()
        }
    }

    pub(crate) fn groove_controls(&mut self, ui: &mut Ui, region: &Region) {
        let id = region.id;
        let is_midi = matches!(region.content, RegionContent::Midi { .. });
        let mut commit = false;
        let mut extract = false;
        ui.horizontal(|ui| {
            ui.label(tr("Groove"));
            if is_midi {
                let current = self.project.grooves.get(region.groove);
                let grooved = current.is_some();
                let mut pick = None;
                let combo = egui::ComboBox::from_id_salt("clip_groove")
                    .width(120.0)
                    .selected_text(current.map_or(tr("None"), |(g, _)| g.name.as_str()))
                    .show_ui(ui, |ui| {
                        if ui.selectable_label(current.is_none(), tr("None")).clicked() {
                            pick = Some(Pick::None);
                        }
                        for g in &self.project.grooves.templates {
                            let on = current.is_some_and(|(c, _)| c.id == g.id);
                            if ui.selectable_label(on, &g.name).clicked() {
                                pick = Some(Pick::Pool(g.id));
                            }
                        }
                        ui.separator();
                        ui.weak(tr("Add to the project"));
                        for preset in self.unused_presets() {
                            if ui.selectable_label(false, preset.label()).clicked() {
                                pick = Some(Pick::Preset(preset));
                            }
                        }
                    });
                hint(
                    combo.response,
                    "Groove: give the clip a rhythmic feel. The notes themselves do not change.",
                );
                if let Some(pick) = pick {
                    self.edit(|p| {
                        let groove = match pick {
                            Pick::None => None,
                            Pick::Pool(groove) => Some(groove),
                            Pick::Preset(preset) => Some(groove::add_preset(p, preset)),
                        };
                        groove::assign(p, &[id], groove);
                    });
                }
                commit = ui
                    .add_enabled(grooved, egui::Button::new(tr("Commit")).small())
                    .on_hover_text(tr("Write the groove into the notes and turn it off"))
                    .clicked();
            }
            extract = ui
                .small_button(tr("Extract"))
                .on_hover_text(tr(
                    "Make a new groove from the timing and loudness of this clip",
                ))
                .clicked();
        });
        if commit {
            self.edit(|p| {
                groove::commit(p, &[id]);
            });
        }
        if extract {
            self.extract_groove(id);
        }
    }

    fn unused_presets(&self) -> Vec<Preset> {
        let taken = |name: &str| {
            self.project
                .grooves
                .templates
                .iter()
                .any(|g| g.name == name)
        };
        Preset::ALL
            .into_iter()
            .filter(|p| !taken(&p.label()))
            .collect()
    }

    fn audio_hits(&self, region: &Region) -> Vec<(u64, u8)> {
        let RegionContent::Audio {
            file_id,
            offset_frames,
            ..
        } = region.content
        else {
            return Vec::new();
        };
        let Some(data) = self.pool.get(&file_id) else {
            return Vec::new();
        };
        let map = edit::warp_map(&self.project, region);
        let timeline = self.project.timeline(self.project.sample_rate);
        let begin = timeline.tick_to_sample(region.start_tick) as f64;
        let offset = offset_frames as f64;
        let origin = map.as_ref().map_or(0.0, |m| m.tick(offset));
        let end = region.start_tick + fnoob_core::clip_envelope::span(region);
        let width = usize::from(data.channels);
        let hits: Vec<(u64, f32)> = data
            .onsets()
            .iter()
            .filter(|&&frame| frame >= offset_frames)
            .map(|&frame| {
                let tick = match &map {
                    Some(map) => region.start_tick as f64 + map.tick(frame as f64) - origin,
                    None => timeline.sample_to_tick_f64(begin + frame as f64 - offset),
                };
                let from = frame as usize * width;
                let to = (frame + LEVEL_WINDOW).min(data.frames) as usize * width;
                let level = data.samples[from..to]
                    .iter()
                    .fold(0f32, |m, s| m.max(s.abs()));
                (tick.round().max(0.0) as u64, level)
            })
            .filter(|h| h.0 < end)
            .collect();
        let top = hits.iter().fold(0f32, |m, h| m.max(h.1));
        if top <= 0.001 {
            return Vec::new();
        }
        hits.into_iter()
            .filter(|h| h.1 > top * 0.02)
            .map(|(tick, level)| (tick, (level / top * 127.0).round().max(1.0) as u8))
            .collect()
    }

    pub(crate) fn extract_groove(&mut self, id: Id) {
        let Some((_, region)) = self.project.find_region(id) else {
            return;
        };
        let hits = match region.content {
            RegionContent::Midi { .. } => groove::note_hits(&groove::baked(&self.project, region)),
            RegionContent::Audio { .. } => self.audio_hits(region),
        };
        if hits.is_empty() {
            self.message = Some("This clip has no notes or hits to take a groove from.".into());
            return;
        }
        let name = region.name.clone();
        self.edit(|p| {
            groove::extract(p, &name, &hits);
        });
        self.groove_open = true;
        self.message = Some(format!("Added the groove \"{name}\" to the Groove Pool."));
    }

    pub(crate) fn extract_selected_groove(&mut self) {
        match self.groove_targets().first() {
            Some(&id) => self.extract_groove(id),
            None => self.message = Some("Select a clip to extract its groove.".into()),
        }
    }

    pub(crate) fn groove_amount(&mut self, ui: &mut Ui) {
        let mut amount = self.project.grooves.amount;
        let response = ui.add(
            egui::DragValue::new(&mut amount)
                .range(0..=MAX_AMOUNT)
                .speed(0.5)
                .prefix(tr("Groove "))
                .suffix("%"),
        );
        let response = hint(
            response,
            "Groove amount: how strongly every groove in the project is applied.",
        );
        self.live_edit(&response, |p| p.grooves.amount = amount);
    }

    pub(crate) fn groove_window(&mut self, ctx: &egui::Context) {
        if !self.groove_open {
            return;
        }
        let mut open = true;
        egui::Window::new(tr("Groove Pool"))
            .open(&mut open)
            .default_pos([460.0, 200.0])
            .resizable(false)
            .collapsible(false)
            .show(ctx, |ui| {
                ui.horizontal(|ui| {
                    self.groove_amount(ui);
                    let mut added = None;
                    ui.menu_button(tr("Add Groove"), |ui| {
                        for preset in self.unused_presets() {
                            if ui.button(preset.label()).clicked() {
                                added = Some(preset);
                                ui.close();
                            }
                        }
                    });
                    if let Some(preset) = added {
                        self.edit(|p| {
                            groove::add_preset(p, preset);
                        });
                    }
                    if ui
                        .button(tr("Extract from Clip"))
                        .on_hover_text(tr("Make a groove from the selected clip"))
                        .clicked()
                    {
                        self.extract_selected_groove();
                    }
                });
                ui.separator();
                if self.project.grooves.templates.is_empty() {
                    ui.weak(tr("No grooves yet. Add one, or extract one from a clip."));
                    return;
                }
                egui::ScrollArea::vertical()
                    .max_height(360.0)
                    .show(ui, |ui| self.groove_rows(ui));
            });
        if !open {
            self.groove_open = false;
        }
    }

    fn groove_rows(&mut self, ui: &mut Ui) {
        let targets = self.groove_targets();
        let templates = self.project.grooves.templates.clone();
        let mut apply = None;
        let mut delete = None;
        egui::Grid::new("groove_pool")
            .striped(true)
            .spacing([10.0, 6.0])
            .show(ui, |ui| {
                for title in [
                    tr("Name"), tr("Shape"), tr("Quantize"), tr("Timing"), tr("Random"), tr("Velocity"), "",
                ] {
                    ui.strong(title);
                }
                ui.end_row();
                for (index, groove) in templates.iter().enumerate() {
                    let mut next = groove.clone();
                    let mut responses = Vec::new();
                    responses.push(
                        ui.add(egui::TextEdit::singleline(&mut next.name).desired_width(150.0).min_size(vec2(150.0, 0.0))),
                    );
                    preview(ui, groove);
                    for (value, info) in [
                        (
                            &mut next.quantize,
                            tr("Pull notes to the straight grid before the groove moves them"),
                        ),
                        (&mut next.timing, tr("How much of the groove's timing is used")),
                        (&mut next.random, tr("Move notes by a small random time")),
                    ] {
                        responses.push(
                            ui.add(egui::DragValue::new(value).range(0..=100).suffix("%"))
                                .on_hover_text(info),
                        );
                    }
                    responses.push(
                        ui.add(
                            egui::DragValue::new(&mut next.velocity)
                                .range(-100..=100)
                                .suffix("%"),
                        )
                        .on_hover_text(
                            tr("How much of the groove's loudness is used. Below zero turns it around."),
                        ),
                    );
                    for response in &responses {
                        self.live_edit(response, |p| {
                            if let Some(g) = p.grooves.templates.get_mut(index) {
                                *g = next.clone();
                            }
                        });
                    }
                    ui.horizontal(|ui| {
                        if ui
                            .add_enabled(!targets.is_empty(), egui::Button::new(tr("Apply")).small())
                            .on_hover_text(tr("Use this groove on the selected MIDI clips"))
                            .clicked()
                        {
                            apply = Some(groove.id);
                        }
                        if ui
                            .small_button(tr("Delete"))
                            .on_hover_text(tr("Remove this groove from the project and its clips"))
                            .clicked()
                        {
                            delete = Some(groove.id);
                        }
                    });
                    ui.end_row();
                }
            });
        if let Some(id) = apply {
            self.edit(|p| groove::assign(p, &targets, Some(id)));
        }
        if let Some(id) = delete {
            self.edit(|p| {
                groove::delete(p, id);
            });
        }
    }
}
