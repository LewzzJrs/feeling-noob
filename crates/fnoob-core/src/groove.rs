use crate::edit::{region_mut, regions_mut};
use crate::model::{Id, Note, Project, Region, RegionContent, TimeSignature};
use crate::time::{PPQ, grid_ticks, ticks_per_bar};
use serde::{Deserialize, Serialize};

pub const MAX_AMOUNT: u8 = 130;
pub const MAX_GROOVE_BARS: u64 = 4;
const MAX_STEPS: usize = 4096;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Groove {
    pub id: Id,
    pub name: String,
    pub step_ticks: u64,
    pub offsets: Vec<i32>,
    pub accents: Vec<i8>,
    pub quantize: u8,
    pub timing: u8,
    pub random: u8,
    pub velocity: i8,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct GroovePool {
    pub amount: u8,
    pub templates: Vec<Groove>,
}

impl Default for GroovePool {
    fn default() -> Self {
        Self {
            amount: 100,
            templates: Vec::new(),
        }
    }
}

pub type Active<'a> = Option<(&'a Groove, u8)>;

impl GroovePool {
    pub fn get(&self, id: Option<Id>) -> Active<'_> {
        let id = id?;
        let groove = self.templates.iter().find(|g| g.id == id)?;
        Some((groove, self.amount))
    }

    pub fn is_valid(&self) -> bool {
        self.amount <= MAX_AMOUNT && self.templates.iter().all(Groove::is_valid)
    }
}

impl Groove {
    pub fn is_valid(&self) -> bool {
        (1..=PPQ * 16).contains(&self.step_ticks)
            && (1..=MAX_STEPS).contains(&self.offsets.len())
            && self.offsets.len() == self.accents.len()
            && self
                .offsets
                .iter()
                .all(|o| u64::from(o.unsigned_abs()) <= self.step_ticks)
            && self.quantize <= 100
            && self.timing <= 100
            && self.random <= 100
            && (-100..=100).contains(&self.velocity)
    }

    fn moved(&self, amount: u8, position: u64) -> (f64, f64) {
        let amount = f64::from(amount) / 100.0;
        let part = |percent: u8| f64::from(percent) / 100.0 * amount;
        let step = self.step_ticks.max(1);
        let nearest = (position + step / 2) / step;
        let index = (nearest % self.offsets.len().max(1) as u64) as usize;
        let offset = f64::from(self.offsets.get(index).copied().unwrap_or(0));
        let accent = f64::from(self.accents.get(index).copied().unwrap_or(0));
        let to_grid = (nearest * step) as f64 - position as f64;
        let chance = f64::from(crate::midi_generate::random(self.id, position as usize, 7));
        let tick = position as f64
            + to_grid * part(self.quantize).min(1.0)
            + offset * part(self.timing)
            + (chance * 2.0 - 1.0) * step as f64 / 2.0 * part(self.random);
        (tick, accent * f64::from(self.velocity) / 100.0 * amount)
    }
}

pub fn place(groove: Active, origin: u64, room: u64, note: &Note) -> Note {
    let Some((groove, amount)) = groove else {
        return *note;
    };
    let (tick, accent) = groove.moved(amount, origin + note.start_tick);
    let last = room.saturating_sub(1) as f64;
    Note {
        start_tick: (tick - origin as f64).clamp(0.0, last).round() as u64,
        velocity: (f64::from(note.velocity) + accent)
            .round()
            .clamp(1.0, 127.0) as u8,
        ..*note
    }
}

fn bake(region: &mut Region, groove: Active) {
    let (origin, room) = (region.start_tick, crate::clip_envelope::span(region));
    if let Some(notes) = region.notes_mut() {
        for note in notes.iter_mut().filter(|n| n.start_tick < room) {
            *note = place(groove, origin, room, note);
        }
    }
    region.groove = None;
}

pub fn baked(project: &Project, region: &Region) -> Region {
    let mut copy = region.clone();
    bake(&mut copy, project.grooves.get(region.groove));
    copy
}

pub fn commit(project: &mut Project, ids: &[Id]) -> bool {
    let pool = project.grooves.clone();
    let mut changed = false;
    for region in regions_mut(project, ids) {
        let groove = pool.get(region.groove);
        if groove.is_some() && matches!(region.content, RegionContent::Midi { .. }) {
            bake(region, groove);
            changed = true;
        }
    }
    changed
}

pub fn assign(project: &mut Project, ids: &[Id], groove: Option<Id>) {
    for region in regions_mut(project, ids) {
        if matches!(region.content, RegionContent::Midi { .. }) {
            region.groove = groove;
        }
    }
}

pub fn delete(project: &mut Project, id: Id) -> bool {
    let before = project.grooves.templates.len();
    project.grooves.templates.retain(|g| g.id != id);
    let used: Vec<Id> = project
        .tracks
        .iter()
        .flat_map(|t| t.all_regions())
        .filter(|r| r.groove == Some(id))
        .map(|r| r.id)
        .collect();
    for region in used {
        if let Some(region) = region_mut(project, region) {
            region.groove = None;
        }
    }
    project.grooves.templates.len() != before
}

