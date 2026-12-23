# Flutter Player - Development Guidelines

This is the Flutter player for Mydia, built for streaming media playback on
web, Android, Android TV, iOS, macOS, Windows and Linux.

Deeper reference lives alongside this file in `player/docs/`:

- [workflow.md](docs/workflow.md) - codegen, running the suite, analyze, and the
  format hook that drops your file out of its own commit. **Run
  `./dev player setup` first in any new worktree.**
- [testing.md](docs/testing.md) - scripting a Mydia server with
  `ScriptedMydiaTransport` and `FakeMydiaTransport`, and why inline Dart
  GraphQL strings skip schema validation.
- [riverpod.md](docs/riverpod.md) - writes from `dispose`, post-await `ref`, and
  testing a throwing notifier.
- [l10n.md](docs/l10n.md) - translating the player: ARB messages, the
  language setting, and adding text (all of `lib/` is checked).
- [packaging.md](docs/packaging.md) - Windows, iOS and fastlane.
- [playback.md](docs/playback.md) - who decides direct play, copy or
  transcode, how a source is verified and replaced, and the failure memory.
- [downloads.md](docs/downloads.md) - the one download pipeline, plans per source, records keyed by source, offline progress sync.
- [native-tab-bar.md](docs/native-tab-bar.md) - the iOS 26 native tab bar, the
  iPadOS 26 native sidebar and the macOS split-view sidebar: root swap
  ordering, touch pass-through, the `mydia/native-tab-bar` channel, insets,
  `chromeLeading`, the cast accessory, and how the native sidebars mirror
  `SidebarContent`'s rows.
- Liquid Glass: the material, its widgets, tokens and accessibility flags come
  from the `liquid_glass_lens` package (`getmydia/liquid_glass_lens`); its docs
  and visual-diff lab live there. Mydia keeps only `mydiaGlassTheme` in
  `app_theme.dart`, `MydiaGlassSurface` and `OsdGlassHost`.

## Project Overview

- **Platforms**: web (served by Mydia Server at `/player`), Android and Android TV, iOS, macOS, Windows, Linux
- **State Management**: Riverpod with code generation
- **Routing**: go_router with hash-based URLs
- **Data Layer**: GraphQL documents with codegen, sent through each instance's `MydiaClient`
- **Storage**: flutter_secure_storage (credentials), Hive (cache). Open Hive
  through `initAppHive()` in `core/storage/app_hive.dart`, never
  `Hive.initFlutter()` -- it puts boxes in the user's Documents folder. A new box also needs adding to `kMydiaHiveBoxes`.

## Development Commands

**Always use the `./dev` wrapper from the project root:**

```bash
./dev up -d               # Start the server and the web UI
./dev player logs         # Show the code generator's output
./dev player restart      # Restart the code generator
./dev player setup        # Install deps and run code generation
./dev player build        # Build the web player the dev server serves
./dev player icons        # Regenerate web icons from assets/*.svg (--check verifies)
./dev flutter pub get     # Install dependencies
./dev flutter analyze     # Run static analysis
./dev player test         # Whole suite, parallel bundles (~95s)
./dev flutter test --concurrency=1 <paths>  # Specific files
```

### Android and Android TV

Android builds go through the root flake's dev shells instead of the web dev
server, so they are not part of `./dev up`:

```bash
./dev player android build      # Release APK (arm only)
./dev player android run        # Debug build on a connected device
./dev player android tv-run     # Provision/start the pinned API 36 Android TV
                                # emulator and run the debug app
./dev player android shell      # .#android shell for manual commands
```

`tv-run` uses a second Nix shell, `.#android-tv`, with the pinned API 36
revision 4 `android-tv` x86_64 image and emulator. Release APKs stay arm-only;
x86_64 is debug/emulator only.

- **Requirements:** Linux KVM (`/dev/kvm` readable and writable; user in the
  `kvm` group) and a graphical Wayland or X11 session. The emulator is headful
  and the runner refuses to start without a display. It passes `-gpu host`
  because the `tv_1080p` software GLES path has crashed once the app paints;
  try other `-gpu` modes if host GPU passthrough fails on your machine.
