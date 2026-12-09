# Player: Apple settings

Date: 2026-12-09
Status: approved direction, awaiting spec review

## Goal

On native iOS and macOS, the player's settings should look like Apple's own
Settings instead of an Android app. Today every platform shares one
Material look: ink ripples on every row, Material icons (`chevron_right`,
`expand_more`, `hub_outlined`), a dropdown-style pill for selects, the
custom Frosted switch, a 14/500 Inter type scale, and outlined faux-glass
cards.

Success: on a Mac the settings dialog reads like System Settings, on an
iPhone the settings flow reads like the Settings app, judged by
side-by-side screenshots against Apple's own. Android, Linux, Windows, web
and TV look exactly as they do now.

## Decisions

- **Match Apple's Settings**, not just remove the Android tells: native
  structure, controls, type and density on both Apple platforms.
- **Triggered by platform.** Native iOS or macOS gets the Apple look
  whatever the glass material (Liquid or Frosted). Web on a Mac, every
  other platform and TV keep today's look.
- **Icon tiles on the sidebar and top-level navigation rows only.** Toggles
  and selects inside a page stay text-only, as most of Apple's own subpages
  do.
- **iOS becomes a root list plus pushed pages**, reusing the category split
  the macOS dialog already has (`SettingsCategory`, `settingsRootPage`).
- **One code path.** The shared settings widgets take an idiom and style
  themselves; call sites do not change. No parallel Apple widget set, and
  no stock `CupertinoListSection`/`CupertinoListTile` (iOS-only in feel,
  wrong for macOS, and they fight `FocusHighlight` and the palette).
- No setting is added or removed, storage is unchanged, and colours still
  come from the active `MydiaPalette` (every preset is dark).

## Non-goals

- An iPad split view like iPad Settings. iPad uses the iPhone flow.
- Native pickers. A select's trigger changes; the sheet or dialog it opens
  does not.
- Restyling the bespoke cards (connections constellation, theme preview
  grid, update card) beyond placing them inside the Apple grouping.
- A separate native Settings window on macOS. It stays the in-app dialog.
- Changing the type face of anything outside settings.

## `SettingsIdiom`

New `player/lib/presentation/screens/settings/widgets/settings_idiom.dart`:

```dart
enum SettingsIdiom { material, ios, macos }
```

`isApple` is true for `ios` and `macos`. The two Apple values exist because
sizes and controls differ between them; "the Apple idiom" below means
either.

- `SettingsIdiom.of(context)` reads an InheritedWidget
  (`SettingsIdiomScope`) and otherwise resolves from the platform:
  `ios` or `macos` when `PlatformFeatures.isIOS` / `isMacOS` (both false on
  web) and `!InputCapabilities.directionalPrimary`; `material` otherwise.
- Tests pin it with `SettingsIdiomScope(idiom: ..., child: ...)` instead of
  `debugDefaultTargetPlatformOverride`, so a test never depends on the
  host platform.
- Every Apple branch below reads this one value. It plays the role
  `GlassStyle.of` plays for materials.

## Shared widgets under the Apple idiom

All under `player/lib/presentation/screens/settings/widgets/`. The
`material` branch of each is today's code, unchanged.

### Type

Apple-idiom settings text uses the platform system font (SF): the
`TextStyle`s leave `fontFamily` unset under a settings-local
`DefaultTextStyle` instead of inheriting Inter. Sizes:

| | iOS | macOS |
| --- | --- | --- |
| Row title | 17 / w400 | 13 / w400 |
| Row subtitle | 15 / w400, `textSecondary` | 11 / w400, `textSecondary` |
| Section header | 13 / w400, `textSecondary` | 13 / w600, `textPrimary` |
| Section footer | 13 / w400, `textSecondary` | 11 / w400, `textSecondary` |
| Row minimum height | 44 | 36 |

Strings render as given. The header is never upper-cased (screen readers
would spell it, and `find.text` would break), matching the existing
`SettingsSection` rule.

### `SettingsRow`

- **No `InkWell`.** A pressed row fills with `palette.surfaceHigh` while the
  pointer is down, as UIKit and AppKit highlight a cell. `FocusHighlight`
  stays the focus and activation owner, so keyboard traversal on the Mac
  and `MergeSemantics` on toggles work as before.
- **Chevron:** `CupertinoIcons.chevron_forward` at 17px on iOS,
  `CupertinoIcons.chevron_right` at 13px on macOS, both `textDisabled`.
