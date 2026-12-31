use super::{EqBand, EqShape, EqSlope};
use crate::processor::builtin::dynamics::{sanitize_sample_rate, sanitize_state};
use std::f64::consts::{FRAC_1_SQRT_2, PI};

#[derive(Debug, Clone, Copy, Default)]
pub(in crate::processor::builtin) struct State {
    band: f64,
    low: f64,
}

#[derive(Debug, Clone, Copy)]
enum Section {
    Identity,
    OnePole {
        g: f64,
        step: f64,
        high_pass: bool,
    },
    TwoPole {
        g: f64,
        damping: f64,
        a1: f64,
        a2: f64,
        a3: f64,
        direct: f64,
        band_mix: f64,
        low_mix: f64,
    },
}

impl Section {
    fn one_pole(g: f64, high_pass: bool) -> Self {
        Self::OnePole {
            g,
            step: g / (1.0 + g),
            high_pass,
        }
    }

    fn two_pole(g: f64, damping: f64, high: f64, band: f64, low: f64) -> Self {
        let a1 = (1.0 + g * (g + damping)).recip();
        let a2 = g * a1;
        Self::TwoPole {
            g,
            damping,
            a1,
            a2,
            a3: g * a2,
            direct: high,
            band_mix: band - high * damping,
            low_mix: low - high,
        }
    }

    fn shelf(g: f64, damping: f64, gain_db: f64, high: bool) -> Self {
        let a = 10.0_f64.powf(gain_db / 40.0);
        if high {
            Self::two_pole(g * a.sqrt(), damping, a * a, damping * a, 1.0)
        } else {
            Self::two_pole(g / a.sqrt(), damping, 1.0, damping * a, a * a)
        }
    }

    #[inline]
    fn process(self, state: &mut State, input: f64) -> f64 {
        if !input.is_finite() {
            *state = State::default();
            return 0.0;
        }
        if !state.band.is_finite() || !state.low.is_finite() {
            *state = State::default();
        }
        let out = match self {
            Self::Identity => input,
            Self::OnePole {
                step, high_pass, ..
            } => {
                let delta = (input - state.low) * step;
                let low = delta + state.low;
                state.low = sanitize_state(low + delta);
                if high_pass { input - low } else { low }
            }
            Self::TwoPole {
                a1,
                a2,
                a3,
                direct,
                band_mix,
                low_mix,
                ..
            } => {
                // Trapezoidal state-variable integrators keep the state in
                // the same coordinates while frequency and damping ramp.
                let delta = input - state.low;
                let band = a1 * state.band + a2 * delta;
                let low = state.low + a2 * state.band + a3 * delta;
                state.band = sanitize_state(2.0 * band - state.band);
                state.low = sanitize_state(2.0 * low - state.low);
                direct * input + band_mix * band + low_mix * low
            }
        };
        if out.is_finite() {
            out
        } else {
            *state = State::default();
            0.0
        }
    }

    fn magnitude_db(self, sine: f64, cosine: f64) -> f64 {
        let magnitude = match self {
            Self::Identity => 1.0,
            Self::OnePole { g, high_pass, .. } => {
                let scaled_cosine = g * cosine;
                let numerator = if high_pass { sine } else { scaled_cosine };
                numerator / sine.hypot(scaled_cosine)
            }
            Self::TwoPole {
                g,
                damping,
                direct,
                band_mix,
                low_mix,
                ..
            } => {
                // Evaluate the same bilinear response with its denominator
                // cleared of tan() to include Nyquist without a singularity.
                let scaled_cosine = g * cosine;
                let low = scaled_cosine * scaled_cosine;
                let band = sine * scaled_cosine;
                let real = low - sine * sine;
                let imaginary = damping * band;
                let numerator =
                    (direct * real + low_mix * low).hypot(direct * imaginary + band_mix * band);
                numerator / real.hypot(imaginary)
            }
        };
        20.0 * magnitude.max(1e-15).log10()
    }
}

#[derive(Debug, Clone, Copy)]
pub(in crate::processor::builtin) struct Coefficients {
    sections: [Section; 4],
    count: usize,
}

