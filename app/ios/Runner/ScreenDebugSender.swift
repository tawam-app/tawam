#if DEBUG
  import Accelerate
  import AudioToolbox
  import CoreMedia
  import UIKit

  /// For the end-to-end test only (scripts/ios-screen-e2e.py): does what the
  /// broadcast extension does, in the app, since the simulator runs no
  /// broadcast. Takes the record the same way, then sends a drawn screen
  /// through the same sender: upright, then turned to landscape (as ReplayKit
  /// gives it, with its orientation), then upright again, with a tone as the
  /// apps' sound in ReplayKit's format.
  final class ScreenDebugSender {
    /// An iPhone 15's screen.
    static let screen = (1179, 2556)
    static let fps = 15
    /// Frames upright, then turned, then upright again.
    static let turnAt = 45
    static let backAt = 90

    private let sender: ScreenSender
    private let queue = DispatchQueue(label: "app.tawam.screen.debug", qos: .userInteractive)
    private var timer: DispatchSourceTimer?
    private var count = 0
    private var tonePhase = 0.0
    private(set) var end: Int = -1
    /// The app's memory before the sender, and the most since, in bytes: what
    /// the extension's sending costs on top of its own.
    let footprintBefore = ScreenDebugSender.footprint()
    private(set) var footprintPeak: UInt64 = 0

    /// Takes the record and starts sending; nil if there's none to take.
    static func start() -> ScreenDebugSender? {
      guard case .record(let record) = ScreenKeychain.shared.take() else { return nil }
      let debug = ScreenDebugSender(record: record)
      if debug != nil { ScreenSignal.post(ScreenSignal.started) }
      return debug
    }

    private init?(record: ScreenRecord) {
      var me: ScreenDebugSender?
      let first = Self.draw(frame: 0, turned: false)
      guard
        let sender = ScreenSender(
          record: record, startSize: Self.screen,
          ended: { end in
            me?.end = Int(end.rawValue)
            me?.stop()
            ScreenSignal.post(ScreenSignal.ended)
          })
      else { return nil }
      self.sender = sender
      me = self
      // Before the link is up, as ReplayKit does: it must not be lost.
      if let first {
        sender.video(first, orientation: .up, pts: CMClockGetTime(CMClockGetHostTimeClock()))
      }
      let timer = DispatchSource.makeTimerSource(queue: queue)
      timer.schedule(deadline: .now(), repeating: .milliseconds(1000 / Self.fps))
      timer.setEventHandler { [weak self] in self?.frame() }
      self.timer = timer
      timer.resume()
    }

    var frames: Int { sender.sent }
    var size: (Int, Int) { sender.size }

    func stop() {
      timer?.cancel()
      timer = nil
      sender.stop()
    }

    private func frame() {
      footprintPeak = max(footprintPeak, Self.footprint())
      count += 1
      let turned = count > Self.turnAt && count <= Self.backAt
      let pts = CMClockGetTime(CMClockGetHostTimeClock())
      if let pixels = Self.draw(frame: count, turned: turned) {
        // Turned: the picture lies on its side, to be turned clockwise.
        sender.video(pixels, orientation: turned ? .right : .up, pts: pts)
      }
      tone(pts: pts)
    }

    static func footprint() -> UInt64 {
      var info = task_vm_info_data_t()
      var count = mach_msg_type_number_t(
        MemoryLayout<task_vm_info_data_t>.size / MemoryLayout<natural_t>.size)
      let status = withUnsafeMutablePointer(to: &info) {
        $0.withMemoryRebound(to: integer_t.self, capacity: Int(count)) {
          task_info(mach_task_self_, task_flavor_t(TASK_VM_INFO), $0, &count)
        }
      }
      return status == KERN_SUCCESS ? info.phys_footprint : 0
    }

    /// 440 Hz in ReplayKit's usual format for apps' sound: 44.1 kHz,
    /// 16-bit, stereo, big-endian.
    private func tone(pts: CMTime) {
      let rate = 44_100.0
      let frames = Int(rate) / Self.fps
      var samples = [Int16](repeating: 0, count: frames * 2)
      for i in 0..<frames {
        let value = Int16(sin(tonePhase) * 8000).bigEndian
        samples[2 * i] = value
        samples[2 * i + 1] = value
        tonePhase += 2 * .pi * 440 / rate
      }
      tonePhase = tonePhase.truncatingRemainder(dividingBy: 2 * .pi)
      let format = AudioStreamBasicDescription(
        mSampleRate: rate, mFormatID: kAudioFormatLinearPCM,
        mFormatFlags: kAudioFormatFlagIsSignedInteger | kAudioFormatFlagIsBigEndian
          | kAudioFormatFlagIsPacked,
        mBytesPerPacket: 4, mFramesPerPacket: 1, mBytesPerFrame: 4, mChannelsPerFrame: 2,
        mBitsPerChannel: 16, mReserved: 0)
      samples.withUnsafeBytes { raw in
        sender.audio(pcm: raw, format: format, frames: frames, pts: pts)
      }
    }

    /// The screen as ReplayKit would give it: portrait, biplanar 4:2:0, full
    /// range. Drawn upright (bars along the top, red on the left, "TOP" in
    /// the top left corner), then laid on its side when `turned`.
    static func draw(frame: Int, turned: Bool) -> CVPixelBuffer? {
      let (portraitW, portraitH) = screen
      let (w, h) = turned ? (portraitH, portraitW) : (portraitW, portraitH)
      guard let upright = drawUpright(width: w, height: h, frame: frame, turned: turned)
      else { return nil }
      var buffer: CVPixelBuffer?
      let attributes = [kCVPixelBufferIOSurfacePropertiesKey: [:]] as CFDictionary
      guard
        CVPixelBufferCreate(
          nil, portraitW, portraitH, kCVPixelFormatType_420YpCbCr8BiPlanarFullRange, attributes,
          &buffer) == kCVReturnSuccess, let buffer
      else { return nil }
      var portrait = upright
      if turned {
        // On its side: a quarter turn the other way.
        var turnedPixels = [UInt8](repeating: 0, count: portraitW * portraitH * 4)
        var pixels = upright.pixels
        let ok = pixels.withUnsafeMutableBytes { from -> Bool in
          turnedPixels.withUnsafeMutableBytes { to -> Bool in
            var source = vImage_Buffer(
              data: from.baseAddress, height: vImagePixelCount(h), width: vImagePixelCount(w),
              rowBytes: w * 4)
            var target = vImage_Buffer(
              data: to.baseAddress, height: vImagePixelCount(portraitH),
              width: vImagePixelCount(portraitW), rowBytes: portraitW * 4)
            return vImageRotate90_ARGB8888(
              &source, &target, ScreenLogic.vImageRotation(3), [0, 0, 0, 0],
              vImage_Flags(kvImageNoFlags)) == kvImageNoError
          }
        }
        guard ok else { return nil }
        portrait = Drawn(pixels: turnedPixels, width: portraitW, height: portraitH)
      }
      return toBiplanar(portrait, into: buffer) ? buffer : nil
    }

    struct Drawn {
      var pixels: [UInt8]
      let width: Int
      let height: Int
    }

    private static func drawUpright(width w: Int, height h: Int, frame: Int, turned: Bool)
      -> Drawn?
    {
      var pixels = [UInt8](repeating: 0, count: w * h * 4)
      let drawn = pixels.withUnsafeMutableBytes { raw -> Bool in
        guard
          let context = CGContext(
            data: raw.baseAddress, width: w, height: h, bitsPerComponent: 8, bytesPerRow: w * 4,
            space: CGColorSpaceCreateDeviceRGB(),
            bitmapInfo: CGImageAlphaInfo.premultipliedFirst.rawValue
              | CGBitmapInfo.byteOrder32Big.rawValue)
        else { return false }
        let (fw, fh) = (CGFloat(w), CGFloat(h))
        context.setFillColor(UIColor(red: 0.1, green: 0.2, blue: 0.5, alpha: 1).cgColor)
        context.fill(CGRect(x: 0, y: 0, width: fw, height: fh))
        // UIKit's way up, so the text isn't upside down.
        context.translateBy(x: 0, y: fh)
        context.scaleBy(x: 1, y: -1)
        let bars: [UIColor] = [.red, .yellow, .green, .cyan, .blue, .magenta, .white, .black]
        for (i, color) in bars.enumerated() {
          context.setFillColor(color.cgColor)
          context.fill(CGRect(x: fw * CGFloat(i) / 8, y: 0, width: fw / 8 + 1, height: fh / 10))
        }
        UIGraphicsPushContext(context)
        let big = min(fw, fh) * 0.12
        let white: [NSAttributedString.Key: Any] = [
          .font: UIFont.boldSystemFont(ofSize: big), .foregroundColor: UIColor.white,
        ]
        ("TOP" as NSString).draw(at: CGPoint(x: fw * 0.05, y: fh * 0.12), withAttributes: white)
        ((turned ? "Landscape" : "Portrait") as NSString).draw(
          at: CGPoint(x: fw * 0.05, y: fh * 0.45), withAttributes: white)
        ("frame \(frame)" as NSString).draw(
          at: CGPoint(x: fw * 0.05, y: fh * 0.75),
          withAttributes: [
            .font: UIFont.monospacedDigitSystemFont(ofSize: big * 0.6, weight: .regular),
            .foregroundColor: UIColor.white,
          ])
        UIGraphicsPopContext()
        return true
      }
      return drawn ? Drawn(pixels: pixels, width: w, height: h) : nil
    }

    /// ARGB to full-range biplanar 4:2:0, BT.709, tagged so.
    private static func toBiplanar(_ drawn: Drawn, into buffer: CVPixelBuffer) -> Bool {
      var drawn = drawn
      var range = vImage_YpCbCrPixelRange(
        Yp_bias: 0, CbCr_bias: 128, YpRangeMax: 255, CbCrRangeMax: 255, YpMax: 255, YpMin: 0,
        CbCrMax: 255, CbCrMin: 0)
      var info = vImage_ARGBToYpCbCr()
      guard
        vImageConvert_ARGBToYpCbCr_GenerateConversion(
          kvImage_ARGBToYpCbCrMatrix_ITU_R_709_2, &range, &info, kvImageARGB8888,
          kvImage420Yp8_CbCr8, vImage_Flags(kvImageNoFlags)) == kvImageNoError
      else { return false }
      CVPixelBufferLockBaseAddress(buffer, [])
      defer { CVPixelBufferUnlockBaseAddress(buffer, []) }
      var luma = vImage_Buffer(
        data: CVPixelBufferGetBaseAddressOfPlane(buffer, 0),
        height: vImagePixelCount(CVPixelBufferGetHeightOfPlane(buffer, 0)),
        width: vImagePixelCount(CVPixelBufferGetWidthOfPlane(buffer, 0)),
        rowBytes: CVPixelBufferGetBytesPerRowOfPlane(buffer, 0))
      var chroma = vImage_Buffer(
        data: CVPixelBufferGetBaseAddressOfPlane(buffer, 1),
        height: vImagePixelCount(CVPixelBufferGetHeightOfPlane(buffer, 1)),
        width: vImagePixelCount(CVPixelBufferGetWidthOfPlane(buffer, 1)),
        rowBytes: CVPixelBufferGetBytesPerRowOfPlane(buffer, 1))
      let error = drawn.pixels.withUnsafeMutableBytes { raw -> vImage_Error in
        var source = vImage_Buffer(
          data: raw.baseAddress, height: vImagePixelCount(drawn.height),
          width: vImagePixelCount(drawn.width), rowBytes: drawn.width * 4)
        return vImageConvert_ARGB8888To420Yp8_CbCr8(
          &source, &luma, &chroma, &info, nil, vImage_Flags(kvImageNoFlags))
      }
      CVBufferSetAttachment(
        buffer, kCVImageBufferYCbCrMatrixKey, kCVImageBufferYCbCrMatrix_ITU_R_709_2,
        .shouldPropagate)
      CVBufferSetAttachment(
        buffer, kCVImageBufferColorPrimariesKey, kCVImageBufferColorPrimaries_ITU_R_709_2,
        .shouldPropagate)
      CVBufferSetAttachment(
        buffer, kCVImageBufferTransferFunctionKey, kCVImageBufferTransferFunction_ITU_R_709_2,
        .shouldPropagate)
      return error == kvImageNoError
    }
  }
#endif
