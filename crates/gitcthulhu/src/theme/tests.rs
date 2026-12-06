use core::prelude::v1::test;

use gpui_kit::component::scroll::ScrollbarMode;
use gpui_kit::component::{Theme, ThemeMode};
use gpui_kit::{TestAppContext, px};

use super::*;
use crate::settings;
use crate::test_support::geometry::init_visual;

#[test]
fn argb_conversion_keeps_alpha_and_channels() {
    let c = argb_to_hsla(0xAA566F5A).to_rgb();
    assert!((c.a - 170. / 255.).abs() < 1e-3, "alpha is the top byte");
    assert!((c.r - 0x56 as f32 / 255.).abs() < 1e-3, "red");
    assert!((c.g - 0x6F as f32 / 255.).abs() < 1e-3, "green");
    assert!((c.b - 0x5A as f32 / 255.).abs() < 1e-3, "blue");
}

#[test]
fn builtin_tables_match_the_gitnuro_values() {
    let dark = builtin::dark();
    assert!(!dark.is_light, "dark is not light");
    assert_eq!(dark.primary, argb_to_hsla(0xFF0169CB), "dark primary");
    assert_eq!(dark.background, argb_to_hsla(0xFF0F0F0F), "dark background");
    assert_eq!(dark.surface, argb_to_hsla(0xFF1F1F22), "dark surface");
    let light = builtin::light();
    assert!(light.is_light, "light is light");
    assert_eq!(
        light.on_primary,
        argb_to_hsla(0xFFFFFFFF),
        "light onPrimary is masked to white"
    );
    assert_eq!(
        light.background_selected,
        argb_to_hsla(0xC0CEE1F2),
        "light backgroundSelected keeps its alpha"
    );
    assert_eq!(builtin::DARK_ARGB.len(), 28, "28 colour tokens");
    assert_eq!(builtin::LIGHT_ARGB.len(), 28, "28 colour tokens");
}

