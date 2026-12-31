use fnoob_core::effects::BuiltinEffect;

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Conv {
    Same,
    Ratio,
    Millis,
}

impl Conv {
    pub fn out(self, value: f32) -> f64 {
        let v = f64::from(value);
        match self {
            Self::Same => v,
            Self::Ratio => (1.0 - 1.0 / v.max(1.0)) * 100.0,
            Self::Millis => v / 1000.0,
        }
    }

    pub fn back(self, value: f64) -> f32 {
        (match self {
            Self::Same => value,
            Self::Ratio => 1.0 / (1.0 - (value / 100.0).clamp(0.0, 0.99)),
            Self::Millis => value * 1000.0,
        }) as f32
    }
}

pub struct Field {
    pub band: Option<&'static str>,
    pub tag: &'static str,
    pub unit: &'static str,
    pub value: f32,
    pub param: Option<u8>,
    pub conv: Conv,
}

fn field(
    tag: &'static str,
    unit: &'static str,
    value: f32,
    param: Option<u8>,
    conv: Conv,
) -> Field {
    Field {
        band: None,
        tag,
        unit,
        value,
        param,
        conv,
    }
}

pub fn tag(effect: &BuiltinEffect) -> &'static str {
    match effect {
        BuiltinEffect::Eq(_) => "Equalizer",
        BuiltinEffect::Compressor(_) => "Compressor",
        BuiltinEffect::Limiter(_) => "Limiter",
        BuiltinEffect::Gate(_) => "NoiseGate",
        _ => "BuiltinDevice",
    }
}

pub fn fields(effect: &BuiltinEffect) -> Vec<Field> {
    use Conv::{Millis, Ratio, Same};
    match effect {
        BuiltinEffect::Eq(p) => {
            let mut all = Vec::new();
            let mut band = |kind, parts: Vec<Field>| {
                all.extend(parts.into_iter().map(|f| Field {
                    band: Some(kind),
                    ..f
                }));
            };
            if p.low_cut_hz > 0.0 {
                band(
                    "highPass",
                    vec![field("Freq", "hertz", p.low_cut_hz, None, Same)],
                );
            }
            band(
                "lowShelf",
                vec![
                    field("Freq", "hertz", p.low_hz, None, Same),
                    field("Gain", "decibel", p.low_gain_db, Some(0), Same),
                ],
            );
            band(
                "bell",
                vec![
                    field("Freq", "hertz", p.mid_hz, Some(2), Same),
                    field("Gain", "decibel", p.mid_gain_db, Some(1), Same),
                    field("Q", "linear", p.mid_q, None, Same),
                ],
            );
            band(
                "highShelf",
                vec![
                    field("Freq", "hertz", p.high_hz, None, Same),
                    field("Gain", "decibel", p.high_gain_db, Some(3), Same),
                ],
            );
            all
        }
        BuiltinEffect::Compressor(p) => vec![
            field("Attack", "seconds", p.attack_ms, None, Millis),
            field("OutputGain", "decibel", p.makeup_db, Some(2), Same),
            field("Ratio", "percent", p.ratio, Some(1), Ratio),
            field("Release", "seconds", p.release_ms, None, Millis),
            field("Threshold", "decibel", p.threshold_db, Some(0), Same),
        ],
        BuiltinEffect::Gate(p) => vec![
            field("Attack", "seconds", p.attack_ms, None, Millis),
            field("Range", "decibel", p.floor_db, Some(1), Same),
            field("Release", "seconds", p.release_ms, None, Millis),
            field("Threshold", "decibel", p.threshold_db, Some(0), Same),
        ],
        BuiltinEffect::Limiter(p) => vec![
            field("InputGain", "decibel", p.gain_db, Some(0), Same),
            field("Release", "seconds", p.release_ms, None, Millis),
            field("Threshold", "decibel", p.ceiling_db, Some(1), Same),
        ],
        _ => Vec::new(),
    }
}

pub fn from_tag(tag: &str) -> Option<BuiltinEffect> {
    BuiltinEffect::all()
        .into_iter()
        .find(|e| self::tag(e) == tag && tag != "BuiltinDevice")
}

pub fn set(effect: &mut BuiltinEffect, band: Option<&str>, tag: &str, value: f64) -> bool {
    let v = value as f32;
    match effect {
        BuiltinEffect::Eq(p) => match (band, tag) {
            (Some("highPass"), "Freq") => p.low_cut_hz = v.clamp(0.0, 1000.0),
            (Some("lowShelf"), "Freq") => p.low_hz = v.clamp(20.0, 1000.0),
            (Some("lowShelf"), "Gain") => p.low_gain_db = v.clamp(-24.0, 24.0),
            (Some("bell"), "Freq") => p.mid_hz = v.clamp(100.0, 10_000.0),
            (Some("bell"), "Gain") => p.mid_gain_db = v.clamp(-24.0, 24.0),
            (Some("bell"), "Q") => p.mid_q = v.clamp(0.1, 10.0),
            (Some("highShelf"), "Freq") => p.high_hz = v.clamp(1000.0, 20_000.0),
            (Some("highShelf"), "Gain") => p.high_gain_db = v.clamp(-24.0, 24.0),
            _ => return false,
        },
        BuiltinEffect::Compressor(p) => match tag {
            "Attack" => p.attack_ms = Conv::Millis.back(value).clamp(0.1, 200.0),
            "Release" => p.release_ms = Conv::Millis.back(value).clamp(5.0, 2000.0),
            "Ratio" => p.ratio = Conv::Ratio.back(value).clamp(1.0, 20.0),
            "OutputGain" => p.makeup_db = v.clamp(0.0, 24.0),
            "Threshold" => p.threshold_db = v.clamp(-60.0, 0.0),
            _ => return false,
        },
        BuiltinEffect::Gate(p) => match tag {
            "Attack" => p.attack_ms = Conv::Millis.back(value).clamp(0.1, 100.0),
            "Release" => p.release_ms = Conv::Millis.back(value).clamp(5.0, 2000.0),
            "Range" => p.floor_db = v.clamp(-80.0, 0.0),
            "Threshold" => p.threshold_db = v.clamp(-80.0, 0.0),
            _ => return false,
        },
        BuiltinEffect::Limiter(p) => match tag {
            "InputGain" => p.gain_db = v.clamp(0.0, 24.0),
            "Release" => p.release_ms = Conv::Millis.back(value).clamp(1.0, 1000.0),
            "Threshold" => p.ceiling_db = v.clamp(-24.0, 0.0),
            _ => return false,
        },
        _ => return false,
    }
    true
}
