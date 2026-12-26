/// Free space on the volume that holds the downloads.
library;

import 'dart:ffi';
import 'dart:io';

import 'package:ffi/ffi.dart';

/// The start of `struct statvfs64`, which glibc and bionic lay out alike on
/// 32 and 64 bit.
final class _Statvfs64 extends Struct {
  @UnsignedLong()
  external int blockSize;
  @UnsignedLong()
  external int fragmentSize;
  @Uint64()
  external int blocks;
  @Uint64()
  external int blocksFree;
  @Uint64()
  external int blocksAvailable;
}

/// More than any platform's `struct statvfs64`, so the call never writes past
/// the buffer.
const _statvfsBufferBytes = 512;

/// Bytes this app may still write under [directory], or null when unknown.
///
/// Null on iOS and macOS: `statvfs` leaves out the space the system would
/// purge on demand, often many gigabytes, so it would hold back downloads
/// that fit. A full disk is still caught there when a write fails.
int? deviceFreeBytes(String directory) {
  try {
    if (Platform.isLinux || Platform.isAndroid) return _statvfs(directory);
    if (Platform.isWindows) return _windowsFree(directory);
  } on Object {
    // A missing symbol or an odd file system: unknown, never a failure.
  }
  return null;
}

int? _statvfs(String directory) {
  final statvfs = DynamicLibrary.process()
      .lookupFunction<
        Int Function(Pointer<Utf8>, Pointer<_Statvfs64>),
        int Function(Pointer<Utf8>, Pointer<_Statvfs64>)
      >('statvfs64');
  return using((arena) {
    final buffer = arena<Uint8>(_statvfsBufferBytes).cast<_Statvfs64>();
    final path = directory.toNativeUtf8(allocator: arena);
    if (statvfs(path, buffer) != 0) return null;
    final stats = buffer.ref;
    final unit = stats.fragmentSize > 0 ? stats.fragmentSize : stats.blockSize;
    return stats.blocksAvailable * unit;
  });
}

int? _windowsFree(String directory) {
  final getDiskFreeSpaceEx = DynamicLibrary.open('kernel32.dll')
      .lookupFunction<
        Int32 Function(
          Pointer<Utf16>,
          Pointer<Uint64>,
          Pointer<Uint64>,
          Pointer<Uint64>,
        ),
        int Function(
          Pointer<Utf16>,
          Pointer<Uint64>,
          Pointer<Uint64>,
          Pointer<Uint64>,
        )
      >('GetDiskFreeSpaceExW');
  return using((arena) {
    final available = arena<Uint64>();
    final path = directory.toNativeUtf16(allocator: arena);
    final ok = getDiskFreeSpaceEx(path, available, nullptr, nullptr);
    return ok == 0 ? null : available.value;
  });
}

/// Whether [error] is a write that failed because the volume is full: ENOSPC
/// and EDQUOT, or ERROR_HANDLE_DISK_FULL and ERROR_DISK_FULL on Windows.
bool isDiskFull(FileSystemException error) {
  final code = error.osError?.errorCode;
  if (Platform.isWindows) return code == 39 || code == 112;
  final quota = Platform.isMacOS || Platform.isIOS ? 69 : 122;
  return code == 28 || code == quota;
}
