import Accelerate
import CoreMedia
import CoreVideo
import VideoToolbox

/// Decodes the phone's H.264 frames with VideoToolbox (in hardware where the
/// Mac has it) into BGRA pixel buffers Flutter can show. One thread at a
/// time: the pipe's reader.
final class VideoDecoder {
  enum Failure: Error, CustomStringConvertible {
    case badConfig
    case status(String, OSStatus)

    var description: String {
      switch self {
      case .badConfig: return "the stream's settings (SPS, PPS) aren't valid"
      case .status(let what, let status): return "\(what) failed (\(status))"
      }
    }
  }

  /// Bad frames in a row before giving up.
  private static let maxBadFrames = 60
  /// SPS and PPS are a few dozen bytes.
  private static let maxParameterSet = 4096

  private var session: VTDecompressionSession?
  private var format: CMVideoFormatDescription?
  private var sps: [UInt8] = []
  private var pps: [UInt8] = []
  private var badFrames = 0
  private let output: (CVPixelBuffer) -> Void

  /// `output` gets each picture, on the calling thread.
  init(output: @escaping (CVPixelBuffer) -> Void) {
    self.output = output
  }

  deinit { close() }

  func close() {
    if let session {
      VTDecompressionSessionWaitForAsynchronousFrames(session)
      VTDecompressionSessionInvalidate(session)
    }
    session = nil
  }

  /// Decodes one frame's NAL units. Pictures come out through `output`.
  func decode(_ units: [[UInt8]]) throws {
    var slices: [[UInt8]] = []
    var newSps = sps
    var newPps = pps
    for unit in units {
      switch unit[0] & 0x1f {
      case 7: newSps = unit
      case 8: newPps = unit
      case 9: continue
      default: slices.append(unit)
      }
    }
    if newSps != sps || newPps != pps {
      try configure(sps: newSps, pps: newPps)
    }
    guard !slices.isEmpty, format != nil else { return }
    let sample = try sampleBuffer(slices)
    var status = decodeFrame(sample)
    if status == kVTInvalidSessionErr {
      // After the Mac slept, say: a new session takes over.
      try makeSession()
      status = decodeFrame(sample)
    }
    if status == noErr {
      badFrames = 0
    } else {
      badFrames += 1
      if badFrames >= Self.maxBadFrames { throw Failure.status("decoding", status) }
    }
  }

  private func decodeFrame(_ sample: CMSampleBuffer) -> OSStatus {
    guard let session else { return kVTInvalidSessionErr }
    var flags = VTDecodeInfoFlags()
    return VTDecompressionSessionDecodeFrame(
      session, sampleBuffer: sample, flags: [._1xRealTimePlayback], infoFlagsOut: &flags
    ) { [output] status, _, image, _, _ in
      if status == noErr, let image { output(image) }
    }
  }

  private func configure(sps: [UInt8], pps: [UInt8]) throws {
    self.sps = sps
    self.pps = pps
    format = nil
    close()
    guard (4...Self.maxParameterSet).contains(sps.count),
      (1...Self.maxParameterSet).contains(pps.count)
    else {
      // The other half may come next.
      if sps.isEmpty || pps.isEmpty { return }
      throw Failure.badConfig
    }
    var made: CMFormatDescription?
    let status = sps.withUnsafeBufferPointer { s in
      pps.withUnsafeBufferPointer { p in
        let sets = [s.baseAddress!, p.baseAddress!]
        let sizes = [sps.count, pps.count]
        return CMVideoFormatDescriptionCreateFromH264ParameterSets(
          allocator: kCFAllocatorDefault, parameterSetCount: 2, parameterSetPointers: sets,
          parameterSetSizes: sizes, nalUnitHeaderLength: 4, formatDescriptionOut: &made)
      }
    }
    guard status == noErr, let made else { throw Failure.badConfig }
    format = made
    try makeSession()
  }

  private func makeSession() throws {
    close()
    guard let format else { return }
    let pictures: [CFString: Any] = [
      kCVPixelBufferPixelFormatTypeKey: kCVPixelFormatType_32BGRA,
      kCVPixelBufferIOSurfacePropertiesKey: [:] as [CFString: Any],
      kCVPixelBufferMetalCompatibilityKey: true,
    ]
    var made: VTDecompressionSession?
    let status = VTDecompressionSessionCreate(
      allocator: kCFAllocatorDefault, formatDescription: format, decoderSpecification: nil,
      imageBufferAttributes: pictures as CFDictionary, outputCallback: nil,
      decompressionSessionOut: &made)
    guard status == noErr, let made else { throw Failure.status("starting the decoder", status) }
    VTSessionSetProperty(made, key: kVTDecompressionPropertyKey_RealTime, value: kCFBooleanTrue)
    session = made
  }

