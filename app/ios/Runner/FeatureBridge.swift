import Foundation
import UIKit

/// C callbacks for files, links and the clipboard. Swift hops to the main
/// queue before touching UIKit. Never logs names, contents or keys.
enum FeatureBridge {
  static func start() {
    tawam_ios_set_feature_callbacks(
      nil,
      onTransfer,
      onSaved,
      onClipText,
      onClipImage,
      onLink
    )
  }
}

private func onTransfer(
  ctx: UnsafeMutableRawPointer?,
  id: UnsafePointer<CChar>?,
  incoming: Bool,
  state: UnsafePointer<CChar>?,
  name: UnsafePointer<CChar>?,
  files: UInt32,
  done: UInt64,
  total: UInt64,
  detail: UnsafePointer<CChar>?,
  desktopId: UnsafePointer<CChar>?,
  desktopName: UnsafePointer<CChar>?
) {
  let update = PhoneFiles.Transfer(
    id: id.map { String(cString: $0) } ?? "",
    incoming: incoming,
    state: state.map { String(cString: $0) } ?? "",
    name: name.map { String(cString: $0) } ?? "",
    files: Int(files),
    done: Int64(done),
    total: Int64(total),
    detail: detail.map { String(cString: $0) } ?? "",
    desktopId: desktopId.map { String(cString: $0) } ?? "",
    desktop: desktopName.map { String(cString: $0) } ?? ""
  )
  DispatchQueue.main.async {
    PhoneFiles.shared.onTransfer(update)
  }
}

private func onSaved(
  ctx: UnsafeMutableRawPointer?,
  id: UnsafePointer<CChar>?,
  path: UnsafePointer<CChar>?,
  name: UnsafePointer<CChar>?,
  desktopId: UnsafePointer<CChar>?,
  desktopName: UnsafePointer<CChar>?
) {
  let id = id.map { String(cString: $0) } ?? ""
  let path = path.map { String(cString: $0) } ?? ""
  let name = name.map { String(cString: $0) } ?? ""
  let desktopId = desktopId.map { String(cString: $0) } ?? ""
  let desktop = desktopName.map { String(cString: $0) } ?? ""
  DispatchQueue.main.async {
    PhoneFiles.shared.onSaved(
      id: id, path: path, name: name, desktopId: desktopId, desktop: desktop)
  }
}

private func onClipText(ctx: UnsafeMutableRawPointer?, text: UnsafePointer<CChar>?) {
  let text = text.map { String(cString: $0) } ?? ""
  DispatchQueue.main.async {
    PhoneClipboard.shared.received(text: text)
  }
}

private func onClipImage(
  ctx: UnsafeMutableRawPointer?,
  mime: UnsafePointer<CChar>?,
  bytes: UnsafePointer<UInt8>?,
  len: Int
) {
  let mime = mime.map { String(cString: $0) } ?? ""
  let data: Data
  if let bytes, len > 0 {
    data = Data(bytes: bytes, count: len)
  } else {
    data = Data()
  }
  DispatchQueue.main.async {
    PhoneClipboard.shared.received(mime: mime, bytes: data)
  }
}

private func onLink(
  ctx: UnsafeMutableRawPointer?,
  url: UnsafePointer<CChar>?,
  desktopId: UnsafePointer<CChar>?,
  desktopName: UnsafePointer<CChar>?
) {
  let url = url.map { String(cString: $0) } ?? ""
  let desktop = desktopName.map { String(cString: $0) } ?? ""
  DispatchQueue.main.async {
    PhoneLinks.shared.received(url, from: desktop)
  }
}
