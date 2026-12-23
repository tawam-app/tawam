import UIKit
import UniformTypeIdentifiers

/// The iPhone clipboard. Never reads the pasteboard on its own: the user
/// taps Paste (UIPasteControl on iOS 16+, a paste action on older iOS).
/// Copies from the desktop are written while the app runs; the latest is
/// kept and applied on foreground.
final class PhoneClipboard: NSObject {
  static let shared = PhoneClipboard()

  private var pendingText: String?
  private var pendingImage: (mime: String, bytes: Data)?
  private var pasteDone: ((String) -> Void)?

  /// Text from the desktop.
  func received(text: String) {
    pendingText = text
    pendingImage = nil
    applyIfActive()
  }

  /// An image from the desktop.
  func received(mime: String, bytes: Data) {
    pendingImage = (mime, bytes)
    pendingText = nil
    applyIfActive()
  }

  func applyIfActive() {
    guard UIApplication.shared.applicationState == .active else { return }
    applyPending()
  }

  func applyPending() {
    if let text = pendingText {
      UIPasteboard.general.string = text
      pendingText = nil
    } else if let image = pendingImage {
      if let ui = UIImage(data: image.bytes) {
        UIPasteboard.general.image = ui
      } else if let type = UTType(mimeType: image.mime) {
        UIPasteboard.general.setData(image.bytes, forPasteboardType: type.identifier)
      }
      pendingImage = nil
    }
  }

  /// The user asked to send what's copied. Shows the system paste control
  /// so iOS doesn't treat it as a surprise read.
  func sendFromPasteboard(from presenter: UIViewController, done: @escaping (String) -> Void) {
    pasteDone = done
    let host = PasteHostController()
    host.owner = self
    // Closed only by its buttons, which answer Dart.
    host.isModalInPresentation = true
    presenter.present(host, animated: true)
  }

  func sendText(_ text: String) -> String {
    report(text.withCString { tawam_ios_send_clipboard_text($0) })
  }

  /// The core takes PNG, JPEG, WebP and GIF; anything else (HEIC) goes as PNG.
  private func sendImage(_ data: Data) -> String {
    var bytes = data
    var mime = Self.imageMime(data)
    if mime == nil {
      guard let png = UIImage(data: data)?.pngData() else { return "Nothing to send" }
      bytes = png
      mime = "image/png"
    }
    guard bytes.count <= ShareQueue.maxImage else { return "That image is too large" }
    return report(
      mime!.withCString { m in
        bytes.withUnsafeBytes { buf in
          tawam_ios_send_clipboard_image(
            m, buf.bindMemory(to: UInt8.self).baseAddress, buf.count)
        }
      })
  }

  /// By its first bytes: iOS only says it's an image.
  static func imageMime(_ data: Data) -> String? {
    let head = [UInt8](data.prefix(12))
    if head.starts(with: [0x89, 0x50, 0x4E, 0x47]) { return "image/png" }
    if head.starts(with: [0xFF, 0xD8, 0xFF]) { return "image/jpeg" }
    if head.starts(with: Array("GIF8".utf8)) { return "image/gif" }
    if head.count == 12, head.starts(with: Array("RIFF".utf8)),
      Array(head[8...]) == Array("WEBP".utf8)
    {
      return "image/webp"
    }
    return nil
  }

  fileprivate func finishPaste(_ message: String) {
    pasteDone?(message)
    pasteDone = nil
  }

  fileprivate func read(_ providers: [NSItemProvider]) {
    if let image = providers.first(where: { $0.hasItemConformingToTypeIdentifier(UTType.image.identifier) }) {
      image.loadDataRepresentation(forTypeIdentifier: UTType.image.identifier) { data, _ in
        DispatchQueue.main.async {
          guard let data, !data.isEmpty else {
            self.finishPaste("Nothing to send")
            return
          }
          self.finishPaste(self.sendImage(data))
        }
      }
      return
    }
    if let text = providers.first(where: { $0.hasItemConformingToTypeIdentifier(UTType.plainText.identifier) }) {
      text.loadItem(forTypeIdentifier: UTType.plainText.identifier, options: nil) { item, _ in
        DispatchQueue.main.async {
          let string: String?
          if let s = item as? String {
            string = s
          } else if let d = item as? Data {
            string = String(data: d, encoding: .utf8)
          } else {
            string = nil
          }
          guard let string, !string.isEmpty else {
            self.finishPaste("Nothing to send")
            return
          }
          self.finishPaste(self.sendText(string))
        }
      }
      return
    }
    finishPaste("Nothing to send")
  }

