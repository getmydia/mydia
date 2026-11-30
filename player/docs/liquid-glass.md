# Liquid Glass

Liquid Glass is a device setting, Settings > Appearance > Liquid Glass
(`GlassMaterialSetting`). It is on by default on native iOS and macOS, off
elsewhere, and not offered on Android TV. Native chrome drawn by the iOS and
macOS Runners (the tab bar and the sidebars) is outside the setting.

With it on, the floating control layer uses a Liquid Glass material
drawn by our own shader, `shaders/liquid_glass.frag`. Its numbers come from
`LiquidGlassProfile` (see "Kit mapping"): the shader frosts and saturates the
backdrop, bends it in an edge band that scales with the corner radius, tints
it adaptively (lighter over dark content, stronger over bright content), adds
a specular rim on every edge with a little light across the top and bottom
and volume shading inside, and blooms a press glow under the pointer. Glass
casts the profile's drop shadow for depth.
It is tuned to the iOS 27 look. With the setting off, the app keeps the
frosted `GlassSurface` recipes and Material controls, and the playback OSD
(`GlassSurface.osd` and `GlassSurface.osdPill`) keeps its dark cards. The OSD
takes glass only on iOS and macOS; see "OSD".

| Piece | File |
| --- | --- |
| Shader | `shaders/liquid_glass.frag` |
| Tokens | `DepthTokens.liquid*` in `lib/core/theme/depth_tokens.dart` |
| Shader loader | `lib/core/theme/liquid_glass/liquid_glass_support.dart` |
| Design-language flag | `lib/core/theme/liquid_glass/glass_style.dart` |
| Uniforms | `lib/core/theme/liquid_glass/liquid_glass_uniforms.dart` |
| Adaptive tint maths | `lib/core/theme/liquid_glass/liquid_glass_adaptive.dart` |
| Render object | `lib/presentation/widgets/glass/liquid_glass_filter.dart` |
| OSD mode and gate | `lib/presentation/widgets/glass/osd_glass.dart` |
| Dry glass (no backdrop) | `lib/presentation/widgets/glass/dry_liquid_glass.dart` |
| Press and hover | `lib/presentation/widgets/glass/glass_interaction.dart`, `glass_pointer.dart` |
| Accessibility flags | `lib/core/theme/liquid_glass/glass_accessibility.dart` |
| Lab and visual diff | `tool/liquid_glass_lab/`, `scripts/glass-diff.sh` |

## Where glass goes

Glass belongs to the control layer that floats over content: app and title
bars, the dock, rail, drawer and cast pill, floating buttons over heroes,
sheets, dialogs and popovers, the primary Play button, the home hero's
buttons and episode badge, the detail action row, the "Next Up" badge over
artwork, and the capsule behind the selected season. Content stays solid:
settings rows, inline buttons, switches, and anything repeated per
item in a scrolling list. A slider's track stays solid, but the cast mini
controller's scrubber carries a clear glass knob on Liquid Glass
(`GlassSlider`). The playback OSD's scrubber and volume slider keep Material's
white thumb: a clear knob over a white active track refracts white into white,
and at full volume it vanished. Per-card overlays and metadata chips stay solid
because they repeat in scrolling lists and each glass surface costs two
backdrop passes. The detail action row and the home hero sit in a
`BackdropGroup`, but only the frosted fallback shares its blur there (see
below). `GlassSurface.faux` and
`.hoverOverlay` never take the Liquid Glass path.

The phone drawer follows the floating rail on Liquid Glass: it sits
`Breakpoints.railInset` in from the leading, top and bottom edges (plus the
safe area), rounds all four corners at `AppTheme.radiusRail`, and carries the
rail's rim, shadow and scrim (`FloatingRail.scrimColor`). Without the shader
it stays a Material drawer flush to the edge.

## Panels

Three profiles (`LiquidGlassProfile`) share the one shader. The **lens** is
the floating control layer: buttons, chips, badges, the dock pill and the cast
pill. It bends the backdrop at the rim, lights every edge and shades the
interior a little. The **panel** is for large surfaces: `GlassSurface.modal`
(dialogs, sheets, popovers, the login cards) and `GlassSurface.sidebar` (the
floating rail and the drawer). It blurs harder, washes the backdrop toward a
dark luminance, and keeps a discreet rim. Hover and press do not light it.
The **clear** profile is for slider and segmented thumbs: no blur, a faint
bend.

