use crate::app::App;
use crate::lang::{tr, trf};
use crate::ui_kit::{hint, knob};
use eframe::egui::{self, Color32, CornerRadius, Painter, Rect, RichText, Ui};
use fnoob_core::catalog::CatalogEntry;
use fnoob_core::model::{CrossfadeSide, InputSource};
use fnoob_core::model::{
    Id, MAX_FADER_DB, Monitor, Output, Project, SILENT_DB, TrackKind, return_letter,
};
use fnoob_engine::plan::{MASTER_METER, METER_SLOTS, TRACK_METERS, return_meter};

const FADER_FLOOR_DB: f32 = -60.0;
const METER_DECAY: f32 = 0.88;
const ARM: Color32 = Color32::from_rgb(230, 70, 70);
const ACTIVE: Color32 = Color32::from_rgb(235, 170, 60);
const SOLO: Color32 = Color32::from_rgb(70, 150, 230);
const CUE: Color32 = Color32::from_rgb(120, 200, 120);

const HOLD: std::time::Duration = std::time::Duration::from_millis(1500);
const CLIP_SHOW: std::time::Duration = std::time::Duration::from_secs(3);

#[derive(Clone, Copy)]
struct MeterState {
    left: f32,
    right: f32,
    hold: f32,
    held_at: std::time::Instant,
    clipped_at: Option<std::time::Instant>,
}

pub struct Meters {
    states: Vec<MeterState>,
}

impl Default for Meters {
    fn default() -> Self {
        let now = std::time::Instant::now();
        Self {
            states: vec![
                MeterState {
                    left: 0.0,
                    right: 0.0,
                    hold: 0.0,
                    held_at: now,
                    clipped_at: None,
                };
                METER_SLOTS
            ],
        }
    }
}

impl Meters {
    pub fn update(&mut self, take: impl Fn(usize) -> (f32, f32)) {
        let now = std::time::Instant::now();
        for (slot, state) in self.states.iter_mut().enumerate() {
            let (left, right) = take(slot);
            state.left = left.max(state.left * METER_DECAY);
            state.right = right.max(state.right * METER_DECAY);
            for level in [&mut state.left, &mut state.right] {
                if *level < 1e-5 {
                    *level = 0.0;
                }
            }
            let top = left.max(right);
            if top >= state.hold {
                state.hold = top;
                state.held_at = now;
            } else if now.duration_since(state.held_at) > HOLD {
                state.hold *= METER_DECAY;
            }
            if top > 1.0 {
                state.clipped_at = Some(now);
            }
        }
    }

    fn state(&self, slot: usize) -> Option<MeterState> {
        self.states.get(slot).copied()
    }
}

const METER_ZONES: [(f32, f32, Color32); 3] = [
    (FADER_FLOOR_DB, -12.0, Color32::from_rgb(70, 190, 100)),
    (-12.0, -3.0, Color32::from_rgb(220, 200, 70)),
    (-3.0, MAX_FADER_DB, Color32::from_rgb(230, 80, 60)),
];

fn paint_bar(painter: &Painter, rect: Rect, level: f32) {
    let db = level_db(level);
    let y = |db: f32| rect.bottom() - rect.height() * meter_fraction(db);
    for (low, high, color) in METER_ZONES {
        let zone = Rect::from_x_y_ranges(rect.x_range(), y(high)..=y(low));
        painter.rect_filled(zone, 0.0, color.gamma_multiply(0.12));
        if db > low {
            let lit = Rect::from_x_y_ranges(rect.x_range(), y(db.min(high))..=y(low));
            painter.rect_filled(lit, 0.0, color);
        }
    }
}

fn level_db(level: f32) -> f32 {
    if level <= 0.0 {
        SILENT_DB
    } else {
        20.0 * level.log10()
    }
}

fn meter_fraction(db: f32) -> f32 {
    ((db - FADER_FLOOR_DB) / (MAX_FADER_DB - FADER_FLOOR_DB)).clamp(0.0, 1.0)
}

fn fader_value(db: f32) -> f32 {
    db.max(FADER_FLOOR_DB)
}

fn from_fader(value: f32) -> f32 {
    if value <= FADER_FLOOR_DB {
        SILENT_DB
    } else {
        value
    }
}

