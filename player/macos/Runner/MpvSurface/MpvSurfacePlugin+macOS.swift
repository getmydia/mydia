import Cocoa
import FlutterMacOS

/// The macOS side of `MpvSurfacePlugin`: registration, `AppKitView`
/// creation, and the window's screen headroom.
///
/// The serial queue matters most here: mpv's mac video output does
/// `DispatchQueue.main.sync` while it is created and torn down, and Dart can
/// run on the main thread, so a synchronous write from Dart would deadlock.
///
/// The display tick matters here too. macOS moves the current headroom on
/// its own (it rises once EDR content is on screen and follows brightness)
/// without posting any notification, and without the tick's main-thread
/// `MpvHostView.commitEdrState` macOS never sees the EDR layer state.
extension MpvSurfacePlugin {
  /// Registers the view factory and both channels. The caller holds the
  /// returned plugin; the channels only hold it through their handlers.
  static func register(
    with registrar: FlutterPluginRegistrar, window: NSWindow, flutterView: NSView?
  ) -> MpvSurfacePlugin {
    let plugin = MpvSurfacePlugin()
    plugin.focusFallback = flutterView
    registrar.register(plugin, withId: viewType)
    connectChannels(plugin, messenger: registrar.messenger)
    plugin.observeDisplay(of: window)
    return plugin
  }

  func create(withViewIdentifier viewId: Int64, arguments args: Any?) -> NSView {
    let view = MpvHostView(frame: .zero)
    view.focusFallback = focusFallback
    adopt(view, viewId: viewId)
    return view
  }

  @objc func createArgsCodec() -> (FlutterMessageCodec & NSObjectProtocol)? {
    FlutterStandardMessageCodec.sharedInstance()
  }

  // MARK: Display

  private func observeDisplay(of window: NSWindow) {
    self.window = window
    let center = NotificationCenter.default
    observers.append(
      center.addObserver(
        forName: NSWindow.didChangeScreenNotification, object: window, queue: .main
      ) { [weak self] _ in self?.reportDisplay() })
    observers.append(
      center.addObserver(
        forName: NSApplication.didChangeScreenParametersNotification, object: nil, queue: .main
      ) { [weak self] _ in self?.reportDisplay() })
  }

  /// The window's screen, else the main screen.
  func currentScreenInfo() -> DisplayInfo? {
    guard let screen = window?.screen ?? NSScreen.main else { return nil }
    return DisplayInfo(
      edrHeadroom: Double(screen.maximumExtendedDynamicRangeColorComponentValue),
      potentialHeadroom: Double(screen.maximumPotentialExtendedDynamicRangeColorComponentValue),
      screenName: screen.localizedName)
  }
}
