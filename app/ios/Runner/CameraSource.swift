import AVFoundation
import UIKit

/// Which camera, as the C ABI and Android number them.
enum CameraFacing {
  static let any: Int32 = 0
  static let back: Int32 = 1
  static let front: Int32 = 2
}

/// A camera that opened: its picture's size (at the sensor's angle), which
/// it is, whether there's another, and the sensor's angle.
struct CameraOpened: Equatable {
  let width: Int
  let height: Int
  let facing: Int32
  let canSwitch: Bool
  let sensorDegrees: Int
}

/// Why a camera ended by itself.
enum CameraEnd {
  /// iOS took it because the app isn't on the screen.
  case background
  case failed
}

/// Where camera frames come from: the real camera, or a drawn picture in
/// tests and on the simulator, which has no camera.
protocol CameraSource: AnyObject {
  /// Called on any thread if the camera ends by itself.
  var onEnd: ((CameraEnd) -> Void)? { get set }
  /// The session to preview, for a real camera.
  var captureSession: AVCaptureSession? { get }
  /// Opens camera `facing` at most `maxSize` on the longer side, then sends
  /// each frame to `onFrame` on a queue of its own. `done` gets what opened,
  /// or nil, on any thread. Starting again switches cameras.
  func start(
    facing: Int32, maxSize: Int,
    onFrame: @escaping (CVPixelBuffer, CMTime) -> Void,
    done: @escaping (CameraOpened?) -> Void)
  func stop()
}

