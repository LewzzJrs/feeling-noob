use crate::plan::{Inserts, MAX_BLOCK, Node, RenderPlan, StripPlan};
use std::collections::HashMap;

pub const MAX_LATENCY: u32 = 1 << 17;
pub const HISTORY: usize = 1 << 18;

const _: () = assert!(HISTORY.is_power_of_two() && HISTORY > MAX_LATENCY as usize + MAX_BLOCK);

pub type PluginLatencies = HashMap<usize, u32>;

#[derive(Debug, Clone, Default, PartialEq)]
pub struct DelayLine {
    frames: Vec<(f32, f32)>,
    at: usize,
}

impl DelayLine {
    pub fn new(length: u32) -> Self {
        Self {
            frames: vec![(0.0, 0.0); length.min(MAX_LATENCY) as usize],
            at: 0,
        }
    }

    pub fn length(&self) -> usize {
        self.frames.len()
    }

    pub fn step(&mut self, input: (f32, f32)) -> (f32, f32) {
        let Some(slot) = self.frames.get_mut(self.at) else {
            return input;
        };
        let output = std::mem::replace(slot, input);
        self.at += 1;
        if self.at == self.frames.len() {
            self.at = 0;
        }
        output
    }

    pub fn run(&mut self, left: &mut [f32], right: &mut [f32]) {
        if self.frames.is_empty() {
            return;
        }
        for (l, r) in left.iter_mut().zip(right) {
            (*l, *r) = self.step((*l, *r));
        }
    }

    pub fn carry(&mut self, old: &mut Self) {
        let (new_length, old_length) = (self.frames.len(), old.frames.len());
        if new_length == old_length {
            std::mem::swap(self, old);
            return;
        }
        for back in 1..=new_length.min(old_length) {
            self.frames[new_length - back] = old.frames[(old.at + old_length - back) % old_length];
        }
        self.at = 0;
    }
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Compensation {
    pub own: DelayLine,
    pub out: DelayLine,
    pub send: DelayLine,
    pub monitor: DelayLine,
    pub keys: Vec<DelayLine>,
    pub time: u32,
    pub out_time: u32,
    pub send_time: u32,
}

impl Compensation {
    pub fn late_send(&mut self, raw: (f32, f32)) -> Option<(f32, f32)> {
        (self.send_time != self.out_time).then(|| self.send.step(raw))
    }

    pub fn carry(&mut self, old: &mut Self) {
        self.own.carry(&mut old.own);
        self.out.carry(&mut old.out);
        self.send.carry(&mut old.send);
        self.monitor.carry(&mut old.monitor);
        for (new, old) in self.keys.iter_mut().zip(&mut old.keys) {
            new.carry(old);
        }
    }
}

fn chain(inserts: &Inserts, latencies: &PluginLatencies, until: Option<usize>) -> Option<u32> {
    let mut total = 0;
    for (slot, bypass) in inserts.iter().flatten() {
        if until == Some(*slot) {
            return Some(total);
        }
        if !*bypass {
            total += latency(latencies, *slot);
        }
    }
    until.is_none().then_some(total)
}

fn latency(latencies: &PluginLatencies, slot: usize) -> u32 {
    latencies.get(&slot).copied().unwrap_or(0).min(MAX_LATENCY)
}

#[derive(Default)]
struct Times {
    tracks: Vec<u32>,
    audio: Vec<u32>,
    audio_in: Vec<u32>,
    groups_in: Vec<u32>,
    returns_in: u32,
    main: u32,
}

impl Times {
    fn of(&self, node: Node) -> u32 {
        match node {
            Node::Track(i) => self.tracks[i],
            Node::Audio(i) => self.audio[i],
        }
    }

    fn input(
        &self,
        ready: u32,
        keys: &[(usize, Node)],
        inserts: &Inserts,
        latencies: &PluginLatencies,
    ) -> u32 {
        keys.iter()
            .filter_map(|(slot, source)| {
                let before = chain(inserts, latencies, Some(*slot))?;
                Some(self.of(*source).saturating_sub(before))
            })
            .fold(ready, u32::max)
    }

    fn key_lines(
        &self,
        input: u32,
        keys: &[(usize, Node)],
        inserts: &Inserts,
        latencies: &PluginLatencies,
    ) -> Vec<DelayLine> {
        keys.iter()
            .map(|(slot, source)| {
                let before = chain(inserts, latencies, Some(*slot)).unwrap_or(0);
                DelayLine::new((input + before).saturating_sub(self.of(*source)))
            })
            .collect()
    }

