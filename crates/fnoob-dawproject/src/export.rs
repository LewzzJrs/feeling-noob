use crate::xml::Xml;
use crate::{
    APP_NAME, EFFECT_ID, INSTRUMENT_ID, InstrumentState, METADATA_XML, MIDI_ID, PROJECT_XML,
    SampleFile, hex_color, native, preset,
};
use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use fnoob_core::edit;
use fnoob_core::effects::ParamInfo;
use fnoob_core::model::{
    AutomationParam, AutomationPoint, FULL_CHANCE, Id, Instrument, Output, PluginSlot, Project,
    Region, RegionContent, ReturnTrack, Track, TrackKind, WarpMode, db_to_gain, value_at,
};
use fnoob_core::session::SessionClip;
use fnoob_core::time::PPQ;
use std::collections::BTreeSet;
use std::io::{Seek, Write};
use std::path::Path;
use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, ZipWriter};

const CURVE_STEPS: u64 = 16;
const TWO_GIB: u64 = 1 << 31;

struct Exporter<'a> {
    project: &'a Project,
    palette: &'a [[u8; 3]],
    xml: Xml,
    states: Vec<(String, Vec<u8>)>,
    files: BTreeSet<Id>,
    notes: BTreeSet<&'static str>,
}

fn s(value: impl ToString) -> String {
    value.to_string()
}

fn beats(ticks: f64) -> String {
    s(ticks / PPQ as f64)
}

fn at(ticks: u64) -> String {
    beats(ticks as f64)
}

fn pan_out(pan: f32) -> f64 {
    (f64::from(pan) + 1.0) / 2.0
}

fn gain_out(db: f32) -> f64 {
    f64::from(db_to_gain(db))
}

fn owner_channel(id: Id) -> String {
    format!("channel{id}")
}

fn real(xml: &mut Xml, tag: &str, id: Option<String>, unit: &str, value: f64, range: (f64, f64)) {
    let mut attrs = vec![
        ("max", s(range.1)),
        ("min", s(range.0)),
        ("unit", s(unit)),
        ("value", s(value)),
    ];
    attrs.extend(id.map(|id| ("id", id)));
    xml.leaf(tag, &attrs);
}

fn converted(
    points: &[AutomationPoint],
    straight: bool,
    out: impl Fn(f32) -> f64,
) -> Vec<(u64, f64)> {
    let mut all: Vec<(u64, f64)> = Vec::with_capacity(points.len());
    for (i, point) in points.iter().enumerate() {
        all.push((point.tick, out(point.value)));
        let Some(next) = points.get(i + 1) else {
            continue;
        };
        if (straight && point.curve == 0.0) || point.value == next.value {
            continue;
        }
        let span = next.tick - point.tick;
        let steps = CURVE_STEPS.min(span);
        all.extend((1..steps).map(|step| {
            let tick = point.tick + span * step / steps;
            (tick, out(value_at(&points[i..=i + 1], tick, point.value)))
        }));
    }
    all
}

