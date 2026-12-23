import UIKit
import UniformTypeIdentifiers

/// Share sheet: queues files, links and text for the app to send. Never
/// opens a connection and never sees the device key. Honest about timing.
final class ShareViewController: UIViewController {
  private let status = UILabel()
  private let spinner = UIActivityIndicatorView(style: .medium)

  override func viewDidLoad() {
    super.viewDidLoad()
    view.backgroundColor = .systemBackground
    status.text = "Adding to Tawam…"
    status.textAlignment = .center
    status.numberOfLines = 0
    status.translatesAutoresizingMaskIntoConstraints = false
    spinner.translatesAutoresizingMaskIntoConstraints = false
    spinner.startAnimating()
    view.addSubview(status)
    view.addSubview(spinner)
    NSLayoutConstraint.activate([
      status.centerXAnchor.constraint(equalTo: view.centerXAnchor),
      status.centerYAnchor.constraint(equalTo: view.centerYAnchor),
      status.leadingAnchor.constraint(equalTo: view.leadingAnchor, constant: 24),
      status.trailingAnchor.constraint(equalTo: view.trailingAnchor, constant: -24),
      spinner.centerXAnchor.constraint(equalTo: view.centerXAnchor),
      spinner.bottomAnchor.constraint(equalTo: status.topAnchor, constant: -16),
    ])
    DispatchQueue.global(qos: .userInitiated).async { [weak self] in
      let message = self?.enqueue() ?? "Couldn't queue that"
      DispatchQueue.main.async {
        self?.spinner.stopAnimating()
        self?.status.text = message
        DispatchQueue.main.asyncAfter(deadline: .now() + 1.2) {
          self?.extensionContext?.completeRequest(returningItems: nil)
        }
      }
    }
  }

  private func enqueue() -> String {
    guard let container = ShareQueue.container() else {
      return "Tawam isn't set up to receive shares yet"
    }
    let items = (extensionContext?.inputItems as? [NSExtensionItem]) ?? []
    let providers = items.flatMap { $0.attachments ?? [] }
    if providers.isEmpty { return "Nothing to send" }
    if providers.count > ShareQueue.maxFiles { return "Too many files" }

    var queued = 0
    var failed: String?
    let lock = NSLock()
    let group = DispatchGroup()
    for provider in providers {
      group.enter()
      load(provider, container: container) { error in
        lock.lock()
        if let error { failed = error } else { queued += 1 }
        lock.unlock()
        group.leave()
      }
    }
    // As long as it takes: a video may still be coming from iCloud. The user
    // can swipe the sheet away.
    group.wait()
    if queued == 0 { return failed ?? "Nothing to send" }
    if let failed { return "\(queued) of \(providers.count) added. \(failed)" }
    return "Will be sent when Tawam is open"
  }

  private func load(
    _ provider: NSItemProvider, container: URL, done: @escaping (String?) -> Void
  ) {
    let kind = ShareQueue.kind(
      of: provider.registeredTypeIdentifiers, name: provider.suggestedName)
    if kind != .file {
      loadText(provider, container: container, done: done)
      return
    }
    // What the file is, not its URL: that would copy the address.
    let type = provider.registeredTypeIdentifiers.first {
      guard let type = UTType($0) else { return false }
      return type.conforms(to: .item) && !type.conforms(to: .url)
    }
    guard let type else {
      loadFileURL(provider, container: container, done: done)
      return
    }
    provider.loadFileRepresentation(forTypeIdentifier: type) { url, _ in
      guard let url else {
        self.loadFileURL(provider, container: container, done: done)
        return
      }
      self.queueFile(url, container: container, done: done)
    }
  }

  private func loadFileURL(
    _ provider: NSItemProvider, container: URL, done: @escaping (String?) -> Void
  ) {
    guard provider.canLoadObject(ofClass: URL.self) else {
      done("Couldn't read one of them")
      return
    }
    _ = provider.loadObject(ofClass: URL.self) { url, _ in
      guard let url, url.isFileURL else {
        done("Couldn't read one of them")
        return
      }
      let scoped = url.startAccessingSecurityScopedResource()
      defer { if scoped { url.stopAccessingSecurityScopedResource() } }
      self.queueFile(url, container: container, done: done)
    }
  }

  private func queueFile(_ url: URL, container: URL, done: (String?) -> Void) {
    do {
      _ = try ShareQueue.enqueueFile(
        from: url, name: url.lastPathComponent, size: 0, container: container)
      done(nil)
    } catch ShareQueue.QueueError.tooMany {
      done("Too many files are waiting; open Tawam to send them")
    } catch {
      done("Couldn't copy one of them")
    }
  }

  private func loadText(
    _ provider: NSItemProvider,
    container: URL,
    done: @escaping (String?) -> Void
  ) {
    if provider.hasItemConformingToTypeIdentifier(UTType.url.identifier) {
      provider.loadItem(forTypeIdentifier: UTType.url.identifier, options: nil) { item, _ in
        let text = (item as? URL)?.absoluteString ?? (item as? String)
        self.queueText(text, container: container, done: done)
      }
      return
    }
    if provider.hasItemConformingToTypeIdentifier(UTType.plainText.identifier) {
      provider.loadItem(forTypeIdentifier: UTType.plainText.identifier, options: nil) { item, _ in
        let text = item as? String ?? (item as? Data).flatMap { String(data: $0, encoding: .utf8) }
        self.queueText(text, container: container, done: done)
      }
      return
    }
    done("Nothing to send")
  }

  private func queueText(_ text: String?, container: URL, done: @escaping (String?) -> Void) {
    guard let text, !text.isEmpty else {
      done("Nothing to send")
      return
    }
    let kind: ShareQueue.Kind =
      (text.hasPrefix("http://") || text.hasPrefix("https://") || text.hasPrefix("mailto:"))
      ? .link : .text
    do {
      _ = try ShareQueue.enqueueText(text, kind: kind, container: container)
      done(nil)
    } catch ShareQueue.QueueError.tooBig {
      done("That text is too large")
    } catch {
      done("Couldn't queue that")
    }
  }
}
