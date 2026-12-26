use crate::state::{FreshnessStatus, RunOutcome, TransferStatus};
use gpui::prelude::FluentBuilder as _;
use gpui::*;
use gpui_component::theme::Theme;
use gpui_component::StyledExt as _;

pub const MONO_FONT: &str = "Cascadia Mono";

/// Apple-inspired layered dark palette (WWDC Fluid Interfaces & HIG Dark Mode).
/// Every foreground token maintains >= 4.5:1 WCAG AA contrast against both
/// `surface()` and `surface_elevated()`.
pub struct Palette;

impl Palette {
    pub fn canvas() -> Hsla {
        rgb(0x0B0D11).into()
    }
    pub fn sidebar() -> Hsla {
        rgb(0x10131A).into()
    }
    pub fn surface() -> Hsla {
        rgb(0x161A23).into()
    }
    pub fn surface_elevated() -> Hsla {
        rgb(0x1C212C).into()
    }
    pub fn surface_hover() -> Hsla {
        rgb(0x222836).into()
    }
    pub fn surface_active() -> Hsla {
        rgb(0x283042).into()
    }
    pub fn border() -> Hsla {
        rgb(0x252B38).into()
    }
    pub fn border_strong() -> Hsla {
        rgb(0x363F52).into()
    }
    pub fn ink_primary() -> Hsla {
        rgb(0xF3F6FA).into()
    }
    pub fn ink_secondary() -> Hsla {
        rgb(0xA6B2C4).into()
    }
    /// #8492A8: 5.52:1 on surface (#161A23), 5.11:1 on surface_elevated (#1C212C), 6.17:1 on canvas.
    pub fn ink_muted() -> Hsla {
        rgb(0x8492A8).into()
    }
    /// Apple system blue calibrated for >= 4.5:1 contrast with white text (4.88:1).
    pub fn accent() -> Hsla {
        rgb(0x1E6BE6).into()
    }
    pub fn accent_hover() -> Hsla {
        rgb(0x2E7CF6).into()
    }
    pub fn accent_active() -> Hsla {
        rgb(0x1858C2).into()
    }
    /// MEGA crimson reserved for brand mark & destructive confirmations (5.31:1 with white).
    pub fn mega_red() -> Hsla {
        rgb(0xCF2432).into()
    }
    pub fn mega_red_hover() -> Hsla {
        rgb(0xE12D39).into()
    }
    pub fn fresh_bg() -> Hsla {
        rgb(0x0F2B1E).into()
    }
    pub fn fresh_border() -> Hsla {
        rgb(0x1E563B).into()
    }
    pub fn fresh_ink() -> Hsla {
        rgb(0x4ADE80).into()
    }
    pub fn due_bg() -> Hsla {
        rgb(0x2F220D).into()
    }
    pub fn due_border() -> Hsla {
        rgb(0x634517).into()
    }
    pub fn due_ink() -> Hsla {
        rgb(0xFBBF24).into()
    }
    pub fn danger_bg() -> Hsla {
        rgb(0x2E1217).into()
    }
    pub fn danger_border() -> Hsla {
        rgb(0x69222C).into()
    }
    pub fn danger_ink() -> Hsla {
        rgb(0xF87171).into()
    }
    pub fn info_bg() -> Hsla {
        rgb(0x11223A).into()
    }
    pub fn info_border() -> Hsla {
        rgb(0x20457A).into()
    }
    pub fn info_ink() -> Hsla {
        rgb(0x60A5FA).into()
    }
}

/// Syncs `gpui_component::Theme` tokens with `Palette` so stock buttons, inputs,
/// switches, dialogs, and modal scrims share one cohesive Apple-inspired dark hierarchy.
pub fn apply_app_theme(cx: &mut App) {
    let theme = Theme::global_mut(cx);
    theme.mono_font_family = SharedString::from(MONO_FONT);

    let c = &mut theme.colors;
    c.background = Palette::surface();
    c.foreground = Palette::ink_primary();
    c.muted_foreground = Palette::ink_muted();
    c.popover = Palette::surface_elevated();
    c.popover_foreground = Palette::ink_primary();
    c.border = Palette::border();
    c.input = Palette::border_strong();
    c.ring = Palette::info_ink();
    c.overlay = rgba(0x000000A6).into();

    c.primary = Palette::accent();
    c.primary_hover = Palette::accent_hover();
    c.primary_active = Palette::accent_active();
    c.primary_foreground = gpui::white();

    c.secondary = Palette::surface_elevated();
    c.secondary_hover = Palette::surface_hover();
    c.secondary_active = Palette::surface_active();
    c.secondary_foreground = Palette::ink_primary();

    c.danger = Palette::mega_red();
    c.danger_hover = Palette::mega_red_hover();
    c.danger_active = rgb(0xA81D29).into();
    c.danger_foreground = gpui::white();

    c.accent = Palette::surface_hover();
    c.accent_foreground = Palette::ink_primary();
    c.muted = Palette::surface_elevated();

    c.switch = Palette::border_strong();
    c.switch_thumb = gpui::white();

    c.scrollbar = rgba(0x00000000).into();
    c.scrollbar_thumb = rgba(0x8492A855).into();
    c.scrollbar_thumb_hover = rgba(0xA6B2C499).into();
}