/// The phone's camera through AVFoundation, at 30 frames a second, at the
/// largest 16:9 size that fits, as Android picks.
final class CaptureCameraSource: NSObject, CameraSource,
  AVCaptureVideoDataOutputSampleBufferDelegate
{
  var onEnd: ((CameraEnd) -> Void)?
  let captureSession: AVCaptureSession? = AVCaptureSession()
  private let sessionQueue = DispatchQueue(label: "app.tawam.camera.session")
  private let videoQueue = DispatchQueue(label: "app.tawam.camera.video", qos: .userInteractive)
  private var onFrame: ((CVPixelBuffer, CMTime) -> Void)?
  private var observers: [NSObjectProtocol] = []

  func start(
    facing: Int32, maxSize: Int,
    onFrame: @escaping (CVPixelBuffer, CMTime) -> Void,
    done: @escaping (CameraOpened?) -> Void
  ) {
    videoQueue.async { self.onFrame = onFrame }
    if observers.isEmpty { watch() }
    sessionQueue.async { done(self.open(facing: facing, maxSize: maxSize)) }
  }

  func stop() {
    for observer in observers { NotificationCenter.default.removeObserver(observer) }
    observers = []
    sessionQueue.async {
      guard let session = self.captureSession else { return }
      session.stopRunning()
      session.beginConfiguration()
      for input in session.inputs { session.removeInput(input) }
      for output in session.outputs { session.removeOutput(output) }
      session.commitConfiguration()
    }
  }

  private func open(facing: Int32, maxSize: Int) -> CameraOpened? {
    guard let session = captureSession else { return nil }
    let cameras = AVCaptureDevice.DiscoverySession(
      deviceTypes: [.builtInWideAngleCamera], mediaType: .video, position: .unspecified
    ).devices
    let wanted: AVCaptureDevice.Position = facing == CameraFacing.front ? .front : .back
    guard let device = cameras.first(where: { $0.position == wanted }) ?? cameras.first else {
      return nil
    }
    let front = device.position == .front
    let other: AVCaptureDevice.Position = front ? .back : .front
    let formats = device.formats.filter { format in
      let subtype = CMFormatDescriptionGetMediaSubType(format.formatDescription)
      let eightBit =
        subtype == kCVPixelFormatType_420YpCbCr8BiPlanarVideoRange
        || subtype == kCVPixelFormatType_420YpCbCr8BiPlanarFullRange
      return eightBit
        && format.videoSupportedFrameRateRanges.contains {
          $0.minFrameRate <= 30 && 30 <= $0.maxFrameRate
        }
    }
    let sizes = formats.map { format -> (Int, Int) in
      let size = CMVideoFormatDescriptionGetDimensions(format.formatDescription)
      return (Int(size.width), Int(size.height))
    }
    guard let size = CameraLogic.pickSize(sizes, maxSize: maxSize),
      let format = formats.first(where: {
        let d = CMVideoFormatDescriptionGetDimensions($0.formatDescription)
        return Int(d.width) == size.0 && Int(d.height) == size.1
      }),
      let input = try? AVCaptureDeviceInput(device: device)
    else { return nil }

    session.beginConfiguration()
    session.sessionPreset = .inputPriority
    for old in session.inputs { session.removeInput(old) }
    for old in session.outputs { session.removeOutput(old) }
    guard session.canAddInput(input) else {
      session.commitConfiguration()
      return nil
    }
    session.addInput(input)
    let output = AVCaptureVideoDataOutput()
    output.videoSettings = [
      kCVPixelBufferPixelFormatTypeKey as String: kCVPixelFormatType_420YpCbCr8BiPlanarVideoRange
    ]
    output.alwaysDiscardsLateVideoFrames = true
    output.setSampleBufferDelegate(self, queue: videoQueue)
    guard session.canAddOutput(output) else {
      session.commitConfiguration()
      return nil
    }
    session.addOutput(output)
    // Sent as the camera sees it, never mirrored: the desktop mirrors.
    if let connection = output.connection(with: .video), connection.isVideoMirroringSupported {
      connection.automaticallyAdjustsVideoMirroring = false
      connection.isVideoMirrored = false
    }
    if (try? device.lockForConfiguration()) != nil {
      device.activeFormat = format
      let frame = CMTime(value: 1, timescale: 30)
      device.activeVideoMinFrameDuration = frame
      device.activeVideoMaxFrameDuration = frame
      device.unlockForConfiguration()
    }
    session.commitConfiguration()
    session.startRunning()
    guard session.isRunning else { return nil }
    return CameraOpened(
      width: size.0, height: size.1, facing: front ? CameraFacing.front : CameraFacing.back,
      canSwitch: cameras.contains { $0.position == other },
      sensorDegrees: front ? CameraLogic.sensorFront : CameraLogic.sensorBack)
  }

  private func watch() {
    let center = NotificationCenter.default
    observers.append(
      center.addObserver(
        forName: AVCaptureSession.wasInterruptedNotification, object: captureSession,
        queue: nil
      ) { [weak self] note in
        let raw = note.userInfo?[AVCaptureSessionInterruptionReasonKey] as? Int
        let reason = raw.flatMap(AVCaptureSession.InterruptionReason.init(rawValue:))
        switch reason {
        case .videoDeviceNotAvailableInBackground,
          .videoDeviceNotAvailableWithMultipleForegroundApps:
          self?.onEnd?(.background)
        default:
          self?.onEnd?(.failed)
        }
      })
    observers.append(
      center.addObserver(
        forName: AVCaptureSession.runtimeErrorNotification, object: captureSession, queue: nil
      ) { [weak self] _ in
        self?.onEnd?(.failed)
      })
  }

  func captureOutput(
    _ output: AVCaptureOutput, didOutput sampleBuffer: CMSampleBuffer,
    from connection: AVCaptureConnection
  ) {
    guard let pixels = CMSampleBufferGetImageBuffer(sampleBuffer) else { return }
    onFrame?(pixels, CMSampleBufferGetPresentationTimeStamp(sampleBuffer))
  }
}