impl Exporter<'_> {
    fn color(&self, index: u8) -> String {
        let count = self.palette.len().max(1);
        hex_color(
            self.palette
                .get(usize::from(index) % count)
                .copied()
                .unwrap_or([128; 3]),
        )
    }

    fn note(&mut self, text: &'static str) {
        self.notes.insert(text);
    }

    fn destination(&self, track: &Track) -> Option<String> {
        match track.output {
            Output::Main => Some(
                track
                    .group
                    .map_or_else(|| "channelMaster".to_owned(), owner_channel),
            ),
            Output::Track(id) => Some(owner_channel(id)),
            Output::None => None,
        }
    }

    fn state(&mut self, path: String, data: Vec<u8>) {
        self.xml.leaf("State", &[("path", path.clone())]);
        self.states.push((path, data));
    }

    fn slot(&mut self, slot: &PluginSlot, role: &str, automated: &[u32]) {
        if slot.sidechain.is_some() {
            self.note("sidechain sources");
        }
        let enabled = ("value", s(!slot.bypass));
        let head = |id: String| {
            vec![
                ("deviceID", id),
                ("deviceName", slot.name.clone()),
                ("deviceRole", s(role)),
                ("loaded", s(true)),
                ("name", slot.name.clone()),
            ]
        };
        let param_id = |param: u32| format!("param{}_{param}", slot.id);
        if let Some(effect) = &slot.builtin {
            let fields = native::fields(effect);
            self.xml.open(native::tag(effect), &head(s(EFFECT_ID)));
            let generic: Vec<(u32, &ParamInfo)> = effect
                .params()
                .iter()
                .enumerate()
                .map(|(i, info)| (i as u32, info))
                .filter(|(i, _)| {
                    automated.contains(i)
                        && !fields.iter().any(|f| f.param.map(u32::from) == Some(*i))
                })
                .collect();
            if !generic.is_empty() {
                self.xml.open("Parameters", &[]);
                for (index, info) in generic {
                    self.xml.leaf(
                        "RealParameter",
                        &[
                            ("id", param_id(index)),
                            ("max", s(1)),
                            ("min", s(0)),
                            ("name", s(info.name)),
                            ("parameterID", s(index)),
                            ("unit", s("normalized")),
                            ("value", s(effect.normal(index as u8).unwrap_or(0.0))),
                        ],
                    );
                }
                self.xml.close();
            }
            self.xml.leaf("Enabled", &[enabled]);
            self.state(
                format!("plugins/{}.json", slot.id),
                serde_json::to_vec(effect).unwrap_or_default(),
            );
            let mut band = None;
            for f in &fields {
                if f.band != band {
                    if band.is_some() {
                        self.xml.close();
                    }
                    band = f.band;
                    if let Some(kind) = band {
                        self.xml.open("Band", &[("type", s(kind))]);
                    }
                }
                let id = f.param.map(|p| param_id(u32::from(p)));
                let mut attrs = vec![("unit", s(f.unit)), ("value", s(f.conv.out(f.value)))];
                attrs.extend(id.map(|id| ("id", id)));
                self.xml.leaf(f.tag, &attrs);
            }
            if band.is_some() {
                self.xml.close();
            }
            self.xml.close();
            return;
        }
        let tag = if slot.is_clap() {
            "ClapPlugin"
        } else {
            "Vst3Plugin"
        };
        self.xml.open(tag, &head(preset::device_id(&slot.class_id)));
        if !automated.is_empty() {
            self.xml.open("Parameters", &[]);
            for param in automated {
                self.xml.leaf(
                    "RealParameter",
                    &[
                        ("id", param_id(*param)),
                        ("max", s(1)),
                        ("min", s(0)),
                        ("parameterID", s(*param as i32)),
                        ("unit", s("normalized")),
                    ],
                );
            }
            self.xml.close();
        }
        self.xml.leaf("Enabled", &[enabled]);
        if let Ok(component) = STANDARD.decode(&slot.component_state)
            && !component.is_empty()
        {
            if slot.is_clap() {
                self.state(format!("plugins/{}.clap-preset", slot.id), component);
            } else {
                let controller = slot
                    .controller_state
                    .as_ref()
                    .and_then(|c| STANDARD.decode(c).ok());
                let data = preset::write_vst3(&slot.class_id, &component, controller.as_deref());
                self.state(format!("plugins/{}.vstpreset", slot.id), data);
            }
        }
        self.xml.close();
    }

    fn own_device(
        &mut self,
        id: &str,
        name: &str,
        role: &str,
        on: bool,
        path: String,
        state: Vec<u8>,
    ) {
        self.xml.open(
            "BuiltinDevice",
            &[
                ("deviceID", s(id)),
                ("deviceName", s(name)),
                ("deviceRole", s(role)),
                ("loaded", s(true)),
                ("name", s(name)),
            ],
        );
        self.xml.leaf("Enabled", &[("value", s(on))]);
        self.state(path, state);
        self.xml.close();
    }

    fn instrument(&mut self, track: &Track, automated: &dyn Fn(Id) -> Vec<u32>) {
        let instrument = match &track.instrument {
            Some(Instrument::Vst3(slot)) => {
                self.slot(slot, "instrument", &automated(slot.id));
                return;
            }
            Some(other) => other.clone(),
            None => Instrument::default(),
        };
        let mut files = Vec::new();
        for id in instrument.sample_files() {
            if let Some(file) = self.project.audio_file(id) {
                self.files.insert(id);
                files.push(SampleFile {
                    id,
                    path: file.path.clone(),
                    channels: file.channels,
                    frames: file.frames,
                });
            }
        }
        let name = instrument.label().to_owned();
        let state = serde_json::to_vec(&InstrumentState { instrument, files }).unwrap_or_default();
        self.own_device(
            INSTRUMENT_ID,
            &name,
            "instrument",
            true,
            format!("plugins/instrument-{}.json", track.id),
            state,
        );
    }

    fn channel_open(&mut self, id: &str, role: &str, solo: bool, destination: Option<String>) {
        let mut attrs = vec![
            ("audioChannels", s(2)),
            ("id", format!("channel{id}")),
            ("role", s(role)),
            ("solo", s(solo)),
        ];
        attrs.extend(destination.map(|d| ("destination", d)));
        self.xml.open("Channel", &attrs);
    }

    fn mute_and_pan(&mut self, id: &str, mute: bool, pan: f32) {
        self.xml
            .leaf("Mute", &[("id", format!("mute{id}")), ("value", s(mute))]);
        real(
            &mut self.xml,
            "Pan",
            Some(format!("pan{id}")),
            "normalized",
            pan_out(pan),
            (0.0, 1.0),
        );
    }

    fn volume(&mut self, id: &str, db: f32) {
        real(
            &mut self.xml,
            "Volume",
            Some(format!("volume{id}")),
            "linear",
            gain_out(db),
            (0.0, 2.0),
        );
    }

    fn track(&mut self, track: &Track) {
        let content = match track.kind {
            TrackKind::Audio => "audio",
            TrackKind::Instrument => "notes",
            TrackKind::Group => "tracks",
        };
        let id = s(track.id);
        self.xml.open(
            "Track",
            &[
                ("color", self.color(track.color)),
                ("contentType", s(content)),
                ("id", format!("track{id}")),
                ("loaded", s(true)),
                ("name", track.name.clone()),
            ],
        );
        let role = if track.kind == TrackKind::Group {
            "submix"
        } else {
            "regular"
        };
        self.channel_open(&id, role, track.solo, self.destination(track));
        let automated = |slot: Id| -> Vec<u32> {
            if track.automation_off {
                return Vec::new();
            }
            track
                .automation
                .devices
                .iter()
                .filter(|l| l.slot == slot && !l.points.is_empty())
                .map(|l| l.param)
                .collect()
        };
        self.xml.open("Devices", &[]);
        for (index, device) in track.midi_effects.iter().enumerate() {
            self.own_device(
                MIDI_ID,
                device.effect.label(),
                "noteFX",
                !device.bypass,
                format!("plugins/midi-{}-{index}.json", track.id),
                serde_json::to_vec(device).unwrap_or_default(),
            );
        }
        if track.kind == TrackKind::Instrument {
            self.instrument(track, &automated);
        }
        for slot in &track.strip.inserts {
            self.slot(slot, "audioFX", &automated(slot.id));
        }
        self.xml.close();
        self.mute_and_pan(&id, track.mute, track.strip.pan);
        if !self.project.returns.is_empty() {
            self.xml.open("Sends", &[]);
            for index in 0..self.project.returns.len() {
                let send = track.strip.send_at(index);
                self.xml.open(
                    "Send",
                    &[
                        ("destination", format!("channelReturn{index}")),
                        ("type", s(if send.pre_fader { "pre" } else { "post" })),
                    ],
                );
                real(
                    &mut self.xml,
                    "Volume",
                    Some(format!("send{id}_{index}")),
                    "linear",
                    gain_out(send.level_db),
                    (0.0, 2.0),
                );
                self.xml.close();
            }
            self.xml.close();
        }
        self.volume(&id, track.strip.volume_db);
        self.xml.close();
        self.track_notes(track);
        let project = self.project;
        for child in project.tracks.iter().filter(|t| t.group == Some(track.id)) {
            self.track(child);
        }
        self.xml.close();
    }

    fn track_notes(&mut self, track: &Track) {
        if track.crossfade.is_some() {
            self.note("crossfader sides");
        }
        if track.takes.iter().any(|l| !l.regions.is_empty()) {
            self.note("take lanes");
        }
        if track.midi_out.is_some() {
            self.note("MIDI outputs");
        }
        if track.automation_off && !track.automation.is_empty() {
            self.note("automation that is switched off");
        }
        for region in track
            .regions
            .iter()
            .chain(track.session.iter().flatten().map(|c| &c.region))
        {
            if !region.envelopes.is_empty() {
                self.note("clip envelopes");
            }
            if region.fade_in_curve != 0.0 || region.fade_out_curve != 0.0 {
                self.note("fade curve shapes");
            }
            if region.notes().iter().any(|n| n.chance < FULL_CHANCE) {
                self.note("note chance");
            }
        }
    }

    fn return_track(&mut self, index: usize, ret: &ReturnTrack) {
        let id = format!("Return{index}");
        self.xml.open(
            "Track",
            &[
                ("contentType", s("audio")),
                ("id", format!("track{id}")),
                ("loaded", s(true)),
                ("name", ret.name.clone()),
            ],
        );
        self.channel_open(&id, "effect", false, Some(s("channelMaster")));
        self.xml.open("Devices", &[]);
        for slot in &ret.inserts {
            self.slot(slot, "audioFX", &[]);
        }
        self.xml.close();
        self.mute_and_pan(&id, ret.mute, ret.pan);
        self.volume(&id, ret.volume_db);
        self.xml.close();
        self.xml.close();
        if ret.crossfade.is_some() {
            self.note("crossfader sides");
        }
    }

    fn structure(&mut self) {
        let project = self.project;
        self.xml.open("Structure", &[]);
        for track in &project.tracks {
            if track.group.is_none_or(|g| project.track(g).is_none()) {
                self.track(track);
            }
        }
        for (index, ret) in project.returns.iter().enumerate() {
            self.return_track(index, ret);
        }
        self.xml.open(
            "Track",
            &[
                ("contentType", s("audio")),
                ("id", s("trackMaster")),
                ("loaded", s(true)),
                ("name", s("Main")),
            ],
        );
        self.channel_open("Master", "master", false, None);
        self.volume("Master", project.master.volume_db);
        self.xml.close();
        self.xml.close();
        self.xml.close();
    }

    fn audio(&mut self, file_id: Id, algorithm: &str) {
        let Some(file) = self.project.audio_file(file_id) else {
            return;
        };
        self.files.insert(file_id);
        self.xml.open(
            "Audio",
            &[
                ("algorithm", s(algorithm)),
                ("channels", s(file.channels)),
                (
                    "duration",
                    s(file.frames as f64 / f64::from(self.project.sample_rate)),
                ),
                ("sampleRate", s(self.project.sample_rate)),
                ("timeUnit", s("seconds")),
            ],
        );
        self.xml
            .leaf("File", &[("path", file.path.replace('\\', "/"))]);
        self.xml.close();
    }

    fn clip(&mut self, region: &Region, loop_ticks: Option<u64>) {
        let project = self.project;
        let region = &fnoob_core::groove::baked(project, region);
        let rate = f64::from(project.sample_rate);
        let mut attrs = vec![
            ("time", at(region.start_tick)),
            ("duration", at(region.length_tick)),
            ("name", region.name.clone()),
            ("enable", s(!region.muted)),
        ];
        if region.fade_in_tick > 0 || region.fade_out_tick > 0 {
            attrs.push(("fadeTimeUnit", s("beats")));
            attrs.push(("fadeInTime", at(region.fade_in_tick)));
            attrs.push(("fadeOutTime", at(region.fade_out_tick)));
        }
        let mut window = |unit: &str, start: f64, end: Option<f64>| {
            attrs.push(("contentTimeUnit", s(unit)));
            attrs.push(("playStart", s(start)));
            if let Some(end) = end {
                attrs.push(("loopStart", s(start)));
                attrs.push(("loopEnd", s(end)));
            }
        };
        match &region.content {
            RegionContent::Midi { notes } => {
                window("beats", 0.0, loop_ticks.map(|l| l as f64 / PPQ as f64));
                self.xml.open("Clip", &attrs);
                self.xml.open("Notes", &[]);
                for note in notes {
                    let velocity = s(f64::from(note.velocity) / 127.0);
                    self.xml.leaf(
                        "Note",
                        &[
                            ("time", at(note.start_tick)),
                            ("duration", at(note.length_tick)),
                            ("channel", s(0)),
                            ("key", s(note.pitch)),
                            ("vel", velocity.clone()),
                            ("rel", velocity),
                        ],
                    );
                }
                self.xml.close();
                self.xml.close();
            }
            RegionContent::Audio {
                file_id,
                offset_frames,
                gain_db,
            } => {
                let map = edit::warp_map(project, region);
                let offset = *offset_frames as f64;
                match &map {
                    Some(map) => {
                        let origin = map.tick(offset);
                        window(
                            "beats",
                            origin / PPQ as f64,
                            loop_ticks.map(|l| (origin + l as f64) / PPQ as f64),
                        );
                    }
                    None => window(
                        "seconds",
                        offset / rate,
                        loop_ticks.map(|l| {
                            let frames = edit::ticks_to_frames(project, region.start_tick, l);
                            (offset + frames as f64) / rate
                        }),
                    ),
                }
                self.xml.open("Clip", &attrs);
                if *gain_db != 0.0 {
                    self.xml.open("Lanes", &[]);
                }
                match (&map, region.warp) {
                    (Some(map), Some(warp)) => {
                        let algorithm = match warp.mode {
                            WarpMode::Stretch => "stretch",
                            WarpMode::Beats => "beats",
                            WarpMode::Repitch => "repitch",
                        };
                        self.xml.open(
                            "Warps",
                            &[("contentTimeUnit", s("seconds")), ("timeUnit", s("beats"))],
                        );
                        self.audio(*file_id, algorithm);
                        let mut frames: Vec<u64> =
                            region.warp_markers.iter().map(|m| m.frame).collect();
                        frames.push(0);
                        frames.sort_unstable();
                        frames.dedup();
                        let last = frames.last().copied().unwrap_or(0);
                        let end = project.audio_file(*file_id).map_or(0, |f| f.frames);
                        frames.push(if end > last {
                            end
                        } else {
                            last + u64::from(project.sample_rate)
                        });
                        for frame in frames {
                            self.xml.leaf(
                                "Warp",
                                &[
                                    ("time", beats(map.tick(frame as f64))),
                                    ("contentTime", s(frame as f64 / rate)),
                                ],
                            );
                        }
                        self.xml.close();
                    }
                    _ => self.audio(*file_id, "raw"),
                }
                if *gain_db != 0.0 {
                    self.xml.open("Points", &[("unit", s("linear"))]);
                    self.xml.leaf("Target", &[("expression", s("gain"))]);
                    self.xml.leaf(
                        "RealPoint",
                        &[("time", s(0)), ("value", s(gain_out(*gain_db)))],
                    );
                    self.xml.close();
                    self.xml.close();
                }
                self.xml.close();
            }
        }
    }

    fn points(&mut self, target: String, unit: &str, points: &[(u64, f64)]) {
        self.xml.open("Points", &[("unit", s(unit))]);
        self.xml.leaf("Target", &[("parameter", target)]);
        for (tick, value) in points {
            self.xml.leaf(
                "RealPoint",
                &[
                    ("time", at(*tick)),
                    ("value", s(value)),
                    ("interpolation", s("linear")),
                ],
            );
        }
        self.xml.close();
    }

    fn automation(&mut self, track: &Track) {
        for (param, lane) in track.automation.lanes() {
            if lane.is_empty() {
                continue;
            }
            let id = track.id;
            match param {
                AutomationParam::Volume => {
                    let points = converted(lane, false, gain_out);
                    self.points(format!("volume{id}"), "linear", &points);
                }
                AutomationParam::Pan => {
                    let points = converted(lane, true, pan_out);
                    self.points(format!("pan{id}"), "normalized", &points);
                }
                AutomationParam::Send(i) => {
                    if usize::from(i) < self.project.returns.len() {
                        let points = converted(lane, false, gain_out);
                        self.points(format!("send{id}_{i}"), "linear", &points);
                    }
                }
                AutomationParam::Device(slot_id, param) => {
                    let Some(slot) = track.plugin_slots().find(|s| s.id == slot_id) else {
                        continue;
                    };
                    let target = format!("param{slot_id}_{param}");
                    let native = slot.builtin.as_ref().and_then(|effect| {
                        let info = effect.params().get(param as usize)?;
                        let field = native::fields(effect)
                            .into_iter()
                            .find(|f| f.param.map(u32::from) == Some(param))?;
                        Some((info, field))
                    });
                    match native {
                        Some((info, field)) => {
                            let points =
                                converted(lane, false, |v| field.conv.out(info.from_normal(v)));
                            self.points(target, field.unit, &points);
                        }
                        None => {
                            let points = converted(lane, true, f64::from);
                            self.points(target, "normalized", &points);
                        }
                    }
                }
            }
        }
    }

    fn arrangement(&mut self) {
        let project = self.project;
        self.xml.open("Arrangement", &[("id", s("arrangement"))]);
        self.xml.open("Lanes", &[("timeUnit", s("beats"))]);
        for track in &project.tracks {
            self.xml
                .open("Lanes", &[("track", format!("track{}", track.id))]);
            self.xml.open("Clips", &[]);
            for region in &track.regions {
                self.clip(region, region.loop_ticks);
            }
            self.xml.close();
            if !track.automation_off {
                self.automation(track);
            }
            self.xml.close();
        }
        self.xml.close();
        if !project.markers.is_empty() {
            self.xml.open("Markers", &[("timeUnit", s("beats"))]);
            for marker in &project.markers {
                self.xml.leaf(
                    "Marker",
                    &[("time", at(marker.tick)), ("name", marker.name.clone())],
                );
            }
            self.xml.close();
        }
        if !project.tempo_changes.is_empty() {
            self.xml.open(
                "TempoAutomation",
                &[("timeUnit", s("beats")), ("unit", s("bpm"))],
            );
            self.xml.leaf("Target", &[("parameter", s("tempo"))]);
            let mut points = vec![(0, project.tempo_bpm)];
            points.extend(project.tempo_changes.iter().map(|c| (c.tick, c.bpm)));
            for (i, (tick, bpm)) in points.into_iter().enumerate() {
                let ramp = project.tempo_changes.get(i).is_some_and(|c| c.ramp);
                self.xml.leaf(
                    "RealPoint",
                    &[
                        ("time", at(tick)),
                        ("value", s(bpm)),
                        ("interpolation", s(if ramp { "linear" } else { "hold" })),
                    ],
                );
            }
            self.xml.close();
        }
        if !project.meter_changes.is_empty() {
            let meter = project.meter();
            self.xml
                .open("TimeSignatureAutomation", &[("timeUnit", s("beats"))]);
            self.xml.leaf("Target", &[("parameter", s("meter"))]);
            let mut points = vec![(0, project.time_signature)];
            points.extend(
                project
                    .meter_changes
                    .iter()
                    .map(|c| (meter.bar_start(c.bar.saturating_sub(1)), c.signature)),
            );
            for (tick, ts) in points {
                self.xml.leaf(
                    "TimeSignaturePoint",
                    &[
                        ("time", at(tick)),
                        ("numerator", s(ts.numerator)),
                        ("denominator", s(ts.denominator)),
                    ],
                );
            }
            self.xml.close();
        }
        self.xml.close();
    }

    fn scenes(&mut self) {
        let project = self.project;
        self.xml.open("Scenes", &[]);
        for (index, scene) in project.scenes.iter().enumerate() {
            self.xml.open(
                "Scene",
                &[
                    ("id", format!("scene{index}")),
                    ("name", scene.name.clone()),
                ],
            );
            self.xml.open("Lanes", &[("timeUnit", s("beats"))]);
            for track in &project.tracks {
                if track.kind == TrackKind::Group {
                    continue;
                }
                let attrs = [
                    ("hasStop", s(!track.no_stop.contains(&index))),
                    ("track", format!("track{}", track.id)),
                ];
                match track.session.get(index).and_then(Option::as_ref) {
                    Some(clip) => {
                        self.xml.open("ClipSlot", &attrs);
                        self.session_clip(clip);
                        self.xml.close();
                    }
                    None => self.xml.leaf("ClipSlot", &attrs),
                }
            }
            self.xml.close();
            self.xml.close();
        }
        self.xml.close();
    }

    fn session_clip(&mut self, clip: &SessionClip) {
        if clip.launch != Default::default()
            || clip.follow != Default::default()
            || clip.legato
            || clip.quantize.is_some()
        {
            self.note("clip launch settings");
        }
        let length = clip.region.loop_ticks.unwrap_or(clip.region.length_tick);
        self.clip(&clip.region, clip.looping.then_some(length));
    }
}