fn add(project: &mut Project, name: &str, step: u64, offsets: Vec<i32>, accents: Vec<i8>) -> Id {
    let id = project.alloc_id();
    project.grooves.templates.push(Groove {
        id,
        name: name.to_owned(),
        step_ticks: step,
        offsets,
        accents,
        quantize: 0,
        timing: 100,
        random: 0,
        velocity: 100,
    });
    id
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Preset {
    SwingEighth(u8),
    SwingSixteenth(u8),
    LateBackbeat,
    Push,
}

impl Preset {
    pub const ALL: [Preset; 9] = [
        Preset::SwingEighth(57),
        Preset::SwingEighth(62),
        Preset::SwingEighth(66),
        Preset::SwingSixteenth(54),
        Preset::SwingSixteenth(58),
        Preset::SwingSixteenth(62),
        Preset::SwingSixteenth(66),
        Preset::LateBackbeat,
        Preset::Push,
    ];

    pub fn label(self) -> String {
        match self {
            Preset::SwingEighth(percent) => format!("Swing 1/8 {percent}%"),
            Preset::SwingSixteenth(percent) => format!("Swing 1/16 {percent}%"),
            Preset::LateBackbeat => "Late Backbeat".to_owned(),
            Preset::Push => "Push Off-beats".to_owned(),
        }
    }
}

pub fn add_preset(project: &mut Project, preset: Preset) -> Id {
    let swing = |step: u64, percent: u8| {
        let late = (step * 2 * u64::from(percent.clamp(50, 75)) / 100).saturating_sub(step);
        (step, vec![0, late as i32], vec![4, -8])
    };
    let (step, offsets, accents) = match preset {
        Preset::SwingEighth(percent) => swing(PPQ / 2, percent),
        Preset::SwingSixteenth(percent) => swing(PPQ / 4, percent),
        Preset::LateBackbeat => (
            PPQ / 4,
            vec![0, 0, 0, 0, 24, 0, 0, 0],
            vec![0, -8, -4, -8, 10, -8, -4, -8],
        ),
        Preset::Push => (PPQ / 4, vec![0, 0, -20, 0], vec![0, -10, 8, -10]),
    };
    add(project, &preset.label(), step, offsets, accents)
}

fn extract_step(project: &Project, ts: TimeSignature) -> u64 {
    let step = grid_ticks(project.snap.grid, ts);
    if (PPQ / 12..=PPQ).contains(&step) && ticks_per_bar(ts).is_multiple_of(step) {
        step
    } else {
        PPQ / 4
    }
}

pub fn note_hits(region: &Region) -> Vec<(u64, u8)> {
    let span = crate::clip_envelope::span(region);
    region
        .notes()
        .iter()
        .filter(|n| n.start_tick < span)
        .map(|n| (region.start_tick + n.start_tick, n.velocity))
        .collect()
}

pub fn extract(project: &mut Project, name: &str, hits: &[(u64, u8)]) -> Option<Id> {
    let first = hits.iter().map(|h| h.0).min()?;
    let last = hits.iter().map(|h| h.0).max()?;
    let ts = project.time_signature;
    let (bar, step) = (ticks_per_bar(ts), extract_step(project, ts));
    let bars = (last / bar - first / bar + 1).min(MAX_GROOVE_BARS);
    let count = (bars * bar / step) as usize;
    let mut found = vec![(0i64, 0i64, 0i64); count];
    let mut total = 0;
    for &(tick, velocity) in hits {
        let nearest = (tick + step / 2) / step;
        let slot = &mut found[(nearest % count as u64) as usize];
        slot.0 += tick as i64 - (nearest * step) as i64;
        slot.1 += i64::from(velocity);
        slot.2 += 1;
        total += i64::from(velocity);
    }
    let mean = total / hits.len() as i64;
    let offsets = found
        .iter()
        .map(|&(offset, _, n)| (offset / n.max(1)) as i32)
        .collect();
    let accents = found
        .iter()
        .map(|&(_, velocity, n)| match n {
            0 => 0,
            n => (velocity / n - mean).clamp(-100, 100) as i8,
        })
        .collect();
    Some(add(project, name, step, offsets, accents))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::edit::{add_midi_region, add_note, add_track};
    use crate::model::TrackKind;

    fn note(start_tick: u64, velocity: u8) -> Note {
        Note {
            pitch: 60,
            velocity,
            start_tick,
            length_tick: 100,
            chance: 100,
        }
    }

    fn project(notes: &[Note]) -> (Project, Id) {
        let mut p = Project::new("t", 48_000);
        let track = add_track(&mut p, TrackKind::Instrument);
        let region = add_midi_region(&mut p, track, 0, 3840).unwrap();
        for n in notes {
            add_note(&mut p, region, *n).unwrap();
        }
        (p, region)
    }

    fn starts(p: &Project, region: Id) -> Vec<(u64, u8)> {
        let notes = p.find_region(region).unwrap().1.notes();
        notes.iter().map(|n| (n.start_tick, n.velocity)).collect()
    }

    #[test]
    fn swing_delays_every_second_step_and_scales_with_the_amount() {
        let (mut p, region) = project(&[note(0, 100), note(240, 100), note(480, 100)]);
        let swing = add_preset(&mut p, Preset::SwingSixteenth(66));
        assign(&mut p, &[region], Some(swing));
        assert_eq!(starts(&p, region)[1], (240, 100));
        let shown = baked(&p, p.find_region(region).unwrap().1);
        assert_eq!(shown.notes()[1].start_tick, 316);
        assert_eq!(shown.notes()[1].velocity, 92);
        p.grooves.amount = 0;
        let flat = baked(&p, p.find_region(region).unwrap().1);
        assert_eq!(flat.notes()[1], note(240, 100));
        p.grooves.amount = 50;
        assert!(commit(&mut p, &[region]));
        assert_eq!(starts(&p, region), [(0, 102), (278, 96), (480, 102)]);
        assert_eq!(p.find_region(region).unwrap().1.groove, None);
        assert!(!commit(&mut p, &[region]));
    }

    #[test]
    fn an_extracted_groove_gives_its_feel_to_straight_notes() {
        let played = [note(10, 110), note(270, 70), note(460, 90), note(760, 90)];
        let (mut p, region) = project(&played);
        let hits = note_hits(p.find_region(region).unwrap().1);
        let groove = extract(&mut p, "Mine", &hits).unwrap();
        let active = p.grooves.get(Some(groove));
        for (step, wanted) in played.iter().enumerate() {
            let straight = note(step as u64 * 240, 90);
            assert_eq!(place(active, 0, 3840, &straight), *wanted);
            assert_eq!(place(active, 3840, 3840, &straight), *wanted);
        }
        assert!(p.grooves.is_valid());
        assert!(extract(&mut p, "Empty", &[]).is_none());
    }

    #[test]
    fn notes_stay_inside_their_clip() {
        let (mut p, _) = project(&[]);
        let id = add_preset(&mut p, Preset::Push);
        let groove = &mut p.grooves.templates[0];
        groove.offsets = vec![-200, 200];
        groove.random = 100;
        let active = p.grooves.get(Some(id));
        for tick in (0..960).step_by(60) {
            assert!(place(active, 0, 960, &note(tick, 1)).start_tick < 960);
        }
        let again = place(active, 0, 960, &note(480, 90));
        assert_eq!(again, place(active, 0, 960, &note(480, 90)));
    }

    #[test]
    fn quantize_pulls_notes_to_the_step_first() {
        let (mut p, _) = project(&[]);
        let id = add_preset(&mut p, Preset::SwingSixteenth(50));
        p.grooves.templates[0].quantize = 100;
        let active = p.grooves.get(Some(id));
        assert_eq!(place(active, 0, 960, &note(270, 90)).start_tick, 240);
    }

    #[test]
    fn deleting_a_groove_frees_its_clips_and_files_are_checked() {
        let (mut p, region) = project(&[note(0, 100)]);
        let id = add_preset(&mut p, Preset::LateBackbeat);
        assign(&mut p, &[region], Some(id));
        assert!(crate::io::validate(&p).is_ok());
        assert!(delete(&mut p, id));
        assert_eq!(p.find_region(region).unwrap().1.groove, None);
        assert!(!delete(&mut p, id));
        add_preset(&mut p, Preset::Push);
        p.grooves.templates[0].accents.pop();
        assert!(crate::io::validate(&p).is_err());
    }

    #[test]
    fn consolidating_keeps_a_shared_groove_and_bakes_mixed_ones() {
        let (mut p, region) = project(&[note(240, 100)]);
        let track = p.find_region(region).unwrap().0.id;
        let other = add_midi_region(&mut p, track, 3840, 3840).unwrap();
        add_note(&mut p, other, note(240, 100)).unwrap();
        let swing = add_preset(&mut p, Preset::SwingSixteenth(66));
        assign(&mut p, &[region, other], Some(swing));
        let mut mixed = p.clone();
        let one = crate::range::consolidate_midi(&mut p, track, 0, 7680).unwrap();
        assert_eq!(p.find_region(one).unwrap().1.groove, Some(swing));
        assert_eq!(starts(&p, one), [(240, 100), (4080, 100)]);
        assign(&mut mixed, &[other], None);
        let one = crate::range::consolidate_midi(&mut mixed, track, 0, 7680).unwrap();
        assert_eq!(mixed.find_region(one).unwrap().1.groove, None);
        assert_eq!(starts(&mixed, one), [(316, 92), (4080, 100)]);
    }
}
