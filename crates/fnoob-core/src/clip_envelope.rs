use crate::model::{Automation, AutomationParam, AutomationPoint, MAX_FADER_DB, Region, value_at};

pub const LOWEST_DB: f32 = -60.0;

pub fn range(param: AutomationParam) -> (f32, f32) {
    match param {
        AutomationParam::Volume | AutomationParam::Send(_) => (LOWEST_DB, MAX_FADER_DB),
        AutomationParam::Pan | AutomationParam::Device(..) => (-1.0, 1.0),
    }
}

pub fn is_valid(envelopes: &Automation) -> bool {
    envelopes.lanes().all(|(param, lane)| {
        let (low, high) = range(param);
        lane.windows(2).all(|w| w[0].tick < w[1].tick)
            && lane
                .iter()
                .all(|p| (low..=high).contains(&p.value) && (-1.0..=1.0).contains(&p.curve))
    })
}

pub fn span(region: &Region) -> u64 {
    region
        .loop_ticks
        .map_or(region.length_tick, |l| l.min(region.length_tick))
        .max(1)
}

fn put(lane: &mut Vec<AutomationPoint>, point: AutomationPoint) -> usize {
    let index = lane.partition_point(|p| p.tick < point.tick);
    if lane.get(index).is_some_and(|p| p.tick == point.tick) {
        lane[index] = point;
    } else {
        lane.insert(index, point);
    }
    index
}

fn point(tick: u64, value: f32, curve: f32) -> AutomationPoint {
    AutomationPoint { tick, value, curve }
}

pub fn add_point(region: &mut Region, param: AutomationParam, tick: u64, value: f32) -> usize {
    let (low, high) = range(param);
    put(
        region.envelopes.lane_mut(param),
        point(tick, value.clamp(low, high), 0.0),
    )
}

pub fn move_point(
    region: &mut Region,
    param: AutomationParam,
    index: usize,
    tick: u64,
    value: f32,
) -> Option<usize> {
    let (low, high) = range(param);
    let lane = region.envelopes.lane_mut(param);
    if index >= lane.len() {
        return None;
    }
    let old = lane.remove(index);
    Some(put(lane, point(tick, value.clamp(low, high), old.curve)))
}

pub fn set_curve(region: &mut Region, param: AutomationParam, index: usize, curve: f32) -> bool {
    match region.envelopes.lane_mut(param).get_mut(index) {
        Some(point) => {
            point.curve = curve.clamp(-1.0, 1.0);
            true
        }
        None => false,
    }
}

pub fn delete_point(region: &mut Region, param: AutomationParam, index: usize) -> bool {
    let lane = region.envelopes.lane_mut(param);
    if index >= lane.len() {
        return false;
    }
    lane.remove(index);
    true
}

fn cut_lane(lane: &mut Vec<AutomationPoint>, ticks: u64) {
    let next = lane.partition_point(|p| p.tick < ticks);
    if next > 0 && lane.get(next).is_none_or(|p| p.tick > ticks) {
        let value = value_at(lane, ticks, 0.0);
        let curve = lane[next - 1].curve;
        lane[next - 1] = point(ticks, value, curve);
        lane.drain(..next - 1);
    } else {
        lane.drain(..next);
    }
    for p in lane {
        p.tick -= ticks;
    }
}

pub fn cut_start(envelopes: &mut Automation, ticks: u64) {
    for lane in envelopes.lanes_mut() {
        cut_lane(lane, ticks);
    }
}

pub fn extend_start(envelopes: &mut Automation, ticks: u64) {
    for lane in envelopes.lanes_mut() {
        for p in lane {
            p.tick += ticks;
        }
    }
}

pub fn stretch(envelopes: &mut Automation, factor: f64) {
    for lane in envelopes.lanes_mut() {
        for p in lane.iter_mut() {
            p.tick = (p.tick as f64 * factor).round() as u64;
        }
        lane.dedup_by_key(|p| p.tick);
    }
}

struct Piece<'a> {
    at: u64,
    length: u64,
    from: u64,
    envelopes: &'a Automation,
}

