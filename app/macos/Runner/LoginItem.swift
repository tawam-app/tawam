import Foundation
import ServiceManagement

/// Starts the embedded `tawamd` agent at login through SMAppService.
/// Unsigned and ad-hoc builds usually cannot register; the caller sees that
/// as a failure and the window still starts `tawamd` as a child.
enum LoginItem {
  static let plist = "app.tawam.Desktop.Daemon.plist"

  static var service: SMAppService {
    SMAppService.agent(plistName: plist)
  }

  /// Whether the agent is registered to start at login. Nil if the API
  /// cannot say (the item is missing from the bundle, say).
  static func enabled() -> Bool? {
    switch service.status {
    case .enabled:
      return true
    case .notRegistered, .notFound:
      return false
    case .requiresApproval:
      return false
    @unknown default:
      return nil
    }
  }

  /// Registers or unregisters the agent. Throws with a readable reason when
  /// signing does not allow it.
  static func setEnabled(_ on: Bool) throws {
    do {
      if on {
        try service.register()
      } else {
        try service.unregister()
      }
    } catch {
      throw NSError(
        domain: "app.tawam.Desktop",
        code: 1,
        userInfo: [
          NSLocalizedDescriptionKey:
            "Can't change the login item: \(error.localizedDescription). "
            + "Starting at login needs a signed Tawam; this build still "
            + "starts the service when the window opens."
        ]
      )
    }
  }
}
