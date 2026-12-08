# liquid_glass_lens: Liquid Glass as a standalone package

## Goal

Move the player's Liquid Glass (the lens shader, the glass widgets and the
control kit built on them) out of Mydia into a public pub.dev package,
`liquid_glass_lens`, in a new repo `getmydia/liquid_glass_lens`. Two outcomes:

1. Any Flutter app can use it with no Mydia code, tokens or Riverpod.
2. The glass-diff pre-commit gate and the lab leave Mydia. A Mydia commit that
   touches no package code never meets a visual gate.

Success means the package renders the lab with zero changed pixels against
today's lab, Mydia's player looks the same after migrating, and the README
shows the effect and how it compares to other Flutter glass libraries.

## Baseline (2026-12-07, `3c5740959`)

| Area | Lines |
| --- | --- |
| `player/shaders/liquid_glass.frag` | 160 |
| `player/lib/core/theme/liquid_glass/` (profile, uniforms, support, style, accessibility) | ~520 |
| `player/lib/presentation/widgets/glass/` (filter, dry glass, pointer, interaction, hit target, emergence, kit) | ~2,900 |
| `player/lib/presentation/widgets/glass_surface.dart` | 639 |
| `player/tool/liquid_glass_lab/` | ~1,120 |
| Glass tests | ~5,600, of which call-site and settings tests stay in Mydia |

The boundary is wider than the two folders. The kit imports Mydia's
`palette` (6 files), `surface_roles` (4), `press_scale` (3), `app_theme` (2),
`focus_emphasis` (2), `reduced_motion`, `input_capabilities`, `colors` and
`glass_surface.dart` (7). `glass_accessibility.dart` and
`native_tab_bar_channel.dart` import each other. The core (shader, filter,
dry glass, profile, uniforms, support, pointer, interaction) depends only on
Flutter, `material_ui` and `depth_tokens.dart`.

The lab renders only the core plus Mydia's `chrome_scrim`. Kit changes trip
today's gate without being drawn by it.

## Decisions

| Question | Decision |
| --- | --- |
| Purpose | Public pub.dev package, and the gate out of Mydia |
| Cut line | Core and kit both move; the kit becomes generic through a theme |
| Shape | One package, themed through a `GlassTheme` `ThemeExtension` |
| Accessibility flags | The package ships its own iOS/macOS plugin |
| Gate left in Mydia | None |
| Gate in the new repo | A PR workflow posting before/after images; no local hook |
| Name | `liquid_glass_lens` (every `liquid_glass` name on pub.dev is taken; `liquid_glass` itself is an inactive 0.0.2 by someone else) |
| Class names | Unchanged: `LiquidGlassFilter`, `GlassSurface`, `GlassButton`, ... |

## Package layout

```
liquid_glass_lens/
  lib/liquid_glass_lens.dart   barrel, the only public import
  lib/src/core/                LiquidGlassProfile, LiquidGlassUniforms, LiquidGlassSupport, GlassStyle
  lib/src/render/              LiquidGlassFilter, DryLiquidGlass, GlassPointer, GlassInteraction, GlassHitTarget, GlassEmergence
  lib/src/a11y/                GlassAccessibility, GlassAccessibilityScope, GlassAccessibilityHost
  lib/src/surface/             GlassSurface (generic), OsdGlass mode
  lib/src/kit/                 GlassButton, GlassIconButton, GlassChip, GlassBadge, GlassSlider, GlassPopover, GlassSheet, GlassDialog, glass_dialog_layout
  lib/src/theme/               GlassTheme, GlassTokens
  shaders/liquid_glass.frag    declared under the package's flutter.shaders
  ios/, macos/                 Swift plugin, channel `liquid_glass_lens/accessibility`
  example/                     minimal app
  tool/lab/                    the lab, a Flutter app with a path dependency on the package
  tool/compare/                comparison app (see README)
  tool/glass-diff.sh, tool/screenshots.sh
  doc/liquid-glass.md, doc/images/
  test/
```

The shader loads as `packages/liquid_glass_lens/shaders/liquid_glass.frag`.
The shader parity test moves with it.

## Public API

### GlassTheme