    fn leave(&mut self, strip: &StripPlan, sends: bool, time: u32) {
        if let Some(target) = strip.route {
            self.audio_in[target] = self.audio_in[target].max(time);
        } else if let Some(group) = strip.group {
            self.groups_in[group] = self.groups_in[group].max(time);
        } else if strip.to_main {
            self.main = self.main.max(time);
        }
        if sends {
            self.returns_in = self.returns_in.max(time);
        }
    }

    fn arrive(&self, strip: &StripPlan, sends: bool, time: u32, comp: &mut Compensation) {
        let target = if let Some(target) = strip.route {
            self.audio_in[target]
        } else if let Some(group) = strip.group {
            self.groups_in[group]
        } else if strip.to_main {
            self.main
        } else {
            time
        };
        comp.time = time;
        comp.out = DelayLine::new(target.saturating_sub(time));
        comp.out_time = target.max(time);
        comp.send_time = if sends {
            self.returns_in.max(time)
        } else {
            comp.out_time
        };
        if comp.send_time != comp.out_time {
            comp.send = DelayLine::new(comp.send_time - time);
        }
    }
}

fn sends(strip: &StripPlan, lanes: &[Vec<(u64, f32, f32)>]) -> bool {
    strip.sends.iter().any(|s| *s > 0.0) || lanes.iter().any(|l| !l.is_empty())
}

impl RenderPlan {
    pub fn compensate(&mut self, latencies: &PluginLatencies) {
        if latencies.values().all(|l| *l == 0) {
            return;
        }
        let mut times = Times {
            tracks: vec![0; self.tracks.len()],
            audio: vec![0; self.audio_tracks.len()],
            audio_in: vec![0; self.audio_tracks.len()],
            groups_in: vec![0; self.groups.len()],
            ..Times::default()
        };
        for node in &self.order {
            match *node {
                Node::Track(i) => {
                    let track = &mut self.tracks[i];
                    let inserts = &track.strip.inserts;
                    let own = track.instrument.map_or(0, |slot| latency(latencies, slot));
                    let input = times.input(own, &track.keys, inserts, latencies);
                    track.comp.own = DelayLine::new(input - own);
                    track.comp.keys = times.key_lines(input, &track.keys, inserts, latencies);
                    times.tracks[i] = input + chain(inserts, latencies, None).unwrap_or(0);
                    let sends = sends(&track.strip, &track.envelopes.sends);
                    times.leave(&track.strip, sends, times.tracks[i]);
                }
                Node::Audio(i) => {
                    let track = &mut self.audio_tracks[i];
                    let inserts = &track.strip.inserts;
                    let heard = track.monitor_from.map_or(0, |source| times.of(source));
                    let ready = times.audio_in[i].max(heard);
                    let input = times.input(ready, &track.keys, inserts, latencies);
                    times.audio_in[i] = input;
                    track.comp.own = DelayLine::new(input);
                    if track.monitor_from.is_some() {
                        track.comp.monitor = DelayLine::new(input - heard);
                    }
                    track.comp.keys = times.key_lines(input, &track.keys, inserts, latencies);
                    times.audio[i] = input + chain(inserts, latencies, None).unwrap_or(0);
                    let sends = sends(&track.strip, &track.envelopes.sends);
                    times.leave(&track.strip, sends, times.audio[i]);
                }
            }
        }
        let mut groups = vec![0; self.groups.len()];
        for (i, group) in self.groups.iter_mut().enumerate() {
            let strip = group.mixed_strip(i);
            let input = times.input(times.groups_in[i], &group.keys, &strip.inserts, latencies);
            times.groups_in[i] = input;
            group.comp.keys = times.key_lines(input, &group.keys, &strip.inserts, latencies);
            groups[i] = input + chain(&strip.inserts, latencies, None).unwrap_or(0);
            let sends = sends(&strip, &group.envelopes.sends);
            times.leave(&strip, sends, groups[i]);
        }
        let returns: Vec<u32> = self
            .returns
            .iter()
            .map(|r| times.returns_in + chain(&r.inserts, latencies, None).unwrap_or(0))
            .collect();
        times.main = returns.iter().copied().fold(times.main, u32::max);
        for (track, time) in self.tracks.iter_mut().zip(&times.tracks) {
            let sends = sends(&track.strip, &track.envelopes.sends);
            times.arrive(&track.strip, sends, *time, &mut track.comp);
        }
        for (track, time) in self.audio_tracks.iter_mut().zip(&times.audio) {
            let sends = sends(&track.strip, &track.envelopes.sends);
            times.arrive(&track.strip, sends, *time, &mut track.comp);
        }
        for (i, group) in self.groups.iter_mut().enumerate() {
            let strip = group.mixed_strip(i);
            let sends = sends(&strip, &group.envelopes.sends);
            times.arrive(&strip, sends, groups[i], &mut group.comp);
        }
        self.return_lines = returns
            .iter()
            .map(|time| DelayLine::new(times.main - time))
            .collect();
        self.click_line = DelayLine::new(times.main);
        self.latency = times.main;
    }

