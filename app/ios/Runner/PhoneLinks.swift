import UIKit

/// Links both ways. A received link opens only while the app is in front;
/// otherwise it is kept and offered on return. Core link rules stay: only
/// checked http, https, mailto, tel or geo reach here.
final class PhoneLinks {
  static let shared = PhoneLinks()

  private var pending: [(url: URL, desktop: String)] = []
  private var offering = false

  /// 0 sent, 1 queued, 2 not a link, 3 not paired, 4 failed.
  func send(_ text: String, to desktop: String) -> Int32 {
    desktop.withCString { id in
      text.withCString { tawam_ios_send_link(id, $0) }
    }
  }

  func received(_ url: String, from desktop: String) {
    guard let parsed = URL(string: url) else { return }
    if UIApplication.shared.applicationState == .active {
      UIApplication.shared.open(parsed)
    } else {
      pending.append((parsed, desktop))
    }
  }

  /// The app came to the front: offer what arrived while away, one by one.
  func offerPending() {
    guard !offering, !pending.isEmpty, let host = Self.root() else { return }
    let (url, desktop) = pending.removeFirst()
    let alert = UIAlertController(
      title: "Link from \(desktop.isEmpty ? "your desktop" : desktop)",
      message: url.absoluteString,
      preferredStyle: .alert
    )
    let next = {
      self.offering = false
      self.offerPending()
    }
    alert.addAction(UIAlertAction(title: "Not now", style: .cancel) { _ in next() })
    alert.addAction(UIAlertAction(title: "Open", style: .default) { _ in
      UIApplication.shared.open(url)
      // The rest wait for the user to come back.
      self.offering = false
    })
    offering = true
    host.present(alert, animated: true)
  }

  private static func root() -> UIViewController? {
    UIApplication.shared.connectedScenes
      .compactMap { $0 as? UIWindowScene }
      .flatMap(\.windows)
      .first { $0.isKeyWindow }?
      .rootViewController?.topmost
  }
}

extension UIViewController {
  /// What's on top now: presenting from anything below it does nothing.
  var topmost: UIViewController {
    var top = self
    while let next = top.presentedViewController, !next.isBeingDismissed { top = next }
    return top
  }

  /// An iPad shows sheets as popovers, which must point at something.
  func presentSheet(_ sheet: UIViewController) {
    if let popover = sheet.popoverPresentationController {
      popover.sourceView = view
      popover.sourceRect = CGRect(x: view.bounds.midX, y: view.bounds.midY, width: 0, height: 0)
      popover.permittedArrowDirections = []
    }
    present(sheet, animated: true)
  }
}
