//! The built-in themes: their token values and the colours the tokens have no key for ([`Palette`]).
//!
//! Dark and Light are Gitnuro's (`theme/Color.kt`, 07 §13.1 verbatim). The GitHub themes take the colours of
//! github.com (the Primer custom properties of its `light` and `dark` themes), the GitKraken themes those of
//! GitKraken's default themes (`themes/dark.jsonc-default`, `themes/light.jsonc-default`). What each token paints is
//! Gitnuro's layout, so the other applications' colours are mapped onto it by role, not by name.
//!
//! The GitHub and GitKraken themes hold the WCAG 2.1 contrast floors that `tests.rs` checks: 4.5:1 for a label
//! on its button, a link, the terminal's text and the code of a diff on each of its grounds (context, changed line,
//! changed word), 3:1 for a status icon, a graph line and a chip. Where one of the original colours is below its
//! floor it is moved along the OKLCH lightness axis, the hue kept, to the nearest lightness that reaches it; the
//! comments name these colours and the originals.

use std::sync::Arc;

use gpui_kit::Hsla;

use super::{Palette, ThemeKind, Tokens, argb_to_hsla};

/// A token table: ARGB `0xAARRGGBB`, keyed by Gitnuro's camelCase token names (the custom theme JSON keys).
type Argb = &'static [(&'static str, u32)];

/// Gitnuro's dark theme.
pub const DARK_ARGB: Argb = &[
    ("primary", 0xFF0169CB),
    ("primaryVariant", 0xFF9FD1FF),
    ("onPrimary", 0xFFFFFFFF),
    ("secondary", 0xFFE9C754),
    ("onSecondary", 0xFF0E1621),
    ("onBackground", 0xFFFFFFFF),
    ("onBackgroundSecondary", 0xFFCCCBCB),
    ("error", 0xFFC93838),
    ("onError", 0xFFFFFFFF),
    ("background", 0xFF0F0F0F),
    ("backgroundSelected", 0xFF2F3640),
    ("surface", 0xFF1F1F22),
    ("secondarySurface", 0xFF1A2B3D),
    ("tertiarySurface", 0xFF0A335C),
    ("addFile", 0xFF32A852),
    ("deletedFile", 0xFFC93838),
    ("modifiedFile", 0xFF0070D8),
    ("conflictingFile", 0xFFFFB638),
    ("dialogOverlay", 0xAA000000),
    ("normalScrollbar", 0xFF888888),
    ("hoverScrollbar", 0xFFCCCCCC),
    ("diffLineAdded", 0xAA566F5A),
    ("diffContentAdded", 0x4500FF00),
    ("diffLineRemoved", 0xAA6F585E),
    ("diffContentRemoved", 0x45FF0000),
    ("diffKeyword", 0xFFA3CAF1),
    ("diffAnnotation", 0xFFB3AE5F),
    ("diffComment", 0xFF70C290),
];

/// Gitnuro's light theme. `onPrimary` is `FFFFFFFF`: the Gitnuro source literal has nine hex digits and Compose
/// masks it to the low 32 bits (07 §13.1).
pub const LIGHT_ARGB: Argb = &[
    ("primary", 0xFF0070D8),
    ("primaryVariant", 0xFF0070D8),
    ("onPrimary", 0xFFFFFFFF),
    ("secondary", 0xFF9C27B0),
    ("onSecondary", 0xFFFFFFFF),
    ("onBackground", 0xFF212934),
    ("onBackgroundSecondary", 0xFF595858),
    ("error", 0xFFC93838),
    ("onError", 0xFFFFFFFF),
    ("background", 0xFFFFFFFF),
    ("backgroundSelected", 0xC0CEE1F2),
    ("surface", 0xFFF8F8F8),
    ("secondarySurface", 0xFFE9ECEF),
    ("tertiarySurface", 0xFFE9ECEF),
    ("addFile", 0xFF32A852),
    ("deletedFile", 0xFFC93838),
    ("modifiedFile", 0xFF0070D8),
    ("conflictingFile", 0xFFFFB638),
    ("dialogOverlay", 0xAA000000),
    ("normalScrollbar", 0xFFCCCCCC),
    ("hoverScrollbar", 0xFF0070D8),
    ("diffLineAdded", 0xAAD7EBD0),
    ("diffContentAdded", 0x4570DF70),
    ("diffLineRemoved", 0xAAF0D4D4),
    ("diffContentRemoved", 0x45FF0000),
    ("diffKeyword", 0xFF3B83CF),
    ("diffAnnotation", 0xFF9F9927),
    ("diffComment", 0xFF0D9141),
];

