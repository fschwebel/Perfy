//! Estimated whole-PC power (DEC-144, sensors.md §17). Perfy cannot read the power a PC draws from the wall: the
//! power supply of the reference machine has no digital interface, and most have none. The window estimates it from
//! series it already has:
//!
//! - DC load = CPU power (the Ryzen Master SDK's PPT when it has a value, else the energy meter's package power) +
//!   the board power of every graphics card + an allowance for the rest of the PC (board, memory, drives, fans,
//!   USB) that rises from [`IDLE_ALLOWANCE_W`] to [`LOAD_ALLOWANCE_W`] with the higher of the CPU and graphics card
//!   loads ([`allowance_w`], DEC-145).
//! - Wall power = DC load / the efficiency of the power supply at that load ([`efficiency`], from the generic curve
//!   of its certification, 80 PLUS or Cybenetics ETA, `power_curves`, DEC-146).
//! - Energy integrates per-second (or per-column mean) wall power over the time it covers; a gap adds nothing.
//!
//! A missing or implausible CPU or graphics card input gives no estimate, never a guess ([`Missing`]). Everything
//! here is pure; the window chooses the series and draws the result, always labelled "estimated".

pub use crate::power_curves::{certification_curve, eta_curve, tier_curve};

/// One point of an efficiency curve: the DC load as a fraction of the rated power, and the efficiency (0-1).
pub type Point = (f64, f64);

/// An efficiency curve with its source.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Curve {
    /// A stable key.
    pub key: &'static str,
    pub name: &'static str,
    /// Where the points come from, in words (shown in the window).
    pub source: &'static str,
    /// At least two points, by increasing load.
    pub points: &'static [Point],
}

/// An 80 PLUS tier.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tier {
    Bronze,
    Silver,
    Gold,
    Platinum,
    Titanium,
}

impl Tier {
    pub const ALL: [Tier; 5] = [
        Tier::Bronze,
        Tier::Silver,
        Tier::Gold,
        Tier::Platinum,
        Tier::Titanium,
    ];

    /// The key stored in the window's preferences.
    pub fn key(self) -> &'static str {
        match self {
            Tier::Bronze => "bronze",
            Tier::Silver => "silver",
            Tier::Gold => "gold",
            Tier::Platinum => "platinum",
            Tier::Titanium => "titanium",
        }
    }

    pub fn from_key(key: &str) -> Option<Tier> {
        Tier::ALL.into_iter().find(|t| t.key() == key)
    }

    /// "Gold".
    pub fn label(self) -> &'static str {
        match self {
            Tier::Bronze => "Bronze",
            Tier::Silver => "Silver",
            Tier::Gold => "Gold",
            Tier::Platinum => "Platinum",
            Tier::Titanium => "Titanium",
        }
    }
}

/// A Cybenetics ETA efficiency level.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EtaLevel {
    Bronze,
    Silver,
    Gold,
    Platinum,
    Titanium,
    Diamond,
}

impl EtaLevel {
    pub const ALL: [EtaLevel; 6] = [
        EtaLevel::Bronze,
        EtaLevel::Silver,
        EtaLevel::Gold,
        EtaLevel::Platinum,
        EtaLevel::Titanium,
        EtaLevel::Diamond,
    ];

    /// "Gold".
    pub fn label(self) -> &'static str {
        match self {
            EtaLevel::Bronze => "Bronze",
            EtaLevel::Silver => "Silver",
            EtaLevel::Gold => "Gold",
            EtaLevel::Platinum => "Platinum",
            EtaLevel::Titanium => "Titanium",
            EtaLevel::Diamond => "Diamond",
        }
    }
}

/// The efficiency certification of a power supply (DEC-146): an 80 PLUS tier or a Cybenetics ETA level. It gives the
/// generic 230 V EU curve of the estimate (`power_curves`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Certification {
    Plus80(Tier),
    Eta(EtaLevel),
}

impl Certification {
    /// Every certification, in the order the Settings page lists them: 80 PLUS, then ETA.
    pub const ALL: [Certification; 11] = [
        Certification::Plus80(Tier::Bronze),
        Certification::Plus80(Tier::Silver),
        Certification::Plus80(Tier::Gold),
        Certification::Plus80(Tier::Platinum),
        Certification::Plus80(Tier::Titanium),
        Certification::Eta(EtaLevel::Bronze),
        Certification::Eta(EtaLevel::Silver),
        Certification::Eta(EtaLevel::Gold),
        Certification::Eta(EtaLevel::Platinum),
        Certification::Eta(EtaLevel::Titanium),
        Certification::Eta(EtaLevel::Diamond),
    ];

