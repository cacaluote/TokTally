use rune::{Anim, Color, Cursor, Curve, Easing, El, Spring, Transition, col, el, row, text};

use crate::desktop;
use crate::state::{AppState, StartupPhase};
use crate::theme::AppTheme;

/// Renders the one-time cold-start brand splash overlay above the main shell.
///
/// - `SplashIntro` mounts the opaque themed backdrop on Frame 0 so the window opens cleanly with
///   zero flash.
/// - `SplashHold` mounts the TokTally brand emblem, soft tricolor ambient glow, wordmark, and
///   tagline in an animated commit so GPU springs and staggered fades play at monitor refresh rate.
/// - Transitioning to `Ready` (either automatically after ~750 ms or immediately on click) unmounts
///   the overlay with a crisp slight zoom + dissolve (`240 ms`) while Dashboard tiers settle below.
pub fn build_splash(s: &AppState, t: &AppTheme, layer: &mut Vec<El>) {
    if s.startup_phase == StartupPhase::Ready {
        return;
    }
    let k = &t.kit;

    let mut backdrop = el()
        .key("startup-splash")
        .pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0))
        .center()
        .fill(k.c.bg_base)
        .cursor(Cursor::Pointer)
        .on_press(|st: &mut AppState| st.dismiss_startup_splash())
        .transition(Transition::asymmetric(
            Transition::identity(),
            Transition::scale(1.035),
        ))
        .transition_motion(Anim::INSTANT, Curve::tween(0.24, Easing::EASE_IN_OUT));

    if s.startup_phase == StartupPhase::SplashHold {
        // Soft tricolor ambient aura centered behind the 64x64 brand emblem, subtly echoing
        // Codex cobalt (matching the sculptural T ribbon), Antigravity emerald, and Claude amber.
        let (cobalt_a, emerald_a, amber_a) = if t.dark {
            (0.22, 0.15, 0.10)
        } else {
            (0.15, 0.10, 0.07)
        };
        let smooth_glow = |c: Color, peak: f32| {
            [
                (0.0, c.alpha(peak)),
                (0.28, c.alpha(peak * 0.55)),
                (0.56, c.alpha(peak * 0.18)),
                (0.80, c.alpha(peak * 0.035)),
                (1.0, Color::TRANSPARENT),
            ]
        };

        let aura = el()
            .key("splash-aura")
            .size(480.0, 360.0)
            .absolute(0.0, 0.0)
            .transition(Transition::scale(0.76).allow_small_scale())
            .transition_motion(Curve::tween(0.36, Easing::EASE_OUT), Anim::INSTANT)
            .child(
                el().size(280.0, 280.0)
                    .absolute(100.0, 6.5)
                    .radial_gradient([0.5, 0.5], 140.0, smooth_glow(t.codex, cobalt_a)),
            )
            .child(
                el().size(220.0, 220.0)
                    .absolute(166.0, 56.0)
                    .radial_gradient([0.5, 0.5], 110.0, smooth_glow(t.agy, emerald_a)),
            )
            .child(
                el().size(196.0, 196.0)
                    .absolute(106.0, 32.0)
                    .radial_gradient([0.5, 0.5], 98.0, smooth_glow(t.claude, amber_a)),
            );

        let brand_icon = el()
            .key("splash-brand-icon")
            .size(64.0, 64.0)
            .pixels(desktop::brand_icon_pixels())
            .drop_shadow(
                0.0,
                10.0,
                24.0,
                Color::BLACK.alpha(if t.dark { 0.52 } else { 0.18 }),
            )
            .drop_shadow(
                0.0,
                0.0,
                26.0,
                t.codex.alpha(if t.dark { 0.30 } else { 0.18 }),
            )
            .transition(Transition::scale(0.84).allow_small_scale())
            .transition_motion(Spring::new(0.30, 0.08), Anim::INSTANT)
            .transition_opacity_motion(Curve::tween(0.18, Easing::EASE_OUT), Anim::INSTANT);

        let wordmark = text("TokTally")
            .key("splash-wordmark")
            .font(t.title_font(22.0))
            .color(k.c.text_base)
            .transition(Transition::offset(0.0, 10.0).combined(Transition::opacity()))
            .transition_motion(Curve::tween(0.24, Easing::EASE_OUT), Anim::INSTANT)
            .enter_delay(0.055);

        let dot = |c: Color| el().size(4.5, 4.5).radius(2.5).fill(c);
        let tagline = row()
            .key("splash-tagline")
            .gap(7.0)
            .items_center()
            .transition(Transition::offset(0.0, 8.0).combined(Transition::opacity()))
            .transition_motion(Curve::tween(0.22, Easing::EASE_OUT), Anim::INSTANT)
            .enter_delay(0.105)
            .child(
                row()
                    .gap(4.0)
                    .items_center()
                    .child(dot(t.claude))
                    .child(dot(t.codex))
                    .child(dot(t.agy)),
            )
            .child(
                text("本地编程应用用量统计")
                    .font(t.body_font(12.0))
                    .color(k.c.text_muted),
            );

        let hero_stack = col()
            .key("splash-hero-stack")
            .items_center()
            .gap(14.0)
            .child(brand_icon)
            .child(col().items_center().gap(6.0).child(wordmark).child(tagline));

        let stage = el()
            .key("splash-stage")
            .size(480.0, 360.0)
            .center()
            .child(aura)
            .child(hero_stack);

        backdrop = backdrop.child(stage);
    }

    layer.push(backdrop);
}