Panels refract. The edge band is the depth times the corner radius, so a
panel with a 28pt radius has a wide band, and the distortion (0.3, gentler than
the lens's 0.4) spreads over it: the bend is soft and wide where the lens's is
tight. Panels do not fringe colour (dispersion is 0 everywhere, as in the kit)
and have no inner glow.

Tint and adaptive tint are per surface role, not per profile, so the
legibility contract holds for all three.

The native macOS and iPadOS sidebars are AppKit and UIKit views and never use
any profile.

## Kit mapping

The profiles follow Apple's iOS 27 UI Kit, read from its glass layers over
dark backgrounds. The kit has three glass materials plus a clear one:

| Kit layer | Blur | Saturation | Distortion | Depth | Wash | Shadow | Profile |
| --- | --- | --- | --- | --- | --- | --- | --- |
| Small UI (80x48 capsule) | 6 | 1 | 0.4 | 0.8 | grey 153 at 17%, normal | 0 8 15, black 4% | `lens` |
| Medium UI (r20) | 30 | 1.2 | 0.3 | 0.9 | grey 25 at 30% normal plus 30% luminosity | 0 18 48, black 45% | none yet |
| Large UI (r20) | 30 | 1.2 | 0.3 | 0.9 | grey 25 at 50% normal plus 90% luminosity | 0 18 48, black 45% | `panel` |
| Clear (knob 37x24, segmented thumb) | 0 | 1 | 0.08 | 0.4 | none | none | `clear` |

Small UI is used by buttons, tab bars, toolbars and the edit menu. Large UI is
used by alerts (r34), sheets (r34), menus (r32) and pickers. The kit sets
chromatic aberration to 0 on every layer.

Our values:

| Profile | `blurSigma` | `depth` | `distortion` | `saturation` | `brightness` | `lumaTarget` / `lumaMix` | `shadow` |
| --- | --- | --- | --- | --- | --- | --- | --- |
| `lens` | 20 | 0.4 | 1.25 | 1.3 | 0.07 | 0 / 0 | 0 8 15, black 4% |
| `panel` | 15 | 0.9 | 0.3 | 1.2 | 0 | 0.1 / 0.3 | 0 18 48, black 45% |
| `clear` | 0 | 0.4 | 0.08 | 1.0 | 0.02 | 0 / 0 | 0 2 8, black 15% (ours) |

The lens does not follow the kit. Its Small UI values rendered nearly clear,
and its side and volume light drew a white outline around every button, so
the lens keeps the frosted material from before the kit mapping: blur 20, a
rim lit at the top and bottom (`sideLight` 0, `rimHairline` 0.12) and no
volume shading. The kit is a starting point to tune by eye against the
previous render (`./dev player glass-diff`), not a target to copy.

`blurSigma` is the kit's blur radius halved: a Gaussian sigma is about half
the radius a design tool shows. The edge band is `depth` times the corner
radius, capped at half the short side (`LiquidGlassUniforms.edgeBandFor`).

The panel's `lumaTarget` and `lumaMix` stand in for the luminosity wash: a luminosity
blend keeps the backdrop's hue and takes the fill's luminance, so the shader
pulls the backdrop's luminance toward `lumaTarget` by `lumaMix` and leaves the
hue alone. The kit's normal-blend part of the wash is the surface tint, which
stays per role. The panel takes the kit's Medium UI luminosity share, since the
Large share plus our role tint read as an opaque slab. The lens's `brightness`
lift (0.07) is our tuned frosted value, not the kit's grey wash.

The kit's lighting is off. Its rim is drawn with stacked shadows that show
through the translucent fill, and the shader's rim terms decode them:

- The hairline ring (spread 0.5, grey 190 on small, spread 0.3, grey 166 on
  large) is `rimHairline`, a light line on every edge.
- The side slivers (x of plus and minus 1.25, spread -0.75) are `sideLight`,
  rim light on the left and right edges relative to the top (panel only; the
  lens sets these to 0).
- The small layer's volume shadows are `volumeSide` and `volumeEnds` (panel
  only; the lens sets these to 0). The x of plus and minus 20 shadow (blur 20,
  spread -30, grey 178) lightens the interior toward the sides; the y of plus
  and minus 40 shadow (blur 10, spread -40, grey 25) darkens it toward the top
  and bottom.