    /// The key stored in the window's preferences; the key of its curve.
    pub fn key(self) -> &'static str {
        certification_curve(self).key
    }

    pub fn from_key(key: &str) -> Option<Certification> {
        Certification::ALL.into_iter().find(|c| c.key() == key)
    }

    /// "80 PLUS Gold", "Cybenetics ETA Gold".
    pub fn label(self) -> &'static str {
        certification_curve(self).name
    }

    pub fn curve(self) -> &'static Curve {
        certification_curve(self)
    }
}

/// Least and greatest rated power accepted, W.
pub const RATED_W_RANGE: (f64, f64) = (200.0, 3000.0);

/// What supplies the PC (item 220): a certified desktop power supply, or a laptop's power adapter.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Supply {
    Certified(Certification),
    /// A laptop's external power adapter: [`LAPTOP_ADAPTER_CURVE`] and the [`LAPTOP`] allowance.
    LaptopAdapter,
}

/// The rated power of the assumed laptop adapter, W [P]: the common size of thin laptops' adapters (45-90 W).
pub const LAPTOP_ADAPTER_W: f64 = 65.0;

/// The efficiency of a laptop's power adapter [P] (item 220): about 88 % from a quarter of its rating up, less below.
/// External adapters of 49-250 W must average 87-88 % in the US (DoE Level VI) and the EU (Ecodesign); the points
/// are an assumption, not a measured curve.
pub const LAPTOP_ADAPTER_CURVE: Curve = Curve {
    key: "laptop_adapter",
    name: "laptop power adapter",
    source: "assumed: the 87-88 % average efficiency external adapters of 49-250 W must reach (US DoE Level VI, EU \
             Ecodesign), lower at light load",
    points: &[
        (0.05, 0.75),
        (0.1, 0.82),
        (0.25, 0.87),
        (0.5, 0.88),
        (1.0, 0.88),
    ],
};

/// The power supply the estimate uses: what it is, its rated power, and the rest-of-PC allowance of that kind of PC.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Psu {
    pub supply: Supply,
    /// Within [`RATED_W_RANGE`] for a certified supply; [`LAPTOP_ADAPTER_W`] for a laptop's adapter.
    rated_w: f64,
}

impl Psu {
    /// A power supply; `None` for a rated power outside [`RATED_W_RANGE`] or not finite.
    pub fn new(certification: Certification, rated_w: f64) -> Option<Psu> {
        (rated_w.is_finite() && (RATED_W_RANGE.0..=RATED_W_RANGE.1).contains(&rated_w)).then_some(
            Psu {
                supply: Supply::Certified(certification),
                rated_w,
            },
        )
    }

    /// An 80 PLUS power supply.
    pub fn tier(tier: Tier, rated_w: f64) -> Option<Psu> {
        Psu::new(Certification::Plus80(tier), rated_w)
    }

    /// The assumed adapter of a laptop (item 220): [`LAPTOP_ADAPTER_W`], [`LAPTOP_ADAPTER_CURVE`].
    pub fn laptop_adapter() -> Psu {
        Psu {
            supply: Supply::LaptopAdapter,
            rated_w: LAPTOP_ADAPTER_W,
        }
    }

    pub fn rated_w(&self) -> f64 {
        self.rated_w
    }

    /// The certification of a certified supply; `None` for a laptop's adapter.
    pub fn certification(&self) -> Option<Certification> {
        match self.supply {
            Supply::Certified(c) => Some(c),
            Supply::LaptopAdapter => None,
        }
    }

    pub fn curve(&self) -> &'static Curve {
        match self.supply {
            Supply::Certified(c) => c.curve(),
            Supply::LaptopAdapter => &LAPTOP_ADAPTER_CURVE,
        }
    }

    /// "80 PLUS Gold", "laptop power adapter".
    pub fn label(&self) -> &'static str {
        self.curve().name
    }

    /// The rest-of-PC allowance of the PC this supply feeds: [`LAPTOP`] for a laptop's adapter, [`DESKTOP`] otherwise.
    pub fn allowance(&self) -> Allowance {
        match self.supply {
            Supply::Certified(_) => DESKTOP,
            Supply::LaptopAdapter => LAPTOP,
        }
    }
}

/// Where a load falls against the points of a curve.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Bound {
    Inside,
    /// Below the lowest point: its efficiency is used, and a real unit is less efficient there, so the estimate is
    /// low.
    BelowFirst,
    /// Above the highest point (over the rated power): its efficiency is used.
    AboveLast,
}

/// An efficiency read from a curve.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Efficiency {
    /// 0-1.
    pub value: f64,
    pub bound: Bound,
}

