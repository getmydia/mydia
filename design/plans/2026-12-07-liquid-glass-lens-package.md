# liquid_glass_lens Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Extract the player's Liquid Glass into the public pub.dev package `liquid_glass_lens` (repo `getmydia/liquid_glass_lens`), and migrate Mydia onto it with the glass-diff gate removed.

**Architecture:** History-preserving `git filter-repo` extraction into a new repo. A temporary `lib/src/legacy/` shim holds the Mydia members the kit still needs, so the lab builds unchanged and gets tagged `baseline`. Decoupling then replaces each shim use with `GlassTokens` constants and a `GlassTheme` `ThemeExtension`, and every step has to show 0 changed pixels against `baseline`. Mydia then consumes the package in one PR.

**Tech Stack:** Flutter `>=3.50.0 <3.51.0`, Dart `>=3.14.0`, `material_ui` 1.11.1, Swift (iOS/macOS plugin), bash + ImageMagick + Xvfb, GitHub Actions, pub.dev OIDC publishing.

**Spec:** `design/specs/2026-12-07-liquid-glass-lens-package-design.md`

## Global Constraints

- Package name `liquid_glass_lens`; repo `getmydia/liquid_glass_lens`; local checkout `~/Code/liquid_glass_lens`.
- Class names are unchanged (`LiquidGlassFilter`, `GlassSurface`, `GlassButton`, ...).
- The package depends on Flutter and `material_ui` only. No Riverpod, and no `package:player` imports once Task 5 is done.
- Shader asset path: `packages/liquid_glass_lens/shaders/liquid_glass.frag`.
- Plugin channel: `liquid_glass_lens/accessibility`, with method `query` and push `changed`, payload `{'reduceTransparency': bool, 'increaseContrast': bool}`.
- Accessibility timing: query timeout 2 seconds; a push that lands during an in-flight query beats that query's reply; re-query on app resume; non-Apple platforms return `GlassAccessibility.none` without calling the channel.
- Visual diff: Linux release build, `xvfb-run -s "-screen 0 2560x1800x24"`, `GDK_SCALE=2`, scenes `grid artwork panel osd kit`, `magick compare -metric AE -fuzz 1%`.
- `0.1.0` is tagged only with 0 pixels changed against tag `baseline` in every scene.
- Token values never change. Each one is copied verbatim from `player/lib/core/theme/depth_tokens.dart` at Mydia `3c5740959`.
- Run Flutter in the package repo through Mydia's toolchain: `direnv exec ~/Code/mydia flutter <args>`, with cwd at the package repo. Plans below write this as `FL <args>`.
- Mydia commits: stage every path first, then `direnv exec . git commit -F <msgfile>` from the worktree, one commit per step, and check each with `git show --stat`. No `--no-verify`.
- Nothing is pushed, no repo is created and nothing is published without the user's go-ahead (marked **USER** below).
- No em dashes in docs or comments. No real movie or TV titles in scenes, fixtures or screenshots: lab artwork stays abstract.

## Review Focus

1. **An app with no `GlassTheme` and no `GlassAccessibilityHost`** (a bare `MaterialApp` using `GlassButton`) should render with defaults and throw nothing. Pinned in Task 4.
2. **Shader that fails to load** (web, `flutter test` without the asset, an old Skia device) should make `LiquidGlassSupport.available` false and render the frosted fallback with no exception. Pinned in Task 3.
3. **A push arriving after the host is disposed, or before the first query reply returns,** should cause no `setState` after dispose and no stale overwrite. Pinned in Task 5.
4. **Theme animation between two `GlassTheme`s** (`AnimatedTheme` on a preset change) should lerp colours and never throw. Pinned in Task 4.
5. **A Mydia palette preset switch while glass is on screen** should repaint the glass in the new preset's colours, because Mydia builds its `GlassTheme` per preset. Pinned in Task 10.

---

## Part A: the package repo

### Task 1: Extract with history and make the package build and test

