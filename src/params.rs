//! Parameter metadata for the Params view: labels, ranges, steps, formatting.
//! Pure logic — heavily unit-tested so editing behavior is predictable.

use crate::api::GenerationSettings;

/// Editable generation parameters, in display order.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ParamField {
    Temperature,
    TopP,
    TopK,
    MinP,
    RepeatPenalty,
    PresencePenalty,
    FrequencyPenalty,
    MaxTokens,
    Seed,
}

pub const FIELDS: [ParamField; 9] = [
    ParamField::Temperature,
    ParamField::TopP,
    ParamField::TopK,
    ParamField::MinP,
    ParamField::RepeatPenalty,
    ParamField::PresencePenalty,
    ParamField::FrequencyPenalty,
    ParamField::MaxTokens,
    ParamField::Seed,
];

impl ParamField {
    pub fn label(self) -> &'static str {
        match self {
            ParamField::Temperature => "temperature",
            ParamField::TopP => "top_p",
            ParamField::TopK => "top_k",
            ParamField::MinP => "min_p",
            ParamField::RepeatPenalty => "repeat_penalty",
            ParamField::PresencePenalty => "presence_penalty",
            ParamField::FrequencyPenalty => "frequency_penalty",
            ParamField::MaxTokens => "max_tokens (-1 = unlimited)",
            ParamField::Seed => "seed (-1 = random)",
        }
    }

    pub fn help(self) -> &'static str {
        match self {
            ParamField::Temperature => "sampling randomness; lower = more deterministic",
            ParamField::TopP => "nucleus sampling mass; 1.0 disables",
            ParamField::TopK => "keep top-k tokens; 0 disables",
            ParamField::MinP => "dynamic minimum probability; 0 disables",
            ParamField::RepeatPenalty => "penalize repeated tokens; 1.0 disables",
            ParamField::PresencePenalty => "penalize tokens seen at least once",
            ParamField::FrequencyPenalty => "penalize token frequency linearly",
            ParamField::MaxTokens => "cap on generated tokens per response",
            ParamField::Seed => "RNG seed for reproducible output",
        }
    }

    /// (min, max) bounds.
    pub fn range(self) -> (f64, f64) {
        match self {
            ParamField::Temperature => (0.0, 2.0),
            ParamField::TopP => (0.0, 1.0),
            ParamField::TopK => (0.0, 4096.0),
            ParamField::MinP => (0.0, 1.0),
            ParamField::RepeatPenalty => (0.0, 2.0),
            ParamField::PresencePenalty => (-2.0, 2.0),
            ParamField::FrequencyPenalty => (-2.0, 2.0),
            // -1 means "unlimited"/"random"; allow generous positive caps.
            ParamField::MaxTokens => (-1.0, 1_000_000.0),
            ParamField::Seed => (-1.0, i64::MAX as f64),
        }
    }

    /// Arrow-key step size.
    pub fn step(self) -> f64 {
        match self {
            ParamField::Temperature | ParamField::TopP | ParamField::MinP => 0.05,
            ParamField::RepeatPenalty | ParamField::PresencePenalty | ParamField::FrequencyPenalty => 0.1,
            ParamField::TopK => 1.0,
            ParamField::MaxTokens => 64.0,
            ParamField::Seed => 1.0,
        }
    }

    pub fn is_int(self) -> bool {
        matches!(
            self,
            ParamField::TopK | ParamField::MaxTokens | ParamField::Seed
        )
    }

    /// Factory default (used by "reset field" and the dirty-check baseline).
    pub fn default_value(self) -> f64 {
        self.get(&GenerationSettings::default())
    }

    pub fn get(self, s: &GenerationSettings) -> f64 {
        match self {
            ParamField::Temperature => s.temperature,
            ParamField::TopP => s.top_p,
            ParamField::TopK => s.top_k as f64,
            ParamField::MinP => s.min_p,
            ParamField::RepeatPenalty => s.repeat_penalty,
            ParamField::PresencePenalty => s.presence_penalty,
            ParamField::FrequencyPenalty => s.frequency_penalty,
            ParamField::MaxTokens => s.max_tokens as f64,
            ParamField::Seed => s.seed as f64,
        }
    }

    pub fn set(self, s: &mut GenerationSettings, value: f64) {
        let v = self.clamp(value);
        match self {
            ParamField::Temperature => s.temperature = v,
            ParamField::TopP => s.top_p = v,
            ParamField::TopK => s.top_k = v.round() as u32,
            ParamField::MinP => s.min_p = v,
            ParamField::RepeatPenalty => s.repeat_penalty = v,
            ParamField::PresencePenalty => s.presence_penalty = v,
            ParamField::FrequencyPenalty => s.frequency_penalty = v,
            ParamField::MaxTokens => s.max_tokens = v.round() as i64,
            ParamField::Seed => s.seed = v.round() as i64,
        }
    }

    /// Clamp to range; for the "-1 sentinel" fields any negative other than -1
    /// snaps to -1 (they are on/off sentinels).
    pub fn clamp(self, value: f64) -> f64 {
        let (min, max) = self.range();
        let v = if value.is_nan() { min } else { value };
        let v = v.clamp(min, max);
        match self {
            ParamField::MaxTokens | ParamField::Seed => {
                if v < 0.0 {
                    -1.0
                } else {
                    v.round()
                }
            }
            _ => v,
        }
    }

    /// Adjust by `direction * step`, with optional ×10 multiplier (Shift).
    pub fn adjust(self, s: &mut GenerationSettings, direction: f64, big: bool) {
        let delta = self.step() * if big { 10.0 } else { 1.0 } * direction;
        let current = self.get(s);
        self.set(s, current + delta);
    }

    pub fn format(self, value: f64) -> String {
        if self.is_int() {
            format!("{}", value.round() as i64)
        } else {
            format!("{value:.2}")
        }
    }

    /// Parse user-typed input; returns None when not a number.
    pub fn parse(input: &str) -> Option<f64> {
        let t = input.trim();
        if t.is_empty() {
            return None;
        }
        t.parse::<f64>().ok()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn adjust_respects_bounds_and_steps() {
        let mut s = GenerationSettings::default();
        ParamField::Temperature.adjust(&mut s, 1.0, false);
        assert!((s.temperature - 0.85).abs() < 1e-9);
        ParamField::Temperature.adjust(&mut s, -1.0, true); // -0.5
        assert!((s.temperature - 0.35).abs() < 1e-9);

        for _ in 0..100 {
            ParamField::TopP.adjust(&mut s, 1.0, true);
        }
        assert_eq!(s.top_p, 1.0); // clamped at max
        for _ in 0..200 {
            ParamField::TopP.adjust(&mut s, -1.0, false);
        }
        assert_eq!(s.top_p, 0.0);
    }

    #[test]
    fn int_fields_round_and_clamp_sentinels() {
        let mut s = GenerationSettings::default();
        ParamField::MaxTokens.set(&mut s, -50.0);
        assert_eq!(s.max_tokens, -1); // negative snaps to sentinel
        ParamField::MaxTokens.set(&mut s, 102.6);
        assert_eq!(s.max_tokens, 103);
        ParamField::Seed.set(&mut s, -7.0);
        assert_eq!(s.seed, -1);
        ParamField::TopK.set(&mut s, 99999.0);
        assert_eq!(s.top_k, 4096);
    }

    #[test]
    fn nan_falls_back_to_min() {
        let mut s = GenerationSettings::default();
        ParamField::Temperature.set(&mut s, f64::NAN);
        assert_eq!(s.temperature, 0.0);
    }

    #[test]
    fn formatting_and_parsing() {
        assert_eq!(ParamField::Temperature.format(0.856), "0.86");
        assert_eq!(ParamField::TopK.format(40.0), "40");
        assert_eq!(ParamField::parse("1.5"), Some(1.5));
        assert_eq!(ParamField::parse(" -3 "), Some(-3.0));
        assert_eq!(ParamField::parse("abc"), None);
        assert_eq!(ParamField::parse(""), None);
    }

    #[test]
    fn defaults_match_settings_default() {
        let s = GenerationSettings::default();
        for f in FIELDS {
            assert!(
                (f.get(&s) - f.default_value()).abs() < f64::EPSILON,
                "{}",
                f.label()
            );
        }
    }
}