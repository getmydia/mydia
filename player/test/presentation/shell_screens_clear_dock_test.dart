// Every screen routed inside the shell sits above the floating mobile dock, so
// every one of them has to reserve its height. Settings and Calendar both
// shipped without doing so: an explicit `ListView.padding` switches off the
// list's own MediaQuery inset, and a `CustomScrollView` never had one.
// `no_magic_dock_padding_test.dart` catches a screen that reserves the wrong
// amount; this catches one that reserves nothing.
//
// Static, because most shell screens need their whole provider graph to mount.
// The cost is that it proves a screen reserves clearance somewhere, not that
// every branch (an empty state, an error state) does.

import 'dart:io';

import 'package:flutter_test/flutter_test.dart';

const String _routerPath = 'lib/core/router/app_router.dart';

/// Defines `DockGap` itself, so it would satisfy the check for any screen
/// that merely imports it.
const String _dockInsetsPath = 'lib/core/layout/dock_insets.dart';

final RegExp _shellBuilder = RegExp(
  r'=>\s*(?:const\s+)?([A-Z]\w*(?:Screen|RouteStub))\(',
);

/// A page widget built inside `buildSettingsRoute`: its root screen after
/// `=>`, and the iOS category pages as a `child:`. `CupertinoPage<void>(` and
/// `ShellPageInset(` do not match, being the route's frame, not its content.
final RegExp _settingsRouteBuilder = RegExp(
  r'(?:=>|child:)\s*(?:const\s+)?([A-Z]\w*(?:Screen|Page))\(',
);
final RegExp _classDecl = RegExp(r'^class (\w+)', multiLine: true);
final RegExp _import = RegExp(r"""^import '([^']+)'""", multiLine: true);
final RegExp _reservesDock = RegExp(
  r'DockInsets\.bottomOf\(|\bDockGap\(|\bSliverDockGap\(',
);

/// The source of the `ShellRoute(...)` call, matched by parentheses.
String _shellRouteBlock(String router) {
  final start = router.indexOf('ShellRoute(');
  expect(start, isNot(-1), reason: '$_routerPath has no ShellRoute');

  var depth = 0;
  for (var i = start + 'ShellRoute'.length; i < router.length; i++) {
    final char = router[i];
    if (char == '(') depth++;
    if (char == ')' && --depth == 0) return router.substring(start, i + 1);
  }
  fail('ShellRoute( in $_routerPath has no matching close paren');
}

/// The source of the top-level `buildSettingsRoute` function, up to the
/// closing brace at column zero that ends it.
String _settingsRouteBlock(String router) {
  final start = router.indexOf('GoRoute buildSettingsRoute(');
  expect(start, isNot(-1), reason: '$_routerPath has no buildSettingsRoute');
  final end = router.indexOf('\n}\n', start);
  expect(end, isNot(-1), reason: 'buildSettingsRoute has no closing brace');
  return router.substring(start, end + 2);
}

/// Maps each class declared under `lib/` to the file declaring it.
Map<String, String> _classFiles() {
  final index = <String, String>{};
  for (final entity in Directory('lib').listSync(recursive: true)) {
    if (entity is! File) continue;
    final path = entity.path;
    if (!path.endsWith('.dart') || path.endsWith('.g.dart')) continue;
    for (final match in _classDecl.allMatches(entity.readAsStringSync())) {
      index.putIfAbsent(match.group(1)!, () => path);
    }
  }
  return index;
}

/// [path] plus the files it imports directly from this package.
List<String> _withDirectImports(String path) {
  final dir = File(path).parent.uri;
  final files = [path];
  for (final match in _import.allMatches(File(path).readAsStringSync())) {
    final target = match.group(1)!;
    if (target.startsWith('dart:')) continue;
    final resolved = target.startsWith('package:player/')
        ? 'lib/${target.substring('package:player/'.length)}'
        : target.startsWith('package:')
        ? null
        : dir.resolve(target).toFilePath();
    if (resolved == null || resolved == _dockInsetsPath) continue;
    files.add(resolved);
  }
  return files;
}

String _withoutLineComments(String source) =>
    source.split('\n').map((line) => line.split('//').first).join('\n');

bool _reservesClearance(String path) => _withDirectImports(path).any(
  (file) =>
      File(file).existsSync() &&
      _reservesDock.hasMatch(
        _withoutLineComments(File(file).readAsStringSync()),
      ),
);

void main() {
  test('every shell screen reserves dock clearance', () {
    final router = File(_routerPath);
    expect(
      router.existsSync(),
      isTrue,
      reason:
          'flutter test runs with the package root as cwd; '
          '$_routerPath should resolve. cwd is ${Directory.current.path}',
    );

    final source = router.readAsStringSync();
    final shellBlock = _shellRouteBlock(source);
    final screens = _shellBuilder
        .allMatches(
          shellBlock
          // The search route is built by a helper so a test can mount it;
          // it is still a shell screen.
          .replaceAll('sourceSearchRoute()', '=> SourceSearchScreen('),
        )
        .map((m) => m.group(1)!)
        .toSet();

    // Settings' route is built by a helper too, so the iOS category pages can
    // hang off it. Its root and those pages are all shell pages.
    expect(
      shellBlock,
      contains('buildSettingsRoute()'),
      reason: 'The ShellRoute no longer mounts buildSettingsRoute().',
    );
    final settingsPages = _settingsRouteBuilder
        .allMatches(_settingsRouteBlock(source))
        .map((m) => m.group(1)!)
        .toSet();
    expect(
      settingsPages,
      containsAll(['SettingsScreen', 'AppleSettingsPage']),
      reason:
          'buildSettingsRoute no longer matches the shape this test parses. '
          'Update _settingsRouteBuilder rather than deleting the test. '
          'Found: $settingsPages',
    );
    screens.addAll(settingsPages);

    expect(
      screens,
      allOf(contains('HomeScreen'), contains('SettingsScreen')),
      reason:
          'The ShellRoute in $_routerPath no longer matches the shape '
          'this test parses. Update _shellBuilder rather than deleting the '
          'test. Found: $screens',
    );
    expect(screens.length, greaterThanOrEqualTo(9), reason: '$screens');

    final classFiles = _classFiles();
    final offenders = <String>[];
    for (final screen in screens) {
      final path = classFiles[screen];
      if (path == null) {
        offenders.add('$screen (no declaring file found under lib/)');
      } else if (!_reservesClearance(path)) {
        offenders.add('$screen ($path)');
      }
    }

    expect(
      offenders,
      isEmpty,
      reason:
          'These screens are routed inside the ShellRoute, where the '
          'floating dock covers the bottom of the viewport, but neither the '
          'screen nor anything it imports directly reserves its height. Use '
          'DockInsets.bottomOf(context) for a ListView or GridView padding, '
          'DockGap at the end of a Column, or SliverDockGap as the last '
          'sliver. An explicit `padding:` on a ListView or GridView turns off '
          'its automatic MediaQuery inset, so it needs one of these too.\n'
          '${offenders.join('\n')}',
    );
  });
}
