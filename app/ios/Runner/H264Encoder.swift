import CoreMedia
import Foundation
import VideoToolbox

/// H.264 as the desktop takes it (docs/protocol.md, media streams): Annex B,
/// a start code before each NAL unit, as Android's encoder writes it.
enum AnnexB {
  static let startCode: [UInt8] = [0, 0, 0, 1]

  /// VideoToolbox's AVCC (each NAL unit after its big-endian length) as
  /// Annex B. Nil if a length runs past the end.
  static func fromAVCC(_ avcc: UnsafeRawBufferPointer, lengthSize: Int = 4) -> Data? {
    guard (1...4).contains(lengthSize) else { return nil }
    var out = Data(capacity: avcc.count + 16)
    var at = 0
    while at < avcc.count {
      guard at + lengthSize <= avcc.count else { return nil }
      var length = 0
      for i in 0..<lengthSize {
        length = length << 8 | Int(avcc[at + i])
      }
      at += lengthSize
      guard length > 0, at + length <= avcc.count else { return nil }
      out.append(contentsOf: startCode)
      out.append(contentsOf: UnsafeRawBufferPointer(rebasing: avcc[at..<at + length]))
      at += length
    }
    return out
  }

  /// The codec config packet: SPS, then PPS, each after a start code.
  static func config(_ parameterSets: [Data]) -> Data {
    var out = Data()
    for set in parameterSets {
      out.append(contentsOf: startCode)
      out.append(set)
    }
    return out
  }

  /// The NAL unit types in Annex B data, in order (7 SPS, 8 PPS, 5 IDR…).
  static func nalTypes(_ data: Data) -> [UInt8] {
    let bytes = [UInt8](data)
    var types: [UInt8] = []
    var i = 0
    while i + 3 < bytes.count {
      if bytes[i] == 0, bytes[i + 1] == 0, bytes[i + 2] == 1 {
        types.append(bytes[i + 3] & 0x1f)
        i += 3
      } else {
        i += 1
      }
    }
    return types
  }

  /// SPS and PPS of an encoder's output format, in order.
  static func parameterSets(_ format: CMFormatDescription) -> [Data]? {
    var count = 0
    guard
      CMVideoFormatDescriptionGetH264ParameterSetAtIndex(
        format, parameterSetIndex: 0, parameterSetPointerOut: nil,
        parameterSetSizeOut: nil, parameterSetCountOut: &count,
        nalUnitHeaderLengthOut: nil) == noErr
    else { return nil }
    var sets: [Data] = []
    for index in 0..<count {
      var pointer: UnsafePointer<UInt8>?
      var size = 0
      guard
        CMVideoFormatDescriptionGetH264ParameterSetAtIndex(
          format, parameterSetIndex: index, parameterSetPointerOut: &pointer,
          parameterSetSizeOut: &size, parameterSetCountOut: nil,
          nalUnitHeaderLengthOut: nil) == noErr,
        let pointer
      else { return nil }
      sets.append(Data(bytes: pointer, count: size))
    }
    return sets
  }

  /// The length size before each NAL unit in the encoder's output.
  static func lengthSize(_ format: CMFormatDescription) -> Int {
    var size: Int32 = 4
    _ = CMVideoFormatDescriptionGetH264ParameterSetAtIndex(
      format, parameterSetIndex: 0, parameterSetPointerOut: nil,
      parameterSetSizeOut: nil, parameterSetCountOut: nil, nalUnitHeaderLengthOut: &size)
    return Int(size)
  }
}

/// One encoded unit for the core: Annex B, its time, and whether it's a
/// keyframe or the codec config (with the picture's size).
struct EncodedUnit {
  let data: Data
  let ptsUs: Int64
  let keyframe: Bool
  let config: Bool
  let width: UInt32
  let height: UInt32
}

/// A hardware H.264 encoder for the camera and the screen, as Android's
/// VideoEncoder.kt: no frames out of order, a keyframe every 10 s or when
/// asked, the config before the first frame and whenever it changes. Frames
/// of another size are scaled to the encoder's. Each unit goes to `send`
/// on VideoToolbox's thread; its answer is the core's (0 go on, 1 keyframe,
/// 2 stop, plus 256 times the percentage of the full bitrate). At most a few
/// frames wait in the encoder: newer ones are dropped meanwhile.
final class H264Encoder {
  static let maxPending = 3

