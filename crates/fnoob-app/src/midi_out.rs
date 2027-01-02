use crate::app::App;
use crate::lang::tr;
use eframe::egui::{self, RichText, Ui};
use fnoob_core::model::{MidiOut, TrackKind};
use fnoob_engine::Command as EngineCommand;
use fnoob_engine::midi_out::{MidiOutputInfo, MidiOutputs, list_midi_outputs, open_midi_outputs};
use std::time::Duration;

#[derive(Default)]
pub struct MidiOutState {
    pub ports: Vec<MidiOutputInfo>,
    wanted: Vec<MidiOutputInfo>,
    open: Option<MidiOutputs>,
}

fn wanted_ports(project: &fnoob_core::model::Project) -> Vec<MidiOutputInfo> {
    let mut wanted: Vec<MidiOutputInfo> = Vec::new();
    for track in &project.tracks {
        if let Some(out) = &track.midi_out
            && track.kind == TrackKind::Instrument
            && track.frozen.is_none()
            && !wanted.iter().any(|w| w.id == out.port)
        {
            wanted.push(MidiOutputInfo {
                id: out.port.clone(),
                name: out.name.clone(),
            });
        }
    }
    wanted
}

impl App {
    pub(crate) fn refresh_midi_outputs(&mut self) {
        match list_midi_outputs() {
            Ok(ports) => self.midi_out.ports = ports,
            Err(e) => self.message = Some(e.to_string()),
        }
    }

    pub(crate) fn close_midi_outputs(&mut self) {
        self.midi_out.wanted.clear();
        self.midi_out.open = None;
    }

    pub(crate) fn sync_midi_outputs(&mut self) -> Vec<String> {
        let wanted = wanted_ports(&self.project);
        if self.audio.is_some() && wanted != self.midi_out.wanted {
            self.midi_out.open = None;
            let mut events = None;
            if !wanted.is_empty() {
                match open_midi_outputs(&wanted) {
                    Ok((outputs, producer, problems)) => {
                        self.midi_out.open = Some(outputs);
                        events = Some(producer);
                        if !problems.is_empty() {
                            self.message = Some(problems.join(" "));
                        }
                    }
                    Err(e) => self.message = Some(format!("MIDI output: {e}")),
                }
            }
            self.send(EngineCommand::SetMidiOutput(events));
            self.midi_out.wanted.clone_from(&wanted);
            self.update_midi_out();
        }
        wanted.into_iter().map(|w| w.id).collect()
    }

    pub(crate) fn update_midi_out(&mut self) {
        let Some(open) = &self.midi_out.open else {
            return;
        };
        let latency = self.audio.as_ref().map_or(0.0, |(output, _)| {
            (output.latency_frames() + self.plugin_latency) as f64 * 1000.0
                / f64::from(output.sample_rate.max(1))
        });
        let delay = (latency + f64::from(self.settings.midi_out_delay_ms)).max(0.0);
        open.set_delay(Duration::from_secs_f64(delay / 1000.0));
        if open.take_failed() {
            self.message = Some(
                "A MIDI output does not respond. Check the cable, then refresh MIDI in Audio and MIDI Settings."
                    .into(),
            );
        }
    }

    pub(crate) fn midi_out_options(&self, ui: &mut Ui, chosen: &mut Option<MidiOut>) -> bool {
        let mut changed = false;
        ui.separator();
        ui.label(RichText::new(tr("MIDI to hardware")).small().weak());
        if self.midi_out.ports.is_empty() {
            ui.label(RichText::new(tr("No MIDI outputs found")).weak());
        }
        for port in &self.midi_out.ports {
            let on = chosen.as_ref().is_some_and(|c| c.port == port.id);
            if ui.selectable_label(on, &port.name).clicked() {
                *chosen = Some(MidiOut {
                    port: port.id.clone(),
                    name: port.name.clone(),
                    channel: chosen.as_ref().map_or(0, |c| c.channel),
                });
                changed = true;
            }
        }
        changed
    }

    pub(crate) fn midi_out_delay(&mut self, ui: &mut Ui) {
        ui.horizontal(|ui| {
            ui.label(tr("MIDI output delay"));
            let response = crate::ui_kit::hint(
                ui.add(
                    egui::DragValue::new(&mut self.settings.midi_out_delay_ms)
                        .range(-100.0..=100.0)
                        .speed(0.1)
                        .max_decimals(1)
                        .suffix(tr(" ms")),
                ),
                "Moves notes sent to hardware later, or earlier with a negative value, until they line up with the audio.",
            );
            if response.drag_stopped() || response.lost_focus() {
                self.save_settings();
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use fnoob_core::edit::add_track;
    use fnoob_core::model::Project;

    #[test]
    fn each_used_port_is_opened_once() {
        let mut project = Project::new("t", 48_000);
        for (port, channel) in [("a", 0), ("b", 1), ("a", 2)] {
            let id = add_track(&mut project, TrackKind::Instrument);
            project.track_mut(id).unwrap().midi_out = Some(MidiOut {
                port: port.into(),
                name: port.to_uppercase(),
                channel,
            });
        }
        let ids: Vec<String> = wanted_ports(&project).into_iter().map(|w| w.id).collect();
        assert_eq!(ids, ["a", "b"]);
    }
}
