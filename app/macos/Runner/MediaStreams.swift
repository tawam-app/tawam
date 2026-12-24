import Foundation

/// Splits the H.264 byte stream (Annex B) tawamd writes into the pipe into
/// frames, each a list of NAL units without their start codes. tawamd puts
/// two access unit delimiters after each frame (desktop/src/daemon/mirror.rs),
/// so a frame is complete as soon as the first one comes, not when the next
/// frame starts. The bytes come from another device: every size is bounded.
struct AnnexBSplitter {
  enum Failure: Error, Equatable {
    /// No frame ended within this many bytes, or a frame had too many parts.
    case tooBig
  }

  /// More than a keyframe at 1920 × 1920 ever needs.
  static let maxBuffered = 16 << 20
  static let maxUnits = 256

  private var buffer: [UInt8] = []
  /// Where to go on looking for a start code.
  private var scanned = 0
  /// Where the NAL unit being read starts, once a start code was seen.
  private var unitStart: Int?
  private var units: [[UInt8]] = []
  private var hasSlice = false

  /// Takes the next `bytes`; returns the frames they completed.
  mutating func push(_ bytes: UnsafeRawBufferPointer) throws -> [[[UInt8]]] {
    buffer.append(contentsOf: bytes)
    var frames: [[[UInt8]]] = []
    var i = scanned
    while i + 2 < buffer.count {
      if buffer[i + 2] > 1 {
        i += 3
      } else if buffer[i] == 0 && buffer[i + 1] == 0 && buffer[i + 2] == 1 {
        if let start = unitStart {
          var end = i
          // A four-byte start code's first zero.
          while end > start && buffer[end - 1] == 0 { end -= 1 }
          try unit(Array(buffer[start..<end]), into: &frames)
        }
        unitStart = i + 3
        i += 3
      } else {
        i += 1
      }
    }
    // What's left is a unit not ended yet, and maybe part of a start code.
    let keep = unitStart ?? max(buffer.count - 2, 0)
    if keep > 0 {
      buffer.removeFirst(keep)
      i -= keep
      if unitStart != nil { unitStart = 0 }
    }
    scanned = max(i, unitStart ?? 0)
    if buffer.count > Self.maxBuffered { throw Failure.tooBig }
    return frames
  }

  private mutating func unit(_ nal: [UInt8], into frames: inout [[[UInt8]]]) throws {
    guard let header = nal.first else { return }
    switch header & 0x1f {
    case 9:  // Access unit delimiter: the frame before it is whole.
      finish(into: &frames)
    case 6, 7, 8:  // SEI, SPS, PPS: they start a frame, never end one.
      if hasSlice { finish(into: &frames) }
      try add(nal)
    case 1, 5:
      // A slice whose first_mb_in_slice is 0 (its first bit set) starts a
      // new picture.
      if hasSlice && nal.count > 1 && nal[1] & 0x80 != 0 { finish(into: &frames) }
      try add(nal)
      hasSlice = true
    default:
      try add(nal)
    }
  }

  private mutating func add(_ nal: [UInt8]) throws {
    if units.count >= Self.maxUnits { throw Failure.tooBig }
    units.append(nal)
  }

  private mutating func finish(into frames: inout [[[UInt8]]]) {
    if !units.isEmpty { frames.append(units) }
    units = []
    hasSlice = false
  }
}

/// An AAC frame's settings, from its ADTS header.
struct AdtsConfig: Equatable {
  /// The MPEG-4 audio object type less one (1: AAC-LC).
  var profile: Int
  var sampleRate: Int
  var channels: Int
}

/// Splits AAC with ADTS headers (what tawamd writes for the phone's sound)
/// into raw frames. A header that doesn't make sense is skipped a byte at a
/// time until one does.
struct AdtsSplitter {
  static let rates = [
    96000, 88200, 64000, 48000, 44100, 32000, 24000, 22050, 16000, 12000, 11025, 8000, 7350,
  ]
  /// Far more than a frame (8191 bytes at most): a stream that never finds
  /// one is dropped.
  static let maxBuffered = 64 << 10

  private var buffer: [UInt8] = []

  /// Takes the next `bytes`; returns the frames they completed.
  mutating func push(_ bytes: UnsafeRawBufferPointer) -> [(AdtsConfig, [UInt8])] {
    buffer.append(contentsOf: bytes)
    var frames: [(AdtsConfig, [UInt8])] = []
    var i = 0
    while buffer.count - i >= 7 {
      guard buffer[i] == 0xff, buffer[i + 1] & 0xf6 == 0xf0 else {
        i += 1
        continue
      }
      let protectionAbsent = buffer[i + 1] & 1 == 1
      let profile = Int(buffer[i + 2] >> 6)
      let rateIndex = Int(buffer[i + 2] >> 2) & 0xf
      let channels = Int(buffer[i + 2] & 1) << 2 | Int(buffer[i + 3] >> 6)
      let length =
        Int(buffer[i + 3] & 3) << 11 | Int(buffer[i + 4]) << 3 | Int(buffer[i + 5] >> 5)
      let blocks = Int(buffer[i + 6] & 3) + 1
      let header = protectionAbsent ? 7 : 9
      guard rateIndex < Self.rates.count, (1...8).contains(channels), blocks == 1,
        length > header
      else {
        i += 1
        continue
      }
      if buffer.count - i < length { break }
      let config = AdtsConfig(
        profile: profile, sampleRate: Self.rates[rateIndex], channels: channels)
      frames.append((config, Array(buffer[(i + header)..<(i + length)])))
      i += length
    }
    buffer.removeFirst(i)
    if buffer.count > Self.maxBuffered { buffer.removeAll() }
    return frames
  }
}
