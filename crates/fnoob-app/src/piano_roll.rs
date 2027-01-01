use crate::app::{App, Drag};
use crate::lang::{tr, trf};
use crate::timeline::track_color;
use eframe::egui::{
    self, Align2, Color32, CornerRadius, CursorIcon, FontId, Pos2, Rect, Sense, Stroke, StrokeKind,
    Vec2,
};
use fnoob_core::edit;
use fnoob_core::keymap::Command;
use fnoob_core::model::{Id, Note, Project};
use fnoob_core::time::{grid_ticks, snap_floor, snap_round, ticks_per_bar, ticks_per_beat};
use fnoob_engine::Command as EngineCommand;
use std::time::{Duration, Instant};

const KEYS_WIDTH: f32 = 56.0;
const RULER: f32 = 18.0;
const ROW: f32 = 12.0;
const VELOCITY_LANE: f32 = 56.0;
const EDGE: f32 = 6.0;
const PREVIEW: Duration = Duration::from_millis(250);
const MIN_PIXELS_PER_TICK: f32 = 0.01;
const MAX_PIXELS_PER_TICK: f32 = 2.0;
const DEFAULT_VELOCITY: u8 = 100;
const NOTE_NAMES: [&str; 12] = [
    "C", "C#", "D", "D#", "E", "F", "F#", "G", "G#", "A", "A#", "B",
];
const PLAYHEAD: Color32 = Color32::from_rgb(240, 240, 240);

pub fn note_name(pitch: u8) -> String {
    let octave = i32::from(pitch / 12) - 1;
    format!("{}{octave}", NOTE_NAMES[usize::from(pitch % 12)])
}

fn is_black(pitch: u8) -> bool {
    matches!(pitch % 12, 1 | 3 | 6 | 8 | 10)
}