#[test]
fn builtin_tables_define_every_token() {
    let keys = |table: &[(&'static str, u32)]| table.iter().map(|(k, _)| *k).collect::<Vec<_>>();
    for table in [
        builtin::LIGHT_ARGB,
        builtin::GITHUB_LIGHT_ARGB,
        builtin::GITHUB_DARK_ARGB,
        builtin::GITKRAKEN_LIGHT_ARGB,
        builtin::GITKRAKEN_DARK_ARGB,
    ] {
        assert_eq!(
            keys(table),
            keys(builtin::DARK_ARGB),
            "a key missing from a table would silently take the Dark value"
        );
    }
}

/// WCAG relative luminance of an opaque colour.
fn luminance(color: Hsla) -> f32 {
    let rgb = color.to_rgb();
    let linear = |v: f32| {
        if v <= 0.04045 {
            v / 12.92
        } else {
            ((v + 0.055) / 1.055).powf(2.4)
        }
    };
    0.2126 * linear(rgb.r) + 0.7152 * linear(rgb.g) + 0.0722 * linear(rgb.b)
}

/// WCAG contrast ratio of two opaque colours.
fn contrast(a: Hsla, b: Hsla) -> f32 {
    let (a, b) = (luminance(a), luminance(b));
    (a.max(b) + 0.05) / (a.min(b) + 0.05)
}

#[test]
fn builtin_themes_read_on_their_grounds() {
    for kind in ThemeKind::ALL {
        let Some(t) = builtin::tokens(kind) else {
            assert_eq!(kind, ThemeKind::Custom, "only Custom has no table");
            continue;
        };
        let name = kind.label();
        assert_eq!(
            t.is_light,
            luminance(t.background) > 0.5,
            "{name}: the scheme follows the background"
        );
        for (text, ground, least, what) in [
            (t.on_background, t.background, 7., "text on the background"),
            (t.on_background, t.surface, 7., "text on the surface"),
            (
                t.on_background_secondary,
                t.background,
                4.5,
                "secondary text",
            ),
            (t.on_primary, t.primary, 4.5, "a primary button's label"),
            (t.on_primary, t.error, 4.5, "an Unstage button's label"),
            (t.on_error, t.error, 4.5, "an error button's label"),
            (t.on_secondary, t.secondary, 4.5, "a warning toast's icon"),
            (t.primary_variant, t.surface, 4.5, "a link in a dialog"),
            (t.primary_variant, t.background, 4.5, "a link in a list"),
        ] {
            let ratio = contrast(text, ground);
            assert!(ratio >= least, "{name}: {what} has contrast {ratio:.2}");
        }
        assert_ne!(
            t.primary, t.background_selected,
            "{name}: a Stage button shows on a selected row"
        );
    }
}

#[test]
fn builtin_themes_show_their_icons_and_their_graph() {
    for kind in ThemeKind::ALL {
        // Gitnuro's Light theme is its values verbatim (07 §13.1): its conflict icon, three of its lanes and its
        // remote chip are below 3:1 on the white background.
        if kind == ThemeKind::Light {
            continue;
        }
        let Some(t) = builtin::tokens(kind) else {
            continue;
        };
        let name = kind.label();
        let palette = builtin::palette(kind, &t);
        let mut graphics = vec![
            (t.add_file, "the added icon".to_owned()),
            (t.deleted_file, "the deleted icon".to_owned()),
            (t.modified_file, "the modified icon".to_owned()),
            (t.conflicting_file, "the conflict icon".to_owned()),
            // The cloud icon of a remote chip is drawn in the background's colour on it.
            (palette.remote_chip, "the remote chip".to_owned()),
        ];
        // A lane's line, and the branch or tag icon drawn in the background's colour on it.
        graphics.extend(
            palette
                .lanes
                .iter()
                .enumerate()
                .map(|(lane, color)| (*color, format!("lane {lane}"))),
        );
        for (color, what) in graphics {
            let ratio = contrast(color, t.background);
            assert!(ratio >= 3., "{name}: {what} has contrast {ratio:.2}");
        }
    }
}

/// The hue of `color` in degrees.
fn hue(color: Hsla) -> f32 {
    color.h * 360.
}

/// The themes this project maps from another application's colours and holds to every contrast floor.
const MAPPED: [ThemeKind; 4] = [
    ThemeKind::GitHubLight,
    ThemeKind::GitHubDark,
    ThemeKind::GitKrakenLight,
    ThemeKind::GitKrakenDark,
];

/// `top` as it looks drawn over the opaque `ground`.
fn over(top: Hsla, ground: Hsla) -> Hsla {
    let (t, g) = (Rgba::from(top), Rgba::from(ground));
    let mix = |t: f32, g: f32| t * top.a + g * (1. - top.a);
    Hsla::from(Rgba {
        r: mix(t.r, g.r),
        g: mix(t.g, g.g),
        b: mix(t.b, g.b),
        a: 1.,
    })
}

#[test]
fn mapped_themes_show_code_on_every_ground_of_a_diff() {
    for kind in MAPPED {
        let name = kind.label();
        let t = builtin::tokens(kind).expect("a built-in theme");
        // A changed line is drawn over the background, a changed word over its line.
        let added = over(t.diff_line_added, t.background);
        let removed = over(t.diff_line_removed, t.background);
        let grounds = [
            (t.background, "a context line"),
            (added, "an added line"),
            (removed, "a removed line"),
            (over(t.diff_content_added, added), "an added word"),
            (over(t.diff_content_removed, removed), "a removed word"),
        ];
        for (text, token) in [
            (t.on_background, "plain code"),
            (t.diff_keyword, "a keyword"),
            (t.diff_annotation, "an annotation"),
            (t.diff_comment, "a comment"),
        ] {
            for (ground, what) in grounds {
                let ratio = contrast(text, ground);
                assert!(
                    ratio >= 4.5,
                    "{name}: {token} on {what} has contrast {ratio:.2}"
                );
            }
        }
    }
}

#[test]
fn mapped_themes_bring_their_own_terminal_colours() {
    for kind in MAPPED {
        let name = kind.label();
        let t = builtin::tokens(kind).expect("a built-in theme");
        let ansi = builtin::palette(kind, &t).ansi;
        for (ix, color) in ansi.iter().enumerate() {
            let ratio = contrast(*color, t.background);
            assert!(
                ratio >= 4.5,
                "{name}: SGR 3{} text has contrast {ratio:.2}",
                ix + 1
            );
        }
        // Six hues, each its own: a syntax or status colour standing in would repeat one (GitHub's keywords are
        // red, which made its cyan a second red).
        for (a, first) in ansi.iter().enumerate() {
            for (b, second) in ansi.iter().enumerate().skip(a + 1) {
                let apart = (hue(*first) - hue(*second)).abs();
                let apart = apart.min(360. - apart);
                assert!(
                    apart >= 15.,
                    "{name}: SGR 3{} and SGR 3{} are {apart:.0} degrees of hue apart",
                    a + 1,
                    b + 1
                );
            }
        }
    }
}

#[test]
fn gitnuro_and_custom_themes_keep_their_stand_in_terminal_colours() {
    let dark = builtin::dark();
    let palette = builtin::palette(ThemeKind::Dark, &dark);
    assert_eq!(
        palette.ansi,
        [
            dark.error,
            dark.add_file,
            dark.conflicting_file,
            palette.lanes[0],
            palette.lanes[5],
            dark.diff_keyword
        ],
        "red, green, yellow and cyan from the tokens, blue and magenta from the lanes"
    );
    let custom = parse_custom(r#"{"error":"FF112233","diffKeyword":"FF445566"}"#).expect("valid");
    let palette = builtin::palette(ThemeKind::Custom, &custom);
    assert_eq!(
        (palette.ansi[0], palette.ansi[5]),
        (argb_to_hsla(0xFF112233), argb_to_hsla(0xFF445566)),
        "a custom theme's own colours"
    );
}

#[test]
fn theme_names_are_stable_in_the_settings_file() {
    for (kind, name) in [
        (ThemeKind::Dark, "Dark"),
        (ThemeKind::Light, "Light"),
        (ThemeKind::GitHubLight, "GitHubLight"),
        (ThemeKind::GitHubDark, "GitHubDark"),
        (ThemeKind::GitKrakenLight, "GitKrakenLight"),
        (ThemeKind::GitKrakenDark, "GitKrakenDark"),
        (ThemeKind::Custom, "Custom"),
    ] {
        let json = serde_json::Value::String(name.into());
        assert_eq!(
            serde_json::to_value(kind).expect("a unit variant"),
            json,
            "written as its name"
        );
        assert_eq!(
            serde_json::from_value::<ThemeKind>(json).expect("a known name"),
            kind,
            "read back from its name"
        );
    }
    assert_eq!(
        ThemeKind::ALL.len(),
        7,
        "the menu lists every theme checked above"
    );
}

#[test]
fn derived_colours_follow_the_formulas() {
    let dark = builtin::dark();
    assert_eq!(
        dark.divider(),
        dark.primary_variant.alpha(0.2),
        "divider is primaryVariant @ 20 %"
    );
    assert_eq!(
        dark.field_border(),
        dark.on_background_secondary.alpha(0.4),
        "field border @ 40 %"
    );
    assert_eq!(
        dark.field_border_disabled().a,
        0.2,
        "disabled border @ 20 %"
    );
    assert_eq!(dark.disabled_content().a, 0.5, "disabled content @ 50 %");
    assert_eq!(dark.menu_icon().a, 0.8, "menu icon @ 80 %");
    assert_eq!(dark.hover_layer().a, 0.04, "hover layer @ 4 %");
    assert_eq!(dark.press_layer().a, 0.10, "dark press layer @ 10 %");
    assert_eq!(
        builtin::light().press_layer().a,
        0.12,
        "light press layer @ 12 %"
    );
    assert!(dark.hover_layer().l > 0.9, "dark hover layer is white");
    assert!(
        builtin::light().hover_layer().l < 0.1,
        "light hover layer is black"
    );
}

#[test]
fn custom_theme_parses_partial_json_over_dark() {
    let tokens =
        parse_custom(r##"{"primary":"FF112233","isLight":true,"background":"#FFFFFFFF"}"##)
            .expect("valid custom theme");
    assert_eq!(
        tokens.primary,
        argb_to_hsla(0xFF112233),
        "given key is used"
    );
    assert!(tokens.is_light, "isLight is read");
    assert_eq!(
        tokens.surface,
        builtin::dark().surface,
        "missing keys fall back to dark"
    );
    assert!(
        parse_custom("not json").is_err(),
        "invalid JSON is an error"
    );
    assert!(parse_custom("[1]").is_err(), "a non-object is an error");
}

#[gpui_kit::test]
fn theme_switch_updates_tokens(cx: &mut TestAppContext) {
    init_visual(cx);
    cx.update(|cx| {
        assert_eq!(
            cx.tokens().background,
            builtin::dark().background,
            "starts dark"
        );
        assert!(Theme::global(cx).is_dark(), "kit theme starts dark");

        apply(cx, ThemeKind::Light, "").expect("light applies");
        assert_eq!(
            cx.tokens().background,
            builtin::light().background,
            "tokens are light"
        );
        assert_eq!(cx.theme_g().kind, ThemeKind::Light, "kind is light");
        assert_eq!(Theme::global(cx).mode, ThemeMode::Light, "kit mode follows");
        assert_eq!(
            Theme::global(cx).colors.background,
            builtin::light().background,
            "kit background is the light token"
        );
        assert_eq!(
            Theme::global(cx).colors.primary,
            builtin::light().primary,
            "kit primary is mapped"
        );

        let err = apply(cx, ThemeKind::Custom, "garbage").expect_err("bad custom theme");
        assert!(!err.0.is_empty(), "the error explains the problem");
        assert_eq!(
            cx.theme_g().kind,
            ThemeKind::Dark,
            "an unusable custom theme falls back to dark"
        );

        apply(
            cx,
            ThemeKind::Custom,
            r#"{"primary":"FF010203","isLight":false}"#,
        )
        .expect("custom applies");
        assert_eq!(cx.theme_g().kind, ThemeKind::Custom, "custom is active");
        assert_eq!(
            cx.tokens().primary,
            argb_to_hsla(0xFF010203),
            "custom token is used"
        );
        assert_eq!(
            cx.theme_g().palette,
            builtin::palette(ThemeKind::Custom, cx.tokens()),
            "a custom theme draws the graph in Gitnuro's colours and the terminal in its own"
        );

        apply(cx, ThemeKind::GitKrakenDark, "").expect("GitKraken Dark applies");
        assert_eq!(cx.theme_g().kind, ThemeKind::GitKrakenDark, "kind follows");
        assert_eq!(
            cx.tokens().background,
            argb_to_hsla(0xFF1C1E23),
            "GitKraken's app background"
        );
        assert!(Theme::global(cx).is_dark(), "a dark theme: kit mode dark");
        assert_eq!(
            cx.lane(1),
            argb_to_hsla(0xFF0669F7),
            "the graph is drawn in GitKraken's lane colours"
        );

        apply(cx, ThemeKind::GitHubLight, "").expect("GitHub Light applies");
        assert_eq!(
            Theme::global(cx).mode,
            ThemeMode::Light,
            "a light theme: kit mode light"
        );
        assert_eq!(
            Theme::global(cx).colors.background,
            argb_to_hsla(0xFFFFFFFF),
            "GitHub's canvas reaches the kit"
        );
    });
}

#[gpui_kit::test]
fn settings_changes_retheme(cx: &mut TestAppContext) {
    init_visual(cx);
    cx.update(|cx| settings::update(cx, |s| s.theme = ThemeKind::Light));
    cx.update(|cx| {
        assert_eq!(
            cx.theme_g().kind,
            ThemeKind::Light,
            "the observer applied the new theme"
        );
        settings::update(cx, |s| s.scale = 2.0);
    });
    cx.update(|cx| {
        assert_eq!(
            Theme::global(cx).font_size,
            px(28.),
            "scale 2.0 doubles the rem base"
        )
    });
}

#[gpui_kit::test]
fn kit_map_sets_scrollbar_always(cx: &mut TestAppContext) {
    init_visual(cx);
    cx.update(|cx| {
        let theme = Theme::global(cx);
        assert_eq!(
            theme.scrollbar_mode,
            ScrollbarMode::Always,
            "Gitnuro scrollbars are always visible"
        );
        assert_eq!(theme.font_family.as_ref(), "Inter", "UI font");
        assert_eq!(
            theme.mono_font_family.as_ref(),
            "GeistMono NFM",
            "mono font"
        );
        assert_eq!(theme.font_size, px(14.), "rem base at scale 1");
        assert_eq!(theme.mono_font_size, px(13.), "mono size");
        assert_eq!(theme.radius, px(4.), "radius");
        assert_eq!(theme.radius_lg, px(8.), "large radius");
        let tokens = builtin::dark();
        assert_eq!(
            theme.colors.scrollbar_thumb, tokens.normal_scrollbar,
            "thumb colour"
        );
        assert_eq!(
            theme.colors.scrollbar_thumb_hover, tokens.hover_scrollbar,
            "hover thumb colour"
        );
        assert_eq!(theme.colors.overlay, tokens.dialog_overlay, "dialog scrim");
        assert_eq!(
            theme.colors.list_active, tokens.background_selected,
            "selected rows"
        );
        assert_eq!(theme.colors.accent, tokens.primary_variant, "accent");
    });
}

#[test]
fn lanes_repeat_after_the_palette() {
    let palette = |kind| builtin::palette(kind, &builtin::tokens(kind).expect("a built-in theme"));
    let gitnuro = palette(ThemeKind::Dark);
    assert_eq!(gitnuro.lanes.len(), 6, "Gitnuro's six lane colours");
    assert_eq!(gitnuro.lanes[0], argb_to_hsla(0xFF42A5F5), "lane 0");
    assert_eq!(gitnuro.lane(6), gitnuro.lane(0), "lane 6 repeats lane 0");
    assert_eq!(
        palette(ThemeKind::Light).lanes,
        gitnuro.lanes,
        "Gitnuro's lanes are the same in its light theme"
    );

    let gitkraken = palette(ThemeKind::GitKrakenDark);
    assert_eq!(gitkraken.lanes.len(), 10, "GitKraken's ten graph colours");
    assert_eq!(gitkraken.lane(9), argb_to_hsla(0xFF2ECE9D), "graph-color-9");
    assert_eq!(gitkraken.lane(10), gitkraken.lane(0), "lane 10 repeats");
    let light = palette(ThemeKind::GitKrakenLight);
    assert_eq!(light.lanes.len(), 10, "ten in the light theme as well");
    assert_eq!(
        light.lanes[..7],
        gitkraken.lanes[..7]
            .iter()
            .enumerate()
            .map(|(lane, color)| match lane {
                // Lightened for the dark background.
                2 => argb_to_hsla(0xFF8E00C2),
                5 => argb_to_hsla(0xFFCD0101),
                _ => *color,
            })
            .collect::<Vec<_>>()[..],
        "lanes 0 to 6 are GitKraken's own on the light background"
    );
}
