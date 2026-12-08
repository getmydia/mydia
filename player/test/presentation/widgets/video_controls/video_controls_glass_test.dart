// The OSD pill material paints no blur and uses the OSD fill.

import 'package:liquid_glass_lens/liquid_glass_lens.dart';
import 'package:material_ui/material_ui.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:player/core/theme/depth_tokens.dart';
import 'package:player/presentation/widgets/glass_surface.dart';

void main() {
  group('MydiaGlassSurface.osdPill', () {
    Widget pill({required bool liquid}) => MaterialApp(
      theme: ThemeData(extensions: [GlassStyle(liquid: liquid)]),
      home: Scaffold(
        body: Stack(
          children: [
            const Positioned.fill(child: ColoredBox(color: Colors.white)),
            Center(
              child: MydiaGlassSurface.osdPill(
                child: const SizedBox(width: 120, height: 36),
              ),
            ),
          ],
        ),
      ),
    );

    for (final liquid in [false, true]) {
      testWidgets('paints no BackdropFilter (liquid: $liquid)', (tester) async {
        await tester.pumpWidget(pill(liquid: liquid));

        // MydiaGlassSurface is a GlassSurface subclass, and byType matches
        // the exact runtime type, so the finder names the subclass.
        expect(find.byType(MydiaGlassSurface), findsOneWidget);
        expect(
          find.descendant(
            of: find.byType(MydiaGlassSurface),
            matching: find.byType(BackdropFilter),
          ),
          findsNothing,
        );
      });
    }

    testWidgets('uses the OSD fill and hairline', (tester) async {
      await tester.pumpWidget(pill(liquid: false));

      final fill =
          tester
                  .widget<DecoratedBox>(
                    find
                        .descendant(
                          of: find.byType(ClipRRect),
                          matching: find.byType(DecoratedBox),
                        )
                        .first,
                  )
                  .decoration
              as BoxDecoration;
      expect(
        fill.color,
        DepthTokens.osdTint.withValues(alpha: DepthTokens.osdFillOpacity),
      );
      expect((fill.border! as Border).top.color, DepthTokens.osdHairline);
    });
  });
}
