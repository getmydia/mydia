/// Settings' root under the iOS idiom: a collapsing large title over a short
/// list of tiled categories, each pushing its own page, as Apple's Settings
/// app reads.
library;

import 'package:cupertino_ui/cupertino_ui.dart'
    show CupertinoSliverNavigationBar;
import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:go_router/go_router.dart';
import 'package:material_ui/material_ui.dart';

import '../../../core/layout/dock_insets.dart';
import '../../../core/sources/sources_providers.dart'
    show activeSourceIdProvider, mydiaAccountCountProvider;
import '../../../core/theme/palette.dart';
import '../../../core/update/update_provider.dart';
import '../../../l10n/l10n.dart';
import '../../widgets/ambient_backdrop_provider.dart';
import '../../widgets/cast_actions.dart' show pickCastDevice;
import '../../widgets/cast_button.dart';
import 'dialog/settings_dialog.dart' show SettingsCategory;
import 'settings_controller.dart';
import 'settings_nav.dart';
import 'widgets/settings_idiom.dart' show kAppleSystemFont;
import 'widgets/settings_row.dart';
import 'widgets/settings_section.dart';
import 'widgets/settings_sections.dart' show VersionFooter;
import 'widgets/update_card.dart';

/// The gap between two inset-grouped cards on the iOS root.
const double _groupGap = 35;

class AppleSettingsRoot extends ConsumerWidget {
  const AppleSettingsRoot({super.key});

  /// The cast control in the navigation bar's trailing slot, the same
  /// affordance the Material screen's title bar ends with.
  static const Key castKey = Key('settings-root-cast');

  @override
  Widget build(BuildContext context, WidgetRef ref) {
    final l10n = context.l10n;
    final settings = ref.watch(settingsControllerProvider).value;
    final activeId = ref.watch(activeSourceIdProvider);
    // With several Mydia accounts the row would name only the bound one, and
    // each instance's own screen carries it; with none there is no account.
    final oneMydiaAccount = ref.watch(mydiaAccountCountProvider) == 1;
    final currentVersion = ref.watch(updateProvider).currentVersion;

    // Settings shows the calm static backdrop, as the Material screen does.
    publishBackdropSource(ref, BackdropSource.none);

    final username = settings?.username ?? '';
    final serverUrl = settings?.serverUrl ?? '';

    SettingsRow categoryRow(SettingsCategory c) => SettingsRow.navigation(
      key: Key('settings-root-${c.name}'),
      title: c.label(l10n),
      icon: c.tile,
      onTap: () => context.push(settingsCategoryLocation(c)),
    );

    final firstGroup = SettingsCategory.values.takeWhile((c) => !c.startsGroup);
    final secondGroup = SettingsCategory.values.skipWhile(
      (c) => !c.startsGroup,
    );

    return Scaffold(
      backgroundColor: Colors.transparent,
      // Text the sections pass in reads in SF rather than the theme's Inter.
      body: DefaultTextStyle.merge(
        style: const TextStyle(fontFamily: kAppleSystemFont),
        child: CustomScrollView(
          slivers: [
            CupertinoSliverNavigationBar(
              largeTitle: Text(l10n.settingsTitle),
              border: null,
              backgroundColor: context.palette.surface.withValues(alpha: 0.9),
              // Renders nothing on a build with no cast capability.
              trailing: CastButton(
                key: castKey,
                onPressed: () => pickCastDevice(context, ref),
              ),
            ),
            // CustomScrollView adds no inset of its own, so the dock's height
            // is reserved here.
            SliverPadding(
              padding: EdgeInsets.fromLTRB(
                16,
                8,
                16,
                DockInsets.bottomOf(context),
              ),
              sliver: SliverList.list(
                children: [
                  if (oneMydiaAccount) ...[
                    SettingsSection(
                      label: null,
                      children: [
                        SettingsRow.navigation(
                          key: const Key('settings-account-row'),
                          // A freshly paired account may have no name yet.
                          title: username.isEmpty
                              ? l10n.settingsIdentitySignedIn
                              : username,
                          subtitle: _serverHost(serverUrl),
                          onTap: activeId == null
                              ? null
                              : () =>
                                    SettingsNavScope.of(context)
                                        .openInstance(activeId),
                        ),
                      ],
                    ),
                    const SizedBox(height: _groupGap),
                  ],
                  const UpdateCard(),
                  SettingsSection(
                    label: null,
                    children: [for (final c in firstGroup) categoryRow(c)],
                  ),
                  const SizedBox(height: _groupGap),
                  SettingsSection(
                    label: null,
                    children: [for (final c in secondGroup) categoryRow(c)],
                  ),
                  VersionFooter(version: currentVersion),
                ],
              ),
            ),
          ],
        ),
      ),
    );
  }
}

/// The server's host for the account row, or the stored string itself when
/// it does not parse to one (a bare `host:port` has no host as a URI). Null
/// when nothing is stored, so the row draws no empty subtitle line.
String? _serverHost(String serverUrl) {
  if (serverUrl.isEmpty) return null;
  final host = Uri.tryParse(serverUrl)?.host ?? '';
  return host.isEmpty ? serverUrl : host;
}
