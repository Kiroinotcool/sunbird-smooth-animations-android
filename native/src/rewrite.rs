//! Bounds-checked, zero-panic word-stream rewriter for Android Discord Phoenix's
//! native motion engine (`0x658274` / `0x6591a0` / `0x6596c0` in
//! `liblibdiscord_wasm_host.so`).
//!
//! Any unrecognized opcode, anim tag, curve tag, excessive recursion, or truncated
//! payload aborts rewriting and returns `None` so the original Java `int[]` passes
//! through completely untouched.

use crate::motion::{
    self,
    Config,
};

const MAX_ANIM_DEPTH: u32 = 16;
const MAX_SEQUENCE_LEN: u32 = 64;
const MAX_OP16_PAYLOAD: u32 = 16;

const ANIM_TIMING: u32 = 1;
const ANIM_SPRING: u32 = 2;
const ANIM_DECAY: u32 = 3;
const ANIM_DELAY: u32 = 4;
const ANIM_SEQUENCE: u32 = 5;
const ANIM_REPEAT: u32 = 6;
const ANIM_WRAP: u32 = 7;

const CURVE_CUBIC_BEZIER: u32 = 5;
const CURVE_TAG_MAX_EXCL: u32 = 7;

// Spring wire flags (word 5 of Anim::Spring):
// bit 0 = overshootClamping, bit 1 = explicit initial velocity,
// bit 2 = preserve reversal velocity + threshold settle (`0x63fc20` / `0x642b28`).
const SPRING_FLAG_CLAMP: u32 = 1 << 0;
const SPRING_FLAG_THRESHOLD: u32 = 1 << 2;

struct Cursor<'a> {
    words: &'a [i32],
    pos: usize,
}

impl<'a> Cursor<'a> {
    const fn new(words: &'a [i32]) -> Self {
        Self { words, pos: 0 }
    }

    const fn remaining(&self) -> usize {
        self.words.len().saturating_sub(self.pos)
    }

    fn read_i32(&mut self) -> Option<i32> {
        let w = *self.words.get(self.pos)?;
        self.pos += 1;
        Some(w)
    }

    fn read_u32(&mut self) -> Option<u32> {
        self.read_i32().map(i32::cast_unsigned)
    }

    fn read_f32(&mut self) -> Option<f32> {
        self.read_u32().map(f32::from_bits)
    }

    fn copy_n(&mut self, n: usize, out: &mut Vec<i32>) -> Option<()> {
        let end = self.pos.checked_add(n)?;
        let slice = self.words.get(self.pos..end)?;
        out.extend_from_slice(slice);
        self.pos = end;
        Some(())
    }
}

#[inline]
const fn f32_word(v: f32) -> i32 {
    v.to_bits().cast_signed()
}