- **Switch:** `CupertinoSwitch` with `activeTrackColor: palette.primary`.
  On macOS it is scaled to 0.8 (AppKit's small switch). The 40x24
  `settings-row-switch-box` keyed box becomes the switch's own size under
  the Apple idiom; the key stays.
- **Select:** on iOS the value in `textSecondary` followed by the chevron
  (no pill). On macOS a popup button: radius-5 `palette.surfaceHigh` fill,
  hairline `palette.border`, the value, then
  `CupertinoIcons.chevron_up_chevron_down` at 11px. Both keep the
  `settings-row-select-value` key and the `ExcludeFocus` wrapper; the row
  stays the focus target.
- **Icon tile:** a new optional `SettingsTile? icon` on `.navigation` only
  (`SettingsTile(IconData glyph, Color colour)`). It draws a rounded square
  (29pt, radius 7 on iOS; 20pt, radius 5 on macOS) filled with the colour
  and a white glyph, before the title. The `material` idiom ignores it, so
  the Material look gains no icons.
- `danger` rows keep `scheme.error` for the title.

### `SettingsCard`

- Flat `palette.surfaceVariant` fill. No `GlassSurface.faux`, no outline on
  iOS; a hairline `palette.border` outline on macOS.
- Radius 10 on iOS (inset grouped), 8 on macOS.
- Dividers 0.5px `palette.divider`, inset to where the row's text starts
  (16, or past the tile when the row has one). The card still draws them,
  so a row never knows whether it is last. The card picks each divider's
  inset from the row above it: `child is SettingsRow && child.icon != null`
  means past the tile. Any other child (a bespoke card, a custom row) gets
  the plain 16.

### `SettingsSection`

- Header and footer per the type table, inset 16 on iOS and 2 on macOS.
- The `FocusMemoryItem` / `SettingsFocusOrder` wrapping is unchanged. It
  only runs under `directionalPrimary`, which the Apple idiom never is.

## macOS: the settings dialog

Files: `dialog/settings_dialog.dart`, `dialog/settings_dialog_sidebar.dart`,
`dialog/settings_panes.dart`.

- **Category tiles.** `SettingsCategory` gains a `SettingsTile tile`
  getter used by both Apple hosts:

  | Category | Glyph | Colour |
  | --- | --- | --- |
  | connections | `antenna_radiowaves_left_right` | system blue `#0A84FF` |
  | backup | `cloud` | teal `#40C8E0` |
  | playback | `play_rectangle` | red `#FF453A` |
  | appearance | `paintbrush` | indigo `#5E5CE6` |
  | diagnostics | `waveform_path_ecg` | grey `#8E8E93` |
  | about | `info` | grey `#8E8E93` |

  The Material sidebar keeps its current `IconData` and tint.
- **Sidebar.** `palette.surface` column. Items are 28pt rows with the
  20pt tile and a 13/w400 label. The selected item is an accent-filled
  radius-6 rounded rectangle with white text; no ripple, the same pressed
  fill as rows. The group gap before Diagnostics (`startsGroup`) stays.
- **Account block.** The account card becomes System Settings' block:
  40pt avatar, name 13/w600, "Mydia account" (or server) 11/w400 under it.
  The update pill stays, restyled as a small row under the block.
- **Pane.** Title 15/w600 at the top of the pane, description 11px
  `textSecondary` under it. `_bodyPadding` becomes 20 on the Apple idiom
  (40 today), matching System Settings' density.
- The dialog frame, size, compact behaviour, Esc to close and per-category
  navigators are unchanged.

## iOS: root list and pushed pages

`settings_screen.dart` gains an Apple branch; the Material branch (and so
Android, TV and the web player) is untouched.

- **Root.** Large-title "Settings" that collapses on scroll, then:
  1. an account row (avatar, name, server) that opens the bound Mydia
     instance through `SettingsNav.openInstance`; hidden when several Mydia
     accounts exist, as `SettingsIdentity` is today;
  2. the update banner row, only when an update is available;
  3. one inset-grouped card of tiled rows for the categories before
     `startsGroup`, then a second card for Diagnostics and About;
  4. the version footer.

  Backup is omitted on the web player today; the Apple idiom is never web,
  so the iOS root always lists it.
- **Pages.** A new route `/settings/page/:category` (`SettingsCategory.name`;
  `/settings/diagnostics` is already taken, hence `page/`) renders the
  category's body, the same one its dialog pane shows (extracted as
  `SettingsCategoryBody`), under an iOS navigation bar: back chevron and
  the category label as an inline title, as Settings' subpages do. The
  root keeps the collapsing large title.
  The iOS page transition gives swipe-back. Drill-ins from inside a page
  already go through `SettingsNav`, so `RouterSettingsNav` needs no change.
- **Deep link.** `settingsBackupLocation` (`/settings?section=backup`)
  redirects to `/settings/page/backup` under the Apple idiom, so the
  pairing notice's "View" lands on the Backup page. The existing
  `/settings/devices`, `/settings/diagnostics` and
  `/settings/paired-devices` routes are unchanged. An unknown
  `:category` redirects to `/settings`.
- The page bodies are the dialog panes' bodies, so the two Apple platforms
  share one information architecture. The dialog's `SettingsPane` header
  is not used on iOS; the navigation bar carries the title.

## Dependencies

`CupertinoIcons` in `cupertino_ui` draws from the `cupertino_icons` font
package, which the player does not depend on today; without it every glyph
above renders blank. Add `cupertino_icons` to `player/pubspec.yaml`.

## Testing

Widget tests go in the existing files, each with a new `apple` group pinned
through `SettingsIdiomScope`:

- `widgets/settings_row_test.dart`: no `InkWell` under Apple; a
  `CupertinoSwitch` is present and tapping or activating the row flips it;
  navigation and select rows still call `onTap`; the tile renders only on
  `.navigation` with `icon`, and never under `material`; the iOS select
  shows value plus chevron, the macOS select the popup button.
- `widgets/settings_section_test.dart`: header and footer render as given
  (no upper-casing).
- `dialog/settings_dialog_sidebar_test.dart` and
  `dialog/settings_dialog_test.dart`: tiles render, selecting a category
  switches panes, Esc closes.
- `settings_screen_test.dart`: the Apple root lists every
  `SettingsCategory`; tapping a row pushes `/settings/page/<name>`;
  `section=backup` lands on the Backup page.

The existing tests run under the `material` idiom unchanged and must keep
passing; they are the guard that Android, Linux, Windows, web and TV did
not move. `settings_focus_tv_test.dart` is untouched.

Goldens, following `chrome_bottom_bar_golden_test.dart`'s setup: the iOS
root, one iOS category page (Playback) and the macOS dialog on Playback.

Real-device check: `./dev player macos run` on the Mac and the iOS
simulator there, with before/after screenshots next to Apple's own
Settings for the PR, on a `pr-assets/<N>` branch.