- The large layer's ends band (y of plus and minus 4, blur 8, spread -4,
  grey 33) is `volumeEnds` on the panel.
- The large layer's bottom catch-light (white at 20%, y of plus 2, spread
  -1.2) is `bottomLight`.

### Geometry

On Liquid Glass the controls take the kit's sizes. Frosted keeps the sizes it
always had, and every branch sits behind `GlassStyle.of(context)`. The tokens
live in `LiquidGeometry`.

| Widget | Liquid | Frosted |
| --- | --- | --- |
| `GlassButton` | height 34 (kit Medium), capsule; an explicit `height` wins | 48 |
| `GlassChip` | 34, capsule | unchanged |
| `PrimaryPlayButton` | 50 (kit Large), capsule; disabled, it falls back to the 48 white pill | unchanged |
| `GlassDialog` | radius 34 (kit Alerts) | unchanged |
| `GlassPopover` | radius 32 (kit Menus) | 12 |
| `GlassSheet` | top radius 34 (kit Sheets) | unchanged |
| `CastPill` | min height 64 (`kMinInteractiveDimension` plus 2 x padding), radius 32 | radius 18 |
| `ToastPill` | min height 48, radius 24, one line centred | unchanged |
| `BottomNav` | bar min 62, selection pill min 54 inset 4 | unchanged |
| `GlassIconButton` | 44, clamped to the row height minus 2 x 4 inset when the parent is shorter | Material `IconButton`: 40 visual, 48 tap target |
| `GlassSlider` | clear 37x24 knob (below); a slider using it is widened by the knob so its track keeps its length | plain Material slider |

`FloatingRail` is unchanged. It carries labels, and the kit's vertical tab bar
does not.

The tab bar grows with the text scale. The selection pill sets only a minimum
height, and the bar wraps its row in an `IntrinsicHeight`, so larger text makes
both taller and the inset stays 4.

#### The 44 pt hit target

A 34 pt button is below the 44 pt minimum for a touch target, and padding it
would make the glass taller than the kit draws it. `GlassHitTarget` keeps the
two apart: the glass is laid out at its visual height, centred in an area of at
least `LiquidGeometry.minHitTarget` (44), and a tap in the margin above or below
fires the same `onTap`. The inner control owns the semantics, so the margin adds
none. `GlassButton` wraps itself in it, and `GlassChip` uses the same rule.

