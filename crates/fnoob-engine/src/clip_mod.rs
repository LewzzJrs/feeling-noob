use crate::plan::PluginMap;
use fnoob_core::clip_envelope::{LOWEST_DB, span};
use fnoob_core::model::{AutomationPoint, Id, MAX_RETURNS, Region, Track, shape};
use fnoob_core::time::Timeline;

type Lane = Vec<(f64, f32, f32)>;

#[derive(Debug, Clone, PartialEq)]
struct ClipEnvelope {
    id: Id,
    start: u64,
    end: u64,
    start_tick: f64,
    length: f64,
    span: f64,
    volume: Lane,
    pan: Lane,
    sends: Vec<Lane>,
    devices: Vec<(usize, u8, Lane)>,
}

#[derive(Debug, Clone, Copy, PartialEq, Default)]
enum Source {
    #[default]
    None,
    Clip(usize),
    Slot(usize),
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Offsets {
    pub gain: f32,
    pub pan: f32,
    pub sends: [f32; MAX_RETURNS],
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct ClipMods {
    timeline: Option<Timeline>,
    clips: Vec<ClipEnvelope>,
    slots: Vec<Option<ClipEnvelope>>,
    at: Vec<(Source, f64)>,
    held: (Source, f64),
}

fn lane(points: &[AutomationPoint]) -> Lane {
    points
        .iter()
        .map(|p| (p.tick as f64, p.value, p.curve))
        .collect()
}

fn lane_at(points: &Lane, tick: f64) -> f32 {
    let next = points.partition_point(|p| p.0 <= tick);
    match (next.checked_sub(1).map(|i| points[i]), points.get(next)) {
        (None, None) => 0.0,
        (None, Some(first)) => first.1,
        (Some(last), None) => last.1,
        (Some(a), Some(b)) => {
            let t = ((tick - a.0) / (b.0 - a.0)) as f32;
            a.1 + (b.1 - a.1) * shape(t, a.2)
        }
    }
}

fn gain(db: f32) -> f32 {
    if db <= LOWEST_DB {
        0.0
    } else {
        10f32.powf(db / 20.0)
    }
}

fn envelope(region: &Region, track: &Track, timeline: Timeline, map: &PluginMap) -> ClipEnvelope {
    let source = &region.envelopes;
    ClipEnvelope {
        id: region.id,
        start: timeline.tick_to_sample(region.start_tick),
        end: timeline.tick_to_sample(region.end_tick()),
        start_tick: region.start_tick as f64,
        length: region.length_tick as f64,
        span: span(region) as f64,
        volume: lane(&source.volume),
        pan: lane(&source.pan),
        sends: source
            .sends
            .iter()
            .take(MAX_RETURNS)
            .map(|l| lane(l))
            .collect(),
        devices: source
            .devices
            .iter()
            .filter(|l| !l.points.is_empty())
            .filter_map(|l| {
                let slot = track.strip.inserts.iter().find(|s| s.id == l.slot)?;
                slot.builtin?;
                Some((
                    *map.get(&slot.id)?,
                    u8::try_from(l.param).ok()?,
                    lane(&l.points),
                ))
            })
            .collect(),
    }
}

pub fn uses_device(track: &Track, slot: Id) -> bool {
    track
        .regions
        .iter()
        .chain(track.session.iter().flatten().map(|c| &c.region))
        .flat_map(|r| &r.envelopes.devices)
        .any(|l| l.slot == slot && !l.points.is_empty())
}

impl ClipMods {
    pub fn build(track: &Track, timeline: Timeline, map: &PluginMap) -> Self {
        let slots = || track.session.iter().flatten().map(|c| &c.region);
        if track
            .regions
            .iter()
            .chain(slots())
            .all(|r| r.envelopes.is_empty())
        {
            return Self::default();
        }
        let mut clips: Vec<ClipEnvelope> = track
            .regions
            .iter()
            .filter(|r| !r.muted)
            .map(|r| envelope(r, track, timeline, map))
            .collect();
        clips.sort_by_key(|c| c.start);
        Self {
            timeline: Some(timeline),
            clips,
            slots: track
                .session
                .iter()
                .map(|c| {
                    c.as_ref()
                        .map(|c| envelope(&c.region, track, timeline, map))
                })
                .collect(),
            at: vec![(Source::None, 0.0); crate::plan::MAX_BLOCK],
            held: (Source::None, 0.0),
        }
    }

    fn source(&self, source: Source) -> Option<&ClipEnvelope> {
        match source {
            Source::None => None,
            Source::Clip(i) => self.clips.get(i),
            Source::Slot(i) => self.slots.get(i)?.as_ref(),
        }
    }

    pub fn carry(&mut self, old: &Self) {
        let Some(envelope) = old.source(old.held.0) else {
            return;
        };
        let id = envelope.id;
        let found = match old.held.0 {
            Source::Slot(_) => self
                .slots
                .iter()
                .position(|s| s.as_ref().is_some_and(|s| s.id == id))
                .map(Source::Slot),
            _ => self.clips.iter().position(|c| c.id == id).map(Source::Clip),
        };
        if let Some(source) = found {
            self.held = (source, old.held.1);
        }
    }

    pub fn rest(&mut self, frame: usize) {
        self.held = (Source::None, 0.0);
        if let Some(at) = self.at.get_mut(frame) {
            *at = self.held;
        }
    }

    pub fn step(&mut self, frame: usize, position: u64, grid: bool, slot: Option<(usize, u64)>) {
        let Some(timeline) = self.timeline else {
            return;
        };
        if let Some((index, elapsed)) = slot {
            self.held = (
                Source::Slot(index),
                timeline.sample_to_tick_f64(elapsed as f64),
            );
        } else if !grid {
            self.held = self.timeline_source(timeline, position);
        }
        if let Some(at) = self.at.get_mut(frame) {
            *at = self.held;
        }
    }

    fn timeline_source(&self, timeline: Timeline, position: u64) -> (Source, f64) {
        let next = self.clips.partition_point(|c| c.start <= position);
        let Some(index) = next.checked_sub(1) else {
            return (Source::None, 0.0);
        };
        let clip = &self.clips[index];
        let ended = position >= clip.end;
        let tick = if ended {
            clip.length
        } else {
            (timeline.sample_to_tick_f64(position as f64) - clip.start_tick).max(0.0)
        };
        let inside = tick.rem_euclid(clip.span);
        let tick = if ended && inside == 0.0 {
            clip.span
        } else {
            inside
        };
        (Source::Clip(index), tick)
    }

    fn current(&self, frame: usize) -> Option<(&ClipEnvelope, f64)> {
        let (source, tick) = *self.at.get(frame)?;
        Some((self.source(source)?, tick))
    }

    pub fn offsets(&self, frame: usize) -> Option<Offsets> {
        let (envelope, tick) = self.current(frame)?;
        if envelope.volume.is_empty() && envelope.pan.is_empty() && envelope.sends.is_empty() {
            return None;
        }
        let mut sends = [1.0; MAX_RETURNS];
        for (target, lane) in sends.iter_mut().zip(&envelope.sends) {
            if !lane.is_empty() {
                *target = gain(lane_at(lane, tick));
            }
        }
        Some(Offsets {
            gain: if envelope.volume.is_empty() {
                1.0
            } else {
                gain(lane_at(&envelope.volume, tick))
            },
            pan: lane_at(&envelope.pan, tick),
            sends,
        })
    }

    pub fn device(&self, frame: usize, slot: usize) -> impl Iterator<Item = (u8, f32)> {
        self.current(frame)
            .into_iter()
            .flat_map(move |(envelope, tick)| {
                envelope
                    .devices
                    .iter()
                    .filter(move |d| d.0 == slot)
                    .map(move |d| (d.1, lane_at(&d.2, tick)))
            })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::audio_data::{AudioData, AudioPool};
    use crate::{Command, EngineHandle, Processor, RenderPlan, create};
    use fnoob_core::clip_envelope::add_point;
    use fnoob_core::edit::{
        add_audio_file, add_audio_region, add_track, region_mut, set_region_loop,
    };
    use fnoob_core::model::{AutomationParam, PluginSlot, Project, TrackKind};
    use std::sync::Arc;

    const VOLUME: AutomationParam = AutomationParam::Volume;

    fn project() -> (Project, AudioPool, Id, Id) {
        let mut p = Project::new("t", 48_000);
        p.metronome.enabled = false;
        let track = add_track(&mut p, TrackKind::Audio);
        let file = add_audio_file(&mut p, "a.wav".into(), 1, 48_000);
        let region = add_audio_region(&mut p, track, 0, file, 0).unwrap();
        let mut pool = AudioPool::new();
        pool.insert(
            file,
            Arc::new(AudioData::from_samples(1, vec![0.5; 48_000])),
        );
        (p, pool, track, region)
    }

    fn engine(p: &Project, pool: &AudioPool, map: &PluginMap) -> (Processor, EngineHandle) {
        create(48_000, 2, Box::new(RenderPlan::build(p, 48_000, pool, map)))
    }

    fn left(processor: &mut Processor, frames: usize) -> Vec<f32> {
        let mut all = Vec::new();
        while all.len() < frames {
            let mut out = vec![0.0; 480 * 2];
            processor.process(&mut out);
            all.extend(out.iter().step_by(2));
        }
        all
    }

    fn close(a: f32, b: f32) -> bool {
        (a - b).abs() < 0.01
    }

    #[test]
    fn a_volume_envelope_shapes_only_its_clip() {
        let (mut p, pool, track, region) = project();
        let file = p.audio_files[0].id;
        add_audio_region(&mut p, track, 3840, file, 0).unwrap();
        let r = region_mut(&mut p, region).unwrap();
        add_point(r, VOLUME, 0, -6.0);
        add_point(r, VOLUME, 960, -6.0);
        add_point(r, VOLUME, 1000, -60.0);
        let (mut processor, mut handle) = engine(&p, &pool, &PluginMap::new());
        handle.send(Command::Play).unwrap();
        let out = left(&mut processor, 110_000);
        let full = out[100_000];
        assert!(full > 0.1);
        assert!(close(out[1000] / full, 0.501), "{}", out[1000] / full);
        assert_eq!(out[30_000], 0.0);
    }

    #[test]
    fn looped_clips_repeat_their_envelope() {
        let (mut p, pool, _, region) = project();
        let r = region_mut(&mut p, region).unwrap();
        add_point(r, VOLUME, 0, 0.0);
        add_point(r, VOLUME, 200, 0.0);
        add_point(r, VOLUME, 201, -60.0);
        assert!(set_region_loop(&mut p, region, Some(480)));
        let (mut processor, mut handle) = engine(&p, &pool, &PluginMap::new());
        handle.send(Command::Play).unwrap();
        let out = left(&mut processor, 40_000);
        for pass in 0..3 {
            let start = pass * 12_000;
            assert!(out[start + 2_000] > 0.1, "pass {pass}");
            assert_eq!(out[start + 8_000], 0.0, "pass {pass}");
        }
    }

    #[test]
    fn grid_clips_use_their_envelope_and_hold_it_after_stopping() {
        let (mut p, pool, track, region) = project();
        let file = p.audio_files[0].id;
        let clip = fnoob_core::session::add_audio_clip(&mut p, track, 0, file).unwrap();
        assert!(region_mut(&mut p, region).is_some());
        let r = region_mut(&mut p, clip).unwrap();
        add_point(r, VOLUME, 0, -60.0);
        add_point(r, VOLUME, 959, -60.0);
        add_point(r, VOLUME, 960, 0.0);
        p.launch_quantize = fnoob_core::session::LaunchQuantize::None;
        let (mut processor, mut handle) = engine(&p, &pool, &PluginMap::new());
        handle.send(Command::LaunchClip { track, slot: 0 }).unwrap();
        handle.send(Command::Play).unwrap();
        let out = left(&mut processor, 60_000);
        assert_eq!(out[20_000], 0.0);
        assert!(out[30_000] > 0.1);
        assert_eq!(out[55_000], 0.0);
        handle.send(Command::StopClips(Some(track))).unwrap();
        left(&mut processor, 480);
        let next = Box::new(RenderPlan::build(&p, 48_000, &pool, &PluginMap::new()));
        handle.send(Command::SetPlan(next)).unwrap();
        left(&mut processor, 480);
        let mods = &processor.plan().audio_tracks[0].mods;
        assert_eq!(mods.offsets(0).unwrap().gain, 0.0);
        handle.send(Command::Stop).unwrap();
        left(&mut processor, 480);
        assert!(processor.plan().audio_tracks[0].mods.offsets(0).is_none());
    }

    #[test]
    fn pan_and_sends_are_added_to_the_track() {
        let (mut p, pool, track, region) = project();
        fnoob_core::edit::add_return(&mut p, "One", None);
        p.track_mut(track).unwrap().strip.send_mut(0).level_db = 0.0;
        let r = region_mut(&mut p, region).unwrap();
        add_point(r, AutomationParam::Pan, 0, 1.0);
        add_point(r, AutomationParam::Send(0), 0, -60.0);
        let (mut processor, mut handle) = engine(&p, &pool, &PluginMap::new());
        handle.send(Command::Play).unwrap();
        let mut out = vec![0.0; 960];
        processor.process(&mut out);
        assert!(out[200].abs() < 1e-4, "{}", out[200]);
        assert!(close(out[201], 0.5), "{}", out[201]);
    }

    #[test]
    fn a_device_envelope_moves_the_effect_and_returns() {
        use fnoob_core::effects::BuiltinEffect;
        let (mut p, pool, track, region) = project();
        let effect = BuiltinEffect::all()
            .into_iter()
            .find(|e| e.label() == "Utility")
            .unwrap();
        let slot = p.alloc_id();
        p.track_mut(track)
            .unwrap()
            .strip
            .inserts
            .push(PluginSlot::builtin(slot, effect));
        let gain = effect
            .params()
            .iter()
            .position(|i| i.name.contains("Gain"))
            .unwrap() as u32;
        let param = AutomationParam::Device(slot, gain);
        let r = region_mut(&mut p, region).unwrap();
        add_point(r, param, 0, -1.0);
        add_point(r, param, 960, -1.0);
        add_point(r, param, 961, 0.0);
        let map = PluginMap::from([(slot, 0)]);
        let (mut processor, mut handle) = engine(&p, &pool, &map);
        handle
            .send(Command::InstallBuiltin {
                slot: 0,
                effect: Box::new(crate::effects::BuiltinProcessor::new(effect, 48_000)),
            })
            .unwrap();
        handle.send(Command::Play).unwrap();
        let out = left(&mut processor, 47_000);
        assert!(out[40_000] > 0.1);
        assert!(out[20_000] < out[40_000] * 0.2, "{}", out[20_000]);
        handle.send(Command::Stop).unwrap();
        handle.send(Command::Locate(30_000)).unwrap();
        let mut quiet = effect;
        quiet.set_normal(gain as u8, 0.0);
        handle
            .send(Command::SetBuiltinParams {
                slot: 0,
                params: quiet,
            })
            .unwrap();
        handle.send(Command::Play).unwrap();
        let moved = left(&mut processor, 12_000);
        assert!(moved[10_000] < out[40_000] * 0.2, "{}", moved[10_000]);
    }
}