fn pieces<'a>(region: &'a Region, start: u64, end: u64) -> Vec<Piece<'a>> {
    let span = span(region);
    (0..region.length_tick.div_ceil(span))
        .filter_map(|pass| {
            let begin = region.start_tick + pass * span;
            let from = begin.max(start);
            let to = (begin + span).min(region.end_tick()).min(end);
            (from < to).then(|| Piece {
                at: from - start,
                length: to - from,
                from: from - begin,
                envelopes: &region.envelopes,
            })
        })
        .collect()
}

fn append(lane: &mut Vec<AutomationPoint>, piece: &Piece, param: AutomationParam) {
    lane.retain(|p| p.tick < piece.at);
    if let Some(last) = lane.last().copied()
        && last.tick + 1 < piece.at
    {
        lane.push(point(piece.at - 1, last.value, 0.0));
    }
    let mut source = piece.envelopes.lane(param).to_vec();
    cut_lane(&mut source, piece.from);
    let end = piece.length - 1;
    if source.first().is_none_or(|p| p.tick > 0) {
        lane.push(point(piece.at, value_at(&source, 0, 0.0), 0.0));
    }
    lane.extend(
        source
            .iter()
            .filter(|p| p.tick < end || p.tick == 0)
            .map(|p| point(piece.at + p.tick, p.value, p.curve)),
    );
    if end > 0 {
        lane.push(point(piece.at + end, value_at(&source, end, 0.0), 0.0));
    }
}

