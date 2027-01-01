use crate::app::App;
use crate::lang::tr;
use crate::piano_roll::note_name;
use crate::ui_kit::hint;
use eframe::egui::{self, Align, Color32, DragValue, Layout, RichText, Sense, Ui, vec2};
use fnoob_core::edit;
use fnoob_core::model::{Id, Note, TimeSignature};
use fnoob_core::time::{
    DIVISION_TICKS, MeterMap, parse_length, parse_note_name, ticks_per_bar, ticks_per_beat,
};

const ROW_HEIGHT: f32 = 20.0;
const NUMBER_WIDTH: f32 = 46.0;
const COLUMNS: [(&str, f32, &str); 5] = [
    (
        "Position",
        110.0,
        "Song position: bar.beat.sixteenth.tick. Drag, or click and type, for example 2.3.",
    ),
    (
        "Note",
        70.0,
        "Pitch: drag, or click and type a name such as C#4 or a number from 0 to 127.",
    ),
    (
        "Velocity",
        70.0,
        "Velocity from 1 to 127. Selected notes get the same value.",
    ),
    (
        "Length",
        110.0,
        "Length: bars.beats.sixteenths.ticks. Drag, or click and type, for example 0.1.",
    ),
    (
        "Chance",
        70.0,
        "How likely the note is to play each time. Selected notes get the same value.",
    ),
];

#[derive(Default)]
pub struct EventList {
    pub open: bool,
    order: Vec<usize>,
    region: Option<Id>,
    offset: f32,
    height: f32,
    reveal: Option<usize>,
}

fn display_order(notes: &[Note]) -> Vec<usize> {
    let mut order: Vec<usize> = (0..notes.len()).collect();
    order.sort_by_key(|&i| (notes[i].start_tick, notes[i].pitch, i));
    order
}

fn position_label(meter: &MeterMap, tick: u64) -> String {
    let p = meter.position(tick);
    format!("{}.{}.{}.{}", p.bar, p.beat, p.division, p.tick)
}

fn length_label(ticks: u64, ts: TimeSignature) -> String {
    let (bar, beat) = (ticks_per_bar(ts), ticks_per_beat(ts));
    let (in_bar, in_beat) = (ticks % bar, ticks % bar % beat);
    format!(
        "{}.{}.{}.{}",
        ticks / bar,
        in_bar / beat,
        in_beat / DIVISION_TICKS,
        in_beat % DIVISION_TICKS
    )
}

impl App {
    pub(crate) fn step_event(&mut self, region: Id, delta: i64, extend: bool) {
        let Some((_, r)) = self.project.find_region(region) else {
            return;
        };
        let order = display_order(r.notes());
        if order.is_empty() {
            return;
        }
        let current = self
            .editor
            .selected
            .last()
            .and_then(|s| order.iter().position(|i| i == s));
        let row = match current {
            Some(row) => (row as i64 + delta).clamp(0, order.len() as i64 - 1) as usize,
            None => 0,
        };
        let index = order[row];
        if extend {
            self.editor.selected.retain(|&i| i != index);
            self.editor.selected.push(index);
        } else {
            self.editor.selected = vec![index];
        }
        self.event_list.reveal = Some(row);
    }

    fn add_event(&mut self, region: Id, start: u64, end: u64) {
        let tick = self.playhead_tick();
        let at = if (start..end).contains(&tick) {
            tick - start
        } else {
            0
        };
        let pitch = self
            .editor
            .selected
            .last()
            .and_then(|&i| self.project.find_region(region)?.1.notes().get(i))
            .map_or(60, |n| n.pitch);
        let (length_tick, velocity) = self.note_template();
        let note = Note {
            pitch,
            velocity,
            start_tick: at,
            length_tick,
            chance: fnoob_core::model::FULL_CHANCE,
        };
        let mut added = None;
        self.edit(|p| added = edit::add_note(p, region, note));
        if let Some(index) = added {
            self.editor.selected = vec![index];
            self.event_list.reveal = self
                .project
                .find_region(region)
                .and_then(|(_, r)| display_order(r.notes()).iter().position(|&i| i == index));
        }
    }

    fn select_event(&mut self, track: Id, row: usize, note: Note, modifiers: egui::Modifiers) {
        let index = self.event_list.order[row];
        if modifiers.shift
            && let Some(from) = self
                .editor
                .selected
                .last()
                .and_then(|s| self.event_list.order.iter().position(|i| i == s))
        {
            let range = from.min(row)..=from.max(row);
            self.editor.selected = self.event_list.order[range]
                .iter()
                .copied()
                .filter(|&i| i != index)
                .collect();
            self.editor.selected.push(index);
        } else if modifiers.command {
            if self.editor.selected.contains(&index) {
                self.editor.selected.retain(|&i| i != index);
            } else {
                self.editor.selected.push(index);
            }
        } else {
            self.editor.selected = vec![index];
            self.preview(track, note.pitch, note.velocity);
        }
    }

