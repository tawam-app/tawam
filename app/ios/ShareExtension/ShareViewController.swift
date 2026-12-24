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
    start()
  }

  /// Reads the shared text first, so the desktop is asked for before
  /// anything is stored, and only when there's a file or a link.
  private func start() {
    guard let container = ShareQueue.container() else {
      return finish("Tawam isn't set up to receive shares yet")
    }
    let items = (extensionContext?.inputItems as? [NSExtensionItem]) ?? []
    let providers = items.flatMap { $0.attachments ?? [] }
    if providers.isEmpty { return finish("Nothing to send") }
    if providers.count > ShareQueue.maxFiles { return finish("Too many files") }

    var texts: [String] = []
    var files: [NSItemProvider] = []
    var failed: String?
    let lock = NSLock()
    let group = DispatchGroup()
    for provider in providers {
      let kind = ShareQueue.kind(
        of: provider.registeredTypeIdentifiers, name: provider.suggestedName)
      if kind == .file {
        files.append(provider)
        continue
      }
      group.enter()
      loadText(provider) { text in
        lock.lock()
        if let text, !text.isEmpty { texts.append(text) } else { failed = "Nothing to send" }
        lock.unlock()
        group.leave()
      }
    }
    group.notify(queue: .main) {
      let wantsDesktop = !files.isEmpty || texts.contains { Self.textKind($0) == .link }
      let desktops = ShareQueue.ordered(
        ShareQueue.published(container: container),
        last: ShareQueue.lastDesktop(container: container))
      if wantsDesktop, desktops.count > 1 {
        self.pick(from: desktops) { desktop in
          ShareQueue.setLastDesktop(desktop, container: container)
          self.queue(
            texts, files, of: providers.count, to: desktop, failed: failed, container: container)
        }
      } else {
        self.queue(
          texts, files, of: providers.count, to: desktops.first?.id, failed: failed,
          container: container)
      }
    }
  }

  private func queue(
    _ texts: [String], _ files: [NSItemProvider], of count: Int, to desktop: String?,
    failed: String?, container: URL
  ) {
    status.text = "Adding to Tawam…"
    spinner.startAnimating()
    DispatchQueue.global(qos: .userInitiated).async {
      var queued = 0
      var failed = failed
      let lock = NSLock()
      let group = DispatchGroup()
      let done = { (error: String?) in
        lock.lock()
        if let error { failed = error } else { queued += 1 }
        lock.unlock()
      }
      for text in texts {
        self.queueText(text, to: desktop, container: container, done: done)
      }
      for provider in files {
        group.enter()
        self.loadFile(provider, to: desktop, container: container) { error in
          done(error)
          group.leave()
        }
      }
      // As long as it takes: a video may still be coming from iCloud. The user
      // can swipe the sheet away.
      group.wait()
      let message: String
      if queued == 0 {
        message = failed ?? "Nothing to send"
      } else if let failed {
        message = "\(queued) of \(count) added. \(failed)"
      } else {
        message = "Will be sent when Tawam is open"
      }
      DispatchQueue.main.async { self.finish(message) }
    }
  }

  private func finish(_ message: String) {
    spinner.stopAnimating()
    status.text = message
    DispatchQueue.main.asyncAfter(deadline: .now() + 1.2) {
      self.extensionContext?.completeRequest(returningItems: nil)
    }
  }

  /// The list of desktops over the sheet, until one is tapped.
  private func pick(
    from desktops: [ShareQueue.Desktop], picked: @escaping (String) -> Void
  ) {
    spinner.stopAnimating()
    var shown: UIViewController?
    let list = DesktopList(desktops: desktops) { [weak self] desktop in
      shown?.willMove(toParent: nil)
      shown?.view.removeFromSuperview()
      shown?.removeFromParent()
      shown = nil
      if let desktop {
        picked(desktop)
      } else {
        self?.extensionContext?.cancelRequest(withError: CocoaError(.userCancelled))
      }
    }
    let navigation = UINavigationController(rootViewController: list)
    addChild(navigation)
    navigation.view.frame = view.bounds
    navigation.view.autoresizingMask = [.flexibleWidth, .flexibleHeight]
    view.addSubview(navigation.view)
    navigation.didMove(toParent: self)
    shown = navigation
  }

  private func loadFile(
    _ provider: NSItemProvider, to desktop: String?, container: URL,
    done: @escaping (String?) -> Void
  ) {
    // What the file is, not its URL: that would copy the address.
    let type = provider.registeredTypeIdentifiers.first {
      guard let type = UTType($0) else { return false }
      return type.conforms(to: .item) && !type.conforms(to: .url)
    }
    guard let type else {
      loadFileURL(provider, to: desktop, container: container, done: done)
      return
    }
    provider.loadFileRepresentation(forTypeIdentifier: type) { url, _ in
      guard let url else {
        self.loadFileURL(provider, to: desktop, container: container, done: done)
        return
      }
      self.queueFile(url, to: desktop, container: container, done: done)
    }
  }

  private func loadFileURL(
    _ provider: NSItemProvider, to desktop: String?, container: URL,
    done: @escaping (String?) -> Void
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
      self.queueFile(url, to: desktop, container: container, done: done)
    }
  }

  private func queueFile(_ url: URL, to desktop: String?, container: URL, done: (String?) -> Void) {
    do {
      _ = try ShareQueue.enqueueFile(
        from: url, name: url.lastPathComponent, size: 0, desktop: desktop, container: container)
      done(nil)
    } catch ShareQueue.QueueError.tooMany {
      done("Too many files are waiting; open Tawam to send them")
    } catch {
      done("Couldn't copy one of them")
    }
  }

  private func loadText(_ provider: NSItemProvider, done: @escaping (String?) -> Void) {
    if provider.hasItemConformingToTypeIdentifier(UTType.url.identifier) {
      provider.loadItem(forTypeIdentifier: UTType.url.identifier, options: nil) { item, _ in
        done((item as? URL)?.absoluteString ?? (item as? String))
      }
      return
    }
    if provider.hasItemConformingToTypeIdentifier(UTType.plainText.identifier) {
      provider.loadItem(forTypeIdentifier: UTType.plainText.identifier, options: nil) { item, _ in
        done(item as? String ?? (item as? Data).flatMap { String(data: $0, encoding: .utf8) })
      }
      return
    }
    done(nil)
  }

  private static func textKind(_ text: String) -> ShareQueue.Kind {
    (text.hasPrefix("http://") || text.hasPrefix("https://") || text.hasPrefix("mailto:"))
      ? .link : .text
  }

  private func queueText(
    _ text: String, to desktop: String?, container: URL, done: (String?) -> Void
  ) {
    do {
      _ = try ShareQueue.enqueueText(
        text, kind: Self.textKind(text), desktop: desktop, container: container)
      done(nil)
    } catch ShareQueue.QueueError.tooBig {
      done("That text is too large")
    } catch {
      done("Couldn't queue that")
    }
  }
}