/// The efficiency at `load` (DC load / rated power), linearly interpolated between the points; outside them the
/// nearest point's, with the side in [`Efficiency::bound`]. `None` for a load that is not finite or a curve without
/// a valid point.
pub fn efficiency(points: &[Point], load: f64) -> Option<Efficiency> {
    if !load.is_finite() {
        return None;
    }
    let valid = |p: &&Point| p.0.is_finite() && p.1.is_finite() && p.1 > 0.0 && p.1 <= 1.0;
    let first = points.iter().find(valid)?;
    let last = points.iter().rev().find(valid)?;
    if load <= first.0 {
        let bound = if load < first.0 {
            Bound::BelowFirst
        } else {
            Bound::Inside
        };
        return Some(Efficiency {
            value: first.1,
            bound,
        });
    }
    if load >= last.0 {
        let bound = if load > last.0 {
            Bound::AboveLast
        } else {
            Bound::Inside
        };
        return Some(Efficiency {
            value: last.1,
            bound,
        });
    }
    let mut lower = first;
    for p in points.iter().filter(valid) {
        if p.0 >= load {
            let span = p.0 - lower.0;
            let value = if span > 0.0 {
                lower.1 + (p.1 - lower.1) * (load - lower.0) / span
            } else {
                p.1
            };
            return Some(Efficiency {
                value,
                bound: Bound::Inside,
            });
        }
        lower = p;
    }
    Some(Efficiency {
        value: last.1,
        bound: Bound::Inside,
    })
}

/// A desktop's rest of the PC while idle: board, memory, drives, fans and USB, W [P] ([`LAPTOP`] for a laptop).
pub const IDLE_ALLOWANCE_W: f64 = 40.0;

/// A desktop's rest of the PC under load (memory, drives and fans work harder), W [P] ([`LAPTOP`] for a laptop).
pub const LOAD_ALLOWANCE_W: f64 = 60.0;

/// The rest-of-PC allowance of a kind of PC, W [P] (DEC-145, item 220).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Allowance {
    pub idle_w: f64,
    pub load_w: f64,
}

/// A desktop's rest of the PC: board, memory, drives, fans and USB.
pub const DESKTOP: Allowance = Allowance {
    idle_w: IDLE_ALLOWANCE_W,
    load_w: LOAD_ALLOWANCE_W,
};

/// A laptop's rest of the PC (item 220): screen, memory, SSD, Wi-Fi and fan; a laptop idles at about 5-10 W in all
/// [P].
pub const LAPTOP: Allowance = Allowance {
    idle_w: 4.0,
    load_w: 10.0,
};

impl Allowance {
    /// The allowance at `load` ([`busiest`]): `idle_w` up to [`RAMP_FROM`], `load_w` from [`RAMP_TO`], on the
    /// straight line between them; an unknown load takes `load_w` (the larger one).
    pub fn at(&self, load: Option<f64>) -> f64 {
        match load.filter(|v| v.is_finite()) {
            None => self.load_w,
            Some(l) => {
                let t = ((l - RAMP_FROM) / (RAMP_TO - RAMP_FROM)).clamp(0.0, 1.0);
                self.idle_w + (self.load_w - self.idle_w) * t
            }
        }
    }
}

/// The load (0-1) up to which the allowance is [`IDLE_ALLOWANCE_W`] (DEC-145) [P].
pub const RAMP_FROM: f64 = 0.05;

/// The load (0-1) from which the allowance is [`LOAD_ALLOWANCE_W`] (DEC-145) [P].
pub const RAMP_TO: f64 = 0.25;

/// The load of the allowance: the higher of the CPU load and the busiest graphics card's load (0-1); `None` when
/// either is unknown or not a number.
pub fn busiest(cpu_busy: Option<f64>, gpu_busy: Option<f64>) -> Option<f64> {
    let known = |v: Option<f64>| v.filter(|v| v.is_finite());
    Some(known(cpu_busy)?.max(known(gpu_busy)?))
}

/// The rest-of-PC allowance at `load` ([`busiest`]), W (DEC-145): [`IDLE_ALLOWANCE_W`] up to [`RAMP_FROM`],
/// [`LOAD_ALLOWANCE_W`] from [`RAMP_TO`], on the straight line between them, so that a small change of load moves the
/// estimate a little and the same loads give the same allowance on every view. An unknown load takes the load
/// allowance (the larger one).
pub fn allowance_w(load: Option<f64>) -> f64 {
    DESKTOP.at(load)
}

/// Greatest input power accepted, W: above it the reading is not a real CPU or graphics card.
pub const MAX_INPUT_W: f64 = 2000.0;

