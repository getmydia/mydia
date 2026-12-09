# Player Apple Settings Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** On native iOS and macOS the player's settings look like Apple's Settings; every other platform is unchanged.

**Architecture:** A `SettingsIdiom` (material / ios / macos) resolved from the platform and overridable through an InheritedWidget. The shared settings widgets (`SettingsRow`, `SettingsCard`, `SettingsSection`, the dialog sidebar and `SettingsPane`) branch on it internally, so call sites do not change. iOS gets a new root list that pushes category pages at `/settings/page/:category`, built from the same bodies the macOS dialog panes show.

**Tech Stack:** Flutter, `material_ui` + `cupertino_ui` (decoupled Material/Cupertino packages), `cupertino_icons`, go_router, Riverpod.

**Spec:** `design/specs/2026-12-09-player-apple-settings-design.md`

## Global Constraints

- Apple idiom only when `PlatformFeatures.isIOS` / `isMacOS` (false on web) and `!InputCapabilities.directionalPrimary`. Never on web, Android, Linux, Windows or TV.
- Every existing test runs under the `material` idiom (the test host is Linux) and must pass unchanged. Do not edit an existing assertion to make it pass.
- The `material` branch of every widget is today's code, byte-for-byte where possible (move it into a private method rather than rewriting it).
- Colours come from `context.palette` (`MydiaPalette`); the only fixed colours are the category tile colours in Task 1.
- Strings render as given; never upper-case a header.
- Keep existing widget keys (`settings-row-switch-box`, `settings-row-select-value`, `settings-category-<name>`, `settings-category-label-<name>`, `settings-dialog-close`, `settings-dialog-back`).
- Single files: `./dev flutter test --concurrency=1 <paths>` from the repo root; whole suite `./dev player test`; analysis `./dev flutter analyze`.
- Commit with plain `git commit -F <msgfile>` from inside the worktree (direnv loaded); verify with `git show --stat HEAD`. No em dashes in copy, comments or commit messages.

## Review Focus

1. **Large text scale** (accessibility text size 2.0): Apple rows must grow, not clip; the macOS popup button keeps `maxWidth: 200` and ellipsises. Test in Task 2.
2. **Disabled rows** (null `onTap` / `onChanged`): still dimmed to 0.45, the `CupertinoSwitch` is disabled, and a press draws no highlight fill. Test in Task 2.
3. **Keyboard on the Mac:** Tab still lands on Apple rows and Enter/Space activates them, since `FocusHighlight` stays the focus owner. Test in Task 2.
4. **Compact dialog** (window below 640x420): the macOS sidebar shows tiles only, with a tooltip, and selecting still switches panes. Test in Task 4.
5. **Deep links on iOS:** `/settings?section=backup` lands on the Backup page, the existing `/settings/diagnostics` still opens the Diagnostics screen, and an unknown `/settings/page/nope` goes to `/settings`. Tests in Task 5.

---

### Task 1: `SettingsIdiom`, `SettingsTile`, category tiles, icon font

**Files:**
- Create: `player/lib/presentation/screens/settings/widgets/settings_idiom.dart`
- Modify: `player/lib/presentation/screens/settings/dialog/settings_dialog.dart` (`SettingsCategory`)
- Modify: `player/pubspec.yaml` (add `cupertino_icons: ^1.0.9` under dependencies; run `./dev flutter pub get`)
- Test: `player/test/presentation/screens/settings/widgets/settings_idiom_test.dart`