The widget is a `RenderShiftedBox`, not a `LayoutBuilder`. It passes the
parent's width constraints through, lets the glass take its natural height from
34 up (so large text grows it instead of clipping), and answers
intrinsic queries itself, so it still works under an `IntrinsicWidth` (the
dialog's button row sizes that way).

#### `GlassSlider`

The kit's slider has no thumb. It has a clear glass knob, 37x24, that sits on
the track. The Material `Slider` still owns the track and every gesture, with
`SliderComponentShape.noThumb` and `noOverlay` and a theme padding of half a
knob each side. The knob is a separate widget in a `Stack` over it:

- It sits at Material's own thumb centre. A rounded track keeps the centre a
  track radius inside each end, and a discrete slider (`divisions`) travels
  `trackWidth - trackHeight`, which `_knobStart` mirrors from the Material
  slider.
- It is a `PositionedDirectional`, so it follows the slider's text direction
  and works in RTL.
- It is wrapped in `IgnorePointer` and `ExcludeSemantics`: the slider below
  keeps every pointer and accessibility role.
- It scales up on drag (`DepthTokens.liquidPressScale`), driven by
  `onChangeStart` and `onChangeEnd`. A disabled slider (`onChanged` null) draws
  the knob at 0.5 opacity and does not scale.
- With an unbounded width there is no track to place a knob on, so the bare
  slider is drawn.
- It draws the `clear` profile. Under Reduce Transparency, or with no shader, it
  is an opaque white knob at 0.85.
- In keyboard highlight mode a focused slider shows the same white ring
  `FocusHighlight` draws.

The knob cannot be a `SliderComponentShape`. A shape paints on a `Canvas`
handed to it during the slider's paint, and a backdrop filter is a widget layer
(`BackdropFilter` with a fragment shader) that has to be hosted in the widget
tree. A canvas has no way to read what is behind it. So the thumb is hidden and
the lens is a sibling widget.

## When it runs

`LiquidGlassSupport.initialize()` runs once at startup. It loads the shader
on every platform where `ImageFilter.isShaderFilterSupported` (Impeller),
whatever the setting, so switching to Liquid Glass needs no restart. A
failure logs `[LiquidGlass] ... using frosted glass` and every surface keeps
its frosted recipe.

`GlassStyle.of(context)`, carried on the app theme and set from the
setting, gates the design language: glass controls instead of Material ones.
`GlassSurface` takes the Liquid Glass recipe only when
`GlassStyle.of(context)` and `LiquidGlassSupport.available` are both true.
Without the shader, Liquid Glass means the design language on the frosted
recipe. `GlassSurface.appBar`, `.chrome`, `.sidebar`, `.modal` and
`.control` then pick the recipe:

- Reduce Transparency on: an opaque fill, no backdrop pass. On Liquid Glass
  the opaque fill keeps the profile's shadow.
- Shader loaded: Liquid Glass, with a stronger tint and a visible rim under
  Increase Contrast.
- Otherwise: the frosted recipe.

Flutter does not expose Reduce Transparency, so the Runners report both
flags over `mydia/native-tab-bar` (`glassAccessibility`,
`glassAccessibilityChanged`).

## OSD

The playback OSD's surfaces (`GlassSurface.osd`, `GlassSurface.osdPill` and
the touch transport's play disc) follow `OsdGlass.of(context)`, which returns
one of three `OsdGlassMode`s. Call sites do not choose; they build the same
widgets and the surface picks the recipe.

| Mode | When | Renders |
| --- | --- | --- |
| `off` | Liquid Glass off, any platform but iOS and macOS, web, or Reduce Transparency | The dark card and pill, exactly as without glass |
| `sampled` | iOS or macOS when the video is a Flutter texture, and the shader is loaded | `LiquidGlassFilter`: the shader over the video |
| `dry` | iOS or macOS native video surface, or no shader on iOS and macOS | `DryLiquidGlass`: no backdrop pass |

`resolveOsdGlassMode` holds the rule and its tests pin it. Pills take the lens
profile and the control tint tokens; panels (up next, skip segment, stats,
sheets and dialogs) take the panel profile and the modal tokens.

On macOS (`AppKitView`) and iOS (`UiKitView`), mpv draws to a native platform
view that the shader cannot sample (see `docs/playback.md`). That is the only
reason `dry` exists: Flutter still composites its layers over the platform view
with normal alpha, so a translucent surface and the scrim work, and only the
backdrop sample is lost. A playback that falls back to the texture path flips
to `sampled`.

The surface-output flag reaches `OsdGlass.of` through `OsdGlassScope`, which
`OsdGlassHost` mounts once in `MaterialApp.router`'s builder. It lives at the
app level, above the navigator, because sheets, dialogs and pickers opened from
the OSD are separate routes: a scope inside the player screen would not reach
them, and they would render `sampled` on macOS over a video they cannot sample.
`OsdGlassScope` is an inherited widget rather than a provider read so that
`OsdGlass.of` also works in the many tests that pump an OSD widget with no
`ProviderScope`.

**What is glass.** Every OSD pill goes through `GlassSurface.osdPill`: the top
bar's back disc (a circular pill) and its actions capsule (`ChromeTopBar`), the corner
overlays and skip segment (`GlassPill`), the touch transport's skip pills and
play disc, and the up next prompt's buttons. Panels (`GlassSurface.osd`) are
up next, stats, and the OSD's sheets and dialogs. The bottom bar has no pill:
its timecodes, scrubber, volume, transport and secondary cluster sit straight
on the scrim, and its play/pause is `ControlButton`'s filled light disc in
every mode. The title (`ChromeTitleBlock`: a small line over the title, above
the scrubber) is bare text on the scrim: no glass, no shadow.

**The scrim.** `ChromeScrim` is one band at the bottom in every mode: a plateau
in the OSD fill, solid behind the timeline and control rows, then one
`Curves.easeInOut` fall to nothing that starts at the plateau's top edge and
runs across the title block. The ease is stretched so the scrim is still
`DepthTokens.osdTitleScrimOpacity` (0.66, set by the legibility sweep: 4.71:1
for the small line, 6.05:1 for the title, over pure white) at the block's top
edge. `ChromeScrim.alphaAt` is the profile. There is no top band; the top bar's
pills carry their own fill. The plateau stays on Liquid Glass
because text and glyphs are drawn straight on it, so legibility outranks pills
seeing video there. An earlier glass-mode gradient with no plateau was dropped
for that reason (see the spec's "Revision after #1525").

**Dry glass.** `DryLiquidGlass` paints a fixed tint, the top and bottom catch
light, a rim lit at the top and bottom, and the press glow, from the same
profile as the shader. It has no blur, no bend and no adaptive tint, so its
tint must hold over every grey the video can show. The tints are set by the
"OSD dry" sweeps in `liquid_glass_legibility_test.dart`, not by eye:
`osdDryTintOpacity` (0.70, pills, which draw white as faint as 0.80 alpha
and `textPrimary`: 4.5:1 over pure white) and `osdDryPanelTintOpacity` (0.85,
panels, which also draw the status tones and `textSecondary`). The sweeps rate
every colour in `osdTextColors` (4.5:1) and `osdIconOnlyColors` (3:1) from
`test/test_utils/osd_contrast.dart`, composited with its alpha, not just pure
white. The catch light's peak, `osdDryCatchLightAlpha`, is a tuned value that
still keeps those ratios. Tune the shape of the rim and light by eye; change an alpha only
with the sweep.

**The scrubber.** The track, the thumb, the timecodes and the subtitles never
take glass (Apple's player and Infuse keep the seek bar off glass; Infuse
removed one for distracting the picture). The scrubber and the volume slider
keep Material's white thumb in every mode: a clear knob over the white played
track refracts white into white and vanishes. The scrubber shows no thumb at
rest (a 4 px track); hover, drag and focus bring the thumb and a 6 px track.

The touch transport's play disc is a circular `osdPill` with a white glyph on
glass: the dark glyph it has on the opaque disc would vanish. Adjacent buttons
share one `osdPill` around a `Row`, which keeps a phone's visible glass to a
handful of surfaces (each lens costs two backdrop passes, see "Two backdrop
passes").

The `osd` lab scene shows both glass modes over a bright and a dark frame, with
the real `ChromeScrim`, the title block and the scrubber at rest (see
"Visual diff"). White glyphs must clear 4.5:1 and icons 3:1 over greys 0 to 1
in every glass mode; fix tokens, never thresholds. The design is in
`design/specs/2026-11-25-player-osd-liquid-glass-design.md`.

## The app bar's scroll edge

`GlassSurface.appBar` is not a full glass surface. It is a scroll edge band:
a backdrop blur (`liquidScrollEdgeBlurSigma`) under a vertical gradient of
the ground colour, `liquidScrollEdgeTopOpacity` at the top and over the first
60% of the height, fading to `liquidScrollEdgeBottomOpacity` at the bottom,
with no rim and no refraction. Content scrolls under it and dissolves into
the bar instead of meeting a hard edge. The chips and buttons placed on it
are ordinary glass controls. Reduce Transparency still gets the opaque fill,
and Increase Contrast adds `liquidHighContrastTintBoost` to both ends.

## Two backdrop passes

`RenderLiquidGlass` pushes two nested `BackdropFilterLayer`s. The outer one
blurs; the inner one runs `ImageFilter.shader` on the blurred result.
Composing the two with `ImageFilter.compose` shifted the shader's
coordinates (the rim landed inset on the right and bottom only), so they stay
separate. Each surface costs two backdrop passes.

The blur never takes the `BackdropGroup` key while the shader is loaded. A
grouped blur reads the group's shared backdrop, and the lens nested in it
then no longer finds the surface centred in its input. On an iPhone this
washed grouped controls out to a flat light grey, drew a white half disc in
one action circle, and left the highlights in place while the content
scrolled. Ungrouped surfaces in the same scroll view rendered correctly.
`flutter test` cannot render the lens, so `liquid_glass_filter_test.dart`
checks the layer's key instead. The frosted fallback has no lens and still
shares the group's pass.

## The shader's coordinate assumption

The inner layer's input is the blurred backdrop under the surface, and the
shader assumes the surface fills it, centred. The lab's grid mode proves it:
the rim must sit on the clip edge on all four sides. Re-check it after a
Flutter upgrade.

## Tint and legibility

Each role has a base tint and an adaptive maximum. For each pixel the shader
reads the brightest luma of the blurred backdrop in a 3x3 grid centred on it,
`liquidAdaptiveRadius` apart. It takes the maximum, not the mean, so a bright
patch under a glyph always raises the tint there. The tint alpha then moves
from the base (dark content) to the maximum (bright content) with a
smoothstep between `liquidAdaptiveLumaLow` (0.15) and
`liquidAdaptiveLumaHigh` (0.9). A surface that passes
`adaptiveTintMax` null keeps a fixed tint.

| Role | Base | Adaptive max |
| --- | --- | --- |
| Chrome | `liquidChromeTintOpacity` 0.3 | `liquidChromeAdaptiveMax` 0.9 |
| Modal | `liquidModalTintOpacity` 0.35 | `liquidModalAdaptiveMax` 0.85 |
| Control | `liquidControlTintOpacity` 0.2 | `liquidControlAdaptiveMax` 0.65 |

The frosted fallback of `GlassSurface.control` cannot adapt, so it fills at
`liquidControlAdaptiveMax`, the alpha white control labels are rated at over
pure white.

Contrast is lowest at mid-luma, so white is not the worst backdrop: the
contrast bottoms out where the ramp has only just started. `liquidAdaptiveAlpha`
in `liquid_glass_adaptive.dart` reproduces the shader's curve, and
`liquid_glass_legibility_test.dart` uses it to sweep grey backdrops from 0 to 1
in steps of 0.05 for every preset and role (text 4.5:1, secondary text and
control icons 3:1, white control labels such as Play and the glass buttons
4.5:1). A grey's shader luma equals its value, and the brightest nearby luma
is what the curve takes, so the sweep is the worst case under a glyph. The
shader lifts the backdrop by the profile's `brightness` before tinting while
the tint alpha still reads the unlifted luma, so the test lifts each grey the
same way.
Change the curve in the shader and in `liquidAdaptiveAlpha` together.

## Running the lab

On Linux, `./dev player glass-diff` builds and renders the lab for you (see
"Visual diff"). To drive it interactively on a Mac, from `player/`:

    flutter run -d macos -t tool/liquid_glass_lab/main.dart

The manual Linux recipe below is what `scripts/glass-diff.sh` automates.

The player app does not build for Linux desktop without libsecret
(`flutter_secure_storage`), so on Linux run the lab from a plugin-free
scratch Flutter project. Create it with
`flutter create --platforms=linux --project-name player`, so the
`package:player/` imports resolve unchanged. Copy in `tool/liquid_glass_lab/`
as is, plus every `lib/` file the lab reaches through its imports (the
`assemble` function in `scripts/glass-diff.sh` walks them for you), and
register `shaders/liquid_glass.frag` under `flutter: shaders:`. Headless, from
the scratch project:

    xvfb-run -a -s "-screen 0 2560x1800x24" env GDK_SCALE=2 \
      flutter run -d linux -t tool/liquid_glass_lab/main.dart \
      --dart-define=LAB_SNAPSHOT=/tmp/lab.png

`GDK_SCALE=2` gives a 2x device pixel ratio. Add `LAB_GRID=true` for the
grid, `LAB_SCROLL=<px>` to scroll the backdrop first and
`LAB_SCENE=<grid|artwork|panel|osd>` to pick a scene. Every `LAB_*` value may
come from the environment as well as `--dart-define`.

## Visual diff

Every commit that stages a Liquid Glass file needs a before/after render of
that staged content. The glass files are listed in `scripts/glass-paths.sh`:
the shader, `lib/core/theme/liquid_glass/`, `depth_tokens.dart`,
`lib/presentation/widgets/glass/`, `glass_surface.dart` and the lab.

    ./dev player glass-diff [--base <ref>]

renders the lab twice, at `--base` (default: the merge base with
`origin/master`) and from the index, in four scenes: `grid` (flat colour, a
white strip and the scroll edge), `artwork` (the detail screen's controls over
painted poster-like art), `panel` (a dialog and the floating sidebar) and
`osd` (the playback OSD over a bright and a dark frame, each as sampled and as
dry glass). The `osd` scene is built from the OSD's glass pieces and the real
`ChromeScrim`, not the real bars, because the scratch project has no Riverpod and no plugins. It
prints a side-by-side per scene and a changed-pixel count. Both sides run the
staged lab, so the counts compare like with like; when the base cannot compile
the staged lab (or lacks a file it imports), it falls back to its own lab and
writes side-by-sides only; the before image is then the base's `grid` scene for
every scene name.

The run records a stamp keyed to the staged glass blobs, under
`.git/.../glass-diff/<stamp>/`. The `glass-diff` pre-commit hook recomputes the
key and refuses the commit when no stamp exists, so restaging anything means
rendering again. There is no skip: a refactor's evidence is a zero count.

Look at the images, and put the `artwork` side-by-side in the PR, plus the
`osd` one when the OSD's glass changed. Unit tests
cannot see pixels (`flutter test` has no Impeller), and #1232 shipped values
that matched the iOS 27 kit and looked worse, because nothing compared the
render against the previous one.

## Tests

`flutter test` has no Impeller, so tests drive the structure, not the
pixels: set `LiquidGlassSupport.debugOverride = true` to select the recipe
(the render object then pushes the blur alone). Pump under
`AppTheme.build(palette, liquid: true)` (or `false`) to choose glass or
Material controls. Reset `debugOverride` in `tearDown`. `liquid_glass_legibility_test.dart`
computes text and icon contrast from the tokens.

## Controls

The control layer is a small set of helpers under
`lib/presentation/widgets/glass/` (plus `PrimaryPlayButton`). Each one
renders glass when `GlassStyle.of(context)` is true, and falls back to the
widget the call site used before otherwise.

| Control | Use | With Liquid Glass off |
| --- | --- | --- |
| `GlassIconButton` | Floating back and cast buttons over the detail hero | `IconButton` |
| `PrimaryPlayButton` | Play and Resume: a neutral glass capsule with a white label | Solid white pill (`FilledButton` on the home hero) |
| `GlassButton` | The home hero's secondary action | `OutlinedButton` |
| `GlassBadge` | The home hero's episode chip and the show detail "Next Up" pill | The call site's previous decoration |
| `GlassChip` | Sort and filter chips; `chipKey` keys the inner chip so tests can read it | `ChoiceChip`, or `FilterChip` with `multiSelect` |
| `GlassDialog` | Every in-app dialog | `AlertDialog` |
| `showGlassSheet` | Every in-app bottom sheet | `showModalBottomSheet` with the caller's arguments |
| `GlassPopoverSurface` | The source picker popover | Elevated Material card |

Control-role glass (`GlassSurface.control`) casts the lens profile's shadow
(`LiquidGlassProfile.lens.shadow`), so it lifts off the content behind it. The detail
action row and the season selector use `GlassSurface.control` directly: the
action row draws circles with `grouped: true` inside one `BackdropGroup`, and
the season selector draws one capsule behind the selected season while
unselected seasons stay plain labels.

Glass controls wrap `GlassInteraction`, which supplies the press swell and
the macOS hover highlight. Sheets and the source picker popover use
`glassEmergence`: a scale from 0.9 plus a fade, or the fade alone when Reduce
Motion is on. A sheet grows from its opener only when `origin` is passed.
Dialogs go through plain `showDialog` and do not. `GlassIconButton` adapts
its diameter to short rows (the 40 point macOS title row), keeping 4 points
of clearance above and below.

Content buttons (`FilledButton`, `OutlinedButton` and the like) are capsules
with no ripple under Liquid Glass. `AppTheme.build(p, liquid: true)` sets
that, so call sites do nothing.

A widget shown inside a sheet must not paint its own opaque root surface on
Liquid Glass, or it hides the glass behind it. `FilterEditorSheet` and
`LibrarySortSheet` switch on `GlassStyle.of(context)` and drop their
background there.

Two guard tests keep new code on the helpers.
`glass_dialog_call_sites_test.dart` fails on any `AlertDialog(` outside
`GlassDialog`, and `glass_sheet_call_sites_test.dart` fails on any
`showModalBottomSheet<` outside `showGlassSheet`. Each has an allowlist for
the exceptions: the player-screen dialog (`resume_dialog.dart`), and the OSD
and player-opened sheets (`osd_sheet.dart`, `quality_selector.dart`).

## Clear and Tinted

iOS 26.1 added a Clear/Tinted Liquid Glass setting (Settings, Display &
Brightness). Apple applies it automatically to system glass, but no public
UIKit or AppKit API reports the user's choice: none was found in Apple's
documentation or in the UIAccessibility bindings as of iOS 26.2. Our shader
cannot follow it, so it ships one look tuned to the default. If Apple exposes
the value, add it to the `glassAccessibility` payload on
`mydia/native-tab-bar` and select a higher base-tint token set for Tinted.
