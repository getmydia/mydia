import UIKit

extension MpvSurfacePlugin {
  /// Begins a UIKit background task, injectable so tests can run without
  /// `UIApplication`.
  typealias BeginBackgroundTask = (String?, (() -> Void)?) -> UIBackgroundTaskIdentifier

  /// Ends a UIKit background task, injectable for tests.
  typealias EndBackgroundTask = (UIBackgroundTaskIdentifier) -> Void
}

/// Which mpv handles have their video output suspended because the app is
/// in the background, and the UIKit hooks that background work needs.
///
/// The main thread writes; `MpvSurfacePlugin`'s queue reads (in `attach` and
/// `awaitVideoOutput`), so every access takes the lock.
final class BackgroundSuspension {
  let beginBackgroundTask: MpvSurfacePlugin.BeginBackgroundTask
  let endBackgroundTask: MpvSurfacePlugin.EndBackgroundTask
  private let isAppInBackground: () -> Bool

  private let lock = NSLock()
  private var suspendedHandles: Set<Int> = []
  private var inBackground = false

  init(
    beginBackgroundTask: @escaping MpvSurfacePlugin.BeginBackgroundTask,
    endBackgroundTask: @escaping MpvSurfacePlugin.EndBackgroundTask,
    isAppInBackground: @escaping () -> Bool
  ) {
    self.beginBackgroundTask = beginBackgroundTask
    self.endBackgroundTask = endBackgroundTask
    self.isAppInBackground = isAppInBackground
  }

  func setInBackground(_ value: Bool) {
    lock.lock()
    defer { lock.unlock() }
    inBackground = value
  }

  /// The tracked state, or UIKit's when a notification has not arrived yet.
  /// Main only: `isAppInBackground` reads `UIApplication`.
  func isInBackgroundNow() -> Bool {
    lock.lock()
    let tracked = inBackground
    lock.unlock()
    return tracked || isAppInBackground()
  }

  /// Whether the app is backgrounded or `handleValue` is suspended. Any thread.
  func isSuspended(_ handleValue: Int) -> Bool {
    lock.lock()
    defer { lock.unlock() }
    return inBackground || suspendedHandles.contains(handleValue)
  }

  func mark(_ handleValue: Int) {
    lock.lock()
    defer { lock.unlock() }
    suspendedHandles.insert(handleValue)
  }

  func clear(_ handleValue: Int) {
    lock.lock()
    defer { lock.unlock() }
    suspendedHandles.remove(handleValue)
  }

  /// Every suspended handle, leaving none suspended.
  func takeAll() -> Set<Int> {
    lock.lock()
    defer { lock.unlock() }
    let handles = suspendedHandles
    suspendedHandles.removeAll()
    return handles
  }
}
