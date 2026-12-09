/// One settings category as its own page under the iOS settings root, the
/// way Settings' subpages read: a back chevron and the category's label as
/// an inline title, over the same body the desktop dialog's pane shows.
library;

import 'package:cupertino_ui/cupertino_ui.dart' show CupertinoNavigationBar;
import 'package:material_ui/material_ui.dart';

import '../../../core/layout/dock_insets.dart';
import '../../../core/theme/palette.dart';
import '../../../l10n/l10n.dart';
import 'dialog/settings_dialog.dart';
import 'dialog/settings_panes.dart';
import 'widgets/settings_idiom.dart' show kAppleSystemFont;

class AppleSettingsPage extends StatelessWidget {
  const AppleSettingsPage({super.key, required this.category});

  final SettingsCategory category;

  @override
  Widget build(BuildContext context) {
    final l10n = context.l10n;
    return Scaffold(
      backgroundColor: Colors.transparent,
      appBar: CupertinoNavigationBar(
        middle: Text(category.label(l10n)),
        previousPageTitle: l10n.settingsTitle,
        backgroundColor: context.palette.surface.withValues(alpha: 0.9),
        border: null,
      ),
      // The page sits in the shell, so the dock floats over its bottom; an
      // explicit padding turns off the scrollable's own inset. Text the
      // sections pass in reads in SF rather than the theme's Inter.
      body: DefaultTextStyle.merge(
        style: const TextStyle(fontFamily: kAppleSystemFont),
        child: SettingsCategoryBody(
          category: category,
          padding: EdgeInsets.fromLTRB(
            16,
            16,
            16,
            DockInsets.bottomOf(context),
          ),
        ),
      ),
    );
  }
}