    pub(crate) fn event_list(
        &mut self,
        ui: &mut Ui,
        region: Id,
        track: Id,
        (start, end): (u64, u64),
    ) {
        let notes: Vec<Note> = self
            .project
            .find_region(region)
            .map(|(_, r)| r.notes().to_vec())
            .unwrap_or_default();
        if self.event_list.region != Some(region)
            || self.event_list.order.len() != notes.len()
            || !self.live_editing()
        {
            self.event_list.order = display_order(&notes);
        }
        if self.event_list.region != Some(region) {
            self.event_list.region = Some(region);
            self.event_list.reveal = Some(0);
        }
        ui.horizontal(|ui| {
            crate::ui_kit::compact(ui);
            ui.spacing_mut().item_spacing.x = 4.0;
            let add = hint(
                ui.add_sized(vec2(NUMBER_WIDTH, 16.0), egui::Button::new(tr("+ Add"))),
                "Add a note at the playhead, or at the start of the clip.",
            );
            if add.clicked() {
                self.add_event(region, start, end);
            }
            for (title, width, text) in COLUMNS {
                let (rect, response) = ui.allocate_exact_size(vec2(width, 16.0), Sense::hover());
                ui.painter().text(
                    rect.left_center() + vec2(4.0, 0.0),
                    egui::Align2::LEFT_CENTER,
                    tr(title),
                    egui::FontId::proportional(11.0),
                    ui.visuals().weak_text_color(),
                );
                hint(response, text);
            }
        });
        if notes.is_empty() {
            ui.label(RichText::new(tr("This clip has no notes. Press Add to make one.")).weak());
            return;
        }
        let pitch = ROW_HEIGHT + 2.0;
        let mut area = egui::ScrollArea::vertical()
            .id_salt("event_list")
            .auto_shrink([false, false]);
        if let Some(row) = self.event_list.reveal.take() {
            let top = row as f32 * pitch;
            let height = self.event_list.height.max(pitch);
            let offset = self.event_list.offset;
            if top < offset || top + pitch > offset + height {
                area = area.vertical_scroll_offset((top - height * 0.4).max(0.0));
            }
        }
        let playhead = self.playhead_tick();
        let playing = self.transport_state() != fnoob_engine::TransportState::Stopped;
        ui.spacing_mut().item_spacing.y = 2.0;
        let output = area.show_rows(ui, ROW_HEIGHT, notes.len(), |ui, rows| {
            for row in rows {
                let index = self.event_list.order[row];
                let note = notes[index];
                let sounding = playing
                    && (start + note.start_tick..start + note.end_tick()).contains(&playhead);
                ui.push_id(index, |ui| {
                    self.event_row(ui, region, track, row, note, (start, end), sounding);
                });
            }
        });
        self.event_list.offset = output.state.clamped_offset().y;
        self.event_list.height = output.inner_rect.height();
    }