/// The inputs of one estimate.
#[derive(Debug, Clone, PartialEq)]
pub struct Inputs {
    /// CPU power, W; `None`: no value.
    pub cpu_w: Option<f64>,
    /// The board power of each graphics card, W; `None`: no value. Empty for a PC without one.
    pub gpu_w: Vec<Option<f64>>,
    /// The load of the rest-of-PC allowance ([`busiest`]); `None`: unknown.
    pub load: Option<f64>,
}

/// One input of the estimate.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Input {
    Cpu,
    /// The graphics card at this index of [`Inputs::gpu_w`].
    Gpu(usize),
}

/// Why there is no estimate.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Missing {
    /// The input has no value.
    NoValue(Input),
    /// The input is negative, not a number or above [`MAX_INPUT_W`].
    Implausible(Input),
}

/// One estimate.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Estimate {
    pub cpu_w: f64,
    /// The sum over the graphics cards.
    pub gpu_w: f64,
    pub rest_w: f64,
    /// `cpu_w + gpu_w + rest_w`.
    pub dc_w: f64,
    pub efficiency: Efficiency,
    /// `dc_w / efficiency`.
    pub wall_w: f64,
}

fn checked(input: Input, value: Option<f64>) -> Result<f64, Missing> {
    let v = value.ok_or(Missing::NoValue(input))?;
    if v.is_finite() && (0.0..=MAX_INPUT_W).contains(&v) {
        Ok(v)
    } else {
        Err(Missing::Implausible(input))
    }
}

/// The estimate of `inputs` with `psu`; the first missing or implausible input otherwise (the CPU first).
pub fn estimate(psu: &Psu, inputs: &Inputs) -> Result<Estimate, Missing> {
    let cpu_w = checked(Input::Cpu, inputs.cpu_w)?;
    let mut gpu_w = 0.0;
    for (i, v) in inputs.gpu_w.iter().enumerate() {
        gpu_w += checked(Input::Gpu(i), *v)?;
    }
    let rest_w = psu.allowance().at(inputs.load);
    let dc_w = cpu_w + gpu_w + rest_w;
    let rated = psu.rated_w();
    // A rated power is never 0 (`Psu::tier`, the model table); the fallback keeps the division finite.
    let load = if rated > 0.0 { dc_w / rated } else { 1.0 };
    let efficiency = efficiency(psu.curve().points, load).unwrap_or(Efficiency {
        value: 1.0,
        bound: Bound::Inside,
    });
    Ok(Estimate {
        cpu_w,
        gpu_w,
        rest_w,
        dc_w,
        efficiency,
        wall_w: dc_w / efficiency.value,
    })
}

/// Energy summed over the time it covers.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Energy {
    pub joules: f64,
    /// The time the energy covers, µs (a gap adds nothing).
    pub covered_us: i64,
}

/// Joules in one kilowatt-hour.
pub const JOULES_PER_KWH: f64 = 3.6e6;

impl Energy {
    /// Adds `watts` held for `us` µs; a power that is not finite or a span that is not positive adds nothing.
    pub fn add(&mut self, watts: f64, us: i64) {
        if watts.is_finite() && us > 0 {
            self.joules += watts * us as f64 / 1e6;
            self.covered_us = self.covered_us.saturating_add(us);
        }
    }

    pub fn kwh(&self) -> f64 {
        self.joules / JOULES_PER_KWH
    }

    /// The cost at `price` per kWh; `None` for a price that is not finite or negative.
    pub fn cost(&self, price: f64) -> Option<f64> {
        (price.is_finite() && price >= 0.0).then(|| self.kwh() * price)
    }

    /// The mean power over the time covered, W: the energy over that time, so that a value held for longer weighs
    /// more; `None` when nothing is covered.
    pub fn mean_w(&self) -> Option<f64> {
        let mean = self.joules / (self.covered_us as f64 / 1e6);
        (self.covered_us > 0 && mean.is_finite()).then_some(mean)
    }
}

/// The energy of samples `(tick µs, W)` in time order, each the mean power of the `period_us` before its tick: a
/// sample covers its period, or less when the previous sample is closer; across a gap only the sample after it
/// counts, for one period. Samples out of order or not finite add nothing.
pub fn integrate(samples: &[(i64, f64)], period_us: i64) -> Energy {
    let mut energy = Energy::default();
    if period_us <= 0 {
        return energy;
    }
    let mut previous: Option<i64> = None;
    for &(t, w) in samples {
        let span = match previous {
            None => period_us,
            Some(p) => t.saturating_sub(p).min(period_us),
        };
        if previous.is_none_or(|p| t > p) {
            energy.add(w, span);
            previous = Some(t);
        }
    }
    energy
}