impl Default for Coefficients {
    fn default() -> Self {
        Self {
            sections: [Section::Identity; 4],
            count: 0,
        }
    }
}

impl Coefficients {
    pub(in crate::processor::builtin) fn new(band: EqBand, sample_rate: f64) -> Self {
        let mut filter = Self::default();
        if !band.enabled {
            return filter;
        }
        let [frequency, gain, q] = band.values();
        let domains = super::Eq::DOMAINS;
        let [frequency, gain, q] = std::array::from_fn(|i| {
            let value = [frequency, gain, q][i];
            let (min, max) = domains[i];
            if value.is_finite() {
                value.clamp(min, max)
            } else {
                EqBand::default().values()[i]
            }
        });
        let normalized = (frequency / sanitize_sample_rate(sample_rate)).clamp(1e-6, 0.49);
        let g = (PI * normalized).tan();
        let damping = q.recip();
        let section = match band.shape {
            EqShape::Bell => {
                let a = 10.0_f64.powf(gain / 40.0);
                Section::two_pole(g, damping / a, 1.0, damping * a, 1.0)
            }
            EqShape::LowShelf => Section::shelf(g, damping, gain, false),
            EqShape::HighShelf => Section::shelf(g, damping, gain, true),
            EqShape::LowCut | EqShape::HighCut => {
                let high_pass = band.shape == EqShape::LowCut;
                if band.slope == EqSlope::Db6 {
                    filter.push(Section::one_pole(g, high_pass));
                    return filter;
                }
                // Butterworth pairs in increasing Q keep intermediate gains
                // down. Q=1 is the nominal response; tune the resonant pair.
                let pairs: &[f64] = match band.slope {
                    EqSlope::Db6 => unreachable!(),
                    EqSlope::Db12 => &[FRAC_1_SQRT_2],
                    EqSlope::Db24 => &[0.541_196_100_146_197, 1.306_562_964_876_377],
                    EqSlope::Db36 => &[0.517_638_090_205_042, FRAC_1_SQRT_2, 1.931_851_652_578_136],
                    EqSlope::Db48 => &[
                        0.509_795_579_104_159,
                        0.601_344_886_935_045,
                        0.899_976_223_136_416,
                        2.562_915_447_741_505,
                    ],
                };
                for (index, &pair_q) in pairs.iter().enumerate() {
                    let pair_q = if index + 1 == pairs.len() {
                        pair_q * q
                    } else {
                        pair_q
                    };
                    let (high, low) = if high_pass { (1.0, 0.0) } else { (0.0, 1.0) };
                    filter.push(Section::two_pole(g, pair_q.recip(), high, 0.0, low));
                }
                return filter;
            }
            EqShape::Notch => Section::two_pole(g, damping, 1.0, 0.0, 1.0),
            EqShape::BandPass => Section::two_pole(g, damping, 0.0, damping, 0.0),
            EqShape::TiltShelf => {
                filter.push(Section::shelf(g, damping, -gain * 0.5, false));
                Section::shelf(g, damping, gain * 0.5, true)
            }
        };
        filter.push(section);
        filter
    }

    fn push(&mut self, section: Section) {
        self.sections[self.count] = section;
        self.count += 1;
    }

    #[inline]
    pub(in crate::processor::builtin) fn process(
        &self,
        states: &mut [State; 4],
        mut input: f64,
    ) -> f64 {
        for (&section, state) in self.sections[..self.count].iter().zip(states) {
            input = section.process(state, input);
        }
        input
    }

    pub(super) fn magnitude_db(&self, sample_rate: f64, frequency: f64) -> f64 {
        let ratio = if frequency.is_nan() {
            0.0
        } else {
            frequency / sanitize_sample_rate(sample_rate)
        };
        let (sine, cosine) = (PI * ratio.clamp(0.0, 0.5)).sin_cos();
        self.sections[..self.count]
            .iter()
            .map(|section| section.magnitude_db(sine, cosine))
            .sum()
    }
}
