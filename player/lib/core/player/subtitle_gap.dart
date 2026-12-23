/// Waiting for a moment between two subtitle cues.
library;

import 'dart:async';

const _recheck = Duration(milliseconds: 100);

/// Completes with true once no cue is on screen, or with false once
/// [cancelled].
///
/// Replacing the subtitle track while mpv shows a cue blanks it: media_kit
/// clears its text on every track change, and mpv reports the text only when
/// it changes, which a track holding the same cue does not do. [onScreen] is
/// `player.state.subtitle`. There is no limit, since a paused player keeps its
/// cue for as long as it is paused.
Future<bool> waitForSubtitleGap({
  required List<String> Function() onScreen,
  required bool Function() cancelled,
}) async {
  while (true) {
    if (cancelled()) return false;
    if (onScreen().every((text) => text.trim().isEmpty)) return true;
    await Future<void>.delayed(_recheck);
  }
}
