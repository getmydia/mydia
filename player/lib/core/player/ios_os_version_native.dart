import 'dart:io' show Platform;

import 'video_output.dart' show parseIosMajorVersion;

/// Reads the running iOS major version from [Platform.operatingSystemVersion],
/// or returns `null` when not running on iOS or when unparseable.
int? currentIosMajorVersion() => Platform.isIOS
    ? parseIosMajorVersion(Platform.operatingSystemVersion)
    : null;