    #[allow(clippy::too_many_arguments)]
    fn event_row(
        &mut self,
        ui: &mut Ui,
        region: Id,
        track: Id,
        row: usize,
        note: Note,
        (start, end): (u64, u64),
        sounding: bool,
    ) {
        let index = self.event_list.order[row];
        let selected = self.editor.selected.contains(&index);
        let hidden = start + note.start_tick >= end;
        let width = NUMBER_WIDTH + COLUMNS.iter().map(|c| c.1 + 4.0).sum::<f32>();
        let (rect, _) = ui.allocate_exact_size(vec2(width, ROW_HEIGHT), Sense::hover());
        let fill = if selected {
            ui.visuals().selection.bg_fill.gamma_multiply(0.6)
        } else if row.is_multiple_of(2) {
            ui.visuals().faint_bg_color
        } else {
            Color32::TRANSPARENT
        };
        ui.painter().rect_filled(rect, 2.0, fill);
        let mut child = ui.new_child(
            egui::UiBuilder::new()
                .max_rect(rect)
                .layout(Layout::left_to_right(Align::Center)),
        );
        let ui = &mut child;
        crate::ui_kit::compact(ui);
        ui.spacing_mut().item_spacing.x = 4.0;
        let label = if sounding {
            RichText::new(format!("▶ {}", row + 1)).color(Color32::from_rgb(110, 210, 120))
        } else if hidden {
            RichText::new(format!("({})", row + 1)).weak()
        } else {
            RichText::new((row + 1).to_string())
        };
        let number = hint(
            ui.add_sized(
                vec2(NUMBER_WIDTH, ROW_HEIGHT),
                egui::Button::new(label).frame(false),
            ),
            if hidden {
                "This note starts after the end of the clip, so it does not play. Right-click deletes it."
            } else {
                "Click to select and hear the note, Shift-click for a range, Ctrl-click to add. Right-click deletes it."
            },
        );
        if number.clicked() {
            let modifiers = ui.input(|i| i.modifiers);
            self.select_event(track, row, note, modifiers);
        }
        if number.secondary_clicked() {
            self.edit(|p| {
                edit::delete_notes(p, region, &[index]);
            });
            self.editor.selected.clear();
            return;
        }
        let targets = if selected {
            self.editor.selected.clone()
        } else {
            vec![index]
        };
        let meter = self.project.meter();
        let ts = meter.signature_at(start + note.start_tick);

        let mut position = start + note.start_tick;
        let last = end.saturating_sub(1).max(position);
        let (show, read) = (meter, meter);
        let response = ui.add_sized(
            vec2(COLUMNS[0].1, 16.0),
            DragValue::new(&mut position)
                .range(start..=last)
                .speed(20.0)
                .update_while_editing(false)
                .custom_formatter(move |v, _| position_label(&show, v as u64))
                .custom_parser(move |text| read.parse_position(text).map(|t| t as f64)),
        );
        let delta = position as i64 - (start + note.start_tick) as i64;
        self.event_field(response, 0, index, selected, |p| {
            edit::move_notes(p, region, &targets, delta, 0);
        });

        let mut key = note.pitch;
        let response = ui.add_sized(
            vec2(COLUMNS[1].1, 16.0),
            DragValue::new(&mut key)
                .range(0..=127)
                .speed(0.1)
                .update_while_editing(false)
                .custom_formatter(|v, _| note_name(v as u8))
                .custom_parser(|text| parse_note_name(text).map(f64::from)),
        );
        if response.changed() {
            self.preview(track, key, note.velocity);
        }
        let delta = i32::from(key) - i32::from(note.pitch);
        self.event_field(response, 1, index, selected, |p| {
            edit::move_notes(p, region, &targets, 0, delta);
        });

        let mut velocity = note.velocity;
        let response = ui.add_sized(
            vec2(COLUMNS[2].1, 16.0),
            DragValue::new(&mut velocity)
                .range(1..=127)
                .speed(0.5)
                .update_while_editing(false),
        );
        if response.changed() {
            self.editor.template = Some((note.length_tick, velocity));
        }
        self.event_field(response, 2, index, selected, |p| {
            edit::set_notes_velocity(p, region, &targets, velocity);
        });

        let mut length = note.length_tick;
        let response = ui.add_sized(
            vec2(COLUMNS[3].1, 16.0),
            DragValue::new(&mut length)
                .range(1..=u64::from(u32::MAX))
                .speed(20.0)
                .update_while_editing(false)
                .custom_formatter(move |v, _| length_label(v as u64, ts))
                .custom_parser(move |text| parse_length(text, ts).map(|t| t as f64)),
        );
        if response.changed() {
            self.editor.template = Some((length, note.velocity));
        }
        let delta = length as i64 - note.length_tick as i64;
        self.event_field(response, 3, index, selected, |p| {
            edit::resize_notes(p, region, &targets, delta);
        });

        let mut chance = note.chance;
        let response = ui.add_sized(
            vec2(COLUMNS[4].1, 16.0),
            DragValue::new(&mut chance)
                .range(0..=100)
                .speed(0.5)
                .suffix("%")
                .update_while_editing(false),
        );
        self.event_field(response, 4, index, selected, |p| {
            if let Some(notes) = edit::region_mut(p, region).and_then(|r| r.notes_mut()) {
                fnoob_core::midi_tools::set_chance(notes, &targets, chance);
            }
        });
    }

    fn event_field(
        &mut self,
        response: egui::Response,
        column: usize,
        index: usize,
        selected: bool,
        change: impl FnOnce(&mut fnoob_core::model::Project),
    ) {
        let response = hint(response, COLUMNS[column].2);
        if !selected && (response.clicked() || response.drag_started()) {
            self.editor.selected = vec![index];
        }
        self.live_edit(&response, change);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn events_are_listed_in_time_and_pitch_order() {
        let note = |start_tick, pitch| Note {
            pitch,
            velocity: 100,
            start_tick,
            length_tick: 10,
            chance: 100,
        };
        let notes = [note(480, 60), note(0, 67), note(0, 60), note(480, 60)];
        assert_eq!(display_order(&notes), [2, 1, 0, 3]);
    }

    #[test]
    fn labels_read_back_as_the_same_ticks() {
        for (numerator, denominator) in [(4, 4), (6, 8), (7, 8)] {
            let ts = TimeSignature {
                numerator,
                denominator,
            };
            let meter = MeterMap::new(ts);
            for tick in [0, 1, 239, 240, 959, 960, 2881, 3840, 12_345] {
                assert_eq!(
                    meter.parse_position(&position_label(&meter, tick)),
                    Some(tick)
                );
                if tick > 0 {
                    assert_eq!(parse_length(&length_label(tick, ts), ts), Some(tick));
                }
            }
        }
        for pitch in 0..=127 {
            assert_eq!(parse_note_name(&note_name(pitch)), Some(pitch));
        }
    }
}