**Files:**
- Create: `~/Code/liquid_glass_lens/` (filter-repo output), `pubspec.yaml`, `analysis_options.yaml`, `lib/src/legacy/{palette,surface_roles,app_theme,colors,press_scale,focus_emphasis,reduced_motion,input_capabilities,depth_tokens,ambient_tint,chrome_scrim}.dart`, `LICENSE` (same licence as Mydia's `LICENSE`)
- Test: every moved test under `test/`

**Interfaces:**
- Produces: the layout from the spec ("Package layout"). `lib/src/legacy/` contains only the members the moved files reference, with values unchanged. Later tasks delete it file by file.

- [ ] **Step 1: Run filter-repo on a fresh clone**

```bash
git clone https://github.com/getmydia/mydia ~/Code/liquid_glass_lens && cd ~/Code/liquid_glass_lens
git filter-repo \
  --path player/shaders/liquid_glass.frag \
  --path player/lib/core/theme/liquid_glass/ \
  --path player/lib/presentation/widgets/glass/ \
  --path player/lib/presentation/widgets/glass_surface.dart \
  --path player/tool/liquid_glass_lab/ \
  --path player/test/core/theme/liquid_glass/ \
  --path player/test/presentation/widgets/glass/ \
  --path player/test/presentation/widgets/glass_surface_test.dart \
  --path player/docs/liquid-glass.md \
  --path-rename player/shaders/:shaders/ \
  --path-rename player/lib/core/theme/liquid_glass/:lib/src/core/ \
  --path-rename player/lib/presentation/widgets/glass/:lib/src/render/ \
  --path-rename player/lib/presentation/widgets/glass_surface.dart:lib/src/surface/glass_surface.dart \
  --path-rename player/tool/liquid_glass_lab/:tool/lab/lib/ \
  --path-rename player/test/:test/ \
  --path-rename player/docs/liquid-glass.md:doc/liquid-glass.md
```

Expected: `git log --oneline | wc -l` is greater than 1, and `git log --follow lib/src/render/liquid_glass_filter.dart` reaches back to its first Mydia commit.

- [ ] **Step 2: Move the files into their final folders**

Use `git mv`: the kit (`glass_button`, `glass_icon_button`, `glass_chip`, `glass_badge`, `glass_slider`, `glass_popover`, `glass_sheet`, `glass_dialog`, `glass_dialog_layout`) goes to `lib/src/kit/`; `glass_accessibility.dart` to `lib/src/a11y/`; `osd_glass.dart` to `lib/src/surface/`; `glass_style.dart` stays in `lib/src/core/`. Delete the call-site tests that test Mydia screens: `glass_dialog_call_sites_test.dart` and `glass_sheet_call_sites_test.dart`.

- [ ] **Step 3: Write `pubspec.yaml`**

`name: liquid_glass_lens`, `version: 0.1.0-dev`, the environment from Global Constraints, dependencies `flutter`, `material_ui: 1.11.1`, and for now `flutter_riverpod` at Mydia's pinned version (Task 6 removes it). Declare `flutter: shaders: [shaders/liquid_glass.frag]`. Copy `analysis_options.yaml` from `player/`.

- [ ] **Step 4: Create the legacy shim and rewrite imports**

Copy each Mydia file named under **Files** from Mydia `3c5740959` into `lib/src/legacy/`, cut down to the members the moved code and tests reference. Rewrite every `package:player/...` and relative import that points outside the package to the shim or the new location. Change the shader load path to the Global Constraints value.

- [ ] **Step 5: Analyze and test**

Run: `FL pub get && FL analyze && FL test`
Expected: no analyzer errors. Every moved test passes, including `liquid_glass_shader_parity_test.dart` and `liquid_glass_legibility_test.dart`.

- [ ] **Step 6: Commit**

```bash
git add -A && git commit -m "build: standalone package from Mydia's Liquid Glass, legacy shim"
```

### Task 2: Standalone lab, kit scene, glass-diff, baseline tag

**Files:**
- Create: `tool/lab/pubspec.yaml` (path dependency `liquid_glass_lens: {path: ../..}`), `tool/lab/linux/` (`flutter create --platforms=linux`), `tool/lab/lib/kit_scene.dart`, `tool/glass-diff.sh`
- Modify: `tool/lab/lib/main.dart` (scene switch gains `kit`)

**Interfaces:**
- Produces: `tool/glass-diff.sh [--base <ref>] [--out <dir>]`. It writes `<scene>-before.png`, `<scene>-after.png`, `<scene>-side.png` and `<scene>-diff.png` to the out directory (default `build/glass-diff/`), prints `<scene>: <N> pixels changed` per scene, and exits non-zero on a build or render failure. `--base` defaults to `git merge-base HEAD origin/main`. The "after" side is the working tree.
- Produces: `LAB_SCENE` / `LAB_SNAPSHOT` environment contract, unchanged from Mydia's lab.

- [ ] **Step 1: Add the `kit` scene**

`kit_scene.dart` lays out over the artwork backdrop, at fixed positions: `GlassButton` (enabled, disabled, prominent), `GlassIconButton`, `GlassChip` (selected and not), `GlassBadge`, `GlassSlider` at 0.4, an open `GlassPopover`, and a `GlassDialog` panel. It renders once with `GlassStyle(liquid: true)` and once with `liquid: false` (two columns), under the shim's default-preset theme.

- [ ] **Step 2: Port `glass-diff.sh`**

Keep Mydia's `scripts/glass-diff.sh` rendering, labelling and compare functions verbatim. Replace `export_base`/`export_index`/`assemble` with `git worktree add --detach <tmp> <base>`, and build `tool/lab` in each tree. Drop the stamp logic, since there's no pre-commit gate any more. Keep the fallback: when the base tree's lab cannot render a scene that exists only in the head (for example `kit` before this commit), print `<scene>: new scene, no diff` and continue.

- [ ] **Step 3: Self-check**

Run: `tool/glass-diff.sh --base HEAD`
Expected: `0 pixels changed` for `grid artwork panel osd kit`.

- [ ] **Step 4: Commit and tag**

```bash
git add -A && git commit -m "tool: standalone lab with a kit scene, worktree-based glass-diff"
git tag baseline
```

### Task 3: `GlassTokens`

**Files:**
- Create: `lib/src/theme/glass_tokens.dart`
- Modify: every file in `lib/src/` that reads `DepthTokens.liquid*`, `osdDry*` or `liquidKnobFillOpacity`
- Delete: the matching members in `lib/src/legacy/depth_tokens.dart` (delete the file if it ends up empty)
- Test: `test/theme/glass_tokens_test.dart`, `test/core/liquid_glass_support_test.dart`

**Interfaces:**
- Produces: `abstract final class GlassTokens`. Each `DepthTokens.liquidFooBar` becomes `GlassTokens.fooBar` with the same type and value (for example `liquidPressScale` becomes `pressScale` at `1.04`, `liquidPressCurve` becomes `pressCurve` = `Curves.easeOutBack`, `liquidLightRest` becomes `lightRest` = `Offset(0.25, 0.0)`). Renames: `osdDryTintOpacity` becomes `dryTintOpacity` (0.70), `osdDryPanelTintOpacity` becomes `dryPanelTintOpacity` (0.85), `osdDryCatchLightAlpha` becomes `dryCatchLightAlpha` (0.06), `osdDryPressGlow` becomes `dryPressGlow` (0.03), `liquidKnobFillOpacity` becomes `knobFillOpacity` (0.85). `osdTint` (`Color(0xFF0C0B0A)`) and the `blur*`, `radiusOsd*`, `rim*` tokens stay in the shim until Task 5.

- [ ] **Step 1: Write the value-pin test**

`glass_tokens_test.dart` asserts each constant against the literal value in `depth_tokens.dart` at `3c5740959`, one `expect` per token, for example `expect(GlassTokens.adaptiveRadius, 12.0)` and `expect(GlassTokens.pressDuration, const Duration(milliseconds: 180))`.

- [ ] **Step 2: Add the Review Focus 2 test**

In `liquid_glass_support_test.dart`: with the program loader stubbed to throw, `LiquidGlassSupport.available` is false. A `GlassSurface` with a liquid tint under `GlassStyle(liquid: true)` then pumps without exception, and its tree contains a `BackdropFilter` and no `LiquidGlassFilter`.

- [ ] **Step 3: Run the tests to see them fail**

Run: `FL test test/theme/glass_tokens_test.dart`
Expected: FAIL, `GlassTokens` undefined.

- [ ] **Step 4: Create `GlassTokens` and repoint every reader**

- [ ] **Step 5: Verify**

Run: `FL analyze && FL test && tool/glass-diff.sh --base baseline`
Expected: all pass, and `0 pixels changed` in all five scenes.

- [ ] **Step 6: Commit**

```bash
git add -A && git commit -m "feat: GlassTokens holds the glass constants"
```

### Task 4: `GlassTheme` and the decoupled kit

**Files:**
- Create: `lib/src/theme/glass_theme.dart`
- Modify: `lib/src/kit/*.dart`, `lib/src/surface/glass_surface.dart`, `lib/src/render/glass_interaction.dart`, `tool/lab/lib/kit_scene.dart` (installs `GlassTheme()` in place of the shim theme)
- Delete: `lib/src/legacy/` entirely
- Test: `test/theme/glass_theme_test.dart`; the moved kit and surface tests switch their theme setup from the shim to `GlassTheme`

**Interfaces:**
- Produces:

```dart
@immutable
class GlassTintColors { const GlassTintColors({required this.ground, required this.surface}); final Color ground, surface; }

typedef GlassFocusBuilder = Widget Function(BuildContext context, Widget child, BorderRadius radius, {bool circular});
typedef GlassPressBuilder = Widget Function(BuildContext context, Widget child, {required bool enabled});

class GlassTheme extends ThemeExtension<GlassTheme> {
  const GlassTheme({
    this.foreground, this.foregroundSecondary, this.foregroundDisabled,
    this.accent, this.background, this.surfaceVariant, this.surfaceHigh,
    this.border, this.hairline, this.error,
    this.controlRadius, this.buttonHeight, this.prominentButtonHeight, this.fontFamily,
    this.ambientTintOf, this.focusBuilder, this.pressBuilder,
    this.directionalInput = false,
  });
  static GlassTheme of(BuildContext context); // extension or const default GlassTheme()
  // non-null resolved getters, e.g. Color get resolvedForeground
}
```

- Default values: the colours are those of the default dark preset in Mydia's `palette.dart` (`textPrimary`, `textSecondary`, `textDisabled`, `primary`, `background`, `surfaceVariant`, `surfaceHigh`, `border`), `hairline` is `surface_roles` `hairlineStrong`, and `error` is `AppColors.error`, all at `3c5740959`. `controlRadius` is `SurfaceRoles.radiusControl`, `buttonHeight` is `AppTheme.secondaryButtonHeight`, `prominentButtonHeight` is `AppTheme.primaryButtonHeight`, and `fontFamily` is `AppTheme.displayFamily`. `ambientTintOf` defaults to `GlassTintColors(ground: background, surface: surfaceHigh)`. `focusBuilder` and `pressBuilder` default to returning `child` unchanged.
- Mapping inside the kit:
  - `context.palette.X` becomes the matching `GlassTheme` field.
  - `AmbientTint.of` becomes `ambientTintOf(context)`.
  - `FocusEmphasis(...)` becomes `focusBuilder`.
  - `PressScale(...)` becomes `pressBuilder`.
  - `InputCapabilities.directionalPrimary` becomes `directionalInput`.
  - `ReducedMotion.of` becomes `MediaQuery.disableAnimationsOf(c) || MediaQuery.accessibleNavigationOf(c)` in a private helper in `lib/src/core/motion.dart`.
- Mydia-only `GlassSurface` constructors (`osd`, `osdPill`, `appBar`, `modal` and any other reading `osd*`, `blur*` or `radiusOsd*` tokens) are deleted from the package along with their tests. `osdRole` stays as a plain constructor parameter. The `rim*` tokens move to `GlassTokens` as `rimColor` and `rimWidth`, with values unchanged.

- [ ] **Step 1: Write the theme tests (Review Focus 1 and 4)**

In `glass_theme_test.dart`:
- `GlassTheme.of` under a bare `MaterialApp` equals the defaults.
- A bare `MaterialApp` with no `GlassTheme`, no `GlassAccessibilityHost` and `GlassStyle(liquid: true)`, holding one of each kit widget, pumps and taps without exception.
- `GlassTheme(accent: red).lerp(GlassTheme(accent: blue), 0.5).resolvedAccent == Color.lerp(red, blue, 0.5)`, and `lerp(null, t)` returns `this`.
- With a custom `focusBuilder` that wraps in `KeyedSubtree(key: ValueKey('focus'))`, `GlassButton` contains that key.

- [ ] **Step 2: Run them to see them fail**

Run: `FL test test/theme/glass_theme_test.dart`
Expected: FAIL, `GlassTheme` undefined.

- [ ] **Step 3: Implement `GlassTheme` and repoint the kit and surface, then delete `lib/src/legacy/`**

- [ ] **Step 4: Verify**

Run: `FL analyze && FL test && tool/glass-diff.sh --base baseline && ! grep -rn "legacy/" lib test tool`
Expected: all pass, and `0 pixels changed` in all five scenes, `kit` included (the defaults equal the shim's values).

- [ ] **Step 5: Commit**

```bash
git add -A && git commit -m "feat: GlassTheme themes the kit; drop the Mydia shim"
```

### Task 5: Accessibility plugin, no Riverpod

**Files:**
- Create: `ios/Classes/LiquidGlassLensPlugin.swift`, `ios/liquid_glass_lens.podspec`, `macos/Classes/LiquidGlassLensPlugin.swift`, `macos/liquid_glass_lens.podspec`, `ios/liquid_glass_lens/Package.swift` and `macos/liquid_glass_lens/Package.swift` if the Flutter 3.50 plugin template generates SwiftPM manifests (follow `flutter create --template=plugin --platforms=ios,macos` output), `lib/src/a11y/accessibility_channel.dart`
- Modify: `pubspec.yaml` (`flutter.plugin.platforms.ios/macos.pluginClass: LiquidGlassLensPlugin`, remove `flutter_riverpod`), `lib/src/a11y/glass_accessibility.dart`, `lib/src/surface/osd_glass.dart`
- Test: `test/a11y/glass_accessibility_test.dart` (port), `test/surface/osd_glass_test.dart`

**Interfaces:**
- Produces: `class GlassAccessibilityChannel { GlassAccessibilityChannel({MethodChannel? channel}); Future<GlassAccessibility?> query(); Stream<GlassAccessibility> get changes; void dispose(); }`
- Produces: `class GlassAccessibilityHost extends StatefulWidget { const GlassAccessibilityHost({super.key, required this.child, this.channel, @visibleForTesting this.isApple}); }`. It provides `GlassAccessibilityScope`. `GlassAccessibility`, `GlassAccessibility.none`, `fromChannel` and `GlassAccessibilityScope` keep their current API.
- Produces: `OsdGlassScope({required OsdGlassMode mode, required Widget child})` and `OsdGlass.of(context)`, plus the pure `resolveOsdGlassMode(...)` unchanged. `videoSurfaceOutputProvider` and `OsdGlassHost` are deleted from the package (Mydia keeps them in Task 10).
- Swift: iOS reads `UIAccessibility.isReduceTransparencyEnabled` and `isDarkerSystemColorsEnabled`, and observes `reduceTransparencyStatusDidChangeNotification` and `darkerSystemColorsStatusDidChangeNotification`. macOS reads `NSWorkspace.shared.accessibilityDisplayShouldReduceTransparency` and `accessibilityDisplayShouldIncreaseContrast`, and observes `NSWorkspace.accessibilityDisplayOptionsDidChangeNotification` on `NSWorkspace.shared.notificationCenter`. Both send `changed` with the payload. Port the logic from Mydia's `player/{ios,macos}/Runner/NativeTabBarPlugin.swift`.

- [ ] **Step 1: Port the tests against a mock `MethodChannel` (Review Focus 3)**

- Initial query reply applies.
- No reply within 2 s leaves `none`, and a later push still applies.
- A push during an in-flight query wins over its reply.
- `MissingPluginException` yields `none`.
- `isApple: false` makes no channel call.
- `AppLifecycleState.resumed` re-queries.
- A push and a late reply after the host is disposed raise no error (`tester.takeException()` is null).

- [ ] **Step 2: Run them to see them fail**

Run: `FL test test/a11y/`
Expected: FAIL, `GlassAccessibilityChannel` undefined.

- [ ] **Step 3: Implement the channel, host and OSD scope, then the Swift plugins**

- [ ] **Step 4: Verify**

Run: `FL analyze && FL test && ! grep -rn riverpod lib pubspec.yaml && tool/glass-diff.sh --base baseline`
Expected: all pass, no Riverpod, and `0 pixels changed` in all five scenes.

- [ ] **Step 5: Commit**

```bash
git add -A && git commit -m "feat: own iOS/macOS accessibility plugin; drop Riverpod"
```

### Task 6: Public barrel and example

**Files:**
- Create: `lib/liquid_glass_lens.dart`, `example/` (`flutter create --platforms=ios,macos,linux,android,web example`), `example/lib/main.dart`, `CHANGELOG.md` (`## 0.1.0` entry)
- Modify: `tool/lab/lib/*.dart` and `test/**` to import only the barrel
- Test: `test/public_api_test.dart`

**Interfaces:**
- Produces: the barrel exports `GlassStyle`, `LiquidGlassProfile`, `LiquidGlassSupport`, `LiquidGlassFilter`, `DryLiquidGlass`, `GlassPointer`, `GlassInteraction`, `GlassHitTarget`, `GlassEmergence`, `GlassAccessibility`, `GlassAccessibilityScope`, `GlassAccessibilityHost`, `GlassSurface`, `GlassTint`, `OsdRole`, `OsdGlassMode`, `OsdGlassScope`, `OsdGlass`, `resolveOsdGlassMode`, every kit widget, `GlassTheme`, `GlassTintColors`, `GlassTokens`. `LiquidGlassUniforms`, `liquid_geometry` and `liquid_glass_adaptive` stay private under `src/`.

- [ ] **Step 1: Write `public_api_test.dart`**

It imports only `package:liquid_glass_lens/liquid_glass_lens.dart` and pumps the example's home widget: a backdrop image with a `GlassSurface`, a `GlassButton`, a `GlassChip` and a `GlassSlider` under `GlassAccessibilityHost` and `GlassTheme()`, with no exception.

- [ ] **Step 2: Implement the barrel and the example (`example/lib/main.dart` under 80 lines, abstract gradient backdrop)**

- [ ] **Step 3: Verify**

Run: `FL analyze && FL test && FL pub publish --dry-run`
Expected: pass, and the dry run reports 0 warnings.

- [ ] **Step 4: Commit**

```bash
git add -A && git commit -m "feat: public barrel and example app"
```

### Task 7: Screenshots, comparison app, README

**Files:**
- Create: `tool/screenshots.sh`, `tool/compare/` (Flutter app, Linux), `tool/compare/lib/main.dart`, `doc/images/*.png`, `doc/comparison.md` (evidence per feature cell), `README.md`
- Modify: `tool/lab/lib/main.dart` (`LAB_THEME=light|dark`, `LAB_A11Y=none|reduceTransparency|increaseContrast`)

**Interfaces:**
- Consumes: the lab's render path (`LAB_SCENE`, `LAB_SNAPSHOT`) and the render and label functions from `tool/glass-diff.sh` (move them to `tool/render-lib.sh`, sourced by all three scripts).
- Produces: `tool/screenshots.sh [--check]`, which writes `doc/images/<scene>-<theme>[-<a11y>].png` for scenes `grid artwork panel osd kit`, themes `dark light`, plus `kit-dark-reduceTransparency.png` and `kit-dark-increaseContrast.png`, and `doc/images/compare-<library>.png` plus `compare-sheet.png`. `--check` renders to a temp dir and exits 1 when any image differs from the committed one by more than 0 pixels at 1% fuzz.
- `tool/compare/pubspec.yaml` pins the latest stable versions of `liquid_glass_renderer`, `flutter_liquid_glass`, `liquid_glass_kit` and `glassmorphism`. Each panel renders the same 320x200 rounded rectangle (radius 28) over the lab's artwork backdrop: one with plain `BackdropFilter` blur at sigma 20, one per library through its main glass widget at its documented defaults, and one with `liquid_glass_lens` `GlassSurface` at the control role.

- [ ] **Step 1: Light/dark and a11y variants in the lab, then `tool/screenshots.sh`; run it and commit the images**

Run: `tool/screenshots.sh && tool/screenshots.sh --check`
Expected: the second run exits 0.

- [ ] **Step 2: Build `tool/compare`, render the comparison images, and check every panel by eye for a library that failed to render (a blank panel means its API was misused, so fix the call)**

- [ ] **Step 3: Write `doc/comparison.md`**

One section per library. For each feature row from the spec ("Feature table"), give yes, no or partial with a link to the file and line in that library's source at the pinned version, or to its docs. Never fill a cell from memory.

- [ ] **Step 4: Write `README.md`**

Sections in order:
1. A hero image (`artwork-dark.png`).
2. One paragraph on what it is.
3. A grid of the five scenes.
4. Accessibility pair images.
5. A "Compared with" section: `compare-sheet.png`, the feature table with `liquid_glass_lens` as the first column and each cell linked to `doc/comparison.md`, and one neutral sentence per library on when to pick it.
6. Install.
7. Quick start (10 lines or fewer, from the example).
8. `GlassTheme` recipe.
9. Performance note (one shader pass per surface, `grouped` shares a backdrop).
10. Known limits (web cannot blur an `HtmlElementView` video; `sampled` OSD needs Impeller on Apple).
11. A link to `doc/liquid-glass.md`.

Use no Mydia names except an "Origin" line linking the Mydia repo.

- [ ] **Step 5: Verify**

Run: `FL pub publish --dry-run` (the README images resolve as relative paths), then render the README with `gh markdown-preview` or any local preview and check every image loads.
Expected: dry run clean, no broken images.

- [ ] **Step 6: Commit**

```bash
git add -A && git commit -m "docs: README with screenshots and library comparison"
```

### Task 8: CI and publishing workflow

**Files:**
- Create: `.github/workflows/ci.yml`, `.github/workflows/glass-diff.yml`, `.github/workflows/publish.yml`

**Interfaces:**
- `ci.yml` (push and PR): `flutter analyze`, `flutter test`, `tool/screenshots.sh --check`, `dart pub publish --dry-run`, on `ubuntu-latest` with Flutter pinned to the Global Constraints range via `subosito/flutter-action`, plus apt `xvfb imagemagick`.
- `glass-diff.yml` (`pull_request`): `tool/glass-diff.sh --base ${{ github.event.pull_request.base.sha }}`. It uploads `build/glass-diff/` as an artifact and posts or updates one PR comment (marker `<!-- glass-diff -->`) holding the per-scene summary and the `*-side.png` images, linked from the artifact or pushed to an orphan `pr-assets/<N>` branch. A failed render fails the job.
- `publish.yml` (tags `v*`): `dart-lang/setup-dart/.github/workflows/publish.yml@v1` reusable workflow, which uses OIDC.

- [ ] **Step 1: Write the three workflows**

- [ ] **Step 2: Validate locally**

Run: `actionlint .github/workflows/*.yml` (through `nix shell nixpkgs#actionlint -c` if it isn't installed)
Expected: no errors.

- [ ] **Step 3: Commit**

```bash
git add -A && git commit -m "ci: test, glass-diff PR comment, OIDC publish"
```

### Task 9: Publish 0.1.0

- [ ] **Step 1: Final pixel check**

Run: `tool/glass-diff.sh --base baseline`
Expected: `0 pixels changed` in all five scenes.

- [ ] **Step 2: Manual Apple check**

Run `FL run -d macos` in `example/`. Toggle System Settings > Accessibility > Display > Reduce Transparency, then Increase Contrast, while the app runs. The glass should turn solid, then gain a rim, within a second each. Report what you saw. If you have no Mac, mark this step blocked; don't skip it.

- [ ] **Step 3: USER creates the repo and pushes**

`gh repo create getmydia/liquid_glass_lens --public --source . --push`, and push tags `baseline`.

- [ ] **Step 4: USER does the first publish by hand**

Set `version: 0.1.0`, commit, tag `v0.1.0`, run `dart pub publish` (OIDC cannot create a package), transfer it to the getmydia verified publisher if one exists, and enable automated publishing from `getmydia/liquid_glass_lens` with tag pattern `v{{version}}` in the pub.dev admin page.

- [ ] **Step 5: Confirm**

Run: `curl -s https://pub.dev/api/packages/liquid_glass_lens | python3 -c "import json,sys;print(json.load(sys.stdin)['latest']['version'])"`
Expected: `0.1.0`

---

## Part B: Mydia migration (this worktree, one PR)

### Task 10: Depend on the package and build Mydia's `GlassTheme`

**Files:**
- Modify: `player/pubspec.yaml` (add `liquid_glass_lens` as a git dependency on `getmydia/liquid_glass_lens`, `ref:` the `v0.1.0` commit SHA; until the repo is pushed, `path: ../../liquid_glass_lens`), `player/lib/core/theme/app_theme.dart`, `player/lib/core/theme/depth_tokens.dart` (delete the `liquid*` members and `liquidKnobFillOpacity`; keep `osd*`, `blur*`, `rim*`), `player/lib/presentation/widgets/glass_surface.dart`, `player/lib/presentation/widgets/glass/osd_glass.dart`, the 47 importers, `player/tool/liquid_glass_lab/` (deleted), `player/test/core/theme/depth_tokens_test.dart`, `player/test/presentation/widgets/primary_play_button_glass_test.dart`
- Delete: `player/shaders/liquid_glass.frag` and its `pubspec.yaml` entry, `player/lib/core/theme/liquid_glass/`, every file in `player/lib/presentation/widgets/glass/` except `osd_glass.dart`, and the moved tests (all of `test/core/theme/liquid_glass/` and `test/presentation/widgets/glass/` except `glass_dialog_call_sites_test.dart`, `glass_sheet_call_sites_test.dart`, `liquid_glass_legibility_test.dart`, `glass_surface_osd_liquid_test.dart` and `osd_glass_test.dart`, the last two retargeted at `MydiaGlassSurface` and `OsdGlassHost`; `test/presentation/widgets/glass_surface_test.dart` keeps only its `osd`/`osdPill`/`appBar`/`modal` cases)
- Test: `player/test/core/theme/mydia_glass_theme_test.dart`; `player/test/presentation/widgets/glass/liquid_glass_legibility_test.dart` (kept, rewritten against Mydia's `GlassTheme` for every preset)

**Interfaces:**
- Consumes: the package barrel (Task 6).
- Produces: `GlassTheme mydiaGlassTheme(Palette p, SurfaceRoles roles)` in `app_theme.dart`, added to `ThemeData.extensions` next to `GlassStyle`. Its fields are `palette` and `roles` values, `ambientTintOf: (c) { final t = AmbientTint.of(c); return GlassTintColors(ground: t.ground, surface: t.surface); }`, `focusBuilder` wrapping `FocusEmphasis(borderRadius: radius, circular: circular, size: FocusSize.control, child: child)`, `pressBuilder` wrapping `PressScale(enabled: enabled, child: child)`, and `directionalInput: InputCapabilities.directionalPrimary`.
- Produces: Mydia's `glass_surface.dart` keeps the `osd`, `osdPill`, `appBar` and `modal` constructors as a widget `MydiaGlassSurface` built on the package `GlassSurface`. Only those named-constructor call sites change (`GlassSurface.osd(...)` becomes `MydiaGlassSurface.osd(...)`); plain `GlassSurface(...)` calls use the package widget. Mydia's `osd_glass.dart` keeps only `videoSurfaceOutputProvider` and `OsdGlassHost`, which provides the package's `OsdGlassScope`.

- [ ] **Step 1: Write `mydia_glass_theme_test.dart` (Review Focus 5)**

- For each preset, `mydiaGlassTheme(p, roles)` has `resolvedForeground == p.textPrimary` and `resolvedAccent == p.primary`.
- A pumped app showing a `GlassButton` and then switching preset finds a `GlassTheme` whose `resolvedForeground` equals the new preset's `textPrimary` (`Theme.of(tester.element(find.byType(GlassButton))).extension<GlassTheme>()`).

- [ ] **Step 2: Run it to see it fail**

Run: `direnv exec . bash -c 'cd player && flutter test test/core/theme/mydia_glass_theme_test.dart'`
Expected: FAIL, `mydiaGlassTheme` undefined.

- [ ] **Step 3: Implement**

Add the dependency, `mydiaGlassTheme`, `MydiaGlassSurface` and the slim `osd_glass.dart`. Replace glass imports in the importers with `package:liquid_glass_lens/liquid_glass_lens.dart`. Rename `DepthTokens.liquid*` uses to `GlassTokens.*` per the Task 3 mapping. Delete the moved code, the tests and the lab.

- [ ] **Step 4: Verify**

Run: `direnv exec . bash -c 'cd player && flutter analyze && flutter test'`
Expected: no analyzer errors; the full player suite passes.

- [ ] **Step 5: Commit**

Message: `refactor(player): consume liquid_glass_lens`

### Task 11: Native accessibility moves to the package plugin

**Files:**
- Modify: `player/ios/Runner/NativeTabBarPlugin.swift`, `player/macos/Runner/NativeTabBarPlugin.swift` (remove `glassAccessibility()`, its method case and its notification observers), `player/lib/core/platform/native_tab_bar_channel.dart` (remove `queryGlassAccessibility`, `NativeGlassAccessibilityChanged` and the `glassAccessibilityChanged` decode), `player/lib/app.dart` (the `GlassAccessibilityHost` at line ~698 is now the package's; no Riverpod)
- Test: `player/test/core/platform/native_tab_bar_channel_test.dart` (remove the glass cases)

- [ ] **Step 1: Remove the glass cases from `native_tab_bar_channel_test.dart`, then add one asserting that a `glassAccessibilityChanged` call from native is ignored without throwing**

- [ ] **Step 2: Remove the Dart and Swift code**

- [ ] **Step 3: Verify**

Run: `direnv exec . bash -c 'cd player && flutter analyze && flutter test && ! grep -rn "glassAccessibility" lib ios/Runner macos/Runner'`
Expected: pass, and grep finds nothing.

- [ ] **Step 4: Commit**

Message: `refactor(player): glass accessibility flags come from liquid_glass_lens`

### Task 12: Remove the gate and update docs

**Files:**
- Delete: `scripts/glass-paths.sh`, `scripts/glass-diff.sh`, `scripts/check-glass-diff.sh`, `scripts/check-glass-diff-test.sh`, `player/docs/liquid-glass.md`
- Modify: `devenv.nix` (remove the `glass-diff` hook block), `.github/workflows/ci-nix.yml` (remove the "Assert the glass-diff guard" step), `dev` (remove the usage line at ~16 and ~184, the `glass-diff)` case at ~754, and `glass-diff` from the `player` usage string at ~988), `AGENTS.md` (replace the "Liquid Glass changes ... need `./dev player glass-diff`" paragraph with one line pointing at `getmydia/liquid_glass_lens`), `player/CLAUDE.md` and any `player/docs/*.md` that link `liquid-glass.md` (`grep -rln "liquid-glass.md\|glass-diff" player AGENTS.md docs design/README.md`)

- [ ] **Step 1: Delete and edit as listed**

- [ ] **Step 2: Verify**

Run: `grep -rn "glass-diff\|glass-paths\|liquid-glass.md" --exclude-dir=design --exclude-dir=.git . ; bash -n dev && ./dev 2>&1 | head -40`
Expected: grep finds nothing outside `design/`, and `./dev` prints usage without `glass-diff`.

- [ ] **Step 3: Commit inside the devenv shell**

The hook config regenerates on shell entry, so check that `.pre-commit-config.yaml` has no `glass-diff` entry first. Message: `chore: the glass-diff gate moved to liquid_glass_lens`

### Task 13: Pin the release and verify

- [ ] **Step 1: Switch the dependency to `liquid_glass_lens: ^0.1.0` from pub.dev and run `flutter pub get`, then commit `pubspec.yaml` and `pubspec.lock`**

- [ ] **Step 2: Full verification**

Run: `direnv exec . bash -c 'cd player && flutter analyze && flutter test'`
Expected: pass.

- [ ] **Step 3: Manual macOS check**

`./dev player macos run`. Toggle Reduce Transparency and Increase Contrast while the app runs: glass surfaces turn solid, then gain a rim. Report what you saw, or mark it blocked without a Mac.

- [ ] **Step 4: Before/after screenshots**

Capture Settings, a glass dialog, a sheet and the OSD on `master` and on this branch at the same window size. Push them to an orphan `pr-assets/<N>` branch for the PR body.

- [ ] **Step 5: Run `get_risk` on the changed files if Repowise is available, then hand off to finishing-a-development-branch (PR, CodeRabbit, manual merge)**