/// Which desktop gets what was shared: the last one picked first.
private final class DesktopList: UITableViewController {
  private let desktops: [ShareQueue.Desktop]
  private let done: (String?) -> Void

  /// `done` gets the ID tapped, or nil for Cancel.
  init(desktops: [ShareQueue.Desktop], done: @escaping (String?) -> Void) {
    self.desktops = desktops
    self.done = done
    super.init(style: .insetGrouped)
  }

  required init?(coder: NSCoder) { nil }

  override func viewDidLoad() {
    super.viewDidLoad()
    title = "Send to"
    navigationItem.leftBarButtonItem = UIBarButtonItem(
      systemItem: .cancel, primaryAction: UIAction { [weak self] _ in self?.done(nil) })
  }

  override func tableView(_ tableView: UITableView, numberOfRowsInSection section: Int) -> Int {
    desktops.count
  }

  override func tableView(
    _ tableView: UITableView, cellForRowAt indexPath: IndexPath
  ) -> UITableViewCell {
    let cell = UITableViewCell(style: .default, reuseIdentifier: nil)
    var content = cell.defaultContentConfiguration()
    content.text = desktops[indexPath.row].name
    content.image = UIImage(systemName: "desktopcomputer")
    cell.contentConfiguration = content
    return cell
  }

  override func tableView(_ tableView: UITableView, didSelectRowAt indexPath: IndexPath) {
    done(desktops[indexPath.row].id)
  }
}