pub fn card() -> Div {
    div()
        .bg(Palette::surface())
        .border_1()
        .border_color(Palette::border())
        .rounded(px(14.0))
        .p(px(18.0))
}

pub fn status_pill(label: impl Into<SharedString>, bg: Hsla, border: Hsla, ink: Hsla) -> Div {
    div()
        .flex_shrink_0()
        .h_flex()
        .items_center()
        .gap(px(6.0))
        .px(px(10.0))
        .py(px(3.0))
        .rounded(px(999.0))
        .bg(bg)
        .border_1()
        .border_color(border)
        .child(div().size(px(6.0)).rounded_full().bg(ink))
        .child(
            div()
                .text_xs()
                .font_weight(FontWeight::MEDIUM)
                .text_color(ink)
                .child(label.into()),
        )
}

pub fn freshness_pill(status: FreshnessStatus, label_override: Option<&'static str>) -> Div {
    let (bg, border, ink) = match status {
        FreshnessStatus::Fresh => (Palette::fresh_bg(), Palette::fresh_border(), Palette::fresh_ink()),
        FreshnessStatus::DueSoon => (Palette::due_bg(), Palette::due_border(), Palette::due_ink()),
        FreshnessStatus::Overdue => (
            Palette::danger_bg(),
            Palette::danger_border(),
            Palette::danger_ink(),
        ),
    };
    status_pill(label_override.unwrap_or(status.label()), bg, border, ink)
}

pub fn outcome_pill(outcome: RunOutcome) -> Div {
    let (bg, border, ink) = match outcome {
        RunOutcome::Success => (Palette::fresh_bg(), Palette::fresh_border(), Palette::fresh_ink()),
        RunOutcome::Skipped2Fa => (Palette::due_bg(), Palette::due_border(), Palette::due_ink()),
        RunOutcome::Failed => (
            Palette::danger_bg(),
            Palette::danger_border(),
            Palette::danger_ink(),
        ),
    };
    status_pill(outcome.label(), bg, border, ink)
}

pub fn transfer_pill(status: TransferStatus) -> Div {
    let (bg, border, ink) = match status {
        TransferStatus::Completed => (
            Palette::fresh_bg(),
            Palette::fresh_border(),
            Palette::fresh_ink(),
        ),
        TransferStatus::Running => (Palette::info_bg(), Palette::info_border(), Palette::info_ink()),
        TransferStatus::Failed => (
            Palette::danger_bg(),
            Palette::danger_border(),
            Palette::danger_ink(),
        ),
    };
    status_pill(status.label(), bg, border, ink)
}

pub fn progress_bar(ratio: f32, fill: Hsla, height: f32) -> Div {
    let pct = ratio.clamp(0.0, 1.0);
    div()
        .w_full()
        .h(px(height))
        .rounded_full()
        .bg(Palette::surface_elevated())
        .overflow_hidden()
        .child(
            div()
                .h_full()
                .w(relative(pct))
                .rounded_full()
                .bg(fill),
        )
}

pub fn field_row(label: &'static str, input: impl IntoElement) -> Div {
    div()
        .v_flex()
        .gap(px(5.0))
        .child(
            div()
                .text_xs()
                .font_weight(FontWeight::MEDIUM)
                .text_color(Palette::ink_secondary())
                .child(label),
        )
        .child(input)
}

pub fn error_callout(message: impl Into<SharedString>) -> Div {
    div()
        .p(px(10.0))
        .rounded(px(8.0))
        .bg(Palette::danger_bg())
        .border_1()
        .border_color(Palette::danger_border())
        .text_xs()
        .text_color(Palette::danger_ink())
        .child(message.into())
}

/// Safe single-line truncated text helper for GPUI: always wraps `.flex_1().min_w_0().truncate()`
/// inside a full-width row flex (`w_full().h_flex()`) so Taffy never collapses text to `...`.
pub fn truncated_line(text: impl Into<SharedString>, color: Hsla, bold: bool) -> Div {
    div().w_full().h_flex().child(
        div()
            .flex_1()
            .min_w_0()
            .truncate()
            .text_xs()
            .when(bold, |el| el.font_weight(FontWeight::MEDIUM))
            .text_color(color)
            .child(text.into()),
    )
}