A `ThemeExtension<GlassTheme>` holding everything the kit takes from Mydia
today. Every field has a default, so `GlassTheme()` works in an app with no
design tokens.

- Role tints: colour, base opacity and adaptive max for chrome, modal,
  control and prominent surfaces.
- `textPrimary` and `border` colours (today from `palette`).
- Press feedback: scale, stretch, curve and duration (today from
  `depth_tokens` and `press_scale`).
- `focusDecorationBuilder`: optional; Mydia plugs in `focus_emphasis` for TV.
- `pointerMode`: how the kit treats pointer versus D-pad input (today from
  `input_capabilities`).

`GlassTheme.of(context)` falls back to the default theme when none is
installed. Reduced motion comes from `MediaQuery.disableAnimations`, replacing
the import of Mydia's `reduced_motion`.

### GlassTokens

The `liquid*` values now in `depth_tokens.dart` (hover and press specular
boost, adaptive luma range and radius, press glow, light rest, tint
opacities, scroll edge, high contrast boost and rim alpha, press timing, icon
button size and inset, dialog minimum width) become `GlassTokens` constants
used as `GlassTheme` defaults. Their values do not change.

### GlassSurface

The package's `GlassSurface` takes tint, profile, border radius, `grouped`,
scroll edge and child. Mydia's token-bound constructors (`osd`, `osdPill`,
`appBar`, `modal`, and anything else reading OSD or blur tokens) stay in
Mydia's `glass_surface.dart`, built on the package widget.

### Accessibility

Flutter exposes neither Reduce Transparency nor, on macOS, Increase
Contrast. The package's plugin reports both on iOS and macOS: one query
method, one push event, a re-query on resume (iOS does not replay
notifications missed while suspended). `GlassAccessibilityHost` becomes a
`StatefulWidget` subscribing to the plugin; Riverpod leaves the glass code.
`GlassAccessibilityScope` keeps its role and an app may still wrap a subtree
in one (tests do).

The behaviour Mydia has today carries over unchanged:

- A query unanswered within 2 seconds keeps `GlassAccessibility.none`.
- A push that arrives while a query is in flight wins over the query's reply.
- A missing plugin logs and yields `none`.
- Non-Apple platforms return `none` without touching the channel.

## Stays in Mydia

- `depth_tokens.dart` without the `liquid*` values.
- The `glass_material` setting and its Settings row.
- `app_theme.dart`, which builds Mydia's `GlassTheme` from `palette`,
  `surface_roles`, `press_scale`, `focus_emphasis` and `input_capabilities`.
- `glass_surface.dart` with the token-bound constructors only.
- `press_scale.dart`, `focus_emphasis.dart`, `chrome_scrim.dart`.
- Call-site tests (`glass_dialog_call_sites_test`,
  `glass_sheet_call_sites_test`, `video_controls_glass_test`,
  `osd_glass_transport_test`, `primary_play_button_glass_test`,
  `glass_app_bar_test`, `glass_material_*`), and a legibility test against
  Mydia's own `GlassTheme`.

## Repo bootstrap

1. `git filter-repo` on a fresh Mydia clone, keeping the shader,
   `liquid_glass/`, `widgets/glass/`, `glass_surface.dart`, the lab, the glass
   tests, `player/docs/liquid-glass.md` and the glass scripts, with paths
   renamed into the layout above. Blame survives. Push to
   `getmydia/liquid_glass_lens`.
2. The first commit after the rewrite makes the lab build as-is against the
   moved code. Tag it `baseline`; its renders are the reference.
3. Decoupling commits in the new repo: `GlassTheme` and `GlassTokens`, the
   generic `GlassSurface`, the Swift plugin, removing Riverpod, the barrel,
   `example/`, README and images.
4. `0.1.0` is tagged only when `tool/glass-diff.sh --base baseline` reports
   0 pixels changed in all four scenes (grid, artwork, panel, osd).

## Visual diff in the new repo

