/// Asks the viewer to sign in to servers that lost their saved sign-in,
/// instead of waiting for them to find the badge.
library;

import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:liquid_glass_lens/liquid_glass_lens.dart';
import 'package:material_ui/material_ui.dart';

import '../../core/router/page_cover_observer.dart';
import '../../core/sources/credential_audit.dart';
import '../../core/sources/source.dart';
import '../../core/sources/sources_providers.dart';
import '../../l10n/l10n.dart';
import '../screens/settings/settings_nav.dart';

/// One source per account that needs signing in again, in stored order.
/// Hidden servers are left out while the app is locked, as everywhere.
final signInAgainSourcesProvider = Provider<List<Source>>((ref) {
  final seen = <String>{};
  return [
    for (final s in ref.watch(sourcesProvider))
      if (s.account.needsReauth && seen.add(s.account.id)) s,
  ];
});

/// The accounts the sheet has already offered this launch, so "Later" holds
/// until the next launch and only an account flagged since asks again.
final signInAgainOfferedProvider =
    NotifierProvider<_OfferedNotifier, Set<String>>(_OfferedNotifier.new);

class _OfferedNotifier extends Notifier<Set<String>> {
  @override
  Set<String> build() => const {};

  void add(Iterable<String> ids) => state = {...state, ...ids};
}

/// Wraps the shell. Starts the launch credential audit, then opens the
/// sign-in-again sheet when an account needs it and nothing covers the
/// shell (playback, a sign-in screen): it waits until the shell is on top.
class SignInAgainPrompt extends ConsumerStatefulWidget {
  const SignInAgainPrompt({super.key, required this.child});

  final Widget child;

  @override
  ConsumerState<SignInAgainPrompt> createState() => _SignInAgainPromptState();
}

class _SignInAgainPromptState extends ConsumerState<SignInAgainPrompt> {
  bool _showing = false;
  late final ShellPopupObserver _popups;

  @override
  void initState() {
    super.initState();
    _popups = ref.read(shellPopupObserverProvider)..addListener(_retry);
  }

  @override
  void dispose() {
    _popups.removeListener(_retry);
    super.dispose();
  }

  /// A popup on the shell's navigator closed (or opened): look again.
  void _retry() {
    if (mounted) setState(() {});
  }

  @override
  Widget build(BuildContext context) {
    ref.watch(credentialAuditProvider);
    final pending = ref.watch(signInAgainSourcesProvider);
    if (pending.isNotEmpty && !_showing) {
      WidgetsBinding.instance.addPostFrameCallback((_) => _maybeShow());
    }
    return widget.child;
  }

  Future<void> _maybeShow() async {
    if (!mounted || _showing) return;
    // A page or popup on the root navigator makes the shell's route not
    // current, and the shell rebuilds this when it closes. A sheet on the
    // shell's own navigator leaves the route current, so that one is asked
    // separately, and [_retry] looks again when it closes.
    if (!(ModalRoute.of(context)?.isCurrent ?? true)) return;
    if (_popups.hasPopup) return;
    final pending = ref.read(signInAgainSourcesProvider);
    final offered = ref.read(signInAgainOfferedProvider);
    if (pending.every((s) => offered.contains(s.account.id))) return;
    final notifier = ref.read(signInAgainOfferedProvider.notifier)
      ..add(pending.map((s) => s.account.id));
    _showing = true;
    final nav = SettingsNavScope.of(context);
    final picked = await showGlassSheet<ProviderAccount>(
      context: context,
      isScrollControlled: true,
      builder: (_) => const SignInAgainSheet(),
    );
    if (!mounted) return;
    // Accounts flagged while the sheet was open were shown in it too.
    notifier.add(ref.read(signInAgainSourcesProvider).map((s) => s.account.id));
    _showing = false;
    if (picked != null) nav.reauth(picked.kind, picked.id);
  }
}

/// The servers that need signing in again, each with a Sign in button that
/// pops the sheet with its account. Closes itself once none is left.
class SignInAgainSheet extends ConsumerWidget {
  const SignInAgainSheet({super.key});

  @override
  Widget build(BuildContext context, WidgetRef ref) {
    final pending = ref.watch(signInAgainSourcesProvider);
    if (pending.isEmpty) {
      WidgetsBinding.instance.addPostFrameCallback((_) {
        if (context.mounted) Navigator.of(context).maybePop();
      });
    }
    final l10n = context.l10n;
    final theme = Theme.of(context);
    return SafeArea(
      child: SingleChildScrollView(
        key: const Key('sign-in-again-sheet'),
        padding: const EdgeInsets.fromLTRB(16, 8, 16, 16),
        child: Column(
          mainAxisSize: MainAxisSize.min,
          crossAxisAlignment: CrossAxisAlignment.start,
          children: [
            Text(l10n.signInAgainTitle, style: theme.textTheme.titleLarge),
            const SizedBox(height: 8),
            Text(l10n.signInAgainBody, style: theme.textTheme.bodyMedium),
            const SizedBox(height: 8),
            for (final (i, source) in pending.indexed)
              ListTile(
                key: ValueKey('sign-in-again-${source.account.id}'),
                contentPadding: EdgeInsets.zero,
                leading: Icon(
                  Icons.lock_outline,
                  color: theme.colorScheme.error,
                ),
                title: Text(source.displayName),
                trailing: FilledButton.tonal(
                  key: ValueKey('sign-in-again-go-${source.account.id}'),
                  autofocus: i == 0,
                  onPressed: () => Navigator.of(context).pop(source.account),
                  child: Text(l10n.signInAgainAction),
                ),
              ),
            const SizedBox(height: 8),
            Align(
              alignment: AlignmentDirectional.centerEnd,
              child: TextButton(
                key: const Key('sign-in-again-later'),
                onPressed: () => Navigator.of(context).pop(),
                child: Text(l10n.signInAgainLater),
              ),
            ),
          ],
        ),
      ),
    );
  }
}
