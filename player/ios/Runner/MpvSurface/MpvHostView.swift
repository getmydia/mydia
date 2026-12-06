import Flutter
import QuartzCore
import UIKit

/// The `mydia/mpv-surface` platform view on iOS. Backed directly by a
/// `CAMetalLayer` whose pointer is passed as mpv's `wid` so MoltenVK /
/// libplacebo renders straight into this view.
final class MpvHostView: UIView {
  override class var layerClass: AnyClass { CAMetalLayer.self }

  var metalLayer: CAMetalLayer { layer as! CAMetalLayer }

  /// The `mpv_handle` address whose video output lives in this view, set
  /// when `attach` arrives and cleared when a detach for it is requested.
  var attachedHandle: Int?

  /// The address mpv takes as `wid`: `metalLayer`, which MoltenVK renders into. Main only.
  var mpvWid: String {
    String(Int(bitPattern: Unmanaged.passUnretained(metalLayer).toOpaque()))
  }

  /// Called with `attachedHandle` when the view leaves its window while
  /// still attached (hot restart, an error path that skipped `detach`).
  var onLeaveWindow: ((Int) -> Void)?

  /// The EDR state `metalLayer` had when it was last committed from the
  /// main thread. Main only.
  private(set) var committedEdr: String?

  override init(frame: CGRect) {
    super.init(frame: frame)
    isUserInteractionEnabled = false
    backgroundColor = .black
    metalLayer.isOpaque = true
    metalLayer.backgroundColor = UIColor.black.cgColor
  }

  @available(*, unavailable)
  required init?(coder: NSCoder) {
    fatalError("init(coder:) is not supported")
  }

  override func layoutSubviews() {
    super.layoutSubviews()
    updateDrawableSize()
  }

  override func didMoveToWindow() {
    super.didMoveToWindow()
    updateDrawableSize()
  }

  func updateDrawableSize() {
    let scale = window?.windowScene?.screen.nativeScale ?? UIScreen.main.nativeScale
    if metalLayer.contentsScale != scale {
      metalLayer.contentsScale = scale
    }
    guard bounds.width > 0, bounds.height > 0 else { return }
    let width = max(1, (bounds.width * scale).rounded())
    let height = max(1, (bounds.height * scale).rounded())
    let size = CGSize(width: width, height: height)
    if metalLayer.drawableSize != size {
      metalLayer.drawableSize = size
    }
  }

  /// Clears the cached EDR state so the next `commitEdrState()` re-commits
  /// `wantsExtendedDynamicRangeContent` once MoltenVK recreates the swapchain
  /// (e.g. after background suspend/resume). Main only.
  func resetCommittedEdr() {
    committedEdr = nil
  }

  /// Re-commits, from the main thread, the EDR flag of `metalLayer` when its
  /// EDR state changed since the last call. Main only.
  ///
  /// MoltenVK sets the layer's colorspace, EDR metadata and
  /// `wantsExtendedDynamicRangeContent` when mpv's VO thread creates the
  /// swapchain. Toggling the flag in two main-thread transactions ensures
  /// Core Animation commits the updated EDR state.
  func commitEdrState() {
    guard #available(iOS 16.0, *) else { return }
    let state = Self.edrState(of: metalLayer)
    guard metalLayer.wantsExtendedDynamicRangeContent else {
      committedEdr = state
      return
    }
    guard committedEdr != state else { return }
    committedEdr = state
    CATransaction.begin()
    metalLayer.wantsExtendedDynamicRangeContent = false
    CATransaction.commit()
    CATransaction.begin()
    metalLayer.wantsExtendedDynamicRangeContent = true
    CATransaction.commit()
  }

  @available(iOS 16.0, *)
  private static func edrState(of metal: CAMetalLayer) -> String {
    let space = metal.colorspace?.name.map { $0 as String } ?? "none"
    let metadata = metal.edrMetadata.map { "\(ObjectIdentifier($0).hashValue)" } ?? "none"
    return "\(metal.wantsExtendedDynamicRangeContent) \(space) \(metadata)"
  }

  override func willMove(toWindow newWindow: UIWindow?) {
    super.willMove(toWindow: newWindow)
    guard newWindow == nil, let handle = attachedHandle else { return }
    attachedHandle = nil
    onLeaveWindow?(handle)
  }
}

/// Thin `FlutterPlatformView` wrapper returning `MpvHostView` from `view()`.
final class MpvPlatformView: NSObject, FlutterPlatformView {
  private let hostView: MpvHostView

  init(hostView: MpvHostView) {
    self.hostView = hostView
    super.init()
  }

  func view() -> UIView {
    hostView
  }
}