**Interfaces:**
- Produces:
  - `enum SettingsIdiom { material, ios, macos }` with `bool get isApple`.
  - `static SettingsIdiom SettingsIdiom.of(BuildContext context)`: the nearest `SettingsIdiomScope`'s idiom, else `SettingsIdiom.platformDefault`.
  - `static SettingsIdiom get platformDefault` = `resolve(isIOS: PlatformFeatures.isIOS, isMacOS: PlatformFeatures.isMacOS, isTv: InputCapabilities.directionalPrimary)`.
  - `@visibleForTesting static SettingsIdiom resolve({required bool isIOS, required bool isMacOS, required bool isTv})`.
  - `class SettingsIdiomScope extends InheritedWidget { const SettingsIdiomScope({super.key, required SettingsIdiom idiom, required Widget child}); }`
  - `@immutable class SettingsTile { const SettingsTile(this.glyph, this.color); final IconData glyph; final Color color; }` with `==`/`hashCode`.
  - `SettingsTileBox` widget: `const SettingsTileBox({super.key, required SettingsTile tile, required double size})`, a rounded square (radius `size * 0.24`) filled with `tile.color` and a white `Icon(tile.glyph, size: size * 0.62)`. Key: `ValueKey('settings-tile')`.
  - `const kAppleSystemFont = '.AppleSystemUIFont';` CoreText's system font name, which renders SF on iOS and macOS. Every Apple-idiom `TextStyle` in Tasks 2 to 6 uses it; Task 7 confirms by eye that SF, not Inter, is drawn.
  - `SettingsCategory.tile` getter (`SettingsTile`), values from the spec table:
    connections `CupertinoIcons.antenna_radiowaves_left_right` `Color(0xFF0A84FF)`; backup `CupertinoIcons.cloud` `Color(0xFF40C8E0)`; playback `CupertinoIcons.play_rectangle` `Color(0xFFFF453A)`; appearance `CupertinoIcons.paintbrush` `Color(0xFF5E5CE6)`; diagnostics `CupertinoIcons.waveform_path_ecg` `Color(0xFF8E8E93)`; about `CupertinoIcons.info` `Color(0xFF8E8E93)`.

- [ ] **Step 1: Write the failing tests**

```dart
test('resolve picks the Apple idioms only off TV', () {
  expect(SettingsIdiom.resolve(isIOS: true, isMacOS: false, isTv: false), SettingsIdiom.ios);
  expect(SettingsIdiom.resolve(isIOS: false, isMacOS: true, isTv: false), SettingsIdiom.macos);
  expect(SettingsIdiom.resolve(isIOS: false, isMacOS: false, isTv: false), SettingsIdiom.material);
  expect(SettingsIdiom.resolve(isIOS: true, isMacOS: false, isTv: true), SettingsIdiom.material);
});
test('isApple', () {
  expect(SettingsIdiom.ios.isApple, isTrue);
  expect(SettingsIdiom.macos.isApple, isTrue);
  expect(SettingsIdiom.material.isApple, isFalse);
});
testWidgets('of reads the scope, else the platform default (material on the test host)', ...);
  // pump Builder under SettingsIdiomScope(idiom: macos) -> macos; without scope -> material
test('every category has a distinct-glyph tile', () {
  final glyphs = SettingsCategory.values.map((c) => c.tile.glyph).toSet();
  expect(glyphs.length, SettingsCategory.values.length);
  expect(SettingsCategory.playback.tile, const SettingsTile(CupertinoIcons.play_rectangle, Color(0xFFFF453A)));
});
```

- [ ] **Step 2: Run, expect FAIL** (`settings_idiom.dart` missing).
  Run: `./dev flutter test --concurrency=1 test/presentation/screens/settings/widgets/settings_idiom_test.dart`
- [ ] **Step 3: Implement** the Produces list above. `SettingsCategory.tile` lives next to the existing `icon` getter; import `CupertinoIcons` from `package:cupertino_ui/cupertino_ui.dart`.
- [ ] **Step 4: Run, expect PASS.**
- [ ] **Step 5: Commit** `feat(player): add the settings idiom and category tiles`

---

### Task 2: `SettingsRow` under the Apple idiom

**Files:**
- Modify: `player/lib/presentation/screens/settings/widgets/settings_row.dart`
- Test: `player/test/presentation/screens/settings/widgets/settings_row_test.dart` (new `group('apple idiom', ...)`; pump helper wraps in `SettingsIdiomScope`)

**Interfaces:**
- Consumes: `SettingsIdiom.of`, `SettingsTile`, `SettingsTileBox` (Task 1).
- Produces: `SettingsRow.navigation({..., SettingsTile? icon})`; public field `final SettingsTile? icon` (null on every other constructor). Task 3 reads `row.icon != null`; Task 6 passes tiles.