  /// The slices with four-byte lengths in place of start codes, as
  /// VideoToolbox takes them.
  private func sampleBuffer(_ slices: [[UInt8]]) throws -> CMSampleBuffer {
    let total = slices.reduce(0) { $0 + 4 + $1.count }
    var block: CMBlockBuffer?
    var status = CMBlockBufferCreateWithMemoryBlock(
      allocator: kCFAllocatorDefault, memoryBlock: nil, blockLength: total,
      blockAllocator: kCFAllocatorDefault, customBlockSource: nil, offsetToData: 0,
      dataLength: total, flags: kCMBlockBufferAssureMemoryNowFlag, blockBufferOut: &block)
    guard status == noErr, let block else { throw Failure.status("a frame's buffer", status) }
    var offset = 0
    for slice in slices {
      var length = UInt32(slice.count).bigEndian
      status = CMBlockBufferReplaceDataBytes(
        with: &length, blockBuffer: block, offsetIntoDestination: offset, dataLength: 4)
      guard status == noErr else { throw Failure.status("a frame's buffer", status) }
      status = slice.withUnsafeBytes {
        CMBlockBufferReplaceDataBytes(
          with: $0.baseAddress!, blockBuffer: block, offsetIntoDestination: offset + 4,
          dataLength: slice.count)
      }
      guard status == noErr else { throw Failure.status("a frame's buffer", status) }
      offset += 4 + slice.count
    }
    var sample: CMSampleBuffer?
    var size = total
    status = CMSampleBufferCreateReady(
      allocator: kCFAllocatorDefault, dataBuffer: block, formatDescription: format,
      sampleCount: 1, sampleTimingEntryCount: 0, sampleTimingArray: nil,
      sampleSizeEntryCount: 1, sampleSizeArray: &size, sampleBufferOut: &sample)
    guard status == noErr, let sample else { throw Failure.status("a frame", status) }
    return sample
  }
}

/// How the camera window turns the picture: GStreamer's video-direction
/// names, which Dart sends (camera_window.dart).
enum Direction: String {
  case identity
  case right = "90r"
  case half = "180"
  case left = "90l"
  case horizontal = "horiz"
  case vertical = "vert"
  case upperLeft = "ul-lr"
  case upperRight = "ur-ll"

  var sideways: Bool { [.right, .left, .upperLeft, .upperRight].contains(self) }
}

/// Turns BGRA pictures into buffers of its own, reused while the size stays.
final class Turner {
  private var pool: CVPixelBufferPool?
  private var poolSize = (0, 0)

  func turn(_ picture: CVPixelBuffer, _ direction: Direction) -> CVPixelBuffer? {
    if direction == .identity { return picture }
    let width = CVPixelBufferGetWidth(picture)
    let height = CVPixelBufferGetHeight(picture)
    let (outWidth, outHeight) = direction.sideways ? (height, width) : (width, height)
    guard let out = buffer(outWidth, outHeight) else { return nil }
    CVPixelBufferLockBaseAddress(picture, .readOnly)
    CVPixelBufferLockBaseAddress(out, [])
    defer {
      CVPixelBufferUnlockBaseAddress(out, [])
      CVPixelBufferUnlockBaseAddress(picture, .readOnly)
    }
    var from = vImage_Buffer(
      data: CVPixelBufferGetBaseAddress(picture), height: vImagePixelCount(height),
      width: vImagePixelCount(width), rowBytes: CVPixelBufferGetBytesPerRow(picture))
    var to = vImage_Buffer(
      data: CVPixelBufferGetBaseAddress(out), height: vImagePixelCount(outHeight),
      width: vImagePixelCount(outWidth), rowBytes: CVPixelBufferGetBytesPerRow(out))
    let black: [UInt8] = [0, 0, 0, 255]
    let flags = vImage_Flags(kvImageNoFlags)
    var error: vImage_Error
    switch direction {
    case .identity:
      error = kvImageNoError
    case .right, .upperLeft:
      error = vImageRotate90_ARGB8888(
        &from, &to, UInt8(kRotate90DegreesClockwise), black, flags)
    case .left, .upperRight:
      error = vImageRotate90_ARGB8888(
        &from, &to, UInt8(kRotate90DegreesCounterClockwise), black, flags)
    case .half:
      error = vImageRotate90_ARGB8888(
        &from, &to, UInt8(kRotate180DegreesClockwise), black, flags)
    case .horizontal:
      error = vImageHorizontalReflect_ARGB8888(&from, &to, flags)
    case .vertical:
      error = vImageVerticalReflect_ARGB8888(&from, &to, flags)
    }
    // A transpose is a quarter turn, then a flip left to right.
    if error == kvImageNoError && (direction == .upperLeft || direction == .upperRight) {
      error = vImageHorizontalReflect_ARGB8888(&to, &to, flags)
    }
    return error == kvImageNoError ? out : nil
  }

  private func buffer(_ width: Int, _ height: Int) -> CVPixelBuffer? {
    if pool == nil || poolSize != (width, height) {
      let attributes: [CFString: Any] = [
        kCVPixelBufferPixelFormatTypeKey: kCVPixelFormatType_32BGRA,
        kCVPixelBufferWidthKey: width,
        kCVPixelBufferHeightKey: height,
        kCVPixelBufferIOSurfacePropertiesKey: [:] as [CFString: Any],
        kCVPixelBufferMetalCompatibilityKey: true,
      ]
      pool = nil
      CVPixelBufferPoolCreate(nil, nil, attributes as CFDictionary, &pool)
      poolSize = (width, height)
    }
    guard let pool else { return nil }
    var out: CVPixelBuffer?
    CVPixelBufferPoolCreatePixelBuffer(nil, pool, &out)
    return out
  }
}
