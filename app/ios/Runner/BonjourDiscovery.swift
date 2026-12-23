import Darwin
import Foundation
import Network

/// Browses `_tawam._udp` with Network.framework, resolves each desktop to
/// IP:port (IPv6 with its interface scope), and feeds the Rust core. mdns-sd
/// is not used on iOS.
final class BonjourDiscovery {
  static let shared = BonjourDiscovery()

  private var browser: NWBrowser?
  private var results: [String: NWBrowser.Result] = [:]
  private var resolvers: [String: NWConnection] = [:]
  private var lastRefresh = Date.distantPast
  private let queue = DispatchQueue(label: "app.tawam.bonjour")

  func start() {
    queue.async { self.startLocked() }
  }

  /// Looks every desktop's address up again. Bonjour says when a desktop
  /// comes and goes, not when its address changes. At most every 10 s unless
  /// `now`.
  func refresh(now: Bool = false) {
    queue.async {
      self.startLocked()
      guard now || Date().timeIntervalSince(self.lastRefresh) >= 10 else { return }
      self.lastRefresh = Date()
      for (key, result) in self.results {
        self.resolve(key: key, result: result)
      }
    }
  }

  private func startLocked() {
    guard browser == nil else { return }
    // With the TXT record; plain `.bonjour` leaves it out.
    let descriptor = NWBrowser.Descriptor.bonjourWithTXTRecord(type: "_tawam._udp", domain: nil)
    let browser = NWBrowser(for: descriptor, using: .udp)
    browser.stateUpdateHandler = { [weak self, weak browser] state in
      guard let self, case .failed = state, self.browser === browser else { return }
      browser?.cancel()
      self.browser = nil
      // Not at once: whatever failed would likely fail again.
      self.queue.asyncAfter(deadline: .now() + 2) { self.startLocked() }
    }
    browser.browseResultsChangedHandler = { [weak self] results, _ in
      self?.apply(results)
    }
    browser.start(queue: queue)
    self.browser = browser
  }

  private func apply(_ found: Set<NWBrowser.Result>) {
    var now: [String: NWBrowser.Result] = [:]
    for result in found {
      if case .service(let name, let type, let domain, _) = result.endpoint {
        now["\(name).\(type).\(domain)"] = result
      }
    }
    for (key, old) in results where now[key] == nil {
      resolvers.removeValue(forKey: key)?.cancel()
      txtRecords(old.metadata)?["id"]?.withCString { tawam_ios_desktop_gone($0) }
    }
    let before = results
    results = now
    for (key, result) in now where before[key] != result {
      resolve(key: key, result: result)
    }
  }

  private func resolve(key: String, result: NWBrowser.Result) {
    resolvers[key]?.cancel()
    let connection = NWConnection(to: result.endpoint, using: .udp)
    resolvers[key] = connection
    connection.stateUpdateHandler = { [weak self, weak connection] state in
      guard let self, let connection, case .ready = state else { return }
      // Before cancelling, which clears the path.
      self.feed(connection.currentPath?.remoteEndpoint, metadata: result.metadata)
      connection.cancel()
      if self.resolvers[key] === connection {
        self.resolvers[key] = nil
      }
    }
    connection.start(queue: queue)
  }

  private func feed(_ remote: NWEndpoint?, metadata: NWBrowser.Result.Metadata) {
    guard let address = remote.flatMap(format),
      let txt = txtRecords(metadata),
      let shortId = txt["id"], !shortId.isEmpty,
      let version = txt["v"].flatMap({ UInt32($0) })
    else {
      return
    }
    [address].withCStrings { ptrs, count in
      tawam_ios_feed_desktop(shortId, txt["n"] ?? "", txt["t"], version, ptrs, count)
    }
  }

  private func txtRecords(_ metadata: NWBrowser.Result.Metadata) -> [String: String]? {
    guard case .bonjour(let record) = metadata else { return nil }
    var txt: [String: String] = [:]
    for key in ["id", "n", "t", "v"] {
      if let value = record[key] {
        txt[key] = value
      }
    }
    return txt
  }

  /// `IP:port`, keeping `%scope` on IPv6 so the core can dial link-local.
  private func format(_ endpoint: NWEndpoint) -> String? {
    guard case .hostPort(let host, let port) = endpoint else { return nil }
    switch host {
    case .ipv4(let address):
      // Printed with its interface too (192.168.1.5%en0), which IPv4 doesn't need.
      let ip = "\(address)".split(separator: "%")[0]
      return "\(ip):\(port)"
    case .ipv6(let address):
      let raw = "\(address)"
      // Network.framework prints fe80::1%en0; the core wants the numeric scope.
      if let percent = raw.firstIndex(of: "%") {
        let ip = String(raw[..<percent])
        let iface = String(raw[raw.index(after: percent)...])
        let scope = if_nametoindex(iface)
        if scope != 0 {
          return "[\(ip)%\(scope)]:\(port)"
        }
      }
      if raw.contains(":") {
        return "[\(raw)]:\(port)"
      }
      return "\(raw):\(port)"
    case .name(let name, _):
      return "\(name):\(port)"
    @unknown default:
      return nil
    }
  }
}

extension Array where Element == String {
  fileprivate func withCStrings(_ body: (UnsafePointer<UnsafePointer<CChar>?>, Int) -> Void) {
    let cStrings: [UnsafeMutablePointer<CChar>?] = map { strdup($0) }
    defer { cStrings.forEach { free($0) } }
    var ptrs: [UnsafePointer<CChar>?] = cStrings.map { ptr in
      ptr.map { UnsafePointer($0) }
    }
    ptrs.withUnsafeBufferPointer { buf in
      guard let base = buf.baseAddress else { return }
      body(base, buf.count)
    }
  }
}