`glass-diff.sh` loses the import-walking assembly it needs in Mydia. The lab
is a normal Flutter app with a path dependency, so the "before" side is a
`git worktree` of the base ref. Rendering is unchanged: Linux release build,
Xvfb at 2x (`GDK_SCALE=2`, 2560x1800), the four scenes, ImageMagick
side-by-side and AE pixel diff at 1% fuzz. Like today, both sides run the
head's lab when the base can build it; otherwise the comparison is
side-by-side only.

A PR workflow runs it against the PR base and posts the side-by-side and
diff images as a sticky PR comment. Merging means the images were looked at.
There is no local hook. The script stays runnable locally.

## README

The README is the package's storefront and carries images that are
regenerated, never hand-captured.

- **Screenshots.** `tool/screenshots.sh` renders a fixed set through the
  lab's capture path into `doc/images/`: the four lab scenes and each kit
  control, in light and dark, plus Reduce Transparency and Increase Contrast
  variants. CI fails when committed images differ from a fresh render.
- **Comparisons.** `tool/compare/` is a separate Flutter app, outside the
  package's dependencies, rendering identical backdrops and shapes through:
  Flutter's `BackdropFilter` blur (baseline), `liquid_glass_renderer`,
  `flutter_liquid_glass`, `liquid_glass_kit` and `glassmorphism`. It uses the
  same capture pipeline, so the README shows side-by-side pairs anyone can
  reproduce.
- **Feature table.** Rows: refraction lens versus blur; a dry fallback where
  backdrop sampling cannot work (platform views, video); Reduce Transparency
  and Increase Contrast; adaptive tint with a tested legibility floor;
  Impeller and Skia; web; a control kit; tested platforms. Every competitor
  cell is checked against that package's source and docs at the version
  pinned in `tool/compare/pubspec.lock`, and each row links its evidence.
- Install, a quick start under 10 lines, a `GlassTheme` recipe, a performance
  note (one shader pass per surface, `grouped` sharing a backdrop), known
  limits (web cannot blur an `HtmlElementView` video). `doc/liquid-glass.md`
  stays the deep reference.

## CI in the new repo

- `flutter analyze`, `flutter test` (including the shader parity and
  legibility tests).
- The glass-diff PR comment.
- Screenshot freshness.
- `dart pub publish --dry-run`.
- Publishing on a version tag through pub.dev's GitHub OIDC automated
  publishing; no stored token.

## Mydia migration (one PR)

- Depend on `liquid_glass_lens` pinned to a git commit while iterating;
  switch to `^0.1.0` from pub.dev before merge.
- Point the 47 importers at `package:liquid_glass_lens/liquid_glass_lens.dart`.
- Build Mydia's `GlassTheme` in `app_theme.dart`; slim `glass_surface.dart` to
  the token-bound constructors.
- Remove `glassAccessibility` from `player/ios/Runner/NativeTabBarPlugin.swift`
  and `player/macos/Runner/NativeTabBarPlugin.swift`, and
  `queryGlassAccessibility` and `NativeGlassAccessibilityChanged` from
  `native_tab_bar_channel.dart`. Mount the package's
  `GlassAccessibilityHost` where Mydia's sits in `MaterialApp.router`'s
  builder. This breaks the import cycle.
- Delete the moved code and tests, `scripts/glass-paths.sh`,
  `scripts/glass-diff.sh`, `scripts/check-glass-diff.sh`,
  `scripts/check-glass-diff-test.sh`, the `glass-diff` hook in `devenv.nix`,
  its step in `.github/workflows/ci-nix.yml`, and the `player glass-diff`
  case and usage lines in `./dev`.
- Update `AGENTS.md`, `player/CLAUDE.md` and `player/docs/` (remove
  `liquid-glass.md`, point at the package repo).

## Verification

- New repo: 0 changed pixels against `baseline` before `0.1.0`; CI green; the
  example app run by hand on macOS with Reduce Transparency and Increase
  Contrast toggled while running.
- Mydia: the full player suite and `flutter analyze` pass; a macOS run with
  both accessibility settings toggled live; before/after screenshots of
  Settings, a glass dialog, a sheet and the OSD on the PR.

## Out of scope

- New glass features or look changes.
- Android, Windows or Linux behaviour changes.
- Requesting a transfer of the `liquid_glass` name.
- Splitting core and kit into separate packages.