#if DEBUG
  /// A drawn picture in place of the camera, 30 times a second: the camera's
  /// name in big letters on its own colour, with a frame count. For tests
  /// and the simulator only; it acts as an iPhone's back and front cameras.
  final class PatternCameraSource: CameraSource {
    var onEnd: ((CameraEnd) -> Void)?
    let captureSession: AVCaptureSession? = nil
    private let queue = DispatchQueue(label: "app.tawam.camera.pattern", qos: .userInteractive)
    private var timer: DispatchSourceTimer?

    func start(
      facing: Int32, maxSize: Int,
      onFrame: @escaping (CVPixelBuffer, CMTime) -> Void,
      done: @escaping (CameraOpened?) -> Void
    ) {
      stop()
      let sizes = [(1920, 1080), (1280, 720), (640, 480)]
      guard let size = CameraLogic.pickSize(sizes, maxSize: maxSize) else {
        done(nil)
        return
      }
      let front = facing == CameraFacing.front
      let opened = CameraOpened(
        width: size.0, height: size.1, facing: front ? CameraFacing.front : CameraFacing.back,
        canSwitch: true,
        sensorDegrees: front ? CameraLogic.sensorFront : CameraLogic.sensorBack)
      let timer = DispatchSource.makeTimerSource(queue: queue)
      var count = 0
      timer.schedule(deadline: .now(), repeating: .milliseconds(33))
      timer.setEventHandler {
        count += 1
        guard let pixels = Self.draw(opened, frame: count) else { return }
        onFrame(pixels, CMClockGetTime(CMClockGetHostTimeClock()))
      }
      self.timer = timer
      queue.async { done(opened) }
      timer.resume()
    }

    func stop() {
      timer?.cancel()
      timer = nil
    }

    static func draw(_ camera: CameraOpened, frame: Int) -> CVPixelBuffer? {
      var buffer: CVPixelBuffer?
      let attributes = [kCVPixelBufferIOSurfacePropertiesKey: [:]] as CFDictionary
      guard
        CVPixelBufferCreate(
          nil, camera.width, camera.height, kCVPixelFormatType_32BGRA, attributes, &buffer)
          == kCVReturnSuccess, let buffer
      else { return nil }
      CVPixelBufferLockBaseAddress(buffer, [])
      defer { CVPixelBufferUnlockBaseAddress(buffer, []) }
      guard
        let context = CGContext(
          data: CVPixelBufferGetBaseAddress(buffer), width: camera.width, height: camera.height,
          bitsPerComponent: 8, bytesPerRow: CVPixelBufferGetBytesPerRow(buffer),
          space: CGColorSpaceCreateDeviceRGB(),
          bitmapInfo: CGImageAlphaInfo.premultipliedFirst.rawValue
            | CGBitmapInfo.byteOrder32Little.rawValue)
      else { return nil }
      let (w, h) = (CGFloat(camera.width), CGFloat(camera.height))
      let front = camera.facing == CameraFacing.front
      context.setFillColor(front ? UIColor.systemOrange.cgColor : UIColor.systemBlue.cgColor)
      context.fill(CGRect(x: 0, y: 0, width: w, height: h))
      // UIKit's way up, so the text isn't upside down.
      context.translateBy(x: 0, y: h)
      context.scaleBy(x: 1, y: -1)
      // Bars along the top, red on the left: shows which way is up and left.
      let bars: [UIColor] = [.red, .yellow, .green, .cyan, .blue, .magenta, .white, .black]
      for (i, color) in bars.enumerated() {
        context.setFillColor(color.cgColor)
        context.fill(
          CGRect(x: w * CGFloat(i) / 8, y: 0, width: w / 8 + 1, height: h / 8))
      }
      UIGraphicsPushContext(context)
      let name = (front ? "FRONT" : "BACK") as NSString
      name.draw(
        at: CGPoint(x: w * 0.08, y: h * 0.3),
        withAttributes: [
          .font: UIFont.boldSystemFont(ofSize: h * 0.3), .foregroundColor: UIColor.white,
        ])
      ("frame \(frame)" as NSString).draw(
        at: CGPoint(x: w * 0.08, y: h * 0.75),
        withAttributes: [
          .font: UIFont.monospacedDigitSystemFont(ofSize: h * 0.08, weight: .regular),
          .foregroundColor: UIColor.white,
        ])
      UIGraphicsPopContext()
      return buffer
    }
  }
#endif