pub struct Editor {
    pub open: bool,
    pub region: Option<Id>,
    pub selected: Vec<usize>,
    pub pixels_per_tick: f32,
    pub scroll_tick: f32,
    pub scroll_y: f32,
    pub template: Option<(u64, u8)>,
    pub clipboard: Vec<Note>,
    pub preview: Option<(Id, u8, Instant)>,
    pub held_key: Option<(Id, u8)>,
    pub fold: Fold,
    pub humanize: (u8, u8),
    pub strum: u16,
    pub chance: u8,
    pub spread: u8,
    pub ramp: (u8, u8),
    pub euclid: (u8, u8, u8),
    pub chop: u8,
    pub lane: NoteLane,
    marquee: Option<(Pos2, Pos2)>,
    rows: usize,
    width: f32,
    height: f32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum NoteLane {
    #[default]
    Velocity,
    Chance,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Fold {
    #[default]
    Off,
    Notes,
    Scale,
}

impl Default for Editor {
    fn default() -> Self {
        Self {
            open: false,
            region: None,
            selected: Vec::new(),
            pixels_per_tick: 0.12,
            scroll_y: f32::from(127u8 - 84) * ROW,
            scroll_tick: 0.0,
            template: None,
            clipboard: Vec::new(),
            preview: None,
            held_key: None,
            fold: Fold::Off,
            humanize: (20, 10),
            strum: 40,
            chance: 50,
            spread: 20,
            ramp: (40, 110),
            euclid: (16, 5, 0),
            chop: 2,
            lane: NoteLane::Velocity,
            marquee: None,
            rows: 128,
            width: 800.0,
            height: 200.0,
        }
    }
}

impl Editor {
    pub fn clamp_selection(&mut self, project: &Project) {
        match self.region.and_then(|id| project.find_region(id)) {
            Some((_, region)) => {
                let len = region.notes().len();
                self.selected.retain(|&i| i < len);
            }
            None => self.selected.clear(),
        }
    }
}

enum EditorAction {
    Select {
        index: usize,
        toggle: bool,
    },
    ClearSelection,
    AddNote {
        tick: u64,
        pitch: u8,
    },
    DeleteNote(usize),
    DragStart {
        index: usize,
        pointer: Pos2,
        resize: bool,
    },
    DragUpdate(Pos2),
    VelocityStart(usize),
    VelocityUpdate(u8),
    Marquee(Option<(Pos2, Pos2)>),
    SelectMany {
        indices: Vec<usize>,
        add: bool,
    },
    SwitchLane,
    DragEnd,
    KeyDown(u8),
    KeyUp,
    Locate(u64),
    Scroll {
        ticks: f32,
        pixels: f32,
    },
    Zoom {
        factor: f32,
        anchor: f32,
    },
}

struct Layout {
    keys: Rect,
    ruler: Rect,
    notes: Rect,
    velocity: Rect,
    pixels_per_tick: f32,
    scroll_tick: f32,
    scroll_y: f32,
    rows: Vec<u8>,
}

impl Layout {
    fn x(&self, tick: u64) -> f32 {
        self.notes.left() + (tick as f32 - self.scroll_tick) * self.pixels_per_tick
    }

    fn tick(&self, x: f32) -> u64 {
        ((x - self.notes.left()) / self.pixels_per_tick + self.scroll_tick).max(0.0) as u64
    }

    fn y(&self, pitch: u8) -> f32 {
        match self.rows.iter().position(|p| *p == pitch) {
            Some(index) => self.notes.top() + index as f32 * ROW - self.scroll_y,
            None => -100_000.0,
        }
    }

    fn pitch(&self, y: f32) -> u8 {
        let row = ((y - self.notes.top() + self.scroll_y) / ROW).floor();
        let last = self.rows.len().saturating_sub(1) as f32;
        self.rows
            .get(row.clamp(0.0, last) as usize)
            .copied()
            .unwrap_or(60)
    }

    fn velocity_y(&self, velocity: u8) -> f32 {
        let inner = self.velocity.shrink(4.0);
        inner.bottom() - inner.height() * f32::from(velocity) / 127.0
    }

    fn velocity_at(&self, y: f32) -> u8 {
        let inner = self.velocity.shrink(4.0);
        (((inner.bottom() - y) / inner.height()) * 127.0)
            .round()
            .clamp(1.0, 127.0) as u8
    }
}

impl App {
    fn grid_ticks(&self) -> u64 {
        grid_ticks(self.project.snap.grid, self.project.time_signature)
    }

    fn snap_tick(&self, tick: u64) -> u64 {
        if self.project.snap.enabled {
            snap_round(tick, self.grid_ticks())
        } else {
            tick
        }
    }

    pub(crate) fn note_template(&self) -> (u64, u8) {
        self.editor
            .template
            .unwrap_or((self.grid_ticks(), DEFAULT_VELOCITY))
    }

    fn editor_region(&self) -> Option<(Id, Id, u64, u64)> {
        let id = self.editor.region?;
        let (track, region) = self.project.find_region(id)?;
        Some((id, track.id, region.start_tick, region.end_tick()))
    }

    pub(crate) fn open_editor(&mut self, region_id: Id) {
        let Some((_, region)) = self.project.find_region(region_id) else {
            return;
        };
        let pitches = region.notes().iter().map(|n| n.pitch);
        let top = pitches.max().map_or(84, |p| p.saturating_add(4).min(127));
        self.editor.scroll_y = f32::from(127 - top) * ROW;
        self.editor.fold = Fold::Off;
        self.editor.scroll_tick = region.start_tick as f32;
        self.editor.region = Some(region_id);
        self.editor.selected.clear();
        self.editor.open = true;
        self.devices_open = false;
        self.detail_devices = false;
    }

    pub(crate) fn preview(&mut self, track: Id, pitch: u8, velocity: u8) {
        self.stop_preview();
        self.send(EngineCommand::Preview {
            track,
            pitch,
            velocity: velocity.max(1),
        });
        self.editor.preview = Some((track, pitch, Instant::now()));
    }

    fn stop_preview(&mut self) {
        if let Some((track, pitch, _)) = self.editor.preview.take() {
            self.send(EngineCommand::Preview {
                track,
                pitch,
                velocity: 0,
            });
        }
    }

    pub(crate) fn update_preview(&mut self) {
        if self
            .editor
            .preview
            .is_some_and(|(_, _, started)| started.elapsed() >= PREVIEW)
        {
            self.stop_preview();
        }
    }

    fn remember_note(&mut self, region: Id, index: usize) {
        if let Some((_, r)) = self.project.find_region(region)
            && let Some(note) = r.notes().get(index)
        {
            self.editor.template = Some((note.length_tick, note.velocity));
        }
    }

    pub(crate) fn editor_command(&mut self, command: Command) -> bool {
        let Some((region, _, start, end)) = self.editor_region() else {
            return false;
        };
        let selected = self.editor.selected.clone();
        let grid = self.grid_ticks();
        if self.event_list.open {
            let step = match command {
                Command::SelectPreviousTrack => Some((-1, false)),
                Command::SelectNextTrack => Some((1, false)),
                Command::ExtendUp => Some((-1, true)),
                Command::ExtendDown => Some((1, true)),
                _ => None,
            };
            if let Some((delta, extend)) = step {
                self.step_event(region, delta, extend);
                return true;
            }
        }
        match command {
            Command::Delete => {
                self.edit(|p| {
                    edit::delete_notes(p, region, &selected);
                });
                self.editor.selected.clear();
            }
            Command::SelectAll => {
                let count = self
                    .project
                    .find_region(region)
                    .map_or(0, |(_, r)| r.notes().len());
                self.editor.selected = (0..count).collect();
            }
            Command::Copy => {
                self.editor.clipboard = edit::copy_notes(&self.project, region, &selected)
            }
            Command::Cut => {
                self.editor.clipboard = edit::copy_notes(&self.project, region, &selected);
                self.edit(|p| {
                    edit::delete_notes(p, region, &selected);
                });
                self.editor.selected.clear();
            }
            Command::Paste => {
                let tick = self.playhead_tick();
                let at = if (start..end).contains(&tick) {
                    tick - start
                } else {
                    0
                };
                let clip = self.editor.clipboard.clone();
                let mut created = Vec::new();
                self.edit(|p| created = edit::paste_notes(p, region, at, &clip));
                if !created.is_empty() {
                    self.editor.selected = created;
                }
            }
            Command::NudgeLeft | Command::NudgeRight => {
                let delta = if command == Command::NudgeLeft {
                    -(grid as i64)
                } else {
                    grid as i64
                };
                self.edit(|p| {
                    edit::move_notes(p, region, &selected, delta, 0);
                });
            }
            Command::ExtendUp | Command::ExtendDown => {
                let delta = if command == Command::ExtendUp {
                    12
                } else {
                    -12
                };
                self.edit(|p| {
                    edit::move_notes(p, region, &selected, 0, delta);
                });
                self.reveal_selected_notes(region);
            }
            Command::ExtendLeft | Command::ExtendRight => {
                let delta = if command == Command::ExtendLeft {
                    -(grid as i64)
                } else {
                    grid as i64
                };
                self.edit(|p| {
                    edit::resize_notes(p, region, &selected, delta);
                });
            }
            Command::SelectPreviousTrack | Command::SelectNextTrack => {
                let delta = if command == Command::SelectPreviousTrack {
                    1
                } else {
                    -1
                };
                self.edit(|p| {
                    edit::move_notes(p, region, &selected, 0, delta);
                });
                self.reveal_selected_notes(region);
            }
            Command::Quantize => {
                let picked: Vec<usize> = if selected.is_empty() {
                    let count = self
                        .project
                        .find_region(region)
                        .map_or(0, |(_, r)| r.notes().len());
                    (0..count).collect()
                } else {
                    selected
                };
                self.edit(|p| {
                    edit::quantize_notes(p, region, &picked, grid);
                });
            }
            _ => return false,
        }
        true
    }

    pub(crate) fn piano_roll(&mut self, ui: &mut egui::Ui) {
        let Some((region, track, start, end)) = self.editor_region() else {
            ui.add_space(8.0);
            ui.label(tr(
                "Select a MIDI region and press P, or double-click a region.",
            ));
            return;
        };
        self.editor_toolbar(ui, region, track);
        self.editor_tools(ui, region, start, end);
        if self.event_list.open {
            self.event_list(ui, region, track, (start, end));
            return;
        }
        let rows = self.editor_rows(region);
        self.editor.rows = rows.len();
        let (area, response) = ui.allocate_exact_size(ui.available_size(), Sense::hover());
        self.editor.width = (area.width() - KEYS_WIDTH).max(50.0);
        self.editor.height = (area.height() - RULER - VELOCITY_LANE).max(ROW);
        let layout = Layout {
            keys: Rect::from_min_max(
                Pos2::new(area.left(), area.top() + RULER),
                Pos2::new(area.left() + KEYS_WIDTH, area.bottom() - VELOCITY_LANE),
            ),
            ruler: Rect::from_min_max(
                Pos2::new(area.left() + KEYS_WIDTH, area.top()),
                Pos2::new(area.right(), area.top() + RULER),
            ),
            notes: Rect::from_min_max(
                Pos2::new(area.left() + KEYS_WIDTH, area.top() + RULER),
                Pos2::new(area.right(), area.bottom() - VELOCITY_LANE),
            ),
            velocity: Rect::from_min_max(
                Pos2::new(area.left() + KEYS_WIDTH, area.bottom() - VELOCITY_LANE),
                area.max,
            ),
            pixels_per_tick: self.editor.pixels_per_tick,
            scroll_tick: self.editor.scroll_tick,
            scroll_y: self.editor.scroll_y,
            rows,
        };
        let mut actions = Vec::new();
        if response.contains_pointer() {
            let (scroll, zoom, pointer) = ui.input(|i| {
                (
                    i.smooth_scroll_delta,
                    i.zoom_delta(),
                    i.pointer.latest_pos(),
                )
            });
            if zoom != 1.0 {
                let anchor = pointer.map_or(0.0, |p| (p.x - layout.notes.left()).max(0.0));
                actions.push(EditorAction::Zoom {
                    factor: zoom,
                    anchor,
                });
            } else if scroll != Vec2::ZERO {
                actions.push(EditorAction::Scroll {
                    ticks: -scroll.x / layout.pixels_per_tick,
                    pixels: -scroll.y,
                });
            }
        }
        ui.painter_at(area)
            .rect_filled(area, 0.0, ui.visuals().extreme_bg_color);
        self.draw_note_grid(ui, &layout, region, track, start, end, &mut actions);
        self.draw_editor_ruler(ui, &layout, start, end, &mut actions);
        self.draw_keys(ui, &layout, &mut actions);
        self.draw_velocity(ui, &layout, region, start, &mut actions);
        let playhead = layout.x(self.playhead_tick());
        if playhead >= layout.notes.left() && playhead <= layout.notes.right() {
            ui.painter_at(area).vline(
                playhead,
                layout.ruler.top()..=area.bottom(),
                Stroke::new(1.5, PLAYHEAD),
            );
        }
        for action in actions {
            self.apply_editor_action(action, region, track, start, end);
        }
    }

    pub(crate) fn reveal_selected_notes(&mut self, region: Id) {
        let rows = self.editor_rows(region);
        let pitches: Vec<u8> = self
            .project
            .find_region(region)
            .map(|(_, r)| {
                self.editor
                    .selected
                    .iter()
                    .filter_map(|&i| r.notes().get(i).map(|n| n.pitch))
                    .collect()
            })
            .unwrap_or_default();
        let indices: Vec<usize> = pitches
            .iter()
            .filter_map(|p| rows.iter().position(|r| r == p))
            .collect();
        let (Some(&first), Some(&last)) = (indices.iter().min(), indices.iter().max()) else {
            return;
        };
        let top = first as f32 * ROW;
        let bottom = (last + 1) as f32 * ROW;
        let height = self.editor.height.max(ROW * 4.0);
        if top < self.editor.scroll_y {
            self.editor.scroll_y = (top - ROW * 2.0).max(0.0);
        } else if bottom > self.editor.scroll_y + height {
            self.editor.scroll_y = (bottom - height + ROW * 2.0).max(0.0);
        }
    }

    fn apply_tool(&mut self, region: Id, keep: bool, tool: impl FnOnce(&mut Vec<Note>, &[usize])) {
        let selected = self.editor.selected.clone();
        self.edit(|p| {
            if let Some(notes) = edit::region_mut(p, region).and_then(|r| r.notes_mut()) {
                tool(notes, &selected);
            }
        });
        if !keep {
            self.editor.selected.clear();
        }
    }

    fn midi_tools_menu(&mut self, ui: &mut egui::Ui, region: Id, clip_length: u64) {
        use fnoob_core::midi_tools as tools;
        if ui
            .button(tr("Generate Notes..."))
            .on_hover_text(tr(
                "Make a drum rhythm or a melody that follows a drawn line",
            ))
            .clicked()
        {
            self.generator.open = true;
            ui.close();
        }
        ui.separator();
        ui.label(
            egui::RichText::new(tr(
                "Acts on the selected notes, or on every note when none is selected.",
            ))
            .small()
            .weak(),
        );
        ui.horizontal(|ui| {
            ui.label(tr("Transpose"));
            for (label, by) in [("-12", -12), ("-1", -1), ("+1", 1), ("+12", 12)] {
                if ui.button(label).clicked() {
                    self.apply_tool(region, true, |n, s| tools::transpose(n, s, by));
                    self.reveal_selected_notes(region);
                }
            }
        });
        let scale = self.project.scale;
        ui.horizontal(|ui| {
            ui.label(trf!("In {}", scale.label()));
            for (label, steps) in [(tr("-1 step"), -1), (tr("+1 step"), 1), (tr("+octave"), 7)] {
                if ui
                    .button(label)
                    .on_hover_text(tr("Move notes by steps of the song key"))
                    .clicked()
                {
                    self.apply_tool(region, true, |n, s| {
                        tools::transpose_in_scale(n, s, scale, steps)
                    });
                    self.reveal_selected_notes(region);
                }
            }
            if ui
                .button(tr("Fit to Key"))
                .on_hover_text(tr("Move each note to the nearest note of the song key"))
                .clicked()
            {
                self.apply_tool(region, true, |n, s| tools::fit_to_scale(n, s, scale));
            }
        });
        ui.separator();
        ui.horizontal(|ui| {
            if ui
                .button(tr("Humanize"))
                .on_hover_text(tr(
                    "Move notes a little in time and change their velocity at random",
                ))
                .clicked()
            {
                let (timing, velocity) = self.editor.humanize;
                let seed = std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map_or(7, |d| d.as_nanos() as u64);
                self.apply_tool(region, false, |n, s| {
                    tools::humanize(n, s, u64::from(timing), velocity, seed);
                });
            }
            ui.add(
                egui::DragValue::new(&mut self.editor.humanize.0)
                    .range(0..=240)
                    .prefix(tr("time ±"))
                    .suffix(tr(" ticks")),
            );
            ui.add(
                egui::DragValue::new(&mut self.editor.humanize.1)
                    .range(0..=64)
                    .prefix(tr("velocity ±")),
            );
        });
        if ui
            .button(tr("Legato"))
            .on_hover_text(tr("Stretch each note to the start of the next one"))
            .clicked()
        {
            self.apply_tool(region, true, |n, s| tools::legato(n, s, clip_length));
        }
        ui.horizontal(|ui| {
            let step = u64::from(self.editor.strum);
            if ui.button(tr("Strum Up")).clicked() {
                self.apply_tool(region, false, |n, s| tools::strum(n, s, step, false));
            }
            if ui.button(tr("Strum Down")).clicked() {
                self.apply_tool(region, false, |n, s| tools::strum(n, s, step, true));
            }
            ui.add(
                egui::DragValue::new(&mut self.editor.strum)
                    .range(1..=480)
                    .suffix(tr(" ticks per note")),
            );
        });
        ui.horizontal(|ui| {
            let rate = self.grid_ticks();
            for style in tools::ArpStyle::ALL {
                if ui
                    .button(trf!("Arpeggiate {}", style.label()))
                    .on_hover_text(tr("Play each chord as single notes, one per grid step"))
                    .clicked()
                {
                    self.apply_tool(region, false, |n, s| tools::arpeggiate(n, s, rate, style));
                }
            }
        });
        ui.separator();
        ui.horizontal_wrapped(|ui| {
            ui.label(tr("Add chord"));
            for (label, intervals) in tools::CHORDS {
                if ui.button(label).clicked() {
                    self.apply_tool(region, false, |n, s| tools::add_chord(n, s, intervals));
                }
            }
            let scale = self.project.scale;
            if ui
                .button(trf!("In Key ({})", scale.label()))
                .on_hover_text(tr(
                    "Add the third and fifth from the song key above each note",
                ))
                .clicked()
            {
                self.apply_tool(region, false, |n, s| tools::add_key_chord(n, s, scale));
            }
        });
        ui.separator();
        ui.horizontal(|ui| {
            let parts = self.editor.chop;
            if ui
                .button(tr("Chop"))
                .on_hover_text(tr("Cut each note into equal parts"))
                .clicked()
            {
                self.apply_tool(region, false, |n, s| tools::chop(n, s, parts));
            }
            ui.add(
                egui::DragValue::new(&mut self.editor.chop)
                    .range(2..=16)
                    .suffix(tr(" parts")),
            );
            let gap = (self.grid_ticks() / 4).max(10);
            if ui
                .button(tr("Flam"))
                .on_hover_text(tr("Add a quiet grace note just before each note"))
                .clicked()
            {
                self.apply_tool(region, false, |n, s| tools::flam(n, s, gap));
            }
        });
        ui.horizontal(|ui| {
            let (steps, pulses, rotate) = self.editor.euclid;
            let pitch = self
                .editor
                .selected
                .first()
                .and_then(|i| {
                    self.project
                        .find_region(region)
                        .and_then(|(_, r)| r.notes().get(*i).map(|n| n.pitch))
                })
                .unwrap_or(36);
            if ui
                .button(tr("Euclidean"))
                .on_hover_text(
                    tr("Spread pulses as evenly as possible over the steps, on the pitch of the selected note (C1 when none)"),
                )
                .clicked()
            {
                let settings = tools::Euclid {
                    steps,
                    pulses,
                    rotate,
                    step_ticks: self.grid_ticks(),
                    pitch,
                    velocity: self.note_template().1,
                };
                self.apply_tool(region, false, |n, _| tools::euclid(n, clip_length, settings));
            }
            ui.add(
                egui::DragValue::new(&mut self.editor.euclid.0)
                    .range(1..=64)
                    .suffix(tr(" steps")),
            );
            ui.add(
                egui::DragValue::new(&mut self.editor.euclid.1)
                    .range(0..=64)
                    .suffix(tr(" hits")),
            );
            ui.add(
                egui::DragValue::new(&mut self.editor.euclid.2)
                    .range(0..=63)
                    .prefix(tr("rotate ")),
            );
        });
        ui.separator();
        ui.horizontal(|ui| {
            let chance = self.editor.chance;
            if ui
                .button(tr("Set Chance"))
                .on_hover_text(tr(
                    "How likely the notes are to play each time the clip passes them",
                ))
                .clicked()
            {
                self.apply_tool(region, true, |n, s| tools::set_chance(n, s, chance));
            }
            ui.add(
                egui::DragValue::new(&mut self.editor.chance)
                    .range(0..=100)
                    .suffix("%"),
            );
        });
    }

    fn editor_rows(&self, region: Id) -> Vec<u8> {
        let scale = self.project.scale;
        let notes: Vec<u8> = self
            .project
            .find_region(region)
            .map(|(_, r)| r.notes().iter().map(|n| n.pitch).collect())
            .unwrap_or_default();
        let rows: Vec<u8> = (0..=127u8)
            .rev()
            .filter(|p| match self.editor.fold {
                Fold::Off => true,
                Fold::Notes => notes.contains(p),
                Fold::Scale => scale.contains(*p),
            })
            .collect();
        if rows.is_empty() {
            (0..=127u8).rev().collect()
        } else {
            rows
        }
    }

    fn editor_tools(&mut self, ui: &mut egui::Ui, region: Id, start: u64, end: u64) {
        ui.horizontal(|ui| {
            crate::ui_kit::compact(ui);
            if ui
                .button(tr("Fit"))
                .on_hover_text(tr("Zoom the editor to the whole clip"))
                .clicked()
            {
                let span = end.saturating_sub(start).max(1) as f32;
                self.editor.pixels_per_tick = (self.editor.width * 0.96 / span)
                    .clamp(MIN_PIXELS_PER_TICK, MAX_PIXELS_PER_TICK);
                self.editor.scroll_tick = start as f32;
            }
            for (fold, label, text) in [
                (Fold::Notes, tr("Fold"), tr("Show only the rows that hold notes")),
                (Fold::Scale, tr("Scale"), tr("Show only the rows in the song key")),
            ] {
                let on = self.editor.fold == fold;
                if ui.selectable_label(on, label).on_hover_text(text).clicked() {
                    self.editor.fold = if on { Fold::Off } else { fold };
                    self.editor.scroll_y = 0.0;
                }
            }
            let mut highlight = self.project.scale.enabled;
            if ui
                .checkbox(&mut highlight, tr("Highlight Scale"))
                .on_hover_text(tr("Shade the notes of the song key"))
                .changed()
            {
                self.edit(|p| p.scale.enabled = highlight);
            }
            ui.separator();
            let mut grid = self.project.snap.grid;
            egui::ComboBox::from_id_salt("editor_grid")
                .width(56.0)
                .selected_text(tr(grid.label()))
                .show_ui(ui, |ui| {
                    for option in fnoob_core::model::Grid::ALL
                        .into_iter()
                        .chain(fnoob_core::model::Grid::TRIPLETS)
                    {
                        ui.selectable_value(&mut grid, option, tr(option.label()));
                    }
                });
            if grid != self.project.snap.grid {
                self.edit(|p| p.snap.grid = grid);
            }
            ui.separator();
            ui.menu_button(tr("MIDI Tools"), |ui| self.midi_tools_menu(ui, region, end - start));
            ui.separator();
            let selected = self.editor.selected.clone();
            ui.label(tr("Velocity"));
            if ui
                .button(tr("Randomize"))
                .on_hover_text(tr("Move each velocity up or down by up to this amount (selected notes, or all)"))
                .clicked()
            {
                let amount = self.editor.spread;
                let seed = std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map_or(1, |d| d.as_nanos() as u64);
                self.edit(|p| {
                    edit::randomize_velocities(p, region, &selected, amount, seed);
                });
            }
            ui.add(egui::DragValue::new(&mut self.editor.spread).range(1..=64).prefix("±"));
            if ui
                .button(tr("Ramp"))
                .on_hover_text(tr("Spread velocities from the first value to the second over time (selected notes, or all)"))
                .clicked()
            {
                let (from, to) = self.editor.ramp;
                self.edit(|p| {
                    edit::ramp_velocities(p, region, &selected, from, to);
                });
            }
            ui.add(egui::DragValue::new(&mut self.editor.ramp.0).range(1..=127));
            ui.label(tr("to"));
            ui.add(egui::DragValue::new(&mut self.editor.ramp.1).range(1..=127));
        });
    }

    fn editor_toolbar(&mut self, ui: &mut egui::Ui, region: Id, track: Id) {
        ui.horizontal(|ui| {
            let (track_name, region_name) = match self.project.find_region(region) {
                Some((t, r)) => (t.name.clone(), r.name.clone()),
                None => (String::new(), String::new()),
            };
            for (list, label, text) in [
                (false, tr("Piano Roll"), tr("Edit the notes on a grid.")),
                (true, tr("List"), tr("Edit the notes as a list of numbers.")),
            ] {
                let response = ui.selectable_label(self.event_list.open == list, label);
                if crate::ui_kit::hint(response, text).clicked() {
                    self.event_list.open = list;
                }
            }
            ui.label(format!("{track_name}  /  {region_name}"));
            ui.separator();
            let selected = self.editor.selected.clone();
            let first = selected.first().and_then(|&i| {
                self.project
                    .find_region(region)
                    .and_then(|(_, r)| r.notes().get(i).copied())
            });
            match first {
                Some(note) => {
                    ui.label(trf!(
                        "{} selected  {}",
                        selected.len(),
                        note_name(note.pitch)
                    ));
                    let mut velocity = note.velocity;
                    let slider =
                        ui.add(egui::Slider::new(&mut velocity, 1..=127).text(tr("Velocity")));
                    if slider.changed() {
                        self.editor.template = Some((note.length_tick, velocity));
                    }
                    self.live_edit(&slider, |p| {
                        edit::set_notes_velocity(p, region, &selected, velocity);
                    });
                    let mut chance = note.chance;
                    let field = ui
                        .add(
                            egui::DragValue::new(&mut chance)
                                .range(0..=100)
                                .suffix("%")
                                .prefix(tr("Chance ")),
                        )
                        .on_hover_text(tr("How likely the selected notes are to play each time"));
                    self.live_edit(&field, |p| {
                        if let Some(notes) = edit::region_mut(p, region).and_then(|r| r.notes_mut())
                        {
                            fnoob_core::midi_tools::set_chance(notes, &selected, chance);
                        }
                    });
                }
                None if self.event_list.open => {
                    ui.label(tr("Click a number to select a note."));
                }
                None => {
                    ui.label(tr("Click to add a note. Right-click a note to delete it."));
                }
            }
            ui.separator();
            if ui
                .button(tr("Quantize"))
                .on_hover_text(tr("Quantize (Q)"))
                .clicked()
            {
                self.editor_command(Command::Quantize);
            }
            if ui
                .small_button(tr("Settings"))
                .on_hover_text(tr(
                    "Quantize settings: amount, swing and note ends (Ctrl+Shift+U)",
                ))
                .clicked()
            {
                self.quantize_open = true;
            }
            if ui.button(tr("Instrument...")).clicked() {
                self.open_instrument(track);
            }
            if ui.button(tr("Close")).clicked() {
                self.editor.open = false;
            }
        });
    }

    #[allow(clippy::too_many_arguments)]
    fn draw_note_grid(
        &self,
        ui: &mut egui::Ui,
        g: &Layout,
        region: Id,
        track: Id,
        start: u64,
        end: u64,
        actions: &mut Vec<EditorAction>,
    ) {
        let painter = ui.painter_at(g.notes);
        let visuals = ui.visuals().clone();
        let first_pitch = g.pitch(g.notes.bottom());
        let last_pitch = g.pitch(g.notes.top());
        for pitch in first_pitch..=last_pitch {
            let y = g.y(pitch);
            let row = Rect::from_x_y_ranges(g.notes.x_range(), y..=y + ROW);
            let scale = self.project.scale;
            if scale.enabled {
                if scale.is_root(pitch) {
                    painter.rect_filled(
                        row,
                        0.0,
                        Color32::from_rgba_unmultiplied(235, 170, 60, 34),
                    );
                } else if scale.contains(pitch) {
                    painter.rect_filled(row, 0.0, Color32::from_white_alpha(10));
                } else {
                    painter.rect_filled(row, 0.0, Color32::from_black_alpha(70));
                }
            } else if is_black(pitch) {
                painter.rect_filled(row, 0.0, Color32::from_black_alpha(40));
            }
            if pitch % 12 == 0 {
                painter.hline(
                    g.notes.x_range(),
                    y + ROW,
                    Stroke::new(1.0, visuals.weak_text_color().gamma_multiply(0.5)),
                );
            }
        }
        let outside = Color32::from_black_alpha(90);
        let left = Rect::from_x_y_ranges(g.notes.left()..=g.x(start), g.notes.y_range());
        let right = Rect::from_x_y_ranges(g.x(end)..=g.notes.right(), g.notes.y_range());
        painter.rect_filled(left, 0.0, outside);
        painter.rect_filled(right, 0.0, outside);
        let ts = self.project.time_signature;
        let bar = ticks_per_bar(ts);
        let beat = ticks_per_beat(ts);
        let grid = self.grid_ticks();
        let step = if grid as f32 * g.pixels_per_tick >= 6.0 {
            grid
        } else if beat as f32 * g.pixels_per_tick >= 6.0 {
            beat
        } else {
            bar
        };
        let first = snap_floor(g.tick(g.notes.left()), step);
        let last = g.tick(g.notes.right());
        let mut tick = first;
        while tick <= last {
            let color = if tick.is_multiple_of(bar) {
                visuals.weak_text_color()
            } else if tick.is_multiple_of(beat) {
                visuals.weak_text_color().gamma_multiply(0.5)
            } else {
                visuals.weak_text_color().gamma_multiply(0.2)
            };
            painter.vline(g.x(tick), g.notes.y_range(), Stroke::new(1.0, color));
            tick += step;
        }
        let background = ui.interact(
            g.notes,
            ui.scope_id().with("note_grid"),
            Sense::click_and_drag(),
        );
        let background = crate::ui_kit::hint(
            background,
            "Double-click to add a note, or turn on Draw mode (B) and click. Drag to select notes in a box; Ctrl adds to the selection.",
        );
        if let Some(pos) = background.interact_pointer_pos() {
            if background.drag_started() {
                actions.push(EditorAction::Marquee(Some((pos, pos))));
            } else if background.dragged()
                && let Some((anchor, _)) = self.editor.marquee
            {
                actions.push(EditorAction::Marquee(Some((anchor, pos))));
            }
        }
        let finish_marquee = background.drag_stopped();
        let mut note_rects: Vec<(usize, Rect)> = Vec::new();
        if let Some(pos) = background.interact_pointer_pos() {
            let add = background.double_clicked() || self.draw_mode && background.clicked();
            if add {
                actions.push(EditorAction::AddNote {
                    tick: g.tick(pos.x),
                    pitch: g.pitch(pos.y),
                });
            } else if background.clicked() {
                actions.push(EditorAction::ClearSelection);
            }
        }
        let Some((track_ref, region_ref)) = self.project.find_region(region) else {
            return;
        };
        debug_assert_eq!(track_ref.id, track);
        let color = track_color(track_ref.color);
        for (index, note) in region_ref.notes().iter().enumerate() {
            let x0 = g.x(start + note.start_tick);
            let x1 = g.x(start + note.end_tick()).max(x0 + 3.0);
            let y = g.y(note.pitch);
            let rect = Rect::from_x_y_ranges(x0..=x1, y + 1.0..=y + ROW - 1.0);
            if !rect.intersects(g.notes) {
                continue;
            }
            note_rects.push((index, rect));
            let selected = self.editor.selected.contains(&index);
            let shade = 0.45 + 0.55 * f32::from(note.velocity) / 127.0;
            let shade = if note.chance < fnoob_core::model::FULL_CHANCE {
                shade * 0.55
            } else {
                shade
            };
            painter.rect_filled(rect, CornerRadius::same(2), color.gamma_multiply(shade));
            if note.chance < fnoob_core::model::FULL_CHANCE && rect.width() > 26.0 {
                painter.text(
                    rect.left_center() + Vec2::new(3.0, 0.0),
                    Align2::LEFT_CENTER,
                    format!("{}%", note.chance),
                    FontId::proportional(9.0),
                    Color32::WHITE,
                );
            }
            let border = if selected {
                Stroke::new(2.0, Color32::WHITE)
            } else {
                Stroke::new(1.0, Color32::from_black_alpha(160))
            };
            painter.rect_stroke(rect, CornerRadius::same(2), border, StrokeKind::Inside);
            let response = ui.interact(
                rect.intersect(g.notes),
                ui.scope_id().with(("note", region, index)),
                Sense::click_and_drag(),
            );
            let near_edge = |pos: Pos2| pos.x >= rect.right() - EDGE && rect.width() > 2.0 * EDGE;
            let response = if response.hover_pos().is_some_and(near_edge) {
                response.on_hover_cursor(CursorIcon::ResizeHorizontal)
            } else {
                response
            };
            if response.drag_started() {
                if let Some(pointer) = response.interact_pointer_pos() {
                    actions.push(EditorAction::DragStart {
                        index,
                        pointer,
                        resize: near_edge(pointer),
                    });
                }
            } else if response.dragged() {
                if let Some(pointer) = response.interact_pointer_pos() {
                    actions.push(EditorAction::DragUpdate(pointer));
                }
            } else if response.secondary_clicked() {
                actions.push(EditorAction::DeleteNote(index));
            } else if response.clicked() {
                actions.push(EditorAction::Select {
                    index,
                    toggle: ui.input(|i| i.modifiers.ctrl),
                });
            }
            if response.drag_stopped() {
                actions.push(EditorAction::DragEnd);
            }
        }
        if let Some((anchor, current)) = self.editor.marquee {
            let area = Rect::from_two_pos(anchor, current);
            painter.rect_filled(
                area,
                0.0,
                ui.visuals().selection.bg_fill.gamma_multiply(0.18),
            );
            painter.rect_stroke(
                area,
                0.0,
                Stroke::new(1.0, ui.visuals().selection.bg_fill),
                StrokeKind::Inside,
            );
            if finish_marquee {
                let indices = note_rects
                    .iter()
                    .filter(|(_, rect)| rect.intersects(area))
                    .map(|(index, _)| *index)
                    .collect();
                actions.push(EditorAction::SelectMany {
                    indices,
                    add: ui.input(|i| i.modifiers.ctrl || i.modifiers.shift),
                });
                actions.push(EditorAction::Marquee(None));
            }
        } else if finish_marquee {
            actions.push(EditorAction::Marquee(None));
        }
    }

    fn draw_editor_ruler(
        &self,
        ui: &mut egui::Ui,
        g: &Layout,
        start: u64,
        end: u64,
        actions: &mut Vec<EditorAction>,
    ) {
        let painter = ui.painter_at(g.ruler);
        let visuals = ui.visuals();
        painter.rect_filled(g.ruler, 0.0, visuals.faint_bg_color);
        let span = Rect::from_x_y_ranges(
            g.x(start)..=g.x(end),
            g.ruler.bottom() - 4.0..=g.ruler.bottom(),
        );
        painter.rect_filled(span, 0.0, visuals.selection.bg_fill);
        if let Some(repeat) = self
            .editor
            .region
            .and_then(|id| self.project.find_region(id))
            .and_then(|(_, r)| r.loop_ticks)
        {
            let brace = Rect::from_x_y_ranges(
                g.x(start)..=g.x(start + repeat),
                g.ruler.bottom() - 9.0..=g.ruler.bottom() - 5.0,
            );
            painter.rect_filled(brace, 1.0, Color32::from_rgb(64, 170, 150));
        }
        let bar = ticks_per_bar(self.project.time_signature);
        let bar_px = bar as f32 * g.pixels_per_tick;
        let label_every = ((40.0 / bar_px).ceil() as u64).max(1);
        let first = snap_floor(g.tick(g.ruler.left()), bar) / bar;
        let last = g.tick(g.ruler.right()) / bar + 1;
        for index in first..=last {
            let x = g.x(index * bar);
            painter.vline(
                x,
                g.ruler.y_range(),
                Stroke::new(1.0, visuals.weak_text_color()),
            );
            if index % label_every == 0 {
                painter.text(
                    Pos2::new(x + 3.0, g.ruler.top() + 1.0),
                    Align2::LEFT_TOP,
                    (index + 1).to_string(),
                    FontId::proportional(11.0),
                    visuals.text_color(),
                );
            }
        }
        let response = ui.interact(
            g.ruler,
            ui.scope_id().with("editor_ruler"),
            Sense::click_and_drag(),
        );
        if (response.clicked() || response.dragged())
            && let Some(pos) = response.interact_pointer_pos()
        {
            actions.push(EditorAction::Locate(self.snap_tick(g.tick(pos.x))));
        }
    }

    fn draw_keys(&self, ui: &mut egui::Ui, g: &Layout, actions: &mut Vec<EditorAction>) {
        let painter = ui.painter_at(g.keys);
        painter.rect_filled(g.keys, 0.0, Color32::from_gray(230));
        let rows_end = g.notes.top() + g.rows.len() as f32 * ROW - g.scroll_y;
        if rows_end < g.keys.bottom() {
            painter.rect_filled(
                Rect::from_x_y_ranges(g.keys.x_range(), rows_end..=g.keys.bottom()),
                0.0,
                ui.visuals().extreme_bg_color,
            );
        }
        let first = g.pitch(g.keys.bottom());
        let last = g.pitch(g.keys.top());
        let held = self.editor.held_key.map(|(_, p)| p);
        for pitch in first..=last {
            let y = g.y(pitch);
            let row = Rect::from_x_y_ranges(g.keys.x_range(), y..=y + ROW);
            let fill = if held == Some(pitch) {
                ui.visuals().selection.bg_fill
            } else if is_black(pitch) {
                Color32::from_gray(40)
            } else {
                Color32::from_gray(232)
            };
            let key = if is_black(pitch) {
                Rect::from_x_y_ranges(
                    g.keys.left()..=g.keys.left() + KEYS_WIDTH * 0.62,
                    row.y_range(),
                )
            } else {
                row
            };
            painter.rect_filled(key, 0.0, fill);
            painter.hline(
                g.keys.x_range(),
                y + ROW,
                Stroke::new(1.0, Color32::from_gray(170)),
            );
            if pitch % 12 == 0 || self.editor.fold != Fold::Off {
                painter.text(
                    Pos2::new(g.keys.right() - 3.0, y + ROW / 2.0),
                    Align2::RIGHT_CENTER,
                    note_name(pitch),
                    FontId::proportional(9.0),
                    if is_black(pitch) && self.editor.fold == Fold::Off {
                        Color32::from_gray(200)
                    } else {
                        Color32::from_gray(60)
                    },
                );
            }
        }
        let response = ui.interact(
            g.keys,
            ui.scope_id().with("editor_keys"),
            Sense::click_and_drag(),
        );
        if response.is_pointer_button_down_on() {
            if let Some(pos) = response.interact_pointer_pos() {
                let pitch = g.pitch(pos.y);
                if held != Some(pitch) {
                    actions.push(EditorAction::KeyDown(pitch));
                }
            }
        } else if held.is_some() {
            actions.push(EditorAction::KeyUp);
        }
    }

    fn draw_velocity(
        &self,
        ui: &mut egui::Ui,
        g: &Layout,
        region: Id,
        start: u64,
        actions: &mut Vec<EditorAction>,
    ) {
        let painter = ui.painter_at(g.velocity);
        painter.rect_filled(g.velocity, 0.0, ui.visuals().faint_bg_color);
        painter.hline(
            g.velocity.x_range(),
            g.velocity.top(),
            Stroke::new(1.0, ui.visuals().weak_text_color()),
        );
        let keys_corner = Rect::from_min_max(
            Pos2::new(g.keys.left(), g.velocity.top()),
            Pos2::new(g.keys.right(), g.velocity.bottom()),
        );
        let chance_lane = self.editor.lane == NoteLane::Chance;
        ui.painter_at(keys_corner).text(
            keys_corner.center(),
            Align2::CENTER_CENTER,
            if chance_lane {
                tr("Chance ▾")
            } else {
                tr("Velocity ▾")
            },
            FontId::proportional(10.0),
            ui.visuals().text_color(),
        );
        let switch = crate::ui_kit::hint(
            ui.interact(
                keys_corner,
                ui.scope_id().with("lane_switch"),
                Sense::click(),
            ),
            "Click to switch the lane between note velocity and note chance.",
        );
        if switch.clicked() {
            actions.push(EditorAction::SwitchLane);
        }
        let Some((track, r)) = self.project.find_region(region) else {
            return;
        };
        let color = track_color(track.color);
        let mut stems = Vec::new();
        for (index, note) in r.notes().iter().enumerate() {
            let x = g.x(start + note.start_tick);
            if x < g.velocity.left() - 4.0 || x > g.velocity.right() + 4.0 {
                continue;
            }
            let selected = self.editor.selected.contains(&index);
            let top = if chance_lane {
                g.velocity_y((u16::from(note.chance.min(100)) * 127 / 100) as u8)
            } else {
                g.velocity_y(note.velocity)
            };
            let stroke = Stroke::new(
                if selected { 3.0 } else { 2.0 },
                if selected { Color32::WHITE } else { color },
            );
            painter.vline(x, top..=g.velocity.bottom() - 4.0, stroke);
            painter.circle_filled(Pos2::new(x, top), 3.0, stroke.color);
            stems.push((x, index));
        }
        let response = ui.interact(
            g.velocity,
            ui.scope_id().with("velocity_lane"),
            Sense::click_and_drag(),
        );
        let Some(pos) = response.interact_pointer_pos() else {
            return;
        };
        if response.drag_started() || response.clicked() {
            let nearest = stems
                .iter()
                .filter(|(x, _)| (x - pos.x).abs() <= 6.0)
                .min_by(|a, b| (a.0 - pos.x).abs().total_cmp(&(b.0 - pos.x).abs()));
            if let Some(&(_, index)) = nearest {
                actions.push(EditorAction::VelocityStart(index));
                actions.push(EditorAction::VelocityUpdate(g.velocity_at(pos.y)));
                if response.clicked() {
                    actions.push(EditorAction::DragEnd);
                }
            }
        } else if response.dragged() {
            actions.push(EditorAction::VelocityUpdate(g.velocity_at(pos.y)));
        }
        if response.drag_stopped() {
            actions.push(EditorAction::DragEnd);
        }
    }

    fn apply_editor_action(
        &mut self,
        action: EditorAction,
        region: Id,
        track: Id,
        start: u64,
        end: u64,
    ) {
        match action {
            EditorAction::Select { index, toggle } => {
                if toggle {
                    if let Some(i) = self.editor.selected.iter().position(|&s| s == index) {
                        self.editor.selected.remove(i);
                    } else {
                        self.editor.selected.push(index);
                    }
                } else {
                    self.editor.selected = vec![index];
                }
                self.remember_note(region, index);
                if let Some((_, r)) = self.project.find_region(region)
                    && let Some(note) = r.notes().get(index).copied()
                {
                    self.preview(track, note.pitch, note.velocity);
                }
            }
            EditorAction::ClearSelection => self.editor.selected.clear(),
            EditorAction::Marquee(area) => self.editor.marquee = area,
            EditorAction::SelectMany { indices, add } => {
                if !add {
                    self.editor.selected.clear();
                }
                for index in indices {
                    if !self.editor.selected.contains(&index) {
                        self.editor.selected.push(index);
                    }
                }
            }
            EditorAction::SwitchLane => {
                self.editor.lane = match self.editor.lane {
                    NoteLane::Velocity => NoteLane::Chance,
                    NoteLane::Chance => NoteLane::Velocity,
                };
            }
            EditorAction::AddNote { tick, pitch } => {
                if !(start..end).contains(&tick) {
                    return;
                }
                let tick = if self.project.snap.enabled {
                    snap_floor(tick, self.grid_ticks()).max(start)
                } else {
                    tick
                };
                let (length, velocity) = self.note_template();
                let note = Note {
                    pitch,
                    velocity,
                    start_tick: tick - start,
                    length_tick: length.max(1),
                    chance: 100,
                };
                let mut created = None;
                self.edit(|p| created = edit::add_note(p, region, note));
                if let Some(index) = created {
                    self.editor.selected = vec![index];
                    self.preview(track, pitch, velocity);
                }
            }
            EditorAction::DeleteNote(index) => {
                self.edit(|p| {
                    edit::delete_notes(p, region, &[index]);
                });
                self.editor.selected.clear();
            }
            EditorAction::DragStart {
                index,
                pointer,
                resize,
            } => {
                if !self.editor.selected.contains(&index) {
                    self.editor.selected = vec![index];
                }
                self.drag = Some(Drag::Notes {
                    origin: self.project.clone(),
                    region,
                    primary: index,
                    anchor: pointer,
                    resize,
                });
                if let Some((_, r)) = self.project.find_region(region)
                    && let Some(note) = r.notes().get(index).copied()
                {
                    self.preview(track, note.pitch, note.velocity);
                }
            }
            EditorAction::DragUpdate(pointer) => self.update_note_drag(pointer, track),
            EditorAction::VelocityStart(index) => {
                self.drag = Some(Drag::Velocity {
                    origin: self.project.clone(),
                    index,
                });
            }
            EditorAction::VelocityUpdate(velocity) => {
                let Some(Drag::Velocity { origin, index }) = &self.drag else {
                    return;
                };
                let index = *index;
                let mut project = origin.clone();
                let targets = if self.editor.selected.contains(&index) {
                    self.editor.selected.clone()
                } else {
                    vec![index]
                };
                if self.editor.lane == NoteLane::Chance {
                    let chance = (u16::from(velocity) * 100 / 127) as u8;
                    if let Some(notes) =
                        edit::region_mut(&mut project, region).and_then(|r| r.notes_mut())
                    {
                        fnoob_core::midi_tools::set_chance(notes, &targets, chance);
                    }
                } else {
                    edit::set_notes_velocity(&mut project, region, &targets, velocity);
                }
                if project != self.project {
                    self.project = project;
                    self.sync_plan();
                }
                self.remember_note(region, index);
            }
            EditorAction::DragEnd => {
                if let Some(Drag::Notes {
                    region, primary, ..
                }) = &self.drag
                {
                    let (region, primary) = (*region, *primary);
                    self.remember_note(region, primary);
                }
                self.finish_drag();
            }
            EditorAction::KeyDown(pitch) => {
                self.release_key();
                let velocity = self.note_template().1;
                self.send(EngineCommand::Preview {
                    track,
                    pitch,
                    velocity,
                });
                self.editor.held_key = Some((track, pitch));
            }
            EditorAction::KeyUp => self.release_key(),
            EditorAction::Locate(tick) => self.locate(tick),
            EditorAction::Scroll { ticks, pixels } => {
                self.editor.scroll_tick = (self.editor.scroll_tick + ticks).max(0.0);
                let most = (self.editor.rows as f32 * ROW - ROW * 4.0).max(0.0);
                self.editor.scroll_y = (self.editor.scroll_y + pixels).clamp(0.0, most);
            }
            EditorAction::Zoom { factor, anchor } => {
                let tick = self.editor.scroll_tick + anchor / self.editor.pixels_per_tick;
                self.editor.pixels_per_tick = (self.editor.pixels_per_tick * factor)
                    .clamp(MIN_PIXELS_PER_TICK, MAX_PIXELS_PER_TICK);
                self.editor.scroll_tick = (tick - anchor / self.editor.pixels_per_tick).max(0.0);
            }
        }
    }

    fn release_key(&mut self) {
        if let Some((track, pitch)) = self.editor.held_key.take() {
            self.send(EngineCommand::Preview {
                track,
                pitch,
                velocity: 0,
            });
        }
    }

    fn update_note_drag(&mut self, pointer: Pos2, track: Id) {
        let Some(Drag::Notes {
            origin,
            region,
            primary,
            anchor,
            resize,
        }) = &self.drag
        else {
            return;
        };
        let (region, primary, anchor, resize) = (*region, *primary, *anchor, *resize);
        let Some((_, original)) = origin.find_region(region) else {
            return;
        };
        let Some(note) = original.notes().get(primary).copied() else {
            return;
        };
        let region_start = original.start_tick;
        let mut project = origin.clone();
        let selected = self.editor.selected.clone();
        let delta_ticks = ((pointer.x - anchor.x) / self.editor.pixels_per_tick) as i64;
        if resize {
            let end = region_start + note.end_tick();
            let wanted = (end as i64 + delta_ticks).max(0) as u64;
            let snapped = self
                .snap_tick(wanted)
                .max(region_start + note.start_tick + 1);
            edit::resize_notes(&mut project, region, &selected, snapped as i64 - end as i64);
        } else {
            let note_start = region_start + note.start_tick;
            let wanted = (note_start as i64 + delta_ticks).max(region_start as i64) as u64;
            let delta = self.snap_tick(wanted).max(region_start) as i64 - note_start as i64;
            let delta_pitch = ((anchor.y - pointer.y) / ROW).round() as i32;
            edit::move_notes(&mut project, region, &selected, delta, delta_pitch);
        }
        if project == self.project {
            return;
        }
        self.project = project;
        self.sync_plan();
        let moved_pitch = self
            .project
            .find_region(region)
            .and_then(|(_, r)| r.notes().get(primary).copied());
        if let Some(moved) = moved_pitch
            && self.editor.preview.map(|(_, p, _)| p) != Some(moved.pitch)
            && !resize
        {
            self.preview(track, moved.pitch, moved.velocity);
        }
    }
}