  let width: Int32
  let height: Int32
  private let fullBitRate: Int
  private let send: (EncodedUnit) -> Int32
  private let ended: () -> Void

  private let lock = NSLock()
  private var session: VTCompressionSession?
  private var pending = 0
  private var wantKey = false
  private var percent = 100
  private var lastConfig: [Data]?
  private var sentCount = 0

  /// Frames handed on so far.
  var sent: Int {
    lock.lock()
    defer { lock.unlock() }
    return sentCount
  }

  /// `ended` runs once if the core says the session is over.
  init(
    width: Int32, height: Int32, fps: Int32, bitsPerPixel: Double,
    send: @escaping (EncodedUnit) -> Int32, ended: @escaping () -> Void
  ) throws {
    self.width = width
    self.height = height
    fullBitRate = Int(Double(width) * Double(height) * Double(fps) * bitsPerPixel)
    self.send = send
    self.ended = ended
    session = try Self.makeSession(width: width, height: height)
    guard let session else { throw EncoderError.noSession(-1) }
    let set = { (key: CFString, value: CFTypeRef) in
      _ = VTSessionSetProperty(session, key: key, value: value)
    }
    set(kVTCompressionPropertyKey_RealTime, kCFBooleanTrue)
    set(kVTCompressionPropertyKey_ProfileLevel, kVTProfileLevel_H264_Baseline_AutoLevel)
    set(kVTCompressionPropertyKey_AllowFrameReordering, kCFBooleanFalse)
    set(kVTCompressionPropertyKey_ExpectedFrameRate, fps as CFNumber)
    set(kVTCompressionPropertyKey_MaxKeyFrameIntervalDuration, 10 as CFNumber)
    set(kVTCompressionPropertyKey_MaxKeyFrameInterval, (fps * 10) as CFNumber)
    set(kVTCompressionPropertyKey_MaxFrameDelayCount, 0 as CFNumber)
    applyBitRate(session)
    VTCompressionSessionPrepareToEncodeFrames(session)
  }

  enum EncoderError: Error {
    case noSession(OSStatus)
  }

  /// With the low-latency rate control meant for calls when there is one.
  private static func makeSession(width: Int32, height: Int32) throws -> VTCompressionSession {
    let lowLatency = [kVTVideoEncoderSpecification_EnableLowLatencyRateControl: true] as CFDictionary
    var status: OSStatus = noErr
    for spec in [lowLatency, nil] {
      var session: VTCompressionSession?
      status = VTCompressionSessionCreate(
        allocator: nil, width: width, height: height, codecType: kCMVideoCodecType_H264,
        encoderSpecification: spec, imageBufferAttributes: nil,
        compressedDataAllocator: nil, outputCallback: nil, refcon: nil,
        compressionSessionOut: &session)
      if status == noErr, let session { return session }
    }
    throw EncoderError.noSession(status)
  }

  private func applyBitRate(_ session: VTCompressionSession) {
    let bits = max(100_000, fullBitRate * percent / 100)
    _ = VTSessionSetProperty(
      session, key: kVTCompressionPropertyKey_AverageBitRate, value: bits as CFNumber)
    // At most half again as much in any second.
    let limits = [bits * 3 / 16, 1] as CFArray
    _ = VTSessionSetProperty(
      session, key: kVTCompressionPropertyKey_DataRateLimits, value: limits)
  }

  /// Encodes a frame, unless too many wait already. False if iOS took the
  /// encoder away: it's no use any more. Any thread.
  @discardableResult
  func encode(_ pixels: CVPixelBuffer, pts: CMTime) -> Bool {
    lock.lock()
    guard let session, pending < Self.maxPending else {
      lock.unlock()
      return true
    }
    pending += 1
    let key = wantKey
    wantKey = false
    lock.unlock()
    let options =
      key ? [kVTEncodeFrameOptionKey_ForceKeyFrame: kCFBooleanTrue] as CFDictionary : nil
    let status = VTCompressionSessionEncodeFrame(
      session, imageBuffer: pixels, presentationTimeStamp: pts, duration: .invalid,
      frameProperties: options, infoFlagsOut: nil
    ) { [weak self] status, _, sample in
      self?.encoded(status: status, sample: sample)
    }
    if status != noErr {
      lock.lock()
      pending -= 1
      if key { wantKey = true }
      lock.unlock()
    }
    return status != kVTInvalidSessionErr
  }

