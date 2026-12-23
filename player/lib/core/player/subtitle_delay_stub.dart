/// Stub subtitle delay adjustment for web.
///
/// media_kit's web backend drives an `HTMLVideoElement`; there is no mpv
/// process and no `sub-delay` property to set. Every subtitle body, from the
/// `SubtitleContent` query or from a session's window and full files, has the
/// offset stored at the time of the request baked in, so there is nothing to
/// correct here. A delay saved while windows are loading shows at the next
/// window or at the swap to the full track.
library;

import 'package:media_kit/media_kit.dart';

Future<void> applySubtitleDelay(Player player, int delayMs) async {}