/// github.com's light theme. The Primer property each value comes from, where the name does not say it: the accent
/// (`primary`), the attention emphasis (`secondary`), the attention and severe text colours (`modifiedFile`,
/// `conflictingFile`), `bgColor-inset` (`surface`), the diff's hunk line (`secondarySurface`), `diffBlob-*` (the
/// diff) and `prettylights-syntax-*` (keyword, entity, comment). Darkened for the changed words of a diff: the
/// keyword red `CF222E` and the comment grey `59636E`.
pub const GITHUB_LIGHT_ARGB: Argb = &[
    ("primary", 0xFF0969DA),
    ("primaryVariant", 0xFF0969DA),
    ("onPrimary", 0xFFFFFFFF),
    ("secondary", 0xFF9A6700),
    ("onSecondary", 0xFFFFFFFF),
    ("onBackground", 0xFF1F2328),
    ("onBackgroundSecondary", 0xFF59636E),
    ("error", 0xFFCF222E),
    ("onError", 0xFFFFFFFF),
    ("background", 0xFFFFFFFF),
    ("backgroundSelected", 0xFFDDF4FF),
    ("surface", 0xFFF6F8FA),
    ("secondarySurface", 0xFFDDF4FF),
    ("tertiarySurface", 0xFFEFF2F5),
    ("addFile", 0xFF1A7F37),
    ("deletedFile", 0xFFD1242F),
    ("modifiedFile", 0xFF9A6700),
    ("conflictingFile", 0xFFBC4C00),
    ("dialogOverlay", 0x66C8D1DA),
    ("normalScrollbar", 0xFFD1D9E0),
    ("hoverScrollbar", 0xFF818B98),
    ("diffLineAdded", 0xFFDAFBE1),
    ("diffContentAdded", 0xFFACEEBB),
    ("diffLineRemoved", 0xFFFFEBE9),
    ("diffContentRemoved", 0xFFFFCECB),
    ("diffKeyword", 0xFFC00421),
    ("diffAnnotation", 0xFF6639BA),
    ("diffComment", 0xFF57606B),
];

/// github.com's dark theme, mapped like [`GITHUB_LIGHT_ARGB`]. GitHub's translucent hunk and diff line colours are
/// given as they look over `background`, because a split diff draws the line colours over `secondarySurface`.
/// Lightened for the changed words of a diff: the keyword `FF7B72`, the entity `D2A8FF` and the comment `9198A1`.
pub const GITHUB_DARK_ARGB: Argb = &[
    ("primary", 0xFF1F6FEB),
    ("primaryVariant", 0xFF4493F8),
    ("onPrimary", 0xFFFFFFFF),
    ("secondary", 0xFF9E6A03),
    ("onSecondary", 0xFFFFFFFF),
    ("onBackground", 0xFFF0F6FC),
    ("onBackgroundSecondary", 0xFF9198A1),
    ("error", 0xFFDA3633),
    ("onError", 0xFFFFFFFF),
    ("background", 0xFF0D1117),
    ("backgroundSelected", 0x33388BFD),
    ("surface", 0xFF010409),
    ("secondarySurface", 0xFF111D2E),
    ("tertiarySurface", 0xFF151B23),
    ("addFile", 0xFF3FB950),
    ("deletedFile", 0xFFF85149),
    ("modifiedFile", 0xFFD29922),
    ("conflictingFile", 0xFFDB6D28),
    ("dialogOverlay", 0x66212830),
    ("normalScrollbar", 0xFF3D444D),
    ("hoverScrollbar", 0xFF656C76),
    ("diffLineAdded", 0xFF12261E),
    ("diffContentAdded", 0x662EA043),
    ("diffLineRemoved", 0xFF24171C),
    ("diffContentRemoved", 0x66F85149),
    ("diffKeyword", 0xFFFFA59C),
    ("diffAnnotation", 0xFFD4ACFF),
    ("diffComment", 0xFFB6BEC7),
];

