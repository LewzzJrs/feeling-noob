use crate::model::{FULL_CHANCE, Note};
use crate::scale::Scale;

pub const MAX_STEPS: u8 = 64;
pub const SHAPE_POINTS: usize = 16;

pub type ShapePoints = [f32; SHAPE_POINTS];

pub(crate) fn random(seed: u64, index: usize, salt: u64) -> f32 {
    let mut x = seed.wrapping_add(salt.wrapping_mul(0xD6E8_FEB8_6659_FD93))
        ^ (index as u64 + 1).wrapping_mul(0x9E37_79B9_7F4A_7C15);
    for factor in [0xff51_afd7_ed55_8ccd_u64, 0xc4ce_b9fe_1a85_ec53] {
        x ^= x >> 33;
        x = x.wrapping_mul(factor);
    }
    x ^= x >> 33;
    (x >> 40) as f32 / (1u64 << 24) as f32
}

fn happens(percent: u8, seed: u64, index: usize, salt: u64) -> bool {
    random(seed, index, salt) * 100.0 < f32::from(percent)
}

fn gcd(a: usize, b: usize) -> usize {
    if b == 0 { a } else { gcd(b, a % b) }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Rhythm {
    pub steps: u8,
    pub hits: u8,
    pub variation: u8,
    pub split: u8,
    pub accent_every: u8,
    pub accent: u8,
    pub velocity: u8,
    pub pitch: u8,
    pub step_ticks: u64,
    pub seed: u64,
}

pub fn rhythm_pattern(steps: u8, hits: u8, variation: u8, seed: u64) -> Vec<bool> {
    let steps = usize::from(steps.clamp(1, MAX_STEPS));
    let mix = f32::from(variation.min(100)) / 100.0;
    let mut order: Vec<(usize, f32)> = (0..steps)
        .map(|i| {
            let strong = ((gcd(i, steps) + 1) as f32).ln() / ((steps + 1) as f32).ln();
            (i, strong * (1.0 - mix) + random(seed, i, 1) * mix)
        })
        .collect();
    order.sort_by(|a, b| b.1.total_cmp(&a.1).then(a.0.cmp(&b.0)));
    let mut pattern = vec![false; steps];
    for (i, _) in order.into_iter().take(usize::from(hits)) {
        pattern[i] = true;
    }
    pattern
}

pub fn rhythm(notes: &mut Vec<Note>, length: u64, settings: Rhythm) {
    let pitch = settings.pitch.min(127);
    let pattern = rhythm_pattern(
        settings.steps,
        settings.hits,
        settings.variation,
        settings.seed,
    );
    let step = settings.step_ticks.max(1);
    notes.retain(|n| n.pitch != pitch || n.start_tick >= length);
    for (index, start) in (0..length).step_by(step as usize).enumerate() {
        let place = index % pattern.len();
        if !pattern[place] {
            continue;
        }
        let accented =
            settings.accent_every > 0 && place.is_multiple_of(usize::from(settings.accent_every));
        let velocity = if accented {
            settings.accent
        } else {
            settings.velocity
        };
        let parts = if step >= 2 && happens(settings.split, settings.seed, index, 2) {
            2
        } else {
            1
        };
        let part = step / parts;
        for n in 0..parts {
            let at = start + n * part;
            if at < length {
                notes.push(Note {
                    pitch,
                    velocity: velocity.clamp(1, 127),
                    start_tick: at,
                    length_tick: part.min(length - at),
                    chance: FULL_CHANCE,
                });
            }
        }
    }
    notes.sort_by_key(|n| (n.start_tick, n.pitch));
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ShapePreset {
    Rise,
    Fall,
    Arch,
    Valley,
    Wave,
}

impl ShapePreset {
    pub const ALL: [Self; 5] = [Self::Rise, Self::Fall, Self::Arch, Self::Valley, Self::Wave];

    pub fn label(self) -> &'static str {
        match self {
            Self::Rise => "Rise",
            Self::Fall => "Fall",
            Self::Arch => "Arch",
            Self::Valley => "Valley",
            Self::Wave => "Wave",
        }
    }

    pub fn points(self) -> ShapePoints {
        use std::f32::consts::{PI, TAU};
        std::array::from_fn(|i| {
            let x = i as f32 / (SHAPE_POINTS - 1) as f32;
            match self {
                Self::Rise => x,
                Self::Fall => 1.0 - x,
                Self::Arch => (x * PI).sin(),
                Self::Valley => 1.0 - (x * PI).sin(),
                Self::Wave => 0.5 + 0.5 * (x * TAU).sin(),
            }
        })
    }
}

pub fn shape_at(points: &ShapePoints, x: f32) -> f32 {
    let place = x.clamp(0.0, 1.0) * (SHAPE_POINTS - 1) as f32;
    let index = (place as usize).min(SHAPE_POINTS - 2);
    let into = place - index as f32;
    (points[index] * (1.0 - into) + points[index + 1] * into).clamp(0.0, 1.0)
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Shape {
    pub points: ShapePoints,
    pub low: u8,
    pub high: u8,
    pub scale: Option<Scale>,
    pub density: u8,
    pub tie: u8,
    pub jitter: u8,
    pub velocity: u8,
    pub step_ticks: u64,
    pub seed: u64,
}

pub fn shape(notes: &mut Vec<Note>, length: u64, settings: Shape) {
    let step = settings.step_ticks.max(1);
    let low = settings.low.min(settings.high).min(127);
    let high = settings.low.max(settings.high).min(127);
    let mut rows: Vec<u8> = (low..=high)
        .filter(|p| settings.scale.is_none_or(|s| s.contains(*p)))
        .collect();
    if rows.is_empty() {
        rows.push(settings.scale.map_or(low, |s| s.nearest(low)));
    }
    let count = length.div_ceil(step);
    let span = count.saturating_sub(1).max(1) as f32;
    let jitter = f32::from(settings.jitter.min(100)) / 100.0;
    let mut made: Vec<Note> = Vec::new();
    for (index, start) in (0..length).step_by(step as usize).enumerate() {
        let long = step.min(length - start);
        if let Some(last) = made.last_mut()
            && last.start_tick + last.length_tick == start
            && happens(settings.tie, settings.seed, index, 3)
        {
            last.length_tick += long;
            continue;
        }
        if !happens(settings.density, settings.seed, index, 4) {
            continue;
        }
        let nudge = (random(settings.seed, index, 5) * 2.0 - 1.0) * jitter;
        let height = (shape_at(&settings.points, index as f32 / span) + nudge).clamp(0.0, 1.0);
        let row = (height * (rows.len() - 1) as f32).round() as usize;
        made.push(Note {
            pitch: rows[row],
            velocity: settings.velocity.clamp(1, 127),
            start_tick: start,
            length_tick: long,
            chance: FULL_CHANCE,
        });
    }
    notes.retain(|n| n.start_tick >= length);
    notes.extend(made);
    notes.sort_by_key(|n| (n.start_tick, n.pitch));
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scale::ScaleKind;

    fn note(pitch: u8, start_tick: u64) -> Note {
        Note {
            pitch,
            velocity: 90,
            start_tick,
            length_tick: 100,
            chance: FULL_CHANCE,
        }
    }

    fn beat() -> Rhythm {
        Rhythm {
            steps: 16,
            hits: 4,
            variation: 0,
            split: 0,
            accent_every: 8,
            accent: 120,
            velocity: 80,
            pitch: 36,
            step_ticks: 240,
            seed: 1,
        }
    }

    fn line() -> Shape {
        Shape {
            points: ShapePreset::Rise.points(),
            low: 60,
            high: 72,
            scale: Some(Scale::default()),
            density: 100,
            tie: 0,
            jitter: 0,
            velocity: 100,
            step_ticks: 240,
            seed: 1,
        }
    }

    #[test]
    fn hits_land_on_the_strong_steps_first() {
        let on = |hits| {
            rhythm_pattern(16, hits, 0, 9)
                .iter()
                .enumerate()
                .filter_map(|(i, on)| on.then_some(i))
                .collect::<Vec<_>>()
        };
        assert_eq!(on(0), Vec::<usize>::new());
        assert_eq!(on(1), [0]);
        assert_eq!(on(4), [0, 4, 8, 12]);
        assert_eq!(on(8), [0, 2, 4, 6, 8, 10, 12, 14]);
        assert_eq!(on(40).len(), 16);
    }

    #[test]
    fn variation_moves_hits_but_keeps_their_number() {
        let plain = rhythm_pattern(16, 5, 0, 1);
        let patterns: Vec<_> = (0..8).map(|s| rhythm_pattern(16, 5, 100, s)).collect();
        assert!(
            patterns
                .iter()
                .all(|p| p.iter().filter(|h| **h).count() == 5)
        );
        assert!(patterns.iter().any(|p| *p != plain));
        assert!(patterns.windows(2).any(|p| p[0] != p[1]));
        assert_eq!(rhythm_pattern(16, 5, 100, 3), patterns[3]);
    }

    #[test]
    fn rhythm_replaces_only_its_own_pitch() {
        let mut notes = vec![note(36, 10), note(38, 960)];
        rhythm(&mut notes, 7680, beat());
        rhythm(&mut notes, 7680, beat());
        assert_eq!(notes.iter().filter(|n| n.pitch == 38).count(), 1);
        let kicks: Vec<(u64, u8)> = notes
            .iter()
            .filter(|n| n.pitch == 36)
            .map(|n| (n.start_tick, n.velocity))
            .collect();
        assert_eq!(kicks.len(), 8);
        assert_eq!(kicks[..3], [(0, 120), (960, 80), (1920, 120)]);
    }

    #[test]
    fn split_hits_become_two_short_notes_inside_the_clip() {
        let mut notes = Vec::new();
        rhythm(
            &mut notes,
            1000,
            Rhythm {
                split: 100,
                ..beat()
            },
        );
        let made: Vec<(u64, u64)> = notes
            .iter()
            .map(|n| (n.start_tick, n.length_tick))
            .collect();
        assert_eq!(made, [(0, 120), (120, 120), (960, 40)]);
    }

    #[test]
    fn shape_follows_the_curve_in_the_key() {
        let mut notes = vec![note(20, 0)];
        shape(&mut notes, 1920, line());
        let pitches: Vec<u8> = notes.iter().map(|n| n.pitch).collect();
        assert_eq!(pitches, [60, 62, 64, 65, 67, 69, 71, 72]);
        let fall = Shape {
            points: ShapePreset::Fall.points(),
            ..line()
        };
        shape(&mut notes, 1920, fall);
        assert!(notes.windows(2).all(|n| n[0].pitch > n[1].pitch));
    }

    #[test]
    fn tied_and_thinned_shapes_stay_in_range() {
        let mut notes = Vec::new();
        shape(&mut notes, 1920, Shape { tie: 100, ..line() });
        assert_eq!((notes.len(), notes[0].length_tick), (1, 1920));
        shape(
            &mut notes,
            1920,
            Shape {
                density: 0,
                ..line()
            },
        );
        assert!(notes.is_empty());
        for seed in 0..20 {
            let wild = Shape {
                density: 60,
                tie: 30,
                jitter: 100,
                seed,
                ..line()
            };
            shape(&mut notes, 5000, wild);
            assert!(
                notes.iter().all(|n| {
                    (60..=72).contains(&n.pitch) && n.start_tick + n.length_tick <= 5000
                })
            );
            assert!(
                notes
                    .windows(2)
                    .all(|n| n[0].start_tick + n[0].length_tick <= n[1].start_tick)
            );
        }
    }

    #[test]
    fn a_range_without_key_notes_uses_the_nearest_one() {
        let mut notes = Vec::new();
        let narrow = Shape {
            low: 61,
            high: 61,
            scale: Some(Scale {
                enabled: true,
                root: 0,
                kind: ScaleKind::Major,
            }),
            ..line()
        };
        shape(&mut notes, 480, narrow);
        assert!(notes.iter().all(|n| n.pitch == 60));
        assert_eq!(notes.len(), 2);
    }
}