#[cfg(test)]
mod tests {
    use super::*;

    fn near(a: f64, b: f64, tolerance: f64) -> bool {
        (a - b).abs() <= tolerance
    }

    /// Between two points the efficiency is on the straight line between them; on a point it is that point's.
    #[test]
    fn the_efficiency_is_interpolated_between_the_points() {
        let points = &[(0.2, 0.90), (0.5, 0.92), (1.0, 0.89)];
        let at = |load| efficiency(points, load).expect("a value");
        assert_eq!(at(0.2).value, 0.90);
        assert_eq!(at(0.5).value, 0.92);
        assert!(near(at(0.35).value, 0.91, 1e-12));
        assert!(near(at(0.75).value, 0.905, 1e-12));
        assert_eq!(at(1.0).bound, Bound::Inside);
    }

    /// Outside the points the nearest point's efficiency is used and the side is said; a load that is not a number
    /// has none, and an empty or invalid curve has none.
    #[test]
    fn outside_the_points_the_nearest_is_used_and_said() {
        let points = &[(0.2, 0.90), (0.5, 0.92), (1.0, 0.89)];
        let low = efficiency(points, 0.05).expect("a value");
        assert_eq!((low.value, low.bound), (0.90, Bound::BelowFirst));
        let high = efficiency(points, 1.4).expect("a value");
        assert_eq!((high.value, high.bound), (0.89, Bound::AboveLast));
        assert_eq!(efficiency(points, f64::NAN), None);
        assert_eq!(efficiency(points, f64::INFINITY), None);
        assert_eq!(efficiency(&[], 0.5), None);
        assert_eq!(efficiency(&[(0.5, f64::NAN), (0.6, 1.5)], 0.5), None);
    }

    /// Every curve of the table has at least two points by increasing load, with efficiencies between 50 % and
    /// 100 %, a source and a name; every certification has its own key, which reads back to it, and its label is
    /// its curve's name.
    #[test]
    fn every_curve_is_well_formed() {
        let mut keys = Vec::new();
        for c in Certification::ALL {
            let curve = c.curve();
            assert!(curve.points.len() >= 2, "{}", curve.key);
            assert!(
                curve.points.windows(2).all(|w| w[0].0 < w[1].0),
                "{}: by increasing load",
                curve.key
            );
            assert!(
                curve
                    .points
                    .iter()
                    .all(|(l, e)| *l > 0.0 && *l <= 1.0 && (0.5..=1.0).contains(e)),
                "{}",
                curve.key
            );
            assert!(!curve.source.is_empty() && !curve.name.is_empty());
            assert!(curve.source.contains(curve.name), "{}", curve.source);
            assert_eq!(Certification::from_key(c.key()), Some(c));
            assert_eq!(c.label(), curve.name);
            keys.push(c.key());
        }
        keys.sort_unstable();
        keys.dedup();
        assert_eq!(keys.len(), Certification::ALL.len(), "unique keys");
        assert_eq!(Certification::from_key("some_model_1000"), None);
        for t in Tier::ALL {
            assert_eq!(Tier::from_key(t.key()), Some(t));
        }
    }

    /// Within one programme a higher level is at least as efficient as the lower one at every point of the lower
    /// one, and an ETA level is not below the 80 PLUS tier of the same name at the loads of that tier's points.
    #[test]
    fn higher_levels_are_at_least_as_efficient() {
        let at = |c: &Curve, load: f64| efficiency(c.points, load).expect("a value").value;
        let curves: [Vec<&Curve>; 2] = [
            Tier::ALL.into_iter().map(tier_curve).collect(),
            EtaLevel::ALL.into_iter().map(eta_curve).collect(),
        ];
        for list in &curves {
            for w in list.windows(2) {
                for (load, _) in w[0].points {
                    assert!(at(w[1], *load) >= at(w[0], *load), "{} at {load}", w[1].key);
                }
            }
        }
        for (tier, level) in Tier::ALL.into_iter().zip(EtaLevel::ALL) {
            let (plus, eta) = (tier_curve(tier), eta_curve(level));
            for (load, _) in plus.points {
                assert!(at(eta, *load) >= at(plus, *load), "{} at {load}", eta.key);
            }
        }
    }