/// Rewrites an Android Phoenix motion command word stream according to `cfg`.
/// Pass `allow_springify = false` for exit batches (`nativeExitBegin`) so exiting
/// views keep deterministic `Anim::Timing` durations and unmount on time.
/// Returns `Some(rewritten)` only when at least one animation was changed and the
/// entire stream parsed cleanly; otherwise returns `None` (caller passes original).
pub fn rewrite_stream(words: &[i32], cfg: Config, allow_springify: bool) -> Option<Vec<i32>> {
    if words.is_empty() || !cfg.any_enabled() {
        return None;
    }

    let mut cur = Cursor::new(words);
    let mut out = Vec::with_capacity(words.len() + 8);
    let mut changed = false;

    while cur.remaining() > 0 {
        let op = cur.read_u32()?;
        out.push(op.cast_signed());

        match op {
            // 1-word opcodes (opcode only).
            13 | 33 => {}
            // 2-word opcodes (op + 1).
            7 | 9 | 10 | 12 | 19 | 20 | 23 | 25 | 31 => cur.copy_n(1, &mut out)?,
            // 3-word opcodes (op + 2, includes SET = 8).
            1 | 4 | 6 | 8 | 11 | 18 | 26 | 27 | 34 => cur.copy_n(2, &mut out)?,
            // 4-word opcodes (op + 3).
            5 | 17 => cur.copy_n(3, &mut out)?,
            // 6-word opcode (op + 5).
            29 => cur.copy_n(5, &mut out)?,
            // 7-word opcode (op + 6).
            14 => cur.copy_n(6, &mut out)?,

            // Length-prefixed raw word arrays (0x63cc88).
            3 => {
                cur.copy_n(3, &mut out)?;
                let count = cur.read_u32()?;
                out.push(count.cast_signed());
                cur.copy_n(usize::try_from(count).ok()?, &mut out)?;
            }
            16 => {
                cur.copy_n(4, &mut out)?;
                let count = cur.read_u32()?;
                if count > MAX_OP16_PAYLOAD {
                    return None;
                }
                out.push(count.cast_signed());
                cur.copy_n(usize::try_from(count).ok()?, &mut out)?;
            }
            22 => {
                cur.copy_n(2, &mut out)?;
                let count = cur.read_u32()?;
                out.push(count.cast_signed());
                cur.copy_n(usize::try_from(count).ok()?, &mut out)?;
            }

            // Opcodes carrying an Anim spec (0x6591a0).
            2 => {
                cur.copy_n(2, &mut out)?;
                rewrite_anim(&mut cur, &mut out, cfg, 0, allow_springify, false, &mut changed)?;
            }
            15 => {
                cur.copy_n(4, &mut out)?;
                rewrite_anim(&mut cur, &mut out, cfg, 0, allow_springify, false, &mut changed)?;
            }
            21 => {
                cur.copy_n(3, &mut out)?;
                let has_anim = cur.read_u32()?;
                out.push(has_anim.cast_signed());
                if has_anim != 0 {
                    rewrite_anim(&mut cur, &mut out, cfg, 0, allow_springify, false, &mut changed)?;
                }
            }
            24 => {
                cur.copy_n(5, &mut out)?;
                rewrite_anim(&mut cur, &mut out, cfg, 0, allow_springify, false, &mut changed)?;
            }
            28 | 32 => {
                cur.copy_n(3, &mut out)?;
                rewrite_anim(&mut cur, &mut out, cfg, 0, allow_springify, false, &mut changed)?;
            }
            // View/layout transition op: 3 header words + count-prefixed array +
            // 5 optional Anim specs + 1 trailing f32 word (0x658b34..0x659104).
            30 => {
                cur.copy_n(3, &mut out)?;
                let count = cur.read_u32()?;
                out.push(count.cast_signed());
                cur.copy_n(usize::try_from(count).ok()?, &mut out)?;
                for _ in 0..5 {
                    let has_anim = cur.read_u32()?;
                    out.push(has_anim.cast_signed());
                    if has_anim != 0 {
                        rewrite_anim(
                            &mut cur,
                            &mut out,
                            cfg,
                            0,
                            allow_springify,
                            false,
                            &mut changed,
                        )?;
                    }
                }
                cur.copy_n(1, &mut out)?;
            }

            // Unknown opcode from a newer Discord build: pass original batch untouched.
            _ => return None,
        }
    }

    changed.then_some(out)
}

