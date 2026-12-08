/// Lists a Plex account's Home users and makes the picked one active,
/// asking for a PIN when the user has one.
library;

import 'package:liquid_glass_lens/liquid_glass_lens.dart';
import 'package:material_ui/material_ui.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';

import '../../../core/sources/plex/plex_providers.dart';
import '../../../core/sources/plex/plex_tv_client.dart';
import '../../../core/sources/source.dart';
import '../../../core/sources/sources_providers.dart';
import '../../../domain/sources/source_error.dart';
import '../../../l10n/l10n.dart';
import '../../widgets/toast/toaster.dart';
import 'plex_pin_dialog.dart';

/// [onSwitched] gets the source to show next, after the sheet has closed.
/// [serverId] is the server the viewer is on, kept when the new user can
/// see it.
Future<void> showPlexHomeSheet(
  BuildContext context, {
  required ProviderAccount account,
  String? serverId,
  required ValueChanged<SourceId> onSwitched,
}) => showGlassSheet<void>(
  context: context,
  isScrollControlled: true,
  builder: (_) => _PlexHomeSheet(
    account: account,
    serverId: serverId,
    onSwitched: onSwitched,
  ),
);

class _PlexHomeSheet extends ConsumerStatefulWidget {
  const _PlexHomeSheet({
    required this.account,
    required this.serverId,
    required this.onSwitched,
  });

  final ProviderAccount account;
  final String? serverId;
  final ValueChanged<SourceId> onSwitched;

  @override
  ConsumerState<_PlexHomeSheet> createState() => _PlexHomeSheetState();
}

class _PlexHomeSheetState extends ConsumerState<_PlexHomeSheet> {
  late final Future<List<PlexHomeUser>> _users;
  bool _busy = false;

  @override
  void initState() {
    super.initState();
    _users = _load();
  }

  Future<List<PlexHomeUser>> _load() async {
    final switcher = await ref.read(plexHomeSwitcherProvider.future);
    return switcher.refreshProfiles(widget.account);
  }

  Future<void> _pick(PlexHomeUser user) async {
    if (_busy) return;
    final toaster = Toaster.of(context);
    final l10n = context.l10n;
    final navigator = Navigator.of(context);
    final container = ProviderScope.containerOf(context, listen: false);
    final switcher = await ref.read(plexHomeSwitcherProvider.future);
    if (!mounted) return;
    setState(() => _busy = true);

    SourceId? next;
    Object? failure;
    Future<void> run(String? pin) async {
      next = await switcher.switchTo(
        widget.account,
        user,
        pin: pin,
        serverId: widget.serverId,
      );
    }

    if (user.protected) {
      final done = await showPlexPinDialog(
        context,
        userName: user.title,
        submit: (pin) async {
          try {
            await run(pin);
          } on SourceException catch (e) {
            return l10n.sourceError(e);
          } catch (e) {
            failure = e;
          }
          return null;
        },
      );
      if (!done) {
        if (mounted) setState(() => _busy = false);
        return;
      }
    } else {
      try {
        await run(null);
      } catch (e) {
        failure = e;
      }
    }

    final target = next;
    if (failure != null || target == null) {
      final error = failure;
      toaster.show(
        error is SourceException
            ? l10n.sourceError(error)
            : l10n.sourcesSwitchUserFailed(user.title),
        kind: ToastKind.error,
      );
      if (mounted) setState(() => _busy = false);
      return;
    }
    // The switch is already persisted, so finish it even when the sheet was
    // dismissed meanwhile; only touch the sheet itself while it is mounted.
    // A live source caches its token; rebuild the account's sources so
    // they read the new user's.
    for (final source in container.read(sourcesProvider)) {
      if (source.account.id == widget.account.id) {
        container.invalidate(mediaSourceProvider(source.id));
      }
    }
    container.read(selectedSourceIdProvider.notifier).select(target);
    if (mounted) navigator.pop();
    widget.onSwitched(target);
  }

  @override
  Widget build(BuildContext context) {
    final theme = Theme.of(context);
    final activeId =
        ref
            .watch(sourcesProvider)
            .where((s) => s.account.id == widget.account.id)
            .firstOrNull
            ?.account
            .activeProfileId ??
        widget.account.activeProfileId;
    return SafeArea(
      child: Padding(
        padding: const EdgeInsets.symmetric(vertical: 16),
        child: Column(
          mainAxisSize: MainAxisSize.min,
          crossAxisAlignment: CrossAxisAlignment.stretch,
          children: [
            Padding(
              padding: const EdgeInsets.fromLTRB(24, 0, 24, 8),
              child: Text(
                context.l10n.sourcesSwitchUser,
                style: theme.textTheme.titleMedium,
              ),
            ),
            FutureBuilder<List<PlexHomeUser>>(
              future: _users,
              builder: (context, snapshot) {
                if (snapshot.hasError) {
                  return Padding(
                    key: const Key('plex-home-error'),
                    padding: const EdgeInsets.all(24),
                    child: Text(context.l10n.sourcesPlexUsersLoadFailed),
                  );
                }
                final users = snapshot.data;
                if (users == null) {
                  return const Padding(
                    padding: EdgeInsets.all(24),
                    child: Center(child: CircularProgressIndicator()),
                  );
                }
                if (users.isEmpty) {
                  return Padding(
                    key: const Key('plex-home-empty'),
                    padding: const EdgeInsets.all(24),
                    child: Text(context.l10n.sourcesPlexNoHomeUsers),
                  );
                }
                return Column(
                  mainAxisSize: MainAxisSize.min,
                  children: [
                    for (final user in users)
                      ListTile(
                        key: Key('plex-home-user-${user.profileId}'),
                        enabled: !_busy,
                        leading: CircleAvatar(
                          child: Text(
                            user.title.isEmpty
                                ? '?'
                                : user.title.characters.first.toUpperCase(),
                          ),
                        ),
                        title: Text(user.title),
                        selected: user.profileId == activeId,
                        trailing: user.protected
                            ? const Icon(Icons.lock_rounded)
                            : null,
                        onTap: () => _pick(user),
                      ),
                  ],
                );
              },
            ),
          ],
        ),
      ),
    );
  }
}