    /// DEC-146: the mean of the four points (10, 20, 50 and 100 % of the rated power) of an ETA curve is the middle of
    /// the level's 230 V band (Diamond, with no upper bound: its lower bound plus 0.5), so it is inside the band
    /// the level is defined by; the 80 PLUS curves keep their published points.
    #[test]
    fn an_eta_curve_averages_to_the_middle_of_its_band() {
        // (level, lower bound %, upper bound % or none)
        let bands = [
            (EtaLevel::Bronze, 84.0, Some(87.0)),
            (EtaLevel::Silver, 87.0, Some(89.0)),
            (EtaLevel::Gold, 89.0, Some(91.0)),
            (EtaLevel::Platinum, 91.0, Some(93.0)),
            (EtaLevel::Titanium, 93.0, Some(95.0)),
            (EtaLevel::Diamond, 95.0, None),
        ];
        for (level, low, high) in bands {
            let c = eta_curve(level);
            let loads = [0.1, 0.2, 0.5, 1.0];
            assert_eq!(c.points.iter().map(|p| p.0).collect::<Vec<_>>(), loads);
            let mean = c.points.iter().map(|p| p.1).sum::<f64>() / 4.0 * 100.0;
            let middle = high.map_or(low + 0.5, |h| (low + h) / 2.0);
            assert!(near(mean, middle, 1e-9), "{}: {mean}", c.key);
            assert!(mean >= low && high.is_none_or(|h| mean < h), "{}", c.key);
            // The shape: the efficiency peaks at 50 % and is lowest at 10 %.
            let e: Vec<f64> = c.points.iter().map(|p| p.1).collect();
            assert!(e[2] > e[1] && e[2] > e[3] && e[0] < e[1], "{}", c.key);
        }
        assert_eq!(
            tier_curve(Tier::Gold).points,
            &[(0.2, 0.90), (0.5, 0.92), (1.0, 0.89)]
        );
    }

    /// Inside 0-100 % of the rated power the interpolated efficiency of every certification stays between the least
    /// and the greatest of its points, and is steady (no jump of more than 1 point for 1 % of load).
    #[test]
    fn every_curve_interpolates_smoothly_inside_the_load_range() {
        for c in Certification::ALL {
            let points = c.curve().points;
            let (low, high) = points
                .iter()
                .fold((1.0_f64, 0.0_f64), |(l, h), p| (l.min(p.1), h.max(p.1)));
            let mut previous: Option<f64> = None;
            for i in 0..=100 {
                let load = f64::from(i) / 100.0;
                let e = efficiency(points, load).expect("a value").value;
                assert!((low..=high).contains(&e), "{} at {load}: {e}", c.key());
                if let Some(p) = previous {
                    assert!((e - p).abs() <= 0.01 + 1e-12, "{} at {load}", c.key());
                }
                previous = Some(e);
            }
        }
    }

    /// Item 220: the assumed laptop adapter has its own curve and the laptop allowance, so an idle laptop reads a
    /// few watts, not a desktop's 40 W rest of the PC.
    #[test]
    fn a_laptop_adapter_uses_the_laptop_allowance_and_its_curve() {
        let psu = Psu::laptop_adapter();
        assert_eq!(psu.certification(), None);
        assert_eq!(psu.label(), "laptop power adapter");
        assert_eq!(psu.allowance(), LAPTOP);
        let idle = estimate(
            &psu,
            &Inputs {
                cpu_w: Some(2.0),
                gpu_w: vec![],
                load: Some(0.01),
            },
        )
        .unwrap();
        assert_eq!(idle.rest_w, 4.0);
        assert!((5.0..=10.0).contains(&idle.wall_w), "{idle:?}");
        let busy = estimate(
            &psu,
            &Inputs {
                cpu_w: Some(25.0),
                gpu_w: vec![],
                load: Some(1.0),
            },
        )
        .unwrap();
        assert_eq!(busy.rest_w, 10.0);
        assert!((busy.efficiency.value - 0.875).abs() < 0.01, "{busy:?}");
        let desktop = Psu::tier(Tier::Gold, 750.0).unwrap();
        assert_eq!(desktop.allowance(), DESKTOP);
    }

    /// A power supply needs a rated power inside the range; its certification gives its curve.
    #[test]
    fn a_power_supply_is_a_certification_and_a_rated_power() {
        for c in Certification::ALL {
            let psu = Psu::new(c, 750.0).expect("a power supply");
            assert_eq!((psu.certification(), psu.rated_w()), (Some(c), 750.0));
            assert_eq!(psu.curve().key, c.key());
            assert!(Psu::new(c, RATED_W_RANGE.0).is_some());
            assert!(Psu::new(c, RATED_W_RANGE.1).is_some());
            for bad in [0.0, 199.9, 3000.1, f64::NAN, f64::INFINITY, -750.0] {
                assert_eq!(Psu::new(c, bad), None, "{bad}");
            }
        }
        assert_eq!(
            Psu::tier(Tier::Gold, 850.0),
            Psu::new(Certification::Plus80(Tier::Gold), 850.0)
        );
    }

