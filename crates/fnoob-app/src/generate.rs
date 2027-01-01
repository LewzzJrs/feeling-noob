use crate::app::App;
use crate::lang::{tr, trf};
use crate::piano_roll::note_name;
use eframe::egui::{self, Color32, Pos2, Sense, Stroke, Ui, vec2};
use fnoob_core::edit;
use fnoob_core::midi_generate::{self as generate, Rhythm, SHAPE_POINTS, Shape, ShapePreset};
use fnoob_core::model::{Grid, Id};
use fnoob_core::time::grid_ticks;

const CANVAS: egui::Vec2 = vec2(320.0, 110.0);
const CURVE: Color32 = Color32::from_rgb(110, 180, 230);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Tab {
    Rhythm,
    Shape,
}

pub struct Generator {
    pub open: bool,
    tab: Tab,
    grid: Grid,
    rhythm: Rhythm,
    shape: Shape,
    in_key: bool,
}

impl Generator {
    fn has_dice(&self) -> bool {
        let (rhythm, shape) = (&self.rhythm, &self.shape);
        match self.tab {
            Tab::Rhythm => rhythm.variation > 0 || rhythm.split > 0,
            Tab::Shape => {
                shape.jitter > 0
                    || (1..100).contains(&shape.density)
                    || (1..100).contains(&shape.tie)
            }
        }
    }
}

impl Default for Generator {
    fn default() -> Self {
        Self {
            open: false,
            tab: Tab::Rhythm,
            grid: Grid::Sixteenth,
            rhythm: Rhythm {
                steps: 16,
                hits: 4,
                variation: 0,
                split: 0,
                accent_every: 8,
                accent: 115,
                velocity: 85,
                pitch: 36,
                step_ticks: 1,
                seed: 1,
            },
            shape: Shape {
                points: ShapePreset::Arch.points(),
                low: 48,
                high: 72,
                scale: None,
                density: 80,
                tie: 20,
                jitter: 10,
                velocity: 100,
                step_ticks: 1,
                seed: 1,
            },
            in_key: true,
        }
    }
}

fn pitch_field(ui: &mut Ui, value: &mut u8, prefix: &str) {
    ui.add(
        egui::DragValue::new(value)
            .range(0..=127)
            .speed(0.2)
            .prefix(tr(prefix))
            .custom_formatter(|v, _| note_name(v as u8))
            .custom_parser(|text| {
                let text = text.trim();
                (0..=127u8)
                    .find(|p| note_name(*p).eq_ignore_ascii_case(text))
                    .map(f64::from)
                    .or_else(|| text.parse().ok())
            }),
    );
}

fn percent(ui: &mut Ui, value: &mut u8, text: &str, info: &str) {
    ui.add(
        egui::Slider::new(value, 0..=100)
            .suffix(" %")
            .text(tr(text)),
    )
    .on_hover_text(tr(info));
}

fn velocity(ui: &mut Ui, value: &mut u8, text: &str) {
    ui.add(egui::Slider::new(value, 1..=127).text(tr(text)));
}

fn rhythm_controls(ui: &mut Ui, rhythm: &mut Rhythm) {
    ui.horizontal(|ui| {
        pitch_field(ui, &mut rhythm.pitch, "Note ");
        ui.add(
            egui::DragValue::new(&mut rhythm.steps)
                .range(1..=generate::MAX_STEPS)
                .speed(0.1)
                .suffix(tr(" steps")),
        );
        ui.add(
            egui::DragValue::new(&mut rhythm.accent_every)
                .range(0..=generate::MAX_STEPS)
                .speed(0.1)
                .prefix(tr("accent every ")),
        )
        .on_hover_text(tr(
            "Every how many steps a hit is accented. 0 turns accents off.",
        ));
    });
    rhythm.hits = rhythm.hits.min(rhythm.steps);
    let pattern =
        generate::rhythm_pattern(rhythm.steps, rhythm.hits, rhythm.variation, rhythm.seed);
    let (rect, _) = ui.allocate_exact_size(vec2(CANVAS.x, 22.0), Sense::hover());
    let width = rect.width() / pattern.len() as f32;
    for (i, on) in pattern.iter().enumerate() {
        let cell = egui::Rect::from_min_size(
            rect.min + vec2(i as f32 * width, 0.0),
            vec2((width - 1.0).max(1.0), rect.height()),
        );
        let accented =
            rhythm.accent_every > 0 && i.is_multiple_of(usize::from(rhythm.accent_every));
        let color = match (on, accented) {
            (true, true) => CURVE,
            (true, false) => CURVE.gamma_multiply(0.6),
            (false, _) => ui.visuals().extreme_bg_color,
        };
        ui.painter().rect_filled(cell, 2.0, color);
    }
    ui.add(egui::Slider::new(&mut rhythm.hits, 0..=rhythm.steps).text(tr("Hits")))
        .on_hover_text(tr("How many steps play. Strong steps fill first."));
    percent(
        ui,
        &mut rhythm.variation,
        "Variation",
        "How far the hits move away from the strong steps",
    );
    percent(
        ui,
        &mut rhythm.split,
        "Split",
        "How often a hit becomes two quick ones",
    );
    velocity(ui, &mut rhythm.velocity, "Velocity");
    velocity(ui, &mut rhythm.accent, "Accent velocity");
}