fn db_text(db: f64) -> String {
    if db <= f64::from(FADER_FLOOR_DB) {
        "-inf".to_owned()
    } else {
        format!("{db:.1}")
    }
}

fn pan_text(value: f64) -> String {
    let amount = value.round() as i64;
    match amount {
        0 => "C".to_owned(),
        a if a < 0 => format!("{}L", -a),
        a => format!("{a}R"),
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MixTarget {
    Track(Id),
    Return(usize),
    Master,
}

impl MixTarget {
    pub fn meter(self, project: &Project) -> usize {
        match self {
            Self::Track(id) => project
                .tracks
                .iter()
                .position(|t| t.id == id)
                .filter(|&i| i < TRACK_METERS)
                .unwrap_or(METER_SLOTS),
            Self::Return(index) => return_meter(index),
            Self::Master => MASTER_METER,
        }
    }
}

struct MixState {
    number: usize,
    volume: f32,
    pan: Option<f32>,
    active: bool,
    solo: Option<bool>,
    arm: Option<bool>,
}

fn state(project: &Project, target: MixTarget) -> Option<MixState> {
    Some(match target {
        MixTarget::Track(id) => {
            let index = project.tracks.iter().position(|t| t.id == id)?;
            let track = &project.tracks[index];
            MixState {
                number: index + 1,
                volume: track.strip.volume_db,
                pan: Some(track.strip.pan),
                active: !track.mute,
                solo: Some(track.solo),
                arm: Some(track.record_enabled),
            }
        }
        MixTarget::Return(index) => {
            let ret = project.returns.get(index)?;
            MixState {
                number: index,
                volume: ret.volume_db,
                pan: Some(ret.pan),
                active: !ret.mute,
                solo: None,
                arm: None,
            }
        }
        MixTarget::Master => MixState {
            number: 0,
            volume: project.master.volume_db,
            pan: None,
            active: true,
            solo: None,
            arm: None,
        },
    })
}

fn touch_automation(
    project: &mut Project,
    target: MixTarget,
    write: Option<(Id, u64)>,
    param: fnoob_core::model::AutomationParam,
    value: f32,
) {
    let MixTarget::Track(id) = target else {
        return;
    };
    match write {
        Some((track, tick)) => {
            fnoob_core::edit::add_automation_point(project, track, param, tick, value);
            if let Some(t) = project.track_mut(track) {
                t.automation_off = false;
            }
        }
        None => {
            if let Some(t) = project.track_mut(id)
                && !t.automation.lane(param).is_empty()
            {
                t.automation_off = true;
            }
        }
    }
}

fn set_volume(project: &mut Project, target: MixTarget, db: f32) {
    match target {
        MixTarget::Track(id) => {
            if let Some(t) = project.track_mut(id) {
                t.strip.volume_db = db;
            }
        }
        MixTarget::Return(index) => {
            if let Some(r) = project.returns.get_mut(index) {
                r.volume_db = db;
            }
        }
        MixTarget::Master => project.master.volume_db = db,
    }
}

fn set_pan(project: &mut Project, target: MixTarget, pan: f32) {
    match target {
        MixTarget::Track(id) => {
            if let Some(t) = project.track_mut(id) {
                t.strip.pan = pan;
            }
        }
        MixTarget::Return(index) => {
            if let Some(r) = project.returns.get_mut(index) {
                r.pan = pan;
            }
        }
        MixTarget::Master => {}
    }
}

fn set_send(project: &mut Project, track: Id, index: usize, db: f32) {
    if let Some(t) = project.track_mut(track) {
        t.strip.send_mut(index).level_db = db;
    }
}

pub(crate) fn toggle(
    ui: &mut Ui,
    on: bool,
    text: &str,
    color: Color32,
    width: f32,
) -> egui::Response {
    let text = if on {
        RichText::new(text).color(Color32::BLACK).strong()
    } else {
        RichText::new(text)
    };
    let button = egui::Button::new(text)
        .fill(if on {
            color
        } else {
            ui.visuals().widgets.inactive.bg_fill
        })
        .min_size(egui::vec2(width, 16.0));
    ui.add(button)
}

impl App {
    pub(crate) fn toggle_mixer(&mut self) {
        self.mixer_open = !self.mixer_open;
    }

    pub(crate) fn update_meters(&mut self) {
        if let Some((_, engine)) = &self.audio {
            self.meters.update(|slot| engine.take_peaks(slot));
        }
    }

    pub(crate) fn paint_meter(&self, painter: &Painter, rect: Rect, target: MixTarget) {
        painter.rect_filled(rect, CornerRadius::same(1), Color32::from_gray(20));
        let Some(state) = self.meters.state(target.meter(&self.project)) else {
            return;
        };
        let clip_height = if rect.height() >= 40.0 { 3.0 } else { 0.0 };
        let body = Rect::from_min_max(
            egui::pos2(rect.left(), rect.top() + clip_height + 1.0),
            rect.max,
        );
        if rect.width() >= 6.0 {
            let half = (body.width() - 1.0) / 2.0;
            let left = Rect::from_min_size(body.min, egui::vec2(half, body.height()));
            let right = Rect::from_min_size(
                egui::pos2(body.right() - half, body.top()),
                egui::vec2(half, body.height()),
            );
            paint_bar(painter, left, state.left);
            paint_bar(painter, right, state.right);
        } else {
            paint_bar(painter, body, state.left.max(state.right));
        }
        let hold_db = level_db(state.hold);
        if hold_db > FADER_FLOOR_DB {
            let y = body.bottom() - body.height() * meter_fraction(hold_db);
            painter.hline(
                body.x_range(),
                y,
                egui::Stroke::new(1.0, Color32::from_gray(230)),
            );
        }
        let zero = body.bottom() - body.height() * meter_fraction(0.0);
        painter.hline(
            body.x_range(),
            zero,
            egui::Stroke::new(1.0, Color32::from_black_alpha(160)),
        );
        if clip_height > 0.0 {
            let lamp = Rect::from_min_size(rect.min, egui::vec2(rect.width(), clip_height));
            let lit = state.clipped_at.is_some_and(|at| at.elapsed() < CLIP_SHOW);
            painter.rect_filled(
                lamp,
                0.0,
                if lit {
                    Color32::from_rgb(240, 60, 50)
                } else {
                    Color32::from_gray(45)
                },
            );
        }
    }

    pub(crate) fn cpu_text(&self, target: MixTarget) -> Option<String> {
        if !self.track_cpu_open {
            return None;
        }
        let (_, engine) = self.audio.as_ref()?;
        if target == MixTarget::Master {
            return None;
        }
        let load = engine.channel_load(target.meter(&self.project));
        Some(format!("CPU {:.1}%", load * 100.0))
    }

    pub(crate) fn mix_buttons(&mut self, ui: &mut Ui, target: MixTarget) {
        let Some(s) = state(&self.project, target) else {
            return;
        };
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 2.0;
            let label = match target {
                MixTarget::Track(_) => s.number.to_string(),
                MixTarget::Return(index) => return_letter(index).to_string(),
                MixTarget::Master => "M".to_owned(),
            };
            let activator = (target != MixTarget::Master).then(|| {
                hint(
                    toggle(ui, s.active, &label, ACTIVE, 26.0),
                    "Track activator: turn the track on or off (mute).",
                )
            });
            if let (Some(response), Some(map)) = (&activator, crate::midi_map::mute_target(target))
            {
                self.map_overlay(ui, response.rect, map);
            }
            if activator.is_some_and(|r| r.clicked()) {
                self.edit(|p| match target {
                    MixTarget::Track(id) => {
                        if let Some(t) = p.track_mut(id) {
                            t.mute = !t.mute;
                        }
                    }
                    MixTarget::Return(index) => {
                        if let Some(r) = p.returns.get_mut(index) {
                            r.mute = !r.mute;
                        }
                    }
                    MixTarget::Master => {}
                });
            }
            if target == MixTarget::Master {
                let on = self.settings.solo_cues;
                let response = hint(
                    toggle(ui, on, tr("Cue"), CUE, 30.0),
                    "Cue mode: the S buttons become C buttons that send a track to Cue Out before its fader, without changing the mix.",
                );
                if response.clicked() {
                    self.set_solo_cues(!on);
                }
            }
            let cue = match target {
                MixTarget::Track(id) if self.settings.solo_cues && s.solo == Some(false) => {
                    self.project.track(id).map(|t| (id, t.cue))
                }
                _ => None,
            };
            if let Some((id, on)) = cue {
                let response = hint(
                    toggle(ui, on, "C", CUE, 18.0),
                    "Cue: hear this track on Cue Out, before its volume and the crossfader.",
                );
                if response.clicked() {
                    self.toggle_solo(id);
                }
            } else if let (Some(solo), MixTarget::Track(id)) = (s.solo, target) {
                let response = hint(
                    toggle(ui, solo, "S", SOLO, 18.0),
                    "Solo: hear only soloed tracks.",
                );
                self.map_overlay(
                    ui,
                    response.rect,
                    fnoob_core::midi_map::MapTarget::TrackSolo(id),
                );
                if response.clicked() {
                    self.toggle_solo(id);
                }
            }
            if let (Some(arm), MixTarget::Track(id)) = (s.arm, target) {
                let response = hint(
                    toggle(ui, arm, "●", ARM, 18.0),
                    "Arm: record on this track. Recording also needs Record (F9).",
                );
                self.map_overlay(
                    ui,
                    response.rect,
                    fnoob_core::midi_map::MapTarget::TrackArm(id),
                );
                if response.clicked() {
                    self.edit_track(id, |t| t.record_enabled = !t.record_enabled);
                }
            }
        });
    }

    pub(crate) fn mix_levels(&mut self, ui: &mut Ui, target: MixTarget) {
        let Some(s) = state(&self.project, target) else {
            return;
        };
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 2.0;
            let mut volume = fader_value(s.volume);
            let response = ui.add(
                egui::DragValue::new(&mut volume)
                    .range(FADER_FLOOR_DB..=MAX_FADER_DB)
                    .speed(0.2)
                    .custom_formatter(|v, _| db_text(v))
                    .suffix(tr(" dB")),
            );
            let response = hint(
                response,
                "Volume in dB. Drag up or down; double-click to type a value.",
            );
            self.map_overlay(ui, response.rect, crate::midi_map::volume_target(target));
            let write = self.automation_write(target);
            self.live_edit(&response, |p| {
                let value = from_fader(volume);
                set_volume(p, target, value);
                touch_automation(
                    p,
                    target,
                    write,
                    fnoob_core::model::AutomationParam::Volume,
                    value,
                );
            });
            if let Some(pan) = s.pan {
                let mut value = pan * 50.0;
                let response = ui.add(
                    egui::DragValue::new(&mut value)
                        .range(-50.0..=50.0)
                        .speed(0.5)
                        .custom_formatter(|v, _| pan_text(v)),
                );
                let response = hint(response, "Pan: drag left or right. C is the center.");
                if let Some(map) = crate::midi_map::pan_target(target) {
                    self.map_overlay(ui, response.rect, map);
                }
                let write = self.automation_write(target);
                self.live_edit(&response, |p| {
                    let value = value / 50.0;
                    set_pan(p, target, value);
                    touch_automation(
                        p,
                        target,
                        write,
                        fnoob_core::model::AutomationParam::Pan,
                        value,
                    );
                });
            }
        });
    }

    pub(crate) fn mix_send(&mut self, ui: &mut Ui, target: MixTarget) {
        let MixTarget::Track(id) = target else {
            return;
        };
        let Some(track) = self.project.track(id) else {
            return;
        };
        let levels: Vec<f32> = (0..self.project.returns.len())
            .map(|i| track.strip.send_at(i).level_db)
            .collect();
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 2.0;
            for (index, db) in levels.into_iter().enumerate() {
                ui.label(RichText::new(return_letter(index).to_string()).small());
                let mut level = fader_value(db);
                let response = ui.add(
                    egui::DragValue::new(&mut level)
                        .range(FADER_FLOOR_DB..=MAX_FADER_DB)
                        .speed(0.2)
                        .custom_formatter(|v, _| db_text(v)),
                );
                let text = format!("Send to return track {}, in dB.", return_letter(index));
                let response = hint(response, &text);
                self.map_overlay(
                    ui,
                    response.rect,
                    fnoob_core::midi_map::MapTarget::TrackSend(id, index as u8),
                );
                self.live_edit(&response, |p| set_send(p, id, index, from_fader(level)));
            }
        });
    }

    pub(crate) fn mix_strip(&mut self, ui: &mut Ui, target: MixTarget, fader_height: f32) {
        let Some(s) = state(&self.project, target) else {
            return;
        };
        if let (MixTarget::Track(id), true) = (target, self.sends_open) {
            let sends: Vec<f32> = (0..self.project.returns.len())
                .map(|i| {
                    self.project
                        .track(id)
                        .map_or(SILENT_DB, |t| t.strip.send_at(i).level_db)
                })
                .collect();
            if !sends.is_empty() {
                ui.horizontal_wrapped(|ui| {
                    for (index, db) in sends.into_iter().enumerate() {
                        let mut level = fader_value(db);
                        let letter = return_letter(index).to_string();
                        let response = knob(ui, &mut level, FADER_FLOOR_DB, MAX_FADER_DB, &letter);
                        let text = format!(
                            "Send {letter}: {} dB to return track {letter}. Drag up or down.",
                            db_text(f64::from(level))
                        );
                        let response = hint(response, &text);
                        self.map_overlay(
                            ui,
                            response.rect,
                            fnoob_core::midi_map::MapTarget::TrackSend(id, index as u8),
                        );
                        self.live_edit(&response, |p| set_send(p, id, index, from_fader(level)));
                    }
                });
            }
        }
        ui.horizontal(|ui| {
            let mut volume = fader_value(s.volume);
            ui.spacing_mut().slider_width = fader_height;
            let response = ui.add(
                egui::Slider::new(&mut volume, FADER_FLOOR_DB..=MAX_FADER_DB)
                    .vertical()
                    .show_value(false),
            );
            let text = format!(
                "Volume: {} dB. Double-click for 0 dB.",
                db_text(f64::from(volume))
            );
            let response = hint(response, &text);
            self.map_overlay(ui, response.rect, crate::midi_map::volume_target(target));
            if response.double_clicked() {
                self.edit(|p| set_volume(p, target, 0.0));
            } else {
                let write = self.automation_write(target);
                self.live_edit(&response, |p| {
                    let value = from_fader(volume);
                    set_volume(p, target, value);
                    touch_automation(
                        p,
                        target,
                        write,
                        fnoob_core::model::AutomationParam::Volume,
                        value,
                    );
                });
            }
            let (meter, _) =
                ui.allocate_exact_size(egui::vec2(11.0, fader_height), egui::Sense::hover());
            self.paint_meter(ui.painter(), meter, target);
            ui.vertical(|ui| {
                ui.label(
                    RichText::new(db_text(f64::from(volume)))
                        .small()
                        .monospace(),
                );
                if let Some(text) = self.cpu_text(target) {
                    ui.label(RichText::new(text).small().weak());
                }
                if let Some(pan) = s.pan {
                    let mut value = pan * 50.0;
                    let response = knob(ui, &mut value, -50.0, 50.0, "Pan");
                    let text = format!("Pan {}. Drag up or down.", pan_text(f64::from(value)));
                    let response = hint(response, &text);
                    if let Some(map) = crate::midi_map::pan_target(target) {
                        self.map_overlay(ui, response.rect, map);
                    }
                    let write = self.automation_write(target);
                    self.live_edit(&response, |p| {
                        let value = value / 50.0;
                        set_pan(p, target, value);
                        touch_automation(
                            p,
                            target,
                            write,
                            fnoob_core::model::AutomationParam::Pan,
                            value,
                        );
                    });
                }
            });
        });
        self.mix_buttons(ui, target);
        if self.crossfader_visible() {
            self.mix_crossfade(ui, target);
        }
    }

    pub(crate) fn toggle_solo(&mut self, id: Id) {
        let cues = self.settings.solo_cues;
        self.edit_track(id, |t| {
            if cues && !t.solo {
                t.cue = !t.cue;
            } else {
                t.solo = !t.solo;
            }
        });
    }

    fn set_solo_cues(&mut self, on: bool) {
        self.settings.solo_cues = on;
        self.save_settings();
        if !on && self.project.tracks.iter().any(|t| t.cue) {
            self.edit(|p| {
                for track in &mut p.tracks {
                    track.cue = false;
                }
            });
        }
        if on && self.settings.cue_out == self.settings.main_out {
            self.message = Some(
                "Cue Out and Main Out are the same pair, so cued tracks play on top of the mix."
                    .into(),
            );
        }
    }

    pub(crate) fn crossfader_visible(&self) -> bool {
        self.crossfader_open || self.project.uses_crossfader()
    }

    pub(crate) fn toggle_crossfader(&mut self) {
        if self.crossfader_visible() && self.project.uses_crossfader() {
            self.message =
                Some("The crossfader stays visible while a track is assigned to A or B.".into());
            return;
        }
        self.crossfader_open = !self.crossfader_open;
        if self.crossfader_open && !(self.session.open && self.mixer_open) {
            self.message =
                Some("The crossfader is in the mixer of the Clip Grid (View > Mixer).".into());
        }
    }

    fn mix_crossfade(&mut self, ui: &mut Ui, target: MixTarget) {
        let current = match target {
            MixTarget::Track(id) => self.project.track(id).and_then(|t| t.crossfade),
            MixTarget::Return(index) => self.project.returns.get(index).and_then(|r| r.crossfade),
            MixTarget::Master => {
                self.crossfader(ui);
                return;
            }
        };
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 2.0;
            for (side, text) in [(CrossfadeSide::A, "A"), (CrossfadeSide::B, "B")] {
                let on = current == Some(side);
                let response = hint(
                    toggle(ui, on, text, ACTIVE, 31.0),
                    "Crossfader side. Click again to take the track off the crossfader.",
                );
                if response.clicked() {
                    let next = (!on).then_some(side);
                    self.edit(|p| match target {
                        MixTarget::Track(id) => {
                            if let Some(t) = p.track_mut(id) {
                                t.crossfade = next;
                            }
                        }
                        MixTarget::Return(index) => {
                            if let Some(r) = p.returns.get_mut(index) {
                                r.crossfade = next;
                            }
                        }
                        MixTarget::Master => {}
                    });
                }
            }
        });
    }

    fn crossfader(&mut self, ui: &mut Ui) {
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 3.0;
            ui.label(RichText::new("A").small());
            let mut position = self.project.master.crossfader;
            ui.spacing_mut().slider_width = (ui.available_width() - 14.0).max(30.0);
            let response = ui.add(egui::Slider::new(&mut position, -1.0..=1.0).show_value(false));
            let response = hint(
                response,
                "Crossfader: blends the tracks on A with the tracks on B. Double-click for the middle.",
            );
            self.map_overlay(
                ui,
                response.rect,
                fnoob_core::midi_map::MapTarget::Crossfader,
            );
            if response.double_clicked() {
                self.edit(|p| p.master.crossfader = 0.0);
            } else {
                self.live_edit(&response, |p| p.master.crossfader = position);
            }
            ui.label(RichText::new("B").small());
        });
    }

    fn automation_write(&self, target: MixTarget) -> Option<(Id, u64)> {
        let MixTarget::Track(id) = target else {
            return None;
        };
        (self.automation_arm && self.transport_state() != fnoob_engine::TransportState::Stopped)
            .then(|| (id, self.playhead_tick()))
    }

    fn source_name(&self, source: InputSource) -> String {
        match source {
            InputSource::Main => "Main".to_owned(),
            InputSource::Track(id) => self
                .project
                .track(id)
                .map_or_else(|| tr("Missing track").to_owned(), |t| t.name.clone()),
        }
    }

    pub(crate) fn track_io(&mut self, ui: &mut Ui, id: Id) {
        let Some(track) = self.project.track(id) else {
            return;
        };
        let (kind, monitor, output) = (track.kind, track.monitor, track.output);
        match kind {
            TrackKind::Audio => {
                let current = track.audio_input.unwrap_or_default();
                let from = track.input_from;
                egui::ComboBox::from_id_salt(("io_input", id))
                    .width(70.0)
                    .selected_text(match from {
                        Some(source) => self.source_name(source),
                        None => crate::timeline::input_label(current),
                    })
                    .truncate()
                    .show_ui(ui, |ui| {
                        for option in crate::timeline::input_options(self.input_channels()) {
                            if ui
                                .selectable_label(
                                    from.is_none() && option == current,
                                    crate::timeline::input_label(option),
                                )
                                .clicked()
                            {
                                self.edit_track(id, |t| {
                                    t.audio_input = Some(option);
                                    if t.input_from.take().is_some() && t.monitor == Monitor::Off {
                                        t.monitor = Monitor::Auto;
                                    }
                                });
                            }
                        }
                        ui.separator();
                        ui.weak(tr("Record from inside the project"));
                        for source in self.project.input_sources(id) {
                            if ui
                                .selectable_label(from == Some(source), self.source_name(source))
                                .on_hover_text(
                                    tr("Record this sound after its effects, volume and pan. Monitoring is turned off, because the sound is already heard."),
                                )
                                .clicked()
                            {
                                self.edit_track(id, |t| {
                                    t.input_from = Some(source);
                                    t.monitor = Monitor::Off;
                                });
                            }
                        }
                    });
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 1.0;
                    for mode in Monitor::ALL {
                        if hint(
                            toggle(ui, monitor == mode, tr(mode.label()), ACTIVE, 22.0),
                            "Monitor: In always plays the input, Auto plays it while the track is armed, Off never does.",
                        )
                        .clicked()
                        {
                            self.edit_track(id, |t| t.monitor = mode);
                        }
                    }
                });
            }
            TrackKind::Instrument if track.midi_out.is_some() => {
                let mut channel = track.midi_out.as_ref().map_or(1, |m| m.channel + 1);
                let response = hint(
                    ui.add(
                        egui::DragValue::new(&mut channel)
                            .range(1..=16)
                            .speed(0.05)
                            .prefix(tr("MIDI ch ")),
                    ),
                    "MIDI channel the hardware listens on, from 1 to 16.",
                );
                self.live_edit(&response, |p| {
                    if let Some(out) = p.track_mut(id).and_then(|t| t.midi_out.as_mut()) {
                        out.channel = channel - 1;
                    }
                });
            }
            TrackKind::Instrument => {
                let name = track
                    .instrument
                    .as_ref()
                    .map_or(tr("No Instrument"), fnoob_core::model::Instrument::label)
                    .to_owned();
                if hint(
                    ui.add(egui::Button::new(RichText::new(name).small()).truncate()),
                    "Instrument of this track. Click to show its devices.",
                )
                .clicked()
                {
                    self.selection.track = Some(id);
                    self.show_devices();
                }
            }
            TrackKind::Group => {
                let count = self.project.group_members(id).count();
                ui.label(
                    RichText::new(if count == 1 {
                        tr("1 track").to_owned()
                    } else {
                        trf!("{count} tracks")
                    })
                    .small()
                    .weak(),
                );
            }
        }
        let mut chosen = output;
        let mut changed = false;
        let mut midi_out = self.project.track(id).and_then(|t| t.midi_out.clone());
        let name = |output: Output| match output {
            Output::Track(target) => self
                .project
                .track(target)
                .map_or_else(|| "Main".to_owned(), |t| t.name.clone()),
            other => other.label().to_owned(),
        };
        let mut options = vec![Output::Main, Output::None];
        if kind != TrackKind::Group {
            options.extend(
                self.project
                    .output_targets(id)
                    .into_iter()
                    .map(Output::Track),
            );
        }
        let combo = egui::ComboBox::from_id_salt(("io_output", id))
            .width(70.0)
            .selected_text(
                midi_out
                    .as_ref()
                    .map_or_else(|| name(output), |m| m.name.clone()),
            )
            .truncate()
            .show_ui(ui, |ui| {
                for option in options {
                    let on = midi_out.is_none() && output == option;
                    if ui.selectable_label(on, name(option)).clicked() {
                        chosen = option;
                        midi_out = None;
                        changed = true;
                    }
                }
                if kind == TrackKind::Instrument {
                    changed |= self.midi_out_options(ui, &mut midi_out);
                }
            });
        hint(
            combo.response,
            "Output: where this track is sent. An audio track plays it through that track; a MIDI port sends its notes to hardware instead of its instrument.",
        );
        if changed {
            self.edit_track(id, |t| {
                t.output = chosen;
                t.midi_out = midi_out;
            });
        }
    }

    pub(crate) fn send_outputs(&mut self) {
        let outputs = fnoob_engine::Outputs {
            main: self.settings.main_out,
            cue: self.settings.cue_out,
            cue_gain: fnoob_core::model::db_to_gain(self.settings.cue_volume_db),
        };
        self.send(fnoob_engine::Command::SetOutputs(outputs));
    }

    pub(crate) fn main_io(&mut self, ui: &mut Ui) {
        let pairs = self
            .audio
            .as_ref()
            .map_or(1, |(output, _)| usize::from(output.channels / 2).max(1));
        let label = |pair: usize| format!("{}/{}", pair * 2 + 1, pair * 2 + 2);
        let (mut cue, mut main) = (self.settings.cue_out, self.settings.main_out);
        for (title, value, salt, info) in [
            (
                "Cue",
                &mut cue,
                "cue_out",
                "Cue Out: the output pair for browser previews, cued tracks and the metronome.",
            ),
            (
                "Main",
                &mut main,
                "main_out",
                "Main Out: the output pair for the mix.",
            ),
        ] {
            ui.horizontal(|ui| {
                ui.label(RichText::new(title).small().weak());
                let combo = egui::ComboBox::from_id_salt(salt)
                    .width(52.0)
                    .selected_text(label(*value))
                    .show_ui(ui, |ui| {
                        for pair in 0..pairs {
                            ui.selectable_value(value, pair, label(pair));
                        }
                    });
                hint(combo.response, info);
            });
        }
        let mut cue_db = fader_value(self.settings.cue_volume_db);
        let response = ui.add(
            egui::DragValue::new(&mut cue_db)
                .range(FADER_FLOOR_DB..=MAX_FADER_DB)
                .speed(0.2)
                .custom_formatter(|v, _| db_text(v))
                .prefix(tr("Cue "))
                .suffix(tr(" dB")),
        );
        let response = hint(
            response,
            "Cue volume: how loud browser previews and cued tracks play.",
        );
        let changed =
            cue != self.settings.cue_out || main != self.settings.main_out || response.changed();
        if changed {
            self.settings.cue_out = cue;
            self.settings.main_out = main;
            self.settings.cue_volume_db = from_fader(cue_db);
            self.send_outputs();
        }
        if changed && !response.dragged() {
            self.save_settings();
        }
        if response.drag_stopped() {
            self.save_settings();
        }
    }

    pub(crate) fn plugin_choices(&self, ui: &mut Ui, instruments: bool) -> Option<CatalogEntry> {
        let mut chosen = None;
        let entries: Vec<&CatalogEntry> = self
            .plugins
            .catalog
            .plugins
            .iter()
            .filter(|e| e.class.instrument == instruments)
            .collect();
        if entries.is_empty() {
            ui.label(tr("No plugins found. Open File > Plugin Manager."));
            return None;
        }
        egui::ScrollArea::vertical()
            .max_height(360.0)
            .show(ui, |ui| {
                for entry in entries {
                    let text = if entry.detail().is_empty() {
                        entry.class.name.clone()
                    } else {
                        format!("{}  ({})", entry.class.name, entry.detail())
                    };
                    if ui.button(text).clicked() {
                        chosen = Some(entry.clone());
                    }
                }
            });
        chosen
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fader_floor_means_silence() {
        assert_eq!(from_fader(FADER_FLOOR_DB), SILENT_DB);
        assert_eq!(from_fader(-12.0), -12.0);
        assert_eq!(fader_value(SILENT_DB), FADER_FLOOR_DB);
        assert_eq!(db_text(-60.0), "-inf");
        assert_eq!(db_text(-3.04), "-3.0");
        assert_eq!(pan_text(0.2), "C");
        assert_eq!(pan_text(-12.0), "12L");
        assert_eq!(pan_text(50.0), "50R");
    }

    #[test]
    fn meters_hold_peaks_and_decay() {
        let mut meters = Meters::default();
        meters.update(|slot| if slot == 3 { (0.5, 0.25) } else { (0.0, 0.0) });
        let state = meters.state(3).unwrap();
        assert_eq!((state.left, state.right, state.hold), (0.5, 0.25, 0.5));
        meters.update(|_| (0.0, 0.0));
        let state = meters.state(3).unwrap();
        assert!((state.left - 0.5 * METER_DECAY).abs() < 1e-6);
        assert_eq!(state.hold, 0.5);
        assert!(state.clipped_at.is_none());
        meters.update(|slot| if slot == 3 { (1.2, 0.0) } else { (0.0, 0.0) });
        assert!(meters.state(3).unwrap().clipped_at.is_some());
        assert!(meters.state(METER_SLOTS + 5).is_none());
        assert!((meter_fraction(0.0) - 60.0 / 66.0).abs() < 1e-6);
    }
}