fn rewrite_anim(
    cur: &mut Cursor<'_>,
    out: &mut Vec<i32>,
    cfg: Config,
    depth: u32,
    allow_springify: bool,
    in_repeat: bool,
    changed: &mut bool,
) -> Option<()> {
    if depth > MAX_ANIM_DEPTH {
        return None;
    }

    let tag = cur.read_u32()?;
    match tag {
        ANIM_TIMING => {
            let target_word = cur.read_i32()?;
            let duration_ms = cur.read_f32()?;
            let curve_tag = cur.read_u32()?;
            if curve_tag >= CURVE_TAG_MAX_EXCL {
                return None;
            }
            let p = [
                cur.read_f32()?,
                cur.read_f32()?,
                cur.read_f32()?,
                cur.read_f32()?,
            ];

            let remapped_curve = motion::remap_curve(curve_tag, p);
            let eligible_for_spring = cfg.springify_timed
                && allow_springify
                && !in_repeat
                && remapped_curve.is_some()
                && duration_ms.is_finite()
                && (15.0..=600.0).contains(&duration_ms);

            if eligible_for_spring {
                let sp = motion::timed_to_spring(cfg, duration_ms);
                // Upgrade Anim::Timing (8 words) -> critically-damped clamped Anim::Spring
                // (9 words). Setting bit 2 keeps live velocity on mid-air reversal (`0x63fc20`)
                // and settles by threshold instead of waiting for `6e-9` residual energy.
                out.extend_from_slice(&[
                    ANIM_SPRING.cast_signed(),
                    target_word,
                    f32_word(sp.mass),
                    f32_word(sp.stiffness),
                    f32_word(sp.damping),
                    (SPRING_FLAG_CLAMP | SPRING_FLAG_THRESHOLD).cast_signed(),
                    f32_word(0.001),
                    f32_word(0.02),
                    0,
                ]);
                *changed = true;
                return Some(());
            }

            let new_dur = if !in_repeat && cfg.smooth_curves && remapped_curve.is_some() {
                motion::scale_duration_ms(cfg, duration_ms)
            } else {
                duration_ms
            };
            let (new_curve_tag, new_p) = if cfg.smooth_curves {
                match remapped_curve {
                    Some(bezier) => (CURVE_CUBIC_BEZIER, bezier),
                    None => (curve_tag, p),
                }
            } else {
                (curve_tag, p)
            };

            if new_dur.to_bits() != duration_ms.to_bits()
                || new_curve_tag != curve_tag
                || new_p.map(f32::to_bits) != p.map(f32::to_bits)
            {
                *changed = true;
            }

            out.extend_from_slice(&[
                ANIM_TIMING.cast_signed(),
                target_word,
                f32_word(new_dur),
                new_curve_tag.cast_signed(),
                f32_word(new_p[0]),
                f32_word(new_p[1]),
                f32_word(new_p[2]),
                f32_word(new_p[3]),
            ]);
            Some(())
        }

        ANIM_SPRING => {
            let target_word = cur.read_i32()?;
            let mass = cur.read_f32()?;
            let stiffness = cur.read_f32()?;
            let damping = cur.read_f32()?;
            let flags = cur.read_u32()?;
            let rest_pos = cur.read_i32()?;
            let rest_vel = cur.read_i32()?;
            let init_vel = cur.read_i32()?;

            if cfg.smooth_springs {
                let sp = motion::remap_spring(
                    cfg,
                    mass,
                    stiffness,
                    damping,
                    (flags & SPRING_FLAG_CLAMP) != 0,
                );
                let new_flags = if sp.clamp { flags | SPRING_FLAG_CLAMP } else { flags };
                out.extend_from_slice(&[
                    ANIM_SPRING.cast_signed(),
                    target_word,
                    f32_word(sp.mass),
                    f32_word(sp.stiffness),
                    f32_word(sp.damping),
                    new_flags.cast_signed(),
                    rest_pos,
                    rest_vel,
                    init_vel,
                ]);
                *changed = true;
            } else {
                out.extend_from_slice(&[
                    ANIM_SPRING.cast_signed(),
                    target_word,
                    f32_word(mass),
                    f32_word(stiffness),
                    f32_word(damping),
                    flags.cast_signed(),
                    rest_pos,
                    rest_vel,
                    init_vel,
                ]);
            }
            Some(())
        }

        ANIM_DECAY => {
            out.push(ANIM_DECAY.cast_signed());
            cur.copy_n(5, out)
        }

        ANIM_DELAY => {
            let delay_ms = cur.read_f32()?;
            let new_delay = if !in_repeat {
                motion::scale_delay_ms(cfg, delay_ms)
            } else {
                delay_ms
            };
            if new_delay.to_bits() != delay_ms.to_bits() {
                *changed = true;
            }
            out.push(ANIM_DELAY.cast_signed());
            out.push(f32_word(new_delay));
            rewrite_anim(cur, out, cfg, depth + 1, allow_springify, in_repeat, changed)
        }

        ANIM_SEQUENCE => {
            let count = cur.read_u32()?;
            if count > MAX_SEQUENCE_LEN {
                return None;
            }
            out.push(ANIM_SEQUENCE.cast_signed());
            out.push(count.cast_signed());
            for _ in 0..count {
                // Keep Anim::Timing deterministic inside sequences so step N+1 never stalls.
                rewrite_anim(cur, out, cfg, depth + 1, false, in_repeat, changed)?;
            }
            Some(())
        }

        ANIM_REPEAT => {
            let count = cur.read_i32()?;
            let reverse = cur.read_i32()?;
            out.extend_from_slice(&[ANIM_REPEAT.cast_signed(), count, reverse]);
            rewrite_anim(cur, out, cfg, depth + 1, false, true, changed)
        }

        ANIM_WRAP => {
            out.push(ANIM_WRAP.cast_signed());
            rewrite_anim(cur, out, cfg, depth + 1, allow_springify, in_repeat, changed)
        }

        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::motion::{
        SMOOTH_EASE_OUT,
        Speed,
        Style,
    };

    fn fw(v: f32) -> i32 {
        v.to_bits().cast_signed()
    }

    fn wf(w: i32) -> f32 {
        f32::from_bits(w.cast_unsigned())
    }

    #[test]
    fn rewrites_sunbird_switch_spring_op_exact_layout() {
        // Exact wire format from sunbird's `crates/ui-mobile/src/motion.rs`.
        let words = [
            2, 42, 0, // Op 2 (slot 42, token 0)
            7, // Anim::Wrap
            2, fw(1.0), fw(1.0), fw(300.0), fw(27.0), 0, fw(0.01), fw(2.0), 0,
        ];
        let out = rewrite_stream(&words, Config::default(), true).expect("spring should rewrite");
        assert_eq!(out.len(), words.len());
        assert_eq!(&out[..5], &[2, 42, 0, 7, 2]);
        assert_eq!(out[5], fw(1.0)); // target preserved
        assert_eq!(wf(out[6]), 1.0); // mass
        assert!((wf(out[7]) - 225.0).abs() < 1e-2); // omega=15 => k=225
        assert!((wf(out[8]) - 23.4).abs() < 0.2); // zeta=0.78 => c=23.4
        assert_eq!(out[9], 0); // Springy keeps unclamped
        assert_eq!(&out[10..], &[fw(0.01), fw(2.0), 0]); // rest thresholds & vel preserved
    }

    #[test]
    fn springifies_standalone_timing_and_preserves_exit_sequence_linear_repeat() {
        let cfg = Config::default();
        // Op 2 with Anim::Timing(target=1.0, dur=200ms, QuadOut=3)
        let timing = [2, 7, 0, 1, fw(1.0), fw(200.0), 3, 0, 0, 0, 0];
        let out = rewrite_stream(&timing, cfg, true).expect("timing should springify");
        assert_eq!(out.len(), 3 + 9);
        assert_eq!(out[3], 2); // Anim::Spring
        assert_eq!(out[4], fw(1.0)); // target
        assert_eq!(
            out[8],
            (SPRING_FLAG_CLAMP | SPRING_FLAG_THRESHOLD).cast_signed()
        );

        // Exit batches (`allow_springify = false`) stay Anim::Timing with Smooth bezier.
        let exit_out = rewrite_stream(&timing, cfg, false).expect("exit timing should smooth");
        assert_eq!(exit_out.len(), timing.len());
        assert_eq!(exit_out[3], 1);
        assert_eq!(exit_out[6], CURVE_CUBIC_BEZIER.cast_signed());
        assert_eq!(
            [wf(exit_out[7]), wf(exit_out[8]), wf(exit_out[9]), wf(exit_out[10])],
            SMOOTH_EASE_OUT
        );

        // Linear curve (tag 0) must pass through untouched.
        let linear = [2, 7, 0, 1, fw(1.0), fw(200.0), 0, 0, 0, 0, 0];
        assert!(rewrite_stream(&linear, cfg, true).is_none());

        // Timing inside Anim::Sequence stays Anim::Timing so step N+1 never stalls.
        let seq = [2, 7, 0, 5, 1, 1, fw(1.0), fw(200.0), 3, 0, 0, 0, 0];
        let seq_out = rewrite_stream(&seq, cfg, true).expect("sequence curve should smooth");
        assert_eq!(seq_out.len(), seq.len());
        assert_eq!(seq_out[5], 1);
        assert_eq!(seq_out[8], CURVE_CUBIC_BEZIER.cast_signed());

        // Timing inside Anim::Repeat must NOT springify, but does upgrade curve to Smooth bezier.
        let repeat = [2, 7, 0, 6, -1, 1, 1, fw(1.0), fw(300.0), 3, 0, 0, 0, 0];
        let out = rewrite_stream(&repeat, cfg, true).expect("repeat curve should smooth");
        assert_eq!(out.len(), repeat.len());
        assert_eq!(out[6], 1); // stays Anim::Timing
        assert_eq!(wf(out[8]), 300.0); // repeat period preserved
        assert_eq!(out[9], CURVE_CUBIC_BEZIER.cast_signed());
        assert_eq!(
            [wf(out[10]), wf(out[11]), wf(out[12]), wf(out[13])],
            SMOOTH_EASE_OUT
        );
    }

    #[test]
    fn smooth_curves_only_mode_rewrites_timing_in_place() {
        let cfg = Config {
            springify_timed: false,
            speed: Speed::Snappy,
            ..Default::default()
        };
        let timing = [2, 5, 0, 1, fw(1.0), fw(300.0), 4, 0, 0, 0, 0];
        let out = rewrite_stream(&timing, cfg, true).unwrap();
        assert_eq!(out.len(), timing.len());
        assert_eq!(out[3], 1);
        assert!((wf(out[5]) - (300.0 / 1.4)).abs() < 1e-2);
        assert_eq!(out[6], CURVE_CUBIC_BEZIER.cast_signed());
        assert_eq!(
            [wf(out[7]), wf(out[8]), wf(out[9]), wf(out[10])],
            SMOOTH_EASE_OUT
        );
    }

    #[test]
    fn rewrites_op30_view_transitions_and_preserves_trailing_word() {
        let cfg = Config { style: Style::Calm, ..Default::default() };
        let mut words = vec![
            8, 1, fw(0.5), // Op 8 (SET) before Op 30
            30, 10, 11, 12, 2, 99, 100, // Op 30 + 2-word payload
            1, 2, fw(1.0), fw(1.0), fw(800.0), fw(40.0), 0, fw(0.01), fw(2.0), 0, // slot 0: Spring
            0, // slot 1: none
            1, 1, fw(0.0), fw(180.0), 3, 0, 0, 0, 0, // slot 2: Timing -> Spring
            0, // slot 3: none
            0, // slot 4: none
            fw(0.25), // trailing f32
        ];
        let out = rewrite_stream(&words, cfg, true).expect("op30 should rewrite");
        // Grew by +1 word because slot 2 Timing (8w) became Spring (9w).
        assert_eq!(out.len(), words.len() + 1);
        assert_eq!(&out[..10], &words[..10]);
        assert_eq!(*out.last().unwrap(), fw(0.25));
        // Calm style forces clamp flag on slot 0 spring.
        assert_eq!(out[16], SPRING_FLAG_CLAMP.cast_signed());

        // Verify truncated op30 fails safe (returns None).
        words.pop();
        assert!(rewrite_stream(&words, cfg, true).is_none());
    }

    #[test]
    fn unknown_opcode_or_set_only_passes_through_untouched() {
        let cfg = Config::default();
        assert!(rewrite_stream(&[8, 1, fw(1.0), 13, 33], cfg, true).is_none());
        // Valid spring followed by unknown opcode 99 -> entire batch passes through untouched.
        let mixed = [
            2, 1, 0, 2, fw(1.0), fw(1.0), fw(300.0), fw(27.0), 0, fw(0.01), fw(2.0), 0,
            99, 1, 2,
        ];
        assert!(rewrite_stream(&mixed, cfg, true).is_none());
    }

    #[test]
    fn handles_sequence_delay_and_op21_optional_anim() {
        let cfg = Config { speed: Speed::Snappy, ..Default::default() };
        let words = [
            21, 1, 2, 3, 1, // Op 21 with anim
            4, fw(100.0), // Anim::Delay(100ms)
            5, 2, // Anim::Sequence(2)
            3, 1, fw(500.0), fw(0.998), fw(0.0), fw(100.0), // Decay (untouched)
            2, fw(1.0), fw(1.0), fw(500.0), fw(35.0), 0, fw(0.01), fw(2.0), 0, // Spring
        ];
        let out = rewrite_stream(&words, cfg, true).unwrap();
        assert_eq!(out.len(), words.len());
        assert!((wf(out[6]) - (100.0 / 1.4)).abs() < 1e-2); // delay scaled
        assert_eq!(&out[9..15], &words[9..15]); // decay untouched
        assert_ne!(out[18], words[18]); // spring stiffness remapped
    }

    #[test]
    fn parses_variable_payloads_secondary_anim_ops_and_limits() {
        let cfg = Config::default();
        let spring = [2, fw(1.0), fw(1.0), fw(300.0), fw(27.0), 0, fw(0.01), fw(2.0), 0];

        // Length-prefixed ops (3, 16, 22) followed by Op 2 spring must stay aligned.
        let mut batch = vec![
            3, 1, 2, 3, 2, 10, 20, // Op 3: 3 header + count=2 + 2 payload
            16, 1, 2, 3, 4, 2, 30, 40, // Op 16: 4 header + count=2 + 2 payload
            22, 1, 2, 3, 50, 60, 70, // Op 22: 2 header + count=3 + 3 payload
            2, 9, 0, // Op 2 + spring
        ];
        batch.extend_from_slice(&spring);
        let out = rewrite_stream(&batch, cfg, true).expect("prefixed ops + op 2 should parse");
        assert_eq!(out.len(), batch.len());
        assert_eq!(&out[..25], &batch[..25]);
        assert_ne!(out[28], batch[28]); // spring stiffness remapped

        // Op 16 exceeding MAX_OP16_PAYLOAD (17 > 16) fails safe.
        let mut bad_op16 = vec![16, 1, 2, 3, 4, 17];
        bad_op16.extend([0; 17]);
        bad_op16.extend([2, 9, 0]);
        bad_op16.extend_from_slice(&spring);
        assert!(rewrite_stream(&bad_op16, cfg, true).is_none());

        // Secondary Anim-carrying ops (15, 24, 28, 32) rewrite their trailing Anim spec.
        let headers: [&[i32]; 4] = [
            &[15, 1, 2, 3, 4],
            &[24, 1, 2, 3, 4, 5],
            &[28, 1, 2, 3],
            &[32, 1, 2, 3],
        ];
        for hdr in headers {
            let mut w = hdr.to_vec();
            w.extend_from_slice(&spring);
            let rewritten = rewrite_stream(&w, cfg, true).expect("secondary anim op should rewrite");
            assert_eq!(rewritten.len(), w.len());
            assert_eq!(&rewritten[..hdr.len()], hdr);
            assert_ne!(rewritten[hdr.len() + 3], w[hdr.len() + 3]);
        }

        // Recursion depth 16 succeeds; depth 17 (> MAX_ANIM_DEPTH) fails safe.
        for (wraps, expect_some) in [(16usize, true), (17usize, false)] {
            let mut nested = vec![2, 1, 0];
            nested.extend(std::iter::repeat_n(ANIM_WRAP.cast_signed(), wraps));
            nested.extend_from_slice(&spring);
            assert_eq!(rewrite_stream(&nested, cfg, true).is_some(), expect_some);
        }
    }
}