/// GitKraken's light theme: the app background, the panel backgrounds as surfaces, its text at 100 % and 75 %, the
/// "checked out" green as the selection and the editor's (Visual Studio light) syntax colours. `secondarySurface`
/// is its third panel level like `tertiarySurface`: the second one (`FAFAFA`) does not show on the background.
/// Darkened for contrast: `primary` (GitKraken's blue `4D88FF` under a white label), `modifiedFile` (its orange
/// `DE9B43`), `conflictingFile` (its yellow `F2CA33`) and, for the changed lines and words of a diff, the editor's
/// type colour `2B91AF` and comment green `008000`.
pub const GITKRAKEN_LIGHT_ARGB: Argb = &[
    ("primary", 0xFF3870E5),
    ("primaryVariant", 0xFF616161),
    ("onPrimary", 0xFFFFFFFF),
    ("secondary", 0xFF7600F6),
    ("onSecondary", 0xFFFFFFFF),
    ("onBackground", 0xFF000000),
    ("onBackgroundSecondary", 0xFF3F3F3F),
    ("error", 0xFF9F1A16),
    ("onError", 0xFFFFFFFF),
    ("background", 0xFFFCFCFC),
    ("backgroundSelected", 0x4C00A857),
    ("surface", 0xFFF3F3F3),
    ("secondarySurface", 0xFFF0F0F0),
    ("tertiarySurface", 0xFFF0F0F0),
    ("addFile", 0xFF00A857),
    ("deletedFile", 0xFF9F1A16),
    ("modifiedFile", 0xFFC68427),
    ("conflictingFile", 0xFFAF8F00),
    ("dialogOverlay", 0x99C8C8C8),
    ("normalScrollbar", 0x26000000),
    ("hoverScrollbar", 0x66000000),
    ("diffLineAdded", 0xFFD6EFE3),
    ("diffContentAdded", 0xFFB1E3CB),
    ("diffLineRemoved", 0xFFEEDADA),
    ("diffContentRemoved", 0xFFE0B9B7),
    ("diffKeyword", 0xFF0000FF),
    ("diffAnnotation", 0xFF00576D),
    ("diffComment", 0xFF005E00),
];

/// GitKraken's dark theme, mapped like [`GITKRAKEN_LIGHT_ARGB`] (the syntax colours are Visual Studio dark's).
/// `primary` is the green of its Stage and Commit buttons at their hover strength (60 % over the panel): the 20 %
/// they rest at is the selection's colour, and does not carry a radio button or the text selection. `error` is
/// GitKraken's red `D9413D` darkened for the white label of an Unstage button; `deletedFile` is that red itself.
/// Lightened for the changed lines and words of a diff: the editor's keyword blue `569CD6` and comment green
/// `6A9955`.
pub const GITKRAKEN_DARK_ARGB: Argb = &[
    ("primary", 0xFF477F4B),
    ("primaryVariant", 0xFFAAABAF),
    ("onPrimary", 0xFFFFFFFF),
    ("secondary", 0xFFBC7EFF),
    ("onSecondary", 0xFF000000),
    ("onBackground", 0xFFFFFFFF),
    ("onBackgroundSecondary", 0xFFC6C7C8),
    ("error", 0xFFD63E3B),
    ("onError", 0xFFFFFFFF),
    ("background", 0xFF1C1E23),
    ("backgroundSelected", 0xFF405440),
    ("surface", 0xFF272A31),
    ("secondarySurface", 0xFF33363F),
    ("tertiarySurface", 0xFF3E424E),
    ("addFile", 0xFF5CB85C),
    ("deletedFile", 0xFFD9413D),
    ("modifiedFile", 0xFFDE9B43),
    ("conflictingFile", 0xFFF2CA33),
    ("dialogOverlay", 0x80000000),
    ("normalScrollbar", 0x26FFFFFF),
    ("hoverScrollbar", 0x66FFFFFF),
    ("diffLineAdded", 0xFF2B352D),
    ("diffContentAdded", 0xFF3A4E38),
    ("diffLineRemoved", 0xFF362628),
    ("diffContentRemoved", 0xFF522E2D),
    ("diffKeyword", 0xFF78BEFA),
    ("diffAnnotation", 0xFFD7BA7D),
    ("diffComment", 0xFF94C57E),
];

/// Gitnuro's lane colours (08 §0.1 / §2.9): blue, red, blue grey, deep orange, green, pink.
const GITNURO_LANES: &[u32] = &[
    0xFF42A5F5, 0xFFEF5350, 0xFF78909C, 0xFFFF7043, 0xFF66BB6A, 0xFFEC407A,
];

/// Gitnuro's hues in Primer's chart colours (`data-*-color-emphasis`).
const GITHUB_LIGHT_LANES: &[u32] = &[
    0xFF006EDB, 0xFFDF0C24, 0xFF808FA3, 0xFFEB670F, 0xFF30A147, 0xFFCE2C85,
];

/// Gitnuro's hues in Primer's `display-*-fgColor`: its dark chart colours are too dim for lines on the background.
const GITHUB_DARK_LANES: &[u32] = &[
    0xFF4DA0FF, 0xFFF27D83, 0xFF92A1B5, 0xFFED8326, 0xFF41B445, 0xFFE57BB2,
];