fn metadata(project: &Project) -> String {
    let mut xml = Xml::new();
    xml.open("MetaData", &[]);
    xml.text("Title", &project.name);
    xml.finish()
}

pub fn export<W: Write + Seek>(
    project: &Project,
    dir: Option<&Path>,
    palette: &[[u8; 3]],
    out: W,
) -> Result<Vec<String>, String> {
    let mut e = Exporter {
        project,
        palette,
        xml: Xml::new(),
        states: Vec::new(),
        files: BTreeSet::new(),
        notes: BTreeSet::new(),
    };
    e.xml.open("Project", &[("version", s("1.0"))]);
    e.xml.leaf(
        "Application",
        &[
            ("name", s(APP_NAME)),
            ("version", s(env!("CARGO_PKG_VERSION"))),
        ],
    );
    e.xml.open("Transport", &[]);
    real(
        &mut e.xml,
        "Tempo",
        Some(s("tempo")),
        "bpm",
        project.tempo_bpm,
        (20.0, 999.0),
    );
    e.xml.leaf(
        "TimeSignature",
        &[
            ("denominator", s(project.time_signature.denominator)),
            ("id", s("meter")),
            ("numerator", s(project.time_signature.numerator)),
        ],
    );
    e.xml.close();
    e.structure();
    e.arrangement();
    e.scenes();
    if project.master.crossfader != 0.0 {
        e.note("the crossfader position");
    }
    let text = e.xml.finish();
    let failed = |e: &dyn std::fmt::Display| format!("cannot write the file: {e}");
    let mut zip = ZipWriter::new(out);
    let packed = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);
    let mut write = |name: &str, data: &[u8]| -> Result<(), String> {
        zip.start_file(name, packed).map_err(|e| failed(&e))?;
        zip.write_all(data).map_err(|e| failed(&e))
    };
    write(METADATA_XML, metadata(project).as_bytes())?;
    write(PROJECT_XML, text.as_bytes())?;
    for (path, data) in &e.states {
        write(path, data)?;
    }
    let mut notes: Vec<String> = Vec::new();
    if !e.notes.is_empty() {
        let list: Vec<&str> = e.notes.iter().copied().collect();
        notes.push(format!("Not in the file: {}.", list.join(", ")));
    }
    let mut written = BTreeSet::new();
    for id in &e.files {
        let Some(file) = project.audio_file(*id) else {
            continue;
        };
        if !written.insert(&file.path) {
            continue;
        }
        let source = dir.map(|d| d.join(&file.path));
        let Some(mut source) = source.and_then(|p| std::fs::File::open(p).ok()) else {
            notes.push(format!("Missing audio: {}.", file.path));
            continue;
        };
        let size = source.metadata().map_or(0, |m| m.len());
        let stored = SimpleFileOptions::default()
            .compression_method(CompressionMethod::Stored)
            .large_file(size > TWO_GIB);
        zip.start_file(file.path.replace('\\', "/"), stored)
            .map_err(|e| failed(&e))?;
        std::io::copy(&mut source, &mut zip).map_err(|e| failed(&e))?;
    }
    zip.finish().map_err(|e| failed(&e))?;
    Ok(notes)
}