fn draw_shape(ui: &mut Ui, shape: &mut Shape) {
    let (rect, response) = ui.allocate_exact_size(CANVAS, Sense::click_and_drag());
    let last = (SHAPE_POINTS - 1) as f32;
    if let Some(at) = response.interact_pointer_pos()
        && ui.input(|i| i.pointer.primary_down())
    {
        let from = at - ui.input(|i| i.pointer.delta());
        let place = |p: Pos2| {
            (
                ((p.x - rect.left()) / rect.width()).clamp(0.0, 1.0) * last,
                ((rect.bottom() - p.y) / rect.height()).clamp(0.0, 1.0),
            )
        };
        let start = if response.drag_started() || !response.dragged() {
            place(at)
        } else {
            place(from)
        };
        let end = place(at);
        let (left, right) = if start.0 <= end.0 {
            (start, end)
        } else {
            (end, start)
        };
        for i in left.0.round() as usize..=right.0.round() as usize {
            let width = right.0 - left.0;
            let into = if width > f32::EPSILON {
                ((i as f32 - left.0) / width).clamp(0.0, 1.0)
            } else {
                1.0
            };
            shape.points[i] = left.1 + (right.1 - left.1) * into;
        }
        shape.points[end.0.round() as usize] = end.1;
    }
    let painter = ui.painter_at(rect);
    painter.rect_filled(rect, 3.0, ui.visuals().extreme_bg_color);
    let grid = Stroke::new(1.0, ui.visuals().widgets.noninteractive.bg_stroke.color);
    for quarter in 1..4 {
        let part = quarter as f32 / 4.0;
        painter.vline(rect.left() + rect.width() * part, rect.y_range(), grid);
        painter.hline(rect.x_range(), rect.top() + rect.height() * part, grid);
    }
    let area = rect.shrink2(vec2(0.0, 2.0));
    let line: Vec<Pos2> = shape
        .points
        .iter()
        .enumerate()
        .map(|(i, v)| {
            egui::pos2(
                area.left() + area.width() * i as f32 / last,
                area.bottom() - area.height() * v,
            )
        })
        .collect();
    painter.add(egui::Shape::line(line, Stroke::new(2.0, CURVE)));
}

fn shape_controls(ui: &mut Ui, shape: &mut Shape, in_key: &mut bool, key: &str) {
    ui.horizontal(|ui| {
        for preset in ShapePreset::ALL {
            if ui.button(preset.label()).clicked() {
                shape.points = preset.points();
            }
        }
    });
    draw_shape(ui, shape);
    ui.label(
        egui::RichText::new(tr(
            "Draw the melody line. Left is the clip start, up is higher.",
        ))
        .small()
        .weak(),
    );
    ui.horizontal(|ui| {
        pitch_field(ui, &mut shape.low, "Low ");
        pitch_field(ui, &mut shape.high, "High ");
        ui.checkbox(in_key, trf!("In {key}"))
            .on_hover_text(tr("Use only notes of the song key"));
    });
    percent(
        ui,
        &mut shape.density,
        "Density",
        "How many grid steps get a note",
    );
    percent(
        ui,
        &mut shape.tie,
        "Tie",
        "How often a note is held into the next step",
    );
    percent(
        ui,
        &mut shape.jitter,
        "Jitter",
        "How far notes may stray from the line",
    );
    velocity(ui, &mut shape.velocity, "Velocity");
}