    /// A load at which the allowance is the load one, and one at which it is the idle one.
    const BUSY: Option<f64> = Some(1.0);
    const IDLE: Option<f64> = Some(0.0);

    fn inputs(cpu: Option<f64>, gpus: &[Option<f64>], load: Option<f64>) -> Inputs {
        Inputs {
            cpu_w: cpu,
            gpu_w: gpus.to_vec(),
            load,
        }
    }

    /// 120 W CPU + 280 W graphics card + 60 W for the rest is 460 W DC. On 80 PLUS Titanium at 46 % of 1 000 W
    /// that is 95.7 % and about 481 W at the wall; on Cybenetics ETA Gold, 92.5 % and about 497 W.
    #[test]
    fn the_wall_power_is_the_dc_load_over_the_efficiency() {
        let inputs = inputs(Some(120.0), &[Some(280.0)], BUSY);
        let titanium = Psu::tier(Tier::Titanium, 1000.0).expect("a power supply");
        let e = estimate(&titanium, &inputs).expect("an estimate");
        assert_eq!(
            (e.cpu_w, e.gpu_w, e.rest_w, e.dc_w),
            (120.0, 280.0, 60.0, 460.0)
        );
        assert!(
            near(e.efficiency.value, 0.9573, 0.0001),
            "{:?}",
            e.efficiency
        );
        assert!(near(e.wall_w, 480.5, 0.1), "{}", e.wall_w);
        let gold = Psu::new(Certification::Eta(EtaLevel::Gold), 1000.0).expect("a power supply");
        let e = estimate(&gold, &inputs).expect("an estimate");
        assert!(near(e.wall_w, 497.4, 0.1), "{}", e.wall_w);
    }

    /// DEC-145: the allowance is 40 W up to a load of 5 %, 60 W from 25 %, on the straight line between (50 W at
    /// 15 %), whatever the side; an unknown or absurd load takes 60 W. The load is the higher of the CPU's and the
    /// busiest card's, unknown when either is.
    #[test]
    fn the_allowance_is_a_ramp_of_the_busiest_load() {
        let at = |l: f64| allowance_w(Some(l));
        assert_eq!(at(0.0), 40.0);
        assert_eq!(at(0.05), 40.0);
        assert!(near(at(0.15), 50.0, 1e-9));
        assert!(near(at(0.10), 45.0, 1e-9));
        assert_eq!(at(0.25), 60.0);
        assert_eq!(at(1.0), 60.0);
        assert_eq!(at(-3.0), 40.0);
        assert_eq!(allowance_w(None), 60.0);
        assert_eq!(allowance_w(Some(f64::NAN)), 60.0);
        assert_eq!(allowance_w(Some(f64::INFINITY)), 60.0);
        // No step anywhere: 1 % of load moves it by at most 1 W.
        for i in 0..100 {
            let l = f64::from(i) / 100.0;
            assert!((at(l + 0.01) - at(l)).abs() <= 1.0 + 1e-9, "{l}");
        }
        assert_eq!(busiest(Some(0.03), Some(0.40)), Some(0.40));
        assert_eq!(busiest(Some(0.30), Some(0.10)), Some(0.30));
        assert_eq!(busiest(Some(0.03), None), None);
        assert_eq!(busiest(Some(f64::NAN), Some(0.0)), None);
    }

    /// The allowance joins the DC load; several graphics cards add up, and a PC without one estimates from the CPU
    /// alone.
    #[test]
    fn the_allowance_joins_the_dc_load_and_cards_add_up() {
        let psu = Psu::tier(Tier::Gold, 850.0).expect("a valid tier");
        let idle = estimate(&psu, &inputs(Some(20.0), &[Some(15.0)], IDLE)).expect("an estimate");
        assert_eq!(idle.dc_w, 75.0);
        // 75 W is below the 20 % point of a Gold unit of 850 W: said, so the window can say the estimate is low.
        assert_eq!(idle.efficiency.bound, Bound::BelowFirst);
        let two = estimate(&psu, &inputs(Some(50.0), &[Some(100.0), Some(30.0)], BUSY))
            .expect("an estimate");
        assert_eq!(two.gpu_w, 130.0);
        let none = estimate(&psu, &inputs(Some(50.0), &[], BUSY)).expect("an estimate");
        assert_eq!(none.dc_w, 110.0);
    }