    pub fn track_latency(&self, id: fnoob_core::model::Id) -> u32 {
        let tracks = self.tracks.iter().map(|t| (t.id, t.comp.time));
        let audio = self.audio_tracks.iter().map(|t| (t.id, t.comp.time));
        let groups = self.groups.iter().map(|g| (g.id, g.comp.time));
        tracks
            .chain(audio)
            .chain(groups)
            .find(|(other, _)| *other == id)
            .map_or(0, |(_, time)| time)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::audio_data::{AudioData, AudioPool};
    use crate::effects::BuiltinProcessor;
    use crate::plan::PluginMap;
    use crate::processor::{Command, EngineHandle, Processor, audio_channel, create};
    use crate::record::RecordSink;
    use fnoob_core::edit::{add_audio_file, add_audio_region, add_return, add_track, group_tracks};
    use fnoob_core::effects::{BuiltinEffect, DelayParams, DelaySync};
    use fnoob_core::model::{
        AutomationPoint, Id, InputSource, Monitor, Output, PluginSlot, Project, Send, TrackKind,
    };
    use std::sync::Arc;

    const SR: u32 = 48_000;
    const FRAMES: usize = 12_000;

    struct Rig {
        project: Project,
        pool: AudioPool,
        late: Vec<(Id, u32)>,
        others: Vec<(Id, BuiltinEffect)>,
    }

    fn late_effect(frames: u32) -> BuiltinEffect {
        BuiltinEffect::Delay(DelayParams {
            sync: DelaySync::Free,
            time_ms: (frames as f32 + 0.25) * 1000.0 / SR as f32,
            feedback: 0.0,
            mix: 1.0,
            ping_pong: false,
        })
    }

    impl Rig {
        fn new() -> Self {
            let mut project = Project::new("t", SR);
            project.metronome.enabled = false;
            add_return(&mut project, "One", None);
            add_return(&mut project, "Two", None);
            Self {
                project,
                pool: AudioPool::new(),
                late: Vec::new(),
                others: Vec::new(),
            }
        }

        fn track(&mut self, seed: u64) -> Id {
            let mut state = seed;
            let samples = (0..40_000)
                .map(|_| (crate::session::random(&mut state) - 0.5) * 0.1)
                .collect();
            let data = AudioData::from_samples(2, samples);
            let name = format!("audio/{seed}.wav");
            let file = add_audio_file(&mut self.project, name, 2, data.frames);
            self.pool.insert(file, Arc::new(data));
            let track = add_track(&mut self.project, TrackKind::Audio);
            add_audio_region(&mut self.project, track, 0, file, 0).unwrap();
            track
        }

        fn late_slot(&mut self, frames: u32) -> PluginSlot {
            let id = self.project.alloc_id();
            self.late.push((id, frames));
            PluginSlot::builtin(id, late_effect(frames))
        }

        fn delay(&mut self, track: Id, frames: u32) {
            let slot = self.late_slot(frames);
            let track = self.project.track_mut(track).unwrap();
            track.strip.inserts.push(slot);
        }

        fn plan(&self, late: bool, compensate: bool) -> (Box<RenderPlan>, PluginMap) {
            let ids = self.late.iter().map(|l| l.0);
            let map: PluginMap = ids
                .chain(self.others.iter().map(|o| o.0))
                .enumerate()
                .map(|(slot, id)| (id, slot))
                .collect();
            let mut project = self.project.clone();
            let strips = project.tracks.iter_mut().map(|t| &mut t.strip.inserts);
            let returns = project.returns.iter_mut().map(|r| &mut r.inserts);
            for slot in strips.chain(returns).flatten() {
                if self.late.iter().any(|l| l.0 == slot.id) {
                    slot.bypass = !late;
                }
            }
            let mut plan = RenderPlan::build(&project, SR, &self.pool, &map);
            if late && compensate {
                plan.compensate(&self.late.iter().map(|(id, l)| (map[id], *l)).collect());
            }
            (Box::new(plan), map)
        }

        fn engine(&self, late: bool, compensate: bool) -> (Processor, EngineHandle, u32) {
            let (plan, map) = self.plan(late, compensate);
            let latency = plan.latency;
            let (processor, mut handle) = create(SR, 2, plan);
            let late = self.late.iter().map(|(id, l)| (*id, late_effect(*l)));
            for (id, effect) in late.chain(self.others.iter().copied()) {
                let effect = Box::new(BuiltinProcessor::new(effect, SR));
                let slot = map[&id];
                handle
                    .send(Command::InstallBuiltin { slot, effect })
                    .unwrap();
            }
            (processor, handle, latency)
        }

        fn render(&self, late: bool, compensate: bool, block: usize) -> (Vec<f32>, usize) {
            let (mut processor, mut handle, latency) = self.engine(late, compensate);
            handle.send(Command::Play).unwrap();
            let mut out = vec![0.0; (FRAMES + latency as usize) * 2];
            for chunk in out.chunks_mut(block * 2) {
                processor.process(chunk);
            }
            (out, latency as usize)
        }

        fn distance(&self, compensate: bool, block: usize) -> f32 {
            let (wanted, _) = self.render(false, false, 512);
            assert!(wanted.iter().any(|s| s.abs() > 0.01));
            let (got, latency) = self.render(true, compensate, block);
            let worst = wanted
                .iter()
                .zip(&got[latency * 2..])
                .map(|(a, b)| (a - b).abs());
            worst.fold(0.0, f32::max)
        }

        fn assert_aligned(&self, latency: u32) {
            assert_eq!(self.plan(true, true).0.latency, latency);
            assert!(self.distance(false, 512) > 0.01);
            for block in [512, 441, 2048] {
                let distance = self.distance(true, block);
                assert!(distance < 1e-5, "block {block}: {distance}");
            }
        }
    }

    #[test]
    fn a_delay_line_keeps_its_newest_frames_when_resized() {
        let feed = |line: &mut DelayLine, from: u32, to: u32| -> Vec<f32> {
            (from..to).map(|i| line.step((i as f32, 0.0)).0).collect()
        };
        let mut old = DelayLine::new(4);
        assert_eq!(feed(&mut old, 1, 7), [0.0, 0.0, 0.0, 0.0, 1.0, 2.0]);
        let mut short = DelayLine::new(2);
        short.carry(&mut old.clone());
        assert_eq!(feed(&mut short, 7, 10), [5.0, 6.0, 7.0]);
        let mut long = DelayLine::new(5);
        long.carry(&mut old.clone());
        assert_eq!(feed(&mut long, 7, 12), [0.0, 3.0, 4.0, 5.0, 6.0]);
        let mut same = DelayLine::new(4);
        same.carry(&mut old);
        assert_eq!(feed(&mut same, 7, 9), [3.0, 4.0]);
        assert_eq!(DelayLine::new(0).step((1.0, 2.0)), (1.0, 2.0));
    }

    #[test]
    fn tracks_stay_together_when_one_has_a_late_plugin() {
        let mut rig = Rig::new();
        let first = rig.track(1);
        rig.track(2);
        rig.delay(first, 700);
        rig.delay(first, 41);
        rig.project.metronome.enabled = true;
        rig.assert_aligned(741);
    }

    #[test]
    fn groups_returns_and_sends_stay_together() {
        let mut rig = Rig::new();
        let [a, b, c, d] = [1, 2, 3, 4].map(|seed| rig.track(seed));
        let inner = group_tracks(&mut rig.project, &[a, b]).unwrap();
        let outer = group_tracks(&mut rig.project, &[inner, c]).unwrap();
        rig.delay(a, 300);
        rig.delay(inner, 120);
        rig.delay(outer, 55);
        rig.delay(d, 90);
        for (track, pre) in [(a, false), (c, true), (d, false), (inner, false)] {
            let strip = &mut rig.project.track_mut(track).unwrap().strip;
            strip.sends = [-6.0, -9.0]
                .map(|level_db| Send {
                    level_db,
                    pre_fader: pre,
                })
                .to_vec();
        }
        let slot = rig.late_slot(210);
        rig.project.returns[0].inserts = vec![slot];
        rig.assert_aligned(420 + 210);
    }

    #[test]
    fn routed_monitored_and_keyed_tracks_stay_together() {
        let mut rig = Rig::new();
        let [source, bus, listener, keyed] = [1, 2, 3, 4].map(|seed| rig.track(seed));
        rig.delay(source, 333);
        rig.delay(bus, 77);
        rig.project.track_mut(source).unwrap().output = Output::Track(bus);
        let track = rig.project.track_mut(listener).unwrap();
        track.input_from = Some(InputSource::Track(bus));
        track.monitor = Monitor::In;
        track.strip.volume_db = -4.0;
        rig.delay(keyed, 30);
        let id = rig.project.alloc_id();
        let gate = BuiltinEffect::all()[9];
        assert!(matches!(gate, BuiltinEffect::Gate(_)));
        rig.others.push((id, gate));
        let mut slot = PluginSlot::builtin(id, gate);
        slot.sidechain = Some(source);
        let track = rig.project.track_mut(keyed).unwrap();
        track.strip.inserts.push(slot);
        rig.assert_aligned(410);
    }

    #[test]
    fn volume_and_send_automation_follow_the_sound_through_a_loop() {
        let mut rig = Rig::new();
        let track = rig.track(1);
        rig.track(2);
        rig.delay(track, 500);
        let slot = rig.late_slot(64);
        rig.project.returns[0].inserts = vec![slot];
        let ramp = |from: f32, to: f32| {
            [(0, from), (150, to), (300, from)]
                .map(|(tick, value)| AutomationPoint {
                    tick,
                    value,
                    curve: 0.0,
                })
                .to_vec()
        };
        let automation = &mut rig.project.track_mut(track).unwrap().automation;
        automation.volume = ramp(-30.0, 0.0);
        automation.sends.resize(1, Vec::new());
        automation.sends[0] = ramp(0.0, -30.0);
        rig.project.loop_range.enabled = true;
        rig.project.loop_range.start_tick = 0;
        rig.project.loop_range.end_tick = 200;
        rig.assert_aligned(564);
    }

    #[test]
    fn plan_changes_do_not_interrupt_delayed_sound() {
        let mut rig = Rig::new();
        let first = rig.track(1);
        rig.track(2);
        rig.delay(first, 600);
        let (wanted, _) = rig.render(true, true, 512);
        let (mut processor, mut handle, _) = rig.engine(true, true);
        handle.send(Command::Play).unwrap();
        let mut out = vec![0.0; wanted.len()];
        for chunk in out.chunks_mut(1024) {
            handle
                .send(Command::SetPlan(rig.plan(true, true).0))
                .unwrap();
            processor.process(chunk);
            handle.collect_garbage();
        }
        assert_eq!(out, wanted);
    }

    #[test]
    fn a_recorded_track_is_late_by_its_reported_latency() {
        let mut rig = Rig::new();
        let source = rig.track(1);
        let target = add_track(&mut rig.project, TrackKind::Audio);
        let t = rig.project.track_mut(target).unwrap();
        t.record_enabled = true;
        t.monitor = Monitor::Off;
        t.input_from = Some(InputSource::Track(source));
        rig.delay(source, 250);
        let capture = |late: bool| -> Vec<f32> {
            let (mut processor, mut handle, _) = rig.engine(late, true);
            let (samples, mut recorded) = audio_channel(1 << 16);
            let sources = vec![InputSource::Track(source), InputSource::Main];
            let sink = RecordSink {
                samples,
                inputs: 0,
                sources,
            };
            handle.send(Command::SetRecordSink(sink)).unwrap();
            handle.send(Command::Record).unwrap();
            processor.process(&mut vec![0.0; 2 * 4000]);
            std::iter::from_fn(|| recorded.pop().ok()).collect()
        };
        let plan = rig.plan(true, true).0;
        assert_eq!((plan.track_latency(source), plan.latency), (250, 250));
        let (early, late) = (capture(false), capture(true));
        assert!(early.iter().any(|s| s.abs() > 0.01));
        for (a, b) in early.iter().zip(&late[250 * 4..]) {
            assert!((a - b).abs() < 1e-6);
        }
    }

    #[test]
    fn plans_without_late_plugins_are_left_alone() {
        let mut rig = Rig::new();
        rig.track(1);
        let (mut plan, _) = rig.plan(true, false);
        let before = plan.clone();
        plan.compensate(&PluginLatencies::from([(0, 0), (4, 0)]));
        assert_eq!(plan, before);
    }
}
