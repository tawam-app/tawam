import AudioToolbox
import Foundation

/// Plays the phone's AAC frames through an Audio Queue, which decodes them.
/// Like Linux's leaky queue (docs/mirroring.md, "Sound"), at most a few
/// frames wait: one that comes while they're all queued is dropped, so a
/// hiccup never stays on as delay.
final class SoundPlayer {
  /// About 107 ms at 48 kHz (1024 samples a frame).
  private static let queued = 5
  /// An ADTS frame is at most 8191 bytes, header included.
  private static let frameBytes = 8192

  let config: AdtsConfig
  private var queue: AudioQueueRef?
  private let lock = NSLock()
  private var free: [AudioQueueBufferRef] = []
  private var started = false
  private let callbacks = DispatchQueue(label: "tawam.sound")

  /// Fails with why, in words.
  init(config: AdtsConfig, muted: Bool) throws {
    self.config = config
    var format = AudioStreamBasicDescription(
      mSampleRate: Float64(config.sampleRate), mFormatID: kAudioFormatMPEG4AAC,
      mFormatFlags: UInt32(config.profile + 1), mBytesPerPacket: 0, mFramesPerPacket: 1024,
      mBytesPerFrame: 0, mChannelsPerFrame: UInt32(config.channels), mBitsPerChannel: 0,
      mReserved: 0)
    var made: AudioQueueRef?
    let status = AudioQueueNewOutputWithDispatchQueue(&made, &format, 0, callbacks) {
      [weak self] _, buffer in
      self?.done(buffer)
    }
    guard status == noErr, let made else {
      throw MediaError("the sound can’t play here (\(status))")
    }
    queue = made
    for _ in 0..<Self.queued {
      var buffer: AudioQueueBufferRef?
      if AudioQueueAllocateBufferWithPacketDescriptions(
        made, UInt32(Self.frameBytes), 1, &buffer) == noErr, let buffer
      {
        free.append(buffer)
      }
    }
    setMuted(muted)
  }

  deinit { close() }

  /// Stops at once, dropping what's queued.
  func close() {
    lock.lock()
    let queue = self.queue
    self.queue = nil
    free.removeAll()
    lock.unlock()
    if let queue {
      AudioQueueStop(queue, true)
      AudioQueueDispose(queue, true)
    }
  }

  func setMuted(_ muted: Bool) {
    lock.lock()
    defer { lock.unlock() }
    if let queue { AudioQueueSetParameter(queue, kAudioQueueParam_Volume, muted ? 0 : 1) }
  }

  /// Queues one raw AAC frame, or drops it if enough are waiting. False if
  /// the output failed.
  func play(_ frame: [UInt8]) -> Bool {
    guard !frame.isEmpty, frame.count <= Self.frameBytes else { return true }
    lock.lock()
    defer { lock.unlock() }
    guard let queue, let buffer = free.popLast() else { return true }
    frame.withUnsafeBytes {
      buffer.pointee.mAudioData.copyMemory(from: $0.baseAddress!, byteCount: frame.count)
    }
    buffer.pointee.mAudioDataByteSize = UInt32(frame.count)
    buffer.pointee.mPacketDescriptions?.pointee = AudioStreamPacketDescription(
      mStartOffset: 0, mVariableFramesInPacket: 0, mDataByteSize: UInt32(frame.count))
    buffer.pointee.mPacketDescriptionCount = 1
    if AudioQueueEnqueueBuffer(queue, buffer, 0, nil) != noErr {
      free.append(buffer)
      return false
    }
    if !started {
      started = true
      return AudioQueueStart(queue, nil) == noErr
    }
    return true
  }

  private func done(_ buffer: AudioQueueBufferRef) {
    lock.lock()
    if queue != nil { free.append(buffer) }
    lock.unlock()
  }
}

struct MediaError: Error, CustomStringConvertible {
  let description: String
  init(_ description: String) { self.description = description }
}