    /// A missing CPU or graphics card value gives no estimate and names the input; the CPU is named first.
    #[test]
    fn a_missing_input_gives_no_estimate_and_names_it() {
        let psu = Psu::tier(Tier::Platinum, 1000.0).expect("a valid tier");
        assert_eq!(
            estimate(&psu, &inputs(None, &[Some(100.0)], BUSY)),
            Err(Missing::NoValue(Input::Cpu))
        );
        assert_eq!(
            estimate(&psu, &inputs(Some(80.0), &[Some(100.0), None], BUSY)),
            Err(Missing::NoValue(Input::Gpu(1)))
        );
        assert_eq!(
            estimate(&psu, &inputs(None, &[None], BUSY)),
            Err(Missing::NoValue(Input::Cpu))
        );
    }

    /// Negative, non-finite and huge readings are implausible inputs, never part of an estimate; the rated power of
    /// a tier choice is bounded.
    #[test]
    fn absurd_values_give_no_estimate() {
        let psu = Psu::tier(Tier::Bronze, 650.0).expect("a valid tier");
        for bad in [
            -1.0,
            f64::NAN,
            f64::INFINITY,
            f64::NEG_INFINITY,
            2001.0,
            1e300,
        ] {
            assert_eq!(
                estimate(&psu, &inputs(Some(bad), &[], BUSY)),
                Err(Missing::Implausible(Input::Cpu)),
                "{bad}"
            );
            assert_eq!(
                estimate(&psu, &inputs(Some(10.0), &[Some(bad)], BUSY)),
                Err(Missing::Implausible(Input::Gpu(0))),
                "{bad}"
            );
        }
        for rated in [0.0, 199.0, 3001.0, f64::NAN, -500.0] {
            assert_eq!(Psu::tier(Tier::Gold, rated), None, "{rated}");
        }
        // The greatest inputs over the smallest unit stay finite (above its last point).
        let small = Psu::tier(Tier::Gold, 200.0).expect("a valid tier");
        let e =
            estimate(&small, &inputs(Some(2000.0), &[Some(2000.0)], BUSY)).expect("an estimate");
        assert!(e.wall_w.is_finite());
        assert_eq!(e.efficiency.bound, Bound::AboveLast);
    }

    /// Per-second samples each cover one second; across a gap of a minute only the sample after it counts, for one
    /// second, so the gap adds no energy.
    #[test]
    fn energy_integrates_per_second_samples_and_skips_a_gap() {
        let s = 1_000_000;
        let mut samples: Vec<(i64, f64)> = (0..10).map(|i| (i * s, 360.0)).collect();
        samples.extend((70..80).map(|i| (i * s, 720.0)));
        let e = integrate(&samples, s);
        assert_eq!(e.covered_us, 20 * s);
        assert!(near(e.joules, 10.0 * 360.0 + 10.0 * 720.0, 1e-9));
        // 1 kWh: 1 000 W for one hour.
        let hour: Vec<(i64, f64)> = (0..3600).map(|i| (i * s, 1000.0)).collect();
        let e = integrate(&hour, s);
        assert!(near(e.kwh(), 1.0, 1e-12));
        assert_eq!(e.cost(0.25), Some(0.25));
        assert_eq!(e.cost(f64::NAN), None);
        assert_eq!(e.cost(-1.0), None);
    }

    /// N6 F5: the mean power is the energy over the time covered: 400 W for 6 s and 40 W for 60 s is 72.7 W, not
    /// the 220 W of the two values; nothing covered has no mean.
    #[test]
    fn the_mean_power_is_the_energy_over_the_time_covered() {
        let s = 1_000_000;
        let mut e = Energy::default();
        e.add(400.0, 6 * s);
        e.add(40.0, 60 * s);
        let mean = e.mean_w().expect("a mean");
        assert!(near(mean, (2400.0 + 2400.0) / 66.0, 1e-9), "{mean}");
        assert_eq!(Energy::default().mean_w(), None);
    }

    /// Samples out of order, repeated or not finite add nothing; an empty list or a bad period gives no energy.
    #[test]
    fn energy_ignores_samples_out_of_order_and_absurd_values() {
        let s = 1_000_000;
        let e = integrate(
            &[
                (0, 100.0),
                (s, f64::NAN),
                (s, 100.0),
                (2 * s, 100.0),
                (s / 2, 1e9),
            ],
            s,
        );
        assert_eq!(e.covered_us, 2 * s);
        assert!(near(e.joules, 200.0, 1e-9));
        assert_eq!(integrate(&[], s), Energy::default());
        assert_eq!(integrate(&[(0, 100.0)], 0), Energy::default());
        let mut e = Energy::default();
        e.add(100.0, -5);
        e.add(f64::INFINITY, 5);
        assert_eq!(e, Energy::default());
    }
}