- **First run** fetches the system image (~990 MB compressed, ~8.7 GB unpacked)
  plus the emulator into the Nix store. Later runs reuse them; nothing is
  installed with `sdkmanager`.
- **AVD state** lives in `${ANDROID_AVD_HOME:-$HOME/.android/avd}` as
  `mydia-tv-api-36.avd/` and `mydia-tv-api-36.ini`. Delete both to start clean.
- **Ownership:** the run stops only an emulator it started. An already-running
  `mydia-tv-api-36` is reused and left running on exit.
- Extra arguments pass through to `flutter run`, e.g.
  `./dev player android tv-run --dart-define=SOME_FLAG=1`.

Inspect or drive the running emulator from a second shell:

```bash
nix develop .#android-tv --command adb devices
```

### Web player on the server

`./dev player build` runs `flutter build web --base-href /player/`. The dev
server serves the result, `player/build/web`, at `/player` on its `PORT` after
`./dev restart`, with your session passed to the app. For hot reload, run the
app itself, for example `./dev flutter run -d chrome`, against that server.

## Architecture

This project follows Clean Architecture with three layers:

```
lib/
├── core/           # Infrastructure (theme, routing, auth, GraphQL)
├── domain/         # Business models (pure Dart, no Flutter)
└── presentation/   # UI (screens, widgets, controllers)
```

### Layer Responsibilities

- **core/**: App configuration, routing, theme, GraphQL client, auth service
- **domain/models/**: Plain Dart classes representing business entities
- **presentation/screens/**: Full-page widgets with their controllers
- **presentation/widgets/**: Reusable UI components

## Widget conventions

- Key list items by id: `ValueKey(item.id)`.
- Handle null explicitly; use `!` only where null is impossible.
- Use named parameters for widgets with more than two.
- Extract a widget once its pattern appears three times.
- Log with `debugPrint`; the linter rejects `print`.
- Use the existing `ShimmerCard` for loading placeholders.

## GraphQL Guidelines

### Query Organization

Write documents as `.graphql` files under `lib/graphql/` (see
`lib/graphql/README.md`) and use codegen:

```bash
./dev flutter pub run build_runner build
```

### Error Handling

**Always** handle GraphQL errors gracefully:

```dart
// GOOD: failures are a SourceException (MydiaGraphqlError for server errors)
try {
  final data = await client.request(documentNodeQueryMovieDetail, vars);
  return Result.success(Query$MovieDetail.fromJson(rootQuery(data)));
} on SourceException catch (e) {
  return Result.error(e.message);
}

// BAD - ignores the failure
final data = await client.request(documentNodeQueryMovieDetail, vars);
```

## Navigation (go_router)

### Route Paths

There is no `Routes` helper class anywhere in `lib/`, and the established
convention is raw string interpolation at the call site for app-level routes
(`/login`, `/sources/manage`). Every source location is `/s/:sourceId/...`
and is built only by the functions in
`presentation/screens/detail/detail_links.dart`; never concatenate one in a
screen. Detail routes are **singular**: `/s/:sourceId/movie/:id`,
`/s/:sourceId/show/:id`, `/s/:sourceId/episode/:id`. The unprefixed
`/movie/:id` family only redirects (`core/router/legacy_routes.dart`).

```dart
// Navigate to new screen
context.go(sourceItemLocation(ref));

// Push onto stack (keeps back button)
context.push(sourceItemLocation(ref));

// Replace current screen
context.replace('/login');
```

## Common Patterns

### Cached Images

**Always** use `ArtworkImage` for network images, never `CachedNetworkImage`
directly. It routes every load through `artworkImageProvider`, whose codec
survives being asked for its frame twice. Without that, artwork turns black on
Firefox and vanishes on Safari when it scrolls back into view. A test enforces
it.

```dart
ArtworkImage(
  imageUrl: movie.posterUrl,
  cacheManager: PosterCacheManager(),
  placeholder: (_) => const ShimmerCard(),
  errorWidget: (_) => const Icon(Icons.error),
)
```

## Code Generation

After modifying Riverpod providers or GraphQL queries, run:

```bash
./dev flutter pub run build_runner build
```

Generated files (`*.g.dart`) are excluded from analysis and should not be edited manually.