impl App {
    fn generator_target(&self) -> Option<(Id, String, u64)> {
        let (_, region) = self.project.find_region(self.editor.region?)?;
        if region.audio_file().is_some() {
            return None;
        }
        let length = region
            .loop_ticks
            .map_or(region.length_tick, |l| l.min(region.length_tick));
        Some((region.id, region.name.clone(), length))
    }

    pub(crate) fn generate_window(&mut self, ctx: &egui::Context) {
        if !self.generator.open {
            return;
        }
        let target = self.generator_target();
        let key = self.project.scale.label();
        let mut open = true;
        let mut run = false;
        egui::Window::new(tr("Generate Notes"))
            .open(&mut open)
            .default_pos([520.0, 160.0])
            .resizable(false)
            .collapsible(false)
            .show(ctx, |ui| {
                let state = &mut self.generator;
                match &target {
                    Some((_, name, _)) => ui.label(trf!("Clip: {name}")),
                    None => ui.label(tr("Open a MIDI clip to generate notes in it.")),
                };
                ui.horizontal(|ui| {
                    ui.selectable_value(&mut state.tab, Tab::Rhythm, tr("Rhythm"));
                    ui.selectable_value(&mut state.tab, Tab::Shape, tr("Shape"));
                    ui.separator();
                    egui::ComboBox::from_label(tr("Step"))
                        .selected_text(tr(state.grid.label()))
                        .show_ui(ui, |ui| {
                            for option in Grid::ALL.into_iter().chain(Grid::TRIPLETS) {
                                ui.selectable_value(&mut state.grid, option, tr(option.label()));
                            }
                        });
                });
                ui.separator();
                match state.tab {
                    Tab::Rhythm => rhythm_controls(ui, &mut state.rhythm),
                    Tab::Shape => shape_controls(ui, &mut state.shape, &mut state.in_key, &key),
                }
                ui.separator();
                let info = match state.tab {
                    Tab::Rhythm => trf!(
                        "Replaces the {} notes in the clip. Other notes stay.",
                        note_name(state.rhythm.pitch)
                    ),
                    Tab::Shape => tr("Replaces all notes in the clip.").to_owned(),
                };
                ui.label(egui::RichText::new(info).small().weak());
                ui.add_enabled_ui(target.is_some(), |ui| {
                    ui.horizontal(|ui| {
                        run |= ui.button(tr("Generate")).clicked();
                        if ui
                            .add_enabled(state.has_dice(), egui::Button::new(tr("New Variation")))
                            .on_hover_text(tr("Roll the dice again with the same settings"))
                            .on_disabled_hover_text(tr("These settings leave nothing to chance"))
                            .clicked()
                        {
                            let seed = match state.tab {
                                Tab::Rhythm => &mut state.rhythm.seed,
                                Tab::Shape => &mut state.shape.seed,
                            };
                            *seed = seed.wrapping_add(1);
                            run = true;
                        }
                    });
                });
            });
        self.generator.open = open;
        if let (true, Some((id, _, length))) = (run, target) {
            self.generate_notes(id, length);
        }
    }

    fn generate_notes(&mut self, id: Id, length: u64) {
        let state = &self.generator;
        let step_ticks = grid_ticks(state.grid, self.project.time_signature);
        let tab = state.tab;
        let rhythm = Rhythm {
            step_ticks,
            ..state.rhythm
        };
        let shape = Shape {
            step_ticks,
            scale: state.in_key.then_some(self.project.scale),
            ..state.shape
        };
        self.edit(|p| {
            if let Some(notes) = edit::region_mut(p, id).and_then(|r| r.notes_mut()) {
                match tab {
                    Tab::Rhythm => generate::rhythm(notes, length, rhythm),
                    Tab::Shape => generate::shape(notes, length, shape),
                }
            }
        });
        self.editor.selected = self
            .project
            .find_region(id)
            .map(|(_, r)| {
                r.notes()
                    .iter()
                    .enumerate()
                    .filter(|(_, n)| {
                        n.start_tick < length && (tab == Tab::Shape || n.pitch == rhythm.pitch)
                    })
                    .map(|(i, _)| i)
                    .collect()
            })
            .unwrap_or_default();
        self.reveal_selected_notes(id);
    }
}