pub fn joined(regions: &[&Region], start: u64, end: u64) -> Automation {
    let mut sorted: Vec<&Region> = regions.iter().copied().filter(|r| !r.muted).collect();
    sorted.sort_by_key(|r| r.start_tick);
    let mut params: Vec<AutomationParam> = Vec::new();
    for (param, lane) in sorted.iter().flat_map(|r| r.envelopes.lanes()) {
        if !lane.is_empty() && !params.contains(&param) {
            params.push(param);
        }
    }
    let mut result = Automation::default();
    for param in params {
        let lane = result.lane_mut(param);
        for piece in sorted.iter().flat_map(|r| pieces(r, start, end)) {
            append(lane, &piece, param);
        }
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::edit::{
        add_audio_file, add_audio_region, add_midi_region, add_return, add_track, delete_return,
        duplicate_loop, duplicate_track, region_mut, set_region_loop, set_warp, split_regions_at,
        trim_region_start,
    };
    use crate::model::{Id, Project, TrackKind, Warp, WarpMode};

    const VOLUME: AutomationParam = AutomationParam::Volume;

    fn project() -> (Project, Id, Id) {
        let mut p = Project::new("t", 48_000);
        let track = add_track(&mut p, TrackKind::Instrument);
        let region = add_midi_region(&mut p, track, 960, 1920).unwrap();
        let r = region_mut(&mut p, region).unwrap();
        add_point(r, VOLUME, 0, 0.0);
        add_point(r, VOLUME, 1920, -40.0);
        (p, track, region)
    }

    fn lane(p: &Project, region: Id) -> Vec<(u64, f32)> {
        p.find_region(region)
            .unwrap()
            .1
            .envelopes
            .volume
            .iter()
            .map(|p| (p.tick, p.value))
            .collect()
    }

    #[test]
    fn points_stay_sorted_and_in_range() {
        let (mut p, _, region) = project();
        let r = region_mut(&mut p, region).unwrap();
        assert_eq!(add_point(r, VOLUME, 960, 90.0), 1);
        assert!(set_curve(r, VOLUME, 1, 0.6));
        assert_eq!(move_point(r, VOLUME, 1, 3000, -90.0), Some(2));
        let last = r.envelopes.volume[2];
        assert_eq!((last.tick, last.value, last.curve), (3000, -60.0, 0.6));
        assert!(is_valid(&r.envelopes));
        assert!(delete_point(r, VOLUME, 2));
        assert!(!delete_point(r, VOLUME, 2));
        r.envelopes.volume[0].value = 50.0;
        assert!(!is_valid(&r.envelopes));
        assert!(crate::io::validate(&p).is_err());
    }

    #[test]
    fn splitting_keeps_the_line() {
        let (mut p, _, region) = project();
        let right = split_regions_at(&mut p, &[region], 960 + 480)[0];
        assert_eq!(lane(&p, right), [(0, -10.0), (1440, -40.0)]);
        let left = &p.find_region(region).unwrap().1.envelopes.volume;
        assert_eq!(value_at(left, 480, 0.0), -10.0);
    }

    #[test]
    fn trimming_the_start_moves_the_points() {
        let (mut p, _, region) = project();
        assert!(trim_region_start(&mut p, region, 1440));
        assert_eq!(lane(&p, region), [(0, -10.0), (1440, -40.0)]);
        assert!(trim_region_start(&mut p, region, 1200));
        assert_eq!(lane(&p, region), [(240, -10.0), (1680, -40.0)]);
    }

    #[test]
    fn joining_repeats_loops_and_holds_gaps() {
        let (mut p, track, region) = project();
        assert!(set_region_loop(&mut p, region, Some(960)));
        let other = add_midi_region(&mut p, track, 3840, 480).unwrap();
        let regions: Vec<&Region> = p.track(track).unwrap().regions.iter().collect();
        let all = joined(&regions, 960, 4320);
        let at = |tick| value_at(&all.volume, tick, 9.0);
        assert!(at(0).abs() < 0.1 && (at(480) + 10.0).abs() < 0.1);
        assert!((at(959) + 20.0).abs() < 0.1 && at(960).abs() < 0.1);
        assert!((at(2400) + 20.0).abs() < 0.1);
        assert_eq!(at(2880), 0.0);
        assert!(all.volume.windows(2).all(|w| w[0].tick < w[1].tick));
        assert!(joined(&regions[1..], 0, 9000).is_empty());
        assert!(p.find_region(other).is_some());
    }

    #[test]
    fn duplicating_a_loop_repeats_the_envelope() {
        let (mut p, _, region) = project();
        assert!(duplicate_loop(&mut p, region));
        let volume = &p.find_region(region).unwrap().1.envelopes.volume;
        assert!((value_at(volume, 1919, 0.0) + 40.0).abs() < 0.1);
        assert_eq!(value_at(volume, 1920, 9.0), 0.0);
        assert!((value_at(volume, 2880, 0.0) + 20.0).abs() < 0.1);
    }

    #[test]
    fn warping_stretches_the_envelope() {
        let mut p = Project::new("t", 48_000);
        let track = add_track(&mut p, TrackKind::Audio);
        let file = add_audio_file(&mut p, "a.wav".into(), 1, 48_000);
        let region = add_audio_region(&mut p, track, 0, file, 0).unwrap();
        add_point(region_mut(&mut p, region).unwrap(), VOLUME, 960, -6.0);
        let warp = |bpm| {
            Some(Warp {
                bpm,
                mode: WarpMode::Stretch,
            })
        };
        assert!(set_warp(&mut p, region, warp(60.0)));
        assert_eq!(lane(&p, region), [(480, -6.0)]);
    }

    #[test]
    fn device_and_send_lanes_follow_copies_and_deleted_returns() {
        use crate::effects::BuiltinEffect;
        use crate::model::PluginSlot;
        let (mut p, track, region) = project();
        for name in ["a", "b"] {
            add_return(&mut p, name, None);
        }
        let slot = p.alloc_id();
        let t = p.track_mut(track).unwrap();
        t.strip
            .inserts
            .push(PluginSlot::builtin(slot, BuiltinEffect::all()[0]));
        let device = AutomationParam::Device(slot, 0);
        t.automation
            .lane_mut(device)
            .push(super::point(0, 0.5, 0.0));
        let r = region_mut(&mut p, region).unwrap();
        add_point(r, device, 0, 0.25);
        add_point(r, AutomationParam::Send(1), 0, -6.0);
        let copy = duplicate_track(&mut p, track).unwrap();
        let copied = p.track(copy).unwrap();
        let new = AutomationParam::Device(copied.strip.inserts[0].id, 0);
        assert_ne!(new, device);
        assert_eq!(copied.automation.lane(new).len(), 1);
        assert_eq!(copied.regions[0].envelopes.lane(new).len(), 1);
        assert!(delete_return(&mut p, 0));
        let envelopes = &p.track(copy).unwrap().regions[0].envelopes;
        assert_eq!(envelopes.lane(AutomationParam::Send(0)).len(), 1);
        assert!(envelopes.lane(AutomationParam::Send(1)).is_empty());
    }
}
