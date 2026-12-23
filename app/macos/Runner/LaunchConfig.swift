import Foundation

/// Command-line flags the window understands, passed on to `tawamd` through
/// the environment so the Rust bridge can start it with the same state.
///
/// `--state DIR` keeps identity and pairings out of the user's real
/// Application Support folder. `--port N` listens on a port other than 47120.
/// Anything else goes to Dart, as on Linux and Windows: `tawamd` opens the
/// small windows with `--send-link ID`, `--call ID` and the like.
enum LaunchConfig {
  struct Parsed: Equatable {
    var state: String?
    var port: String?
    var dart: [String] = []
  }

  static let parsed = parse(CommandLine.arguments)

  /// The arguments Dart's `main` gets.
  static var dartArguments: [String] { parsed.dart }

  /// A small window of its own (reply, send a link, call): it quits when
  /// closed, where the main window only hides.
  static var isSmallWindow: Bool { isSmallWindow(parsed.dart) }

  /// The forms `main.dart` opens small windows for. Anything else opens the
  /// main window, whatever arguments came with it.
  static func isSmallWindow(_ dart: [String]) -> Bool {
    (dart.count == 2 && dart[0].hasPrefix("--"))
      || (dart.count == 1 && dart[0].lowercased().hasPrefix("tel:"))
  }

  /// Sets TAWAM_STATE and TAWAM_PORT before Rust reads them. Safe to call
  /// more than once.
  static func apply() {
    if let state = parsed.state { setenv("TAWAM_STATE", state, 1) }
    if let port = parsed.port { setenv("TAWAM_PORT", port, 1) }
  }

  static func parse(_ arguments: [String]) -> Parsed {
    var result = Parsed()
    var i = 1
    while i < arguments.count {
      let arg = arguments[i]
      if arg == "--state", i + 1 < arguments.count {
        result.state = arguments[i + 1]
        i += 2
        continue
      }
      if arg == "--port", i + 1 < arguments.count {
        result.port = arguments[i + 1]
        i += 2
        continue
      }
      // Xcode and LaunchServices add these; they aren't Tawam's.
      if arg.hasPrefix("-NS") || arg.hasPrefix("-Apple") || arg.hasPrefix("-psn_") {
        i += arg.hasPrefix("-psn_") ? 1 : 2
        continue
      }
      result.dart.append(arg)
      i += 1
    }
    return result
  }
}
