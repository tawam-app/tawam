import ReplayKit
import UIKit

/// Tawam's broadcast extension: sends the screen, and what apps play, to the
/// desktop that asked (docs/ios-macos.md, decision 9). It takes the one-use
/// record the app left, deletes it at once, and connects with the key made
/// for this session only; without a valid record it ends at once, connecting
/// to nothing. Never the microphone. It sees nothing else of the app's: not
/// the device key, the trusted desktops or the App Group.
final class SampleHandler: RPBroadcastSampleHandler {
  private var sender: ScreenSender?
  private var finished = false

  override func broadcastStarted(withSetupInfo setupInfo: [String: NSObject]?) {
    let record: ScreenRecord
    switch BroadcastStart.begin() {
    case .success(let taken): record = taken
    case .failure(let refusal): return end(refusal.message)
    }
    let screen = UIScreen.main.nativeBounds.size
    guard
      let sender = ScreenSender(
        record: record, startSize: (Int(screen.width), Int(screen.height)),
        ended: { [weak self] end in self?.linkEnded(end) })
    else { return end(BroadcastStart.broken) }
    self.sender = sender
    ScreenSignal.post(ScreenSignal.started)
    ScreenSignal.observe(ScreenSignal.stop) { [weak self] in
      self?.end(BroadcastStart.stoppedInTawam)
    }
  }

  override func processSampleBuffer(
    _ sampleBuffer: CMSampleBuffer, with sampleBufferType: RPSampleBufferType
  ) {
    guard let sender else { return }
    switch sampleBufferType {
    case .video:
      guard let pixels = CMSampleBufferGetImageBuffer(sampleBuffer) else { return }
      let raw = CMGetAttachment(
        sampleBuffer, key: RPVideoSampleOrientationKey as CFString, attachmentModeOut: nil)
        as? NSNumber
      let orientation = raw.flatMap { CGImagePropertyOrientation(rawValue: $0.uint32Value) }
      sender.video(
        pixels, orientation: orientation ?? .up,
        pts: CMSampleBufferGetPresentationTimeStamp(sampleBuffer))
    case .audioApp:
      sender.audio(sampleBuffer)
    case .audioMic:
      break
    @unknown default:
      break
    }
  }

  override func broadcastFinished() {
    // The user stopped it.
    finished = true
    sender?.stop(reason: 1)
    sender = nil
    ScreenSignal.post(ScreenSignal.ended)
  }

  private func linkEnded(_ end: ScreenEnd) {
    switch end {
    case .here: return
    case .desktop: self.end(BroadcastStart.desktopStopped)
    case .unreachable: self.end(BroadcastStart.unreachable)
    case .refused: self.end(BroadcastStart.refused)
    case .lost: self.end(BroadcastStart.lost)
    }
  }

  /// Ends the broadcast, iOS showing `message`.
  private func end(_ message: String) {
    guard !finished else { return }
    finished = true
    let started = sender != nil
    sender?.stop(reason: 1)
    sender = nil
    if started { ScreenSignal.post(ScreenSignal.ended) }
    finishBroadcastWithError(
      NSError(
        domain: "app.tawam.broadcast", code: 1,
        userInfo: [NSLocalizedDescriptionKey: message]))
  }
}