  /// User-initiated read on iOS 15, where there is no paste prompt.
  fileprivate func readPasteboardDirectly() {
    if let image = UIPasteboard.general.image, let data = image.pngData() {
      finishPaste(sendImage(data))
      return
    }
    guard let text = UIPasteboard.general.string, !text.isEmpty else {
      finishPaste("Nothing to send")
      return
    }
    finishPaste(sendText(text))
  }

  /// Only "sent" when the core took it. Queued is not sent.
  private func report(_ code: Int32) -> String {
    switch code {
    case 0: return "Clipboard sent"
    case 1: return "Clipboard will send when the desktop is back"
    case 3: return "Sending copies is off"
    case 4: return "Pair Tawam with a desktop first"
    default: return "Nothing to send"
    }
  }
}

/// Sheet with the system Paste button. iOS 16+ uses UIPasteControl so the
/// paste banner doesn't appear for a surprise read.
private final class PasteHostController: UIViewController {
  weak var owner: PhoneClipboard?

  override func viewDidLoad() {
    super.viewDidLoad()
    view.backgroundColor = .systemBackground
    let title = UILabel()
    title.text = "Paste what you copied to send it"
    title.textAlignment = .center
    title.numberOfLines = 0
    title.translatesAutoresizingMaskIntoConstraints = false
    view.addSubview(title)

    let cancel = UIButton(type: .system)
    cancel.setTitle("Cancel", for: .normal)
    cancel.addTarget(self, action: #selector(close), for: .touchUpInside)
    cancel.translatesAutoresizingMaskIntoConstraints = false
    view.addSubview(cancel)

    let pasteView: UIView
    if #available(iOS 16.0, *) {
      let paste = UIPasteControl(configuration: .init())
      paste.target = self
      paste.translatesAutoresizingMaskIntoConstraints = false
      pasteView = paste
    } else {
      let button = UIButton(type: .system)
      button.setTitle("Paste", for: .normal)
      button.addTarget(self, action: #selector(legacyPaste), for: .touchUpInside)
      button.translatesAutoresizingMaskIntoConstraints = false
      pasteView = button
    }
    view.addSubview(pasteView)

    NSLayoutConstraint.activate([
      title.centerXAnchor.constraint(equalTo: view.centerXAnchor),
      title.centerYAnchor.constraint(equalTo: view.centerYAnchor, constant: -40),
      title.leadingAnchor.constraint(equalTo: view.leadingAnchor, constant: 24),
      title.trailingAnchor.constraint(equalTo: view.trailingAnchor, constant: -24),
      pasteView.centerXAnchor.constraint(equalTo: view.centerXAnchor),
      pasteView.topAnchor.constraint(equalTo: title.bottomAnchor, constant: 24),
      cancel.centerXAnchor.constraint(equalTo: view.centerXAnchor),
      cancel.topAnchor.constraint(equalTo: pasteView.bottomAnchor, constant: 24),
    ])
  }

  @objc private func close() {
    owner?.finishPaste("Nothing sent")
    dismiss(animated: true)
  }

  @objc private func legacyPaste() {
    owner?.readPasteboardDirectly()
    dismiss(animated: true)
  }

  override var pasteConfiguration: UIPasteConfiguration? {
    get {
      UIPasteConfiguration(acceptableTypeIdentifiers: [
        UTType.plainText.identifier,
        UTType.image.identifier,
      ])
    }
    set {}
  }

  override func paste(itemProviders: [NSItemProvider]) {
    owner?.read(itemProviders)
    dismiss(animated: true)
  }
}