/// GitKraken's `graph-color-0` to `graph-color-9` for a light background: its yellow `F2CA33`, green `7BD938` and
/// teal `2ECE9D` (lanes 7 to 9) are darkened, the others are its own.
const GITKRAKEN_LIGHT_LANES: &[u32] = &[
    0xFF15A0BF, 0xFF0669F7, 0xFF8E00C2, 0xFFC517B6, 0xFFD90171, 0xFFCD0101, 0xFFF25D2E, 0xFFAF8F00,
    0xFF53A500, 0xFF00A67C,
];

/// GitKraken's `graph-color-0` to `graph-color-9` for a dark background: its purple `8E00C2` and red `CD0101`
/// (lanes 2 and 5) are lightened, the others are its own.
const GITKRAKEN_DARK_LANES: &[u32] = &[
    0xFF15A0BF, 0xFF0669F7, 0xFFA12AD6, 0xFFC517B6, 0xFFD90171, 0xFFD2100A, 0xFFF25D2E, 0xFFF2CA33,
    0xFF7BD938, 0xFF2ECE9D,
];

/// The Dark theme tokens.
pub fn dark() -> Tokens {
    Tokens::from_argb(DARK_ARGB, false)
}

/// The Light theme tokens.
pub fn light() -> Tokens {
    Tokens::from_argb(LIGHT_ARGB, true)
}

/// The tokens of the built-in theme `kind`; `None` for `Custom`, whose tokens are the user's.
pub fn tokens(kind: ThemeKind) -> Option<Tokens> {
    let (table, is_light) = match kind {
        ThemeKind::Dark => (DARK_ARGB, false),
        ThemeKind::Light => (LIGHT_ARGB, true),
        ThemeKind::GitHubLight => (GITHUB_LIGHT_ARGB, true),
        ThemeKind::GitHubDark => (GITHUB_DARK_ARGB, false),
        ThemeKind::GitKrakenLight => (GITKRAKEN_LIGHT_ARGB, true),
        ThemeKind::GitKrakenDark => (GITKRAKEN_DARK_ARGB, false),
        ThemeKind::Custom => return None,
    };
    Some(Tokens::from_argb(table, is_light))
}

/// The palette of the theme `kind` with `tokens`. Gitnuro's serves its Dark and Light themes and a custom theme,
/// whose JSON has no keys for these colours.
pub fn palette(kind: ThemeKind, tokens: &Tokens) -> Palette {
    // Lanes, remote chip (08 §2.12) and the ANSI colours; `None`: Gitnuro's stand-ins below.
    let (lanes, remote_chip, ansi): (_, _, Option<[u32; 6]>) = match kind {
        ThemeKind::Dark | ThemeKind::Light | ThemeKind::Custom => (GITNURO_LANES, 0xFFBD9B46, None),
        // Primer's `color-ansi-*`.
        ThemeKind::GitHubLight => (
            GITHUB_LIGHT_LANES,
            0xFFB88700,
            Some([
                0xFFCF222E, 0xFF116329, 0xFF4D2D00, 0xFF0969DA, 0xFF8250DF, 0xFF1B7C83,
            ]),
        ),
        ThemeKind::GitHubDark => (
            GITHUB_DARK_LANES,
            0xFFD3910D,
            Some([
                0xFFFF7B72, 0xFF3FB950, 0xFFD29922, 0xFF58A6FF, 0xFFBE8FFF, 0xFF39C5CF,
            ]),
        ),
        // GitKraken's `terminal__*`; over the light background its green `0F8845`, magenta `BC3FBC` and cyan
        // `0295BA` are darkened, and so is the orange `DE9B43` of the remote chip.
        ThemeKind::GitKrakenLight => (
            GITKRAKEN_LIGHT_LANES,
            0xFFC68427,
            Some([
                0xFFCD3131, 0xFF0B8644, 0xFF785209, 0xFF2472C8, 0xFFBA3DBA, 0xFF007E9E,
            ]),
        ),
        ThemeKind::GitKrakenDark => (
            GITKRAKEN_DARK_LANES,
            0xFFDE9B43,
            Some([
                0xFFF24A4A, 0xFF0DBC79, 0xFFE5E510, 0xFF4A98EE, 0xFFE063E0, 0xFF11A8CD,
            ]),
        ),
    };
    let lanes: Arc<[Hsla]> = lanes.iter().copied().map(argb_to_hsla).collect();
    // Gitnuro has no terminal: its error, added-file, conflict and keyword colours and its blue and pink lanes
    // stand in for the ANSI colours.
    let ansi = ansi.map_or_else(
        || {
            [
                tokens.error,
                tokens.add_file,
                tokens.conflicting_file,
                lanes[0],
                lanes[5],
                tokens.diff_keyword,
            ]
        },
        |ansi| ansi.map(argb_to_hsla),
    );
    Palette {
        lanes,
        remote_chip: argb_to_hsla(remote_chip),
        ansi,
    }
}