  /// Makes the next frame a keyframe. Any thread.
  func requestKeyframe() {
    lock.lock()
    wantKey = true
    lock.unlock()
  }

  /// Stops encoding; units still on their way are dropped. Any thread but
  /// VideoToolbox's.
  func invalidate() {
    if let old = takeSession() { VTCompressionSessionInvalidate(old) }
  }

  /// Invalidating waits for the output handler, so from there (or from a
  /// deinit that may run there) it's done elsewhere.
  private func invalidateLater() {
    guard let old = takeSession() else { return }
    DispatchQueue.global(qos: .utility).async { VTCompressionSessionInvalidate(old) }
  }

  private func takeSession() -> VTCompressionSession? {
    lock.lock()
    defer { lock.unlock() }
    let old = session
    session = nil
    return old
  }

  deinit {
    invalidateLater()
  }

  private func encoded(status: OSStatus, sample: CMSampleBuffer?) {
    lock.lock()
    pending -= 1
    let live = session != nil
    lock.unlock()
    guard live, status == noErr, let sample, let format = CMSampleBufferGetFormatDescription(sample),
      let block = CMSampleBufferGetDataBuffer(sample)
    else { return }
    let ptsUs = CMTimeConvertScale(
      CMSampleBufferGetPresentationTimeStamp(sample), timescale: 1_000_000,
      method: .default
    ).value
    if let sets = AnnexB.parameterSets(format), sets != lastConfig {
      lastConfig = sets
      let size = CMVideoFormatDescriptionGetDimensions(format)
      let config = EncodedUnit(
        data: AnnexB.config(sets), ptsUs: ptsUs, keyframe: false, config: true,
        width: UInt32(max(0, size.width)), height: UInt32(max(0, size.height)))
      guard answer(send(config)) else { return }
    }
    guard let data = Self.bytes(block, lengthSize: AnnexB.lengthSize(format)) else { return }
    let unit = EncodedUnit(
      data: data, ptsUs: ptsUs, keyframe: Self.isKeyframe(sample), config: false,
      width: UInt32(width), height: UInt32(height))
    lock.lock()
    sentCount += 1
    lock.unlock()
    _ = answer(send(unit))
  }

  /// Acts on the core's answer; false once it said stop.
  private func answer(_ code: Int32) -> Bool {
    let rate = Int(code >> 8)
    lock.lock()
    let session = self.session
    if code & 0xff == 1 { wantKey = true }
    let newRate = rate != 0 && rate != percent
    if newRate { percent = rate }
    lock.unlock()
    if newRate, let session { applyBitRate(session) }
    if code & 0xff == 2 {
      invalidateLater()
      ended()
      return false
    }
    return true
  }

  private static func isKeyframe(_ sample: CMSampleBuffer) -> Bool {
    guard
      let attachments = CMSampleBufferGetSampleAttachmentsArray(sample, createIfNecessary: false)
        as? [[CFString: Any]],
      let first = attachments.first
    else { return true }
    return !(first[kCMSampleAttachmentKey_NotSync] as? Bool ?? false)
  }

  /// The encoded bytes as Annex B.
  private static func bytes(_ block: CMBlockBuffer, lengthSize: Int) -> Data? {
    let length = CMBlockBufferGetDataLength(block)
    var avcc = Data(count: length)
    let copied = avcc.withUnsafeMutableBytes { raw -> OSStatus in
      guard let base = raw.baseAddress else { return -1 }
      return CMBlockBufferCopyDataBytes(block, atOffset: 0, dataLength: length, destination: base)
    }
    guard copied == noErr else { return nil }
    return avcc.withUnsafeBytes { AnnexB.fromAVCC($0, lengthSize: lengthSize) }
  }
}