Behaviour under `isApple` (values from the spec's type table; `ios` | `macos`):
- Title 17/w400 | 13/w400 `textPrimary` (`scheme.error` when `danger`); subtitle 15 | 11 `textSecondary`. Every Apple `TextStyle` sets `fontFamily: kAppleSystemFont` (Task 1), because a style without a family merges with the theme's Inter.
- Minimum height 44 | 36; padding 16 horizontal, 11 | 8 vertical.
- No `InkWell`. A `_PressHighlight` (Listener on pointer down/up/cancel, `StatefulWidget`) paints `palette.surfaceHigh` behind content while pressed, only when the row has a callback. `FocusHighlight` and `MergeSemantics` wrap exactly as today.
- Chevron: `CupertinoIcons.chevron_forward` 17 | `CupertinoIcons.chevron_right` 13, `textDisabled`.
- Toggle: `CupertinoSwitch(value, onChanged, activeTrackColor: palette.primary)`; macOS wraps it in `Transform.scale(scale: 0.8)` inside a `SizedBox(51*0.8, 31*0.8)`; the `settings-row-switch-box` key stays on that box (iOS box is 51x31).
- Select: iOS draws the value text (15 | n/a, `textSecondary`, ellipsis, maxWidth 200) then the chevron; macOS draws a popup button (radius 5, `palette.surfaceHigh`, hairline `palette.border`, value 13, then `CupertinoIcons.chevron_up_chevron_down` 11; `minHeight: 22, maxWidth: 200`). Both keep key `settings-row-select-value` and `ExcludeFocus`.
- Tile: when `icon != null`, `SettingsTileBox(size: 29 | 20)` then 12 | 8 gap before the text. Ignored under `material`.

- [ ] **Step 1: Write the failing tests** (all inside `SettingsIdiomScope(idiom: SettingsIdiom.ios)` unless noted)

```dart
testWidgets('no ink under Apple', ...) // find.byType(InkWell) findsNothing for navigation, select, action
testWidgets('toggle draws a CupertinoSwitch and the row flips it', ...)
  // find.byType(CupertinoSwitch) findsOneWidget; tap row title -> onChanged(true) called... (tap the switch; activate via FocusHighlight with Enter after focusing, like _focusTests)
testWidgets('navigation and select still call onTap', ...)
testWidgets('tile only on navigation with icon, never under material', ...)
  // ios + icon -> find.byKey(ValueKey('settings-tile')) findsOneWidget; material + icon -> findsNothing
testWidgets('iOS select shows value and chevron_forward, no expand_more', ...)
testWidgets('macOS select shows the popup chevrons', ...) // SettingsIdiom.macos; find.byIcon(CupertinoIcons.chevron_up_chevron_down)
testWidgets('disabled rows dim and draw no press fill', ...)
  // onTap null -> Opacity 0.45; gesture down on row -> no ColoredBox/DecoratedBox with palette.surfaceHigh under the row
testWidgets('press highlights an enabled row', ...) // gesture down -> surfaceHigh fill present; up -> gone
testWidgets('Tab focuses an Apple row and Enter activates it', ...) // macos idiom; reuse _node helper
testWidgets('text scale 2.0 grows the row instead of clipping', ...)
  // MediaQuery(textScaler: TextScaler.linear(2)); long select value; tester.takeException() isNull; row height > 44
```

- [ ] **Step 2: Run, expect FAIL.** `./dev flutter test --concurrency=1 test/presentation/screens/settings/widgets/settings_row_test.dart`
- [ ] **Step 3: Implement.** Split `build` into `_buildMaterial` (today's body, moved unchanged) and `_buildApple(SettingsIdiom)`. `_SelectValue` stays for material; add `_AppleSelectValue`.
- [ ] **Step 4: Run, expect PASS**, including every pre-existing test in the file.
- [ ] **Step 5: Commit** `feat(player): Apple settings rows`

---

### Task 3: `SettingsCard` and `SettingsSection` under the Apple idiom

**Files:**
- Modify: `player/lib/presentation/screens/settings/widgets/settings_section.dart`
- Test: `player/test/presentation/screens/settings/widgets/settings_section_test.dart` (new apple group)

**Interfaces:**
- Consumes: `SettingsIdiom.of`; `SettingsRow.icon` (Task 2).
- Produces: nothing new; same constructors.

Under `isApple`:
- Card: `DecoratedBox` with `palette.surfaceVariant`, radius 10 (ios) | 8 (macos); macOS adds `Border.all(color: palette.border, width: 0.5)`; `ClipRRect` so the press fill respects the corners. No `GlassSurface.faux`.
- Dividers: `Divider(height: 0.5, thickness: 0.5, color: palette.divider)` with `indent` = 16, or when the row above is `SettingsRow` with `icon != null`: 16 + 29 + 12 = 57 (ios) | 16 + 20 + 8 = 44 (macos).
- Section header: ios 13/w400 `textSecondary`, padding `fromLTRB(16, 0, 16, 6)`; macos 13/w600 `textPrimary`, padding `fromLTRB(2, 0, 2, 8)`. Footer: ios 13 | macos 11, `textSecondary`, padding `fromLTRB(16|2, 6, 16|2, 0)`. Strings as given.
- Focus-order wrapping untouched.

- [ ] **Step 1: Write the failing tests**

```dart
testWidgets('Apple card has no faux glass', ...) // find.byType(GlassSurface) findsNothing (ios)
testWidgets('header and footer render as given', ...) // label 'Video quality' -> find.text('Video quality') findsOneWidget; find.text('VIDEO QUALITY') findsNothing
testWidgets('divider under a tiled row is inset past the tile', ...)
  // ios; two navigation rows, first with icon -> first Divider.indent == 57; without icon -> 16
```

- [ ] **Step 2: Run, expect FAIL.**
- [ ] **Step 3: Implement** with `_buildMaterial` / `_buildApple` splits as in Task 2.
- [ ] **Step 4: Run, expect PASS** (with `settings_row_test.dart` and `settings_sections_test.dart`).
- [ ] **Step 5: Commit** `feat(player): Apple settings cards and sections`

---

### Task 4: macOS dialog (sidebar and pane)

**Files:**
- Modify: `player/lib/presentation/screens/settings/dialog/settings_dialog_sidebar.dart` (`_CategoryItem`, `_AccountCard`, `_UpdatePill`)
- Modify: `player/lib/presentation/screens/settings/dialog/settings_dialog.dart` (`SettingsPane`)
- Modify: `player/lib/presentation/screens/settings/dialog/settings_panes.dart` (`_bodyPadding` becomes a function of the idiom)
- Test: `player/test/presentation/screens/settings/dialog/settings_dialog_sidebar_test.dart`, `.../settings_dialog_test.dart` (new macos groups)

**Interfaces:**
- Consumes: `SettingsIdiom`, `SettingsCategory.tile`, `SettingsTileBox` (Task 1).
- Produces: `EdgeInsets settingsBodyPadding(BuildContext context)` in `settings_panes.dart`: `fromLTRB(20, 4, 20, 24)` under macOS, today's `fromLTRB(40, 4, 40, 24)` otherwise. Task 5 uses it.

Under `macos` (the dialog is desktop-only, so only `macos` and `material` reach it):
- `_CategoryItem`: height 28, radius 6, `SettingsTileBox(tile: category.tile, size: 20)`, label 13/w400 system font; selected = `palette.primary` fill with white label and tile unchanged; unselected transparent. No `InkWell`: `GestureDetector` + the same press fill as rows (`palette.surfaceHigh`), wrapped in `FocusHighlight(onActivate: onTap)`. Keep `Semantics(selected, button)`, the `settings-category-*` keys, compact tooltip and `trailing`.
- `_AccountCard`: avatar 40, name 13/w600, host 11/w400 `textSecondary`, no card chrome, same `onTap` and semantics. `_UpdatePill` restyled as 11px text in `palette.primary` with a 6px dot.
- `SettingsPane`: header row height 44; back is a `CupertinoIcons.chevron_left` 15 plain button (same key, tooltip); close is a 14px circle `palette.surfaceHigh` with `CupertinoIcons.xmark` 9 (same key); title 15/w600, description 11 `textSecondary`, padding 20 instead of 40.

- [ ] **Step 1: Write the failing tests** (wrap in `SettingsIdiomScope(idiom: SettingsIdiom.macos)`, reuse each file's pump helper)

```dart
testWidgets('macOS sidebar draws a tile per category and no ink', ...)
  // find.byKey(ValueKey('settings-tile')) findsNWidgets(SettingsCategory.values.length); find.byType(InkWell) findsNothing
testWidgets('selected item fills with the primary colour', ...)
testWidgets('compact macOS sidebar: tiles with tooltips, selecting switches', ...) // compact: true; tap tile of playback -> onSelect(playback)
// settings_dialog_test.dart:
testWidgets('macOS dialog: selecting a category switches panes and Esc closes', ...)
```

- [ ] **Step 2: Run, expect FAIL.**
- [ ] **Step 3: Implement.**
- [ ] **Step 4: Run, expect PASS** for both files plus `open_settings_test.dart`.
- [ ] **Step 5: Commit** `feat(player): System Settings style dialog on macOS`

---

### Task 5: Category bodies and the iOS category page route

**Files:**
- Modify: `player/lib/presentation/screens/settings/dialog/settings_panes.dart` (extract bodies)
- Create: `player/lib/presentation/screens/settings/apple_settings_page.dart`
- Modify: `player/lib/core/router/app_router.dart` (`/settings` route: child route + redirect)
- Modify: `player/lib/presentation/screens/settings/settings_nav.dart` (location helper)
- Test: `player/test/presentation/screens/settings/apple_settings_page_test.dart`, `player/test/presentation/screens/settings/settings_nav_test.dart`

**Interfaces:**
- Consumes: `settingsBodyPadding` (Task 4), `SettingsIdiom` (Task 1).
- Produces:
  - `class SettingsCategoryBody extends ConsumerWidget { const SettingsCategoryBody({super.key, required SettingsCategory category, required EdgeInsets padding, String? connectionsSection, bool wideConnectionsHeader = false}); }`: a scrollable body: connections `ConnectionsHubBody(padding, initialSection: connectionsSection, wideHeader: wideConnectionsHeader)`; diagnostics `DiagnosticsBody(padding)`; backup/appearance/about/playback the `ListView`s today's panes build (playback = video, skipping, remote control). `settingsRootPage` and `_PlaybackPage`/`_ConnectionsPage` now build their pane around it; behaviour unchanged.
  - `String settingsCategoryLocation(SettingsCategory c) => '/settings/page/${c.name}'` in `settings_nav.dart`.
  - `class AppleSettingsPage extends StatelessWidget { const AppleSettingsPage({super.key, required SettingsCategory category}); }`: a transparent `Scaffold` whose `appBar` is a `CupertinoNavigationBar` (`middle: Text(category.label(l10n))`, `previousPageTitle: l10n.settingsTitle`, background `palette.surface` at 0.9, no border) and whose body is `SettingsCategoryBody(category, padding: EdgeInsets.fromLTRB(16, 16, 16, DockInsets.bottomOf(context)))`.
  - Router: under the existing `/settings` `GoRoute`, a child `GoRoute(path: 'page/:category', pageBuilder: CupertinoPage(child: AppleSettingsPage(...)))`; its `redirect` returns `/settings` when `:category` is not a `SettingsCategory` name. The `/settings` route gains `redirect`: when `SettingsIdiom.platformDefault == SettingsIdiom.ios` and `backupRequestOf(state.uri) != null`, return `settingsCategoryLocation(SettingsCategory.backup)`. Expose the redirect as `@visibleForTesting String? settingsRedirect(Uri uri, SettingsIdiom idiom)` in `settings_nav.dart` so it is testable without a platform.

- [ ] **Step 1: Write the failing tests**

```dart
// settings_nav_test.dart
test('settingsCategoryLocation', () => expect(settingsCategoryLocation(SettingsCategory.backup), '/settings/page/backup'));
test('backup deep link redirects on iOS only', () {
  final uri = Uri.parse('/settings?section=backup&request=1');
  expect(settingsRedirect(uri, SettingsIdiom.ios), '/settings/page/backup');
  expect(settingsRedirect(uri, SettingsIdiom.material), isNull);
  expect(settingsRedirect(Uri.parse('/settings'), SettingsIdiom.ios), isNull);
});
// apple_settings_page_test.dart: a GoRouter with /settings, /settings/page/:category (built from the same
// route factory the app uses: extract `GoRoute settingsRoute()` from app_router.dart if needed) and /settings/diagnostics
testWidgets('page shows the category title and body', ...) // /settings/page/appearance -> find.text(l10n.settingsAppearanceSection) in CupertinoNavigationBar
testWidgets('unknown category goes back to /settings', ...) // go('/settings/page/nope') -> router location '/settings'
testWidgets('/settings/diagnostics still opens the Diagnostics screen', ...) // find.byType(DiagnosticsScreen)
```

- [ ] **Step 2: Run, expect FAIL.**
- [ ] **Step 3: Implement.** If the test needs the route without the whole app router, extract `GoRoute buildSettingsRoute()` in `app_router.dart` and use it in both.
- [ ] **Step 4: Run, expect PASS**, plus `settings_dialog_test.dart`, `settings_bodies_nav_test.dart`, `open_settings_test.dart` (the pane extraction must not change the dialog).
- [ ] **Step 5: Commit** `feat(player): iOS settings category pages`

---

### Task 6: iOS root list

**Files:**
- Create: `player/lib/presentation/screens/settings/apple_settings_root.dart`
- Modify: `player/lib/presentation/screens/settings/settings_screen.dart` (`build` returns `AppleSettingsRoot` when `SettingsIdiom.of(context) == SettingsIdiom.ios`; the rest of `build` unchanged)
- Test: `player/test/presentation/screens/settings/settings_screen_test.dart` (new ios group, reusing `_pump` with `SettingsIdiomScope(idiom: SettingsIdiom.ios)` around the router)

**Interfaces:**
- Consumes: `SettingsRow.navigation(icon:)` (Task 2), `SettingsSection` (Task 3), `SettingsCategory.tile` (Task 1), `settingsCategoryLocation` (Task 5).
- Produces: `class AppleSettingsRoot extends ConsumerWidget { const AppleSettingsRoot({super.key}); }`

Layout: `CustomScrollView` with `CupertinoSliverNavigationBar(largeTitle: Text(l10n.settingsTitle), border: null, backgroundColor: palette.surface at 0.9)`, then `SliverPadding(16, 8, 16, DockInsets.bottomOf)` over a `SliverList` of:
1. When `mydiaAccountCountProvider <= 1` and a username is known: `SettingsSection(label: null, children: [SettingsRow.navigation(key: Key('settings-account-row'), title: username, subtitle: serverUrl host, onTap: activeId == null ? null : () => SettingsNavScope.of(context).openInstance(activeId))])`.
2. `const UpdateCard()` (draws nothing without an update, as today).
3. `SettingsSection(label: null, children: [for c before startsGroup: SettingsRow.navigation(key: Key('settings-root-${c.name}'), title: c.label(l10n), icon: c.tile, onTap: () => context.push(settingsCategoryLocation(c)))])`, 35pt gap, then the same for Diagnostics and About.
4. `VersionFooter(version: currentVersion)`.

Data comes from the same providers `SettingsScreen.build` already watches (`settingsControllerProvider`, `activeSourceIdProvider`, `mydiaAccountCountProvider`, `updateProvider`); keep `publishBackdropSource(ref, BackdropSource.none)`.

- [ ] **Step 1: Write the failing tests**

```dart
testWidgets('iOS root lists every category', ...)
  // for c in SettingsCategory.values: find.byKey(Key('settings-root-${c.name}')) findsOneWidget
  // find.byType(PlaybackVideoSection) findsNothing (no long page)
testWidgets('tapping a category pushes its page', ...) // tap settings-root-playback -> router location '/settings/page/playback'
testWidgets('account row opens the bound instance', ...)
testWidgets('material idiom still builds the long page', ...) // existing behaviour: find.byType(PlaybackVideoSection) findsOneWidget without scope
```

- [ ] **Step 2: Run, expect FAIL.**
- [ ] **Step 3: Implement.**
- [ ] **Step 4: Run, expect PASS**, then the whole suite: `./dev player test` and `./dev flutter analyze` (both clean).
- [ ] **Step 5: Commit** `feat(player): iOS settings root list`

---

### Task 7: Goldens and on-device verification (on the Mac)

**Files:**
- Create: `player/test/presentation/screens/settings/apple_settings_golden_test.dart` (+ `goldens/`)

Follow `test/presentation/widgets/video_controls/chrome_bottom_bar_golden_test.dart`: `@TestOn('mac-os')`, `@Tags(['skip_very_good_optimization'])`, the same header comment about generation on macOS and icon tofu. Three goldens, all on the default dark palette:
- `apple_settings_root_ios.png`: `AppleSettingsRoot` at 390x844 under `SettingsIdiom.ios` (provider overrides as in Task 6's test).
- `apple_settings_playback_ios.png`: `AppleSettingsPage(category: playback)` at 390x844.
- `apple_settings_dialog_macos.png`: the dialog on Playback at 880x600 under `SettingsIdiom.macos`.

- [ ] **Step 1:** On the Mac (Remote Control), generate: `flutter test --update-goldens test/presentation/screens/settings/apple_settings_golden_test.dart`; then run without the flag, expect PASS. Inspect the three PNGs by eye.
- [ ] **Step 2:** `./dev player macos run`, open Settings (Cmd+,), and capture before/after screenshots of Playback and Appearance next to macOS System Settings. Repeat on the iOS simulator for the root list and Playback page next to iOS Settings.
- [ ] **Step 3:** Fix anything that reads wrong against Apple's Settings (spacing, weights); re-run Tasks 2 to 6 tests and regenerate goldens if the fix moved them.
- [ ] **Step 4: Commit** goldens: `test(player): Apple settings goldens`. Screenshots go on an orphan `pr-assets/<N>` branch when the PR exists, not in this branch.
