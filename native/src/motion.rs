//! Smooth v0.5.0 motion physics ported from `fursonek/smooth` (`crates/motion`
//! and `crates/compose/src/{glass,play}.rs`) for Android Discord Phoenix's
//! analytical motion engine (`liblibdiscord_wasm_host.so`).

/// Wire-ready spring parameters for Android Phoenix's analytical spring solver
/// (`0x6426b8` in `liblibdiscord_wasm_host.so`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SpringParams {
    pub mass: f32,
    pub stiffness: f32,
    pub damping: f32,
    pub clamp: bool,
}

impl SpringParams {
    /// Converts Smooth's mass-1 `(omega, zeta)` token into `(mass, stiffness, damping)`.
    /// Nudges `zeta >= 1.0` to `1.0002` so `c / (2 * sqrt(m * k)) >= 1.0` reliably
    /// hits Android Phoenix's critically-damped closed-form branch without f32 underflow.
    pub fn from_omega_zeta(omega: f32, zeta: f32, clamp: bool) -> Self {
        let w = omega.max(1.0);
        let z = if zeta >= 1.0 { zeta.max(1.0002) } else { zeta.max(0.1) };
        Self {
            mass: 1.0,
            stiffness: w * w,
            damping: 2.0 * z * w,
            clamp,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Style {
    #[default]
    Springy = 0,
    Calm = 1,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Speed {
    Relaxed = 0,
    #[default]
    Normal = 1,
    Snappy = 2,
}

/// Live plugin configuration packed into one `AtomicU32` for lock-free reads in JNI hooks.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Config {
    pub style: Style,
    pub speed: Speed,
    pub smooth_springs: bool,
    pub springify_timed: bool,
    pub smooth_curves: bool,
}

impl Default for Config {
    fn default() -> Self {
        Self::DEFAULT
    }
}

impl Config {
    pub const DEFAULT: Self = Self {
        style: Style::Springy,
        speed: Speed::Normal,
        smooth_springs: true,
        springify_timed: true,
        smooth_curves: true,
    };
    pub const fn pack(self) -> u32 {
        (self.style as u32)
            | ((self.speed as u32) << 2)
            | ((self.smooth_springs as u32) << 4)
            | ((self.springify_timed as u32) << 5)
            | ((self.smooth_curves as u32) << 6)
    }

    pub const fn unpack(bits: u32) -> Self {
        let style = if (bits & 0b11) == 1 { Style::Calm } else { Style::Springy };
        let speed = match (bits >> 2) & 0b11 {
            0 => Speed::Relaxed,
            2 => Speed::Snappy,
            _ => Speed::Normal,
        };
        Self {
            style,
            speed,
            smooth_springs: (bits & (1 << 4)) != 0,
            springify_timed: (bits & (1 << 5)) != 0,
            smooth_curves: (bits & (1 << 6)) != 0,
        }
    }

    pub const fn any_enabled(self) -> bool {
        self.smooth_springs || self.springify_timed || self.smooth_curves
    }

    /// Smooth v0.5.0 speed scale (`Relaxed: 0.72`, `Normal: 1.0`, `Snappy: 1.4`).
    pub const fn speed_k(self) -> f32 {
        match self.speed {
            Speed::Relaxed => 0.72,
            Speed::Normal => 1.0,
            Speed::Snappy => 1.4,
        }
    }

    fn spring(self, omega: f32, zeta: f32, clamp: bool) -> SpringParams {
        let calm = self.style == Style::Calm;
        let z = if calm { zeta.max(1.0) } else { zeta };
        SpringParams::from_omega_zeta(omega * self.speed_k(), z, clamp || calm)
    }
}

/// Remaps an incoming Android Phoenix spring `(mass, stiffness, damping, clamp)`
/// onto Smooth v0.5.0's canonical motion tokens (`panel`, `retreat`, `follow`,
/// `bounce`, `feedback`).
pub fn remap_spring(
    cfg: Config,
    mass: f32,
    stiffness: f32,
    damping: f32,
    clamp: bool,
) -> SpringParams {
    let m = if mass.is_finite() && mass > 1e-4 { mass } else { 1.0 };
    let k = if stiffness.is_finite() && stiffness > 0.0 { stiffness } else { 300.0 };
    let c = if damping.is_finite() && damping >= 0.0 { damping } else { 27.0 };

    let omega0 = (k / m).sqrt();
    let zeta0 = c / (2.0 * (k * m).sqrt());

    if clamp || zeta0 >= 1.02 {
        // Clamped or overdamped retreat: Smooth `retreat` family, bounce-free.
        let omega = if omega0 >= 38.0 {
            28.0
        } else if omega0 >= 28.0 {
            21.0
        } else {
            19.0
        };
        return cfg.spring(omega, 1.0, true);
    }

    if zeta0 < 0.62 {
        // Playful pop/reaction/badge spring: Smooth `bounce` family.
        let omega = (omega0 * 0.78).clamp(18.0, 26.0);
        let zeta = (zeta0 * 0.95).clamp(0.42, 0.65);
        return cfg.spring(omega, zeta, false);
    }

    if omega0 >= 40.0 {
        // Ultra-fast press/hover/selection feedback: Smooth `feedback`.
        return cfg.spring(32.0, 1.0, true);
    }

    if omega0 >= 26.0 && zeta0 < 0.92 {
        // Stiff modal/sheet/drawer opens -> Smooth `panel` / `follow` band.
        let omega = if omega0 <= 33.0 { 16.5 } else { 21.0 };
        let zeta = if omega0 <= 33.0 { 0.78 } else { 0.82 };
        return cfg.spring(omega, zeta, false);
    }

    if zeta0 >= 0.92 {
        // Critically damped slide/scroll/follow spring.
        let omega = (omega0 * 0.72).clamp(16.0, 28.0);
        return cfg.spring(omega, 1.0, false);
    }

    // Medium underdamped springs (e.g. Phoenix switch k=300, c=27 => omega=17.3, zeta=0.78).
    let omega = (omega0 * 0.85).clamp(15.0, 24.0);
    let zeta = zeta0.clamp(0.76, 0.86);
    cfg.spring(omega, zeta, false)
}

/// Converts a bounded timed UI animation (`15ms..=600ms`) into a critically-damped,
/// overshoot-clamped Smooth spring so opacity/size/clip targets stay in bounds while
/// gaining velocity-preserving mid-air retargeting.
pub fn timed_to_spring(cfg: Config, duration_ms: f32) -> SpringParams {
    let base_omega = if duration_ms <= 120.0 {
        26.0
    } else if duration_ms <= 250.0 {
        20.0
    } else {
        15.5
    };
    cfg.spring(base_omega, 1.0, true)
}

/// Scales a timed animation's duration (ms) by Smooth's speed multiplier, adding
/// a 1.15x breath to short 60-220ms fades so Smooth's soft tail has frames to glide.
pub fn scale_duration_ms(cfg: Config, duration_ms: f32) -> f32 {
    if !duration_ms.is_finite() || duration_ms <= 0.0 || duration_ms > 1500.0 {
        return duration_ms;
    }
    let breath = if (60.0..=220.0).contains(&duration_ms) { 1.15 } else { 1.0 };
    (duration_ms * breath / cfg.speed_k()).max(1.0)
}

/// Scales a delay (ms) proportionally to Smooth's speed multiplier.
pub fn scale_delay_ms(cfg: Config, delay_ms: f32) -> f32 {
    if !delay_ms.is_finite() || delay_ms < 1.0 || delay_ms > 1000.0 || cfg.speed == Speed::Normal {
        return delay_ms;
    }
    (delay_ms / cfg.speed_k()).max(1.0)
}

/// Smooth v0.5.0's signature `glass::ease` ("quick start, long soft landing").
pub const SMOOTH_EASE_OUT: [f32; 4] = [0.16, 1.0, 0.3, 1.0];
/// Smooth v0.5.0 soft-landing symmetric S-curve.
pub const SMOOTH_EASE_IN_OUT: [f32; 4] = [0.22, 1.0, 0.36, 1.0];
/// Smooth v0.5.0 softened fall/exit curve.
pub const SMOOTH_EASE_IN: [f32; 4] = [0.45, 0.0, 0.8, 0.25];

/// Maps Android Phoenix's wire `Curve` (`0x63ecd4`) to a Smooth cubic-bezier
/// `[x1, y1, x2, y2]` (`tag = 5`). Returns `None` for curves that must stay untouched
/// (`Linear`, `Steps`, linear-like beziers, and custom overshoot/anticipate beziers).
pub fn remap_curve(tag: u32, p: [f32; 4]) -> Option<[f32; 4]> {
    match tag {
        // 0 = Linear, 6 = Steps: never alter deterministic progress or sprite steps.
        0 | 6 => None,
        // 1 = QuadInOut
        1 => Some(SMOOTH_EASE_IN_OUT),
        // 2 = QuadIn
        2 => Some(SMOOTH_EASE_IN),
        // 3 = QuadOut, 4 = CubicOut
        3 | 4 => Some(SMOOTH_EASE_OUT),
        // 5 = CubicBezier(x1, y1, x2, y2)
        5 => {
            let [x1, y1, x2, y2] = p;
            if !p.iter().all(|v| v.is_finite()) {
                return None;
            }
            // Preserve overshoot/anticipate custom curves (y outside [0, 1]).
            if !(0.0..=1.0).contains(&y1) || !(0.0..=1.0).contains(&y2) {
                return None;
            }
            // Preserve near-linear cubic beziers.
            if (x1 - y1).abs() < 0.02 && (x2 - y2).abs() < 0.02 {
                return None;
            }
            if y1 + 0.10 < x1 && y2 <= x2 + 0.05 && x2 >= 0.85 {
                Some(SMOOTH_EASE_IN)
            } else if x1 >= 0.35 && y1 <= 0.15 && x2 <= 0.65 && y2 >= 0.85 {
                Some(SMOOTH_EASE_IN_OUT)
            } else {
                Some(SMOOTH_EASE_OUT)
            }
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn omega_zeta(s: SpringParams) -> (f32, f32) {
        let w = (s.stiffness / s.mass).sqrt();
        let z = s.damping / (2.0 * (s.stiffness * s.mass).sqrt());
        (w, z)
    }

    #[test]
    fn calm_and_clamped_springs_hit_critical_branch_without_overshoot() {
        let calm = Config { style: Style::Calm, ..Default::default() };
        let sp = remap_spring(calm, 1.0, 1000.0, 48.0, false);
        let (_, z) = omega_zeta(sp);
        assert!(z >= 1.0, "expected zeta >= 1.0, got {z}");
        assert!(sp.clamp);

        let retreat = remap_spring(Config::default(), 1.0, 1200.0, 80.0, false);
        let (_, zr) = omega_zeta(retreat);
        assert!(zr >= 1.0 && retreat.clamp);
    }

    #[test]
    fn springy_modal_and_switch_map_to_smooth_panel_band() {
        let cfg = Config::default();
        let modal = remap_spring(cfg, 1.0, 1000.0, 48.0, false);
        let (wm, zm) = omega_zeta(modal);
        assert!((wm - 16.5).abs() < 1e-3 && (zm - 0.78).abs() < 1e-3);
        assert!(!modal.clamp);

        let switch = remap_spring(cfg, 1.0, 300.0, 27.0, false);
        let (ws, zs) = omega_zeta(switch);
        assert!((ws - 15.0).abs() < 1e-3 && (zs - 0.78).abs() < 1e-2);
    }

    #[test]
    fn speed_scales_springs_and_durations() {
        let normal = Config::default();
        let snappy = Config { speed: Speed::Snappy, ..normal };
        let relaxed = Config { speed: Speed::Relaxed, ..normal };

        let (wn, _) = omega_zeta(remap_spring(normal, 1.0, 1000.0, 48.0, false));
        let (ws, _) = omega_zeta(remap_spring(snappy, 1.0, 1000.0, 48.0, false));
        let (wr, _) = omega_zeta(remap_spring(relaxed, 1.0, 1000.0, 48.0, false));
        assert!((ws / wn - 1.4).abs() < 1e-3);
        assert!((wr / wn - 0.72).abs() < 1e-3);

        assert!((scale_duration_ms(normal, 150.0) - 172.5).abs() < 1e-3);
        assert!((scale_duration_ms(snappy, 300.0) - (300.0 / 1.4)).abs() < 1e-2);
        assert_eq!(scale_duration_ms(normal, 0.0), 0.0);
        assert_eq!(scale_duration_ms(normal, 2000.0), 2000.0);

        // Delay scaling boundaries: only scales finite 1..=1000ms on non-Normal speeds.
        assert_eq!(scale_delay_ms(normal, 100.0), 100.0);
        assert_eq!(scale_delay_ms(snappy, 0.5), 0.5);
        assert_eq!(scale_delay_ms(snappy, 1.0), 1.0);
        assert!((scale_delay_ms(snappy, 100.0) - (100.0 / 1.4)).abs() < 1e-2);
        assert!((scale_delay_ms(relaxed, 1000.0) - (1000.0 / 0.72)).abs() < 1e-1);
        assert_eq!(scale_delay_ms(snappy, 1001.0), 1001.0);
        assert!(scale_delay_ms(snappy, f32::NAN).is_nan());
        assert_eq!(scale_delay_ms(snappy, f32::INFINITY), f32::INFINITY);
    }

    #[test]
    fn curve_remap_preserves_linear_steps_and_custom_overshoot() {
        assert_eq!(remap_curve(0, [0.0; 4]), None);
        assert_eq!(remap_curve(6, [0.25, 0.0, 0.0, 0.0]), None);
        assert_eq!(remap_curve(5, [0.0, 0.0, 1.0, 1.0]), None);
        assert_eq!(remap_curve(5, [0.34, 1.56, 0.64, 1.0]), None);
        assert_eq!(remap_curve(3, [0.0; 4]), Some(SMOOTH_EASE_OUT));
        assert_eq!(remap_curve(5, [0.2, 0.0, 0.0, 1.0]), Some(SMOOTH_EASE_OUT));
        assert_eq!(remap_curve(5, [0.42, 0.0, 0.58, 1.0]), Some(SMOOTH_EASE_IN_OUT));
        assert_eq!(remap_curve(5, [0.4, 0.0, 1.0, 1.0]), Some(SMOOTH_EASE_IN));
    }

    #[test]
    fn config_pack_roundtrip() {
        for style in [Style::Springy, Style::Calm] {
            for speed in [Speed::Relaxed, Speed::Normal, Speed::Snappy] {
                for bits in 0..8u8 {
                    let cfg = Config {
                        style,
                        speed,
                        smooth_springs: bits & 1 != 0,
                        springify_timed: bits & 2 != 0,
                        smooth_curves: bits & 4 != 0,
                    };
                    assert_eq!(Config::unpack(cfg.pack()), cfg);
                }
            }
        }
    }
}
