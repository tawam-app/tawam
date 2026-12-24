#if DEBUG || BROADCAST_EXTENSION
  import Accelerate
  import AudioToolbox
  import CoreMedia
  import Foundation
  import ImageIO
  import VideoToolbox

  /// Sizes, turns and rates for the screen, without a screen.
  enum ScreenLogic {
    static let fps = 30
    /// About 5 Mb/s at 888×1920, 30 fps: text stays sharp.
    static let bitsPerPixel = 0.1
    /// A still screen sends nothing; a keyframe asked for then repeats the
    /// last picture after this long.
    static let repeatAfter = DispatchTimeInterval.milliseconds(100)

    /// As tawam_core::media::fit: the longer side at most `maxSize`, aspect
    /// kept, both sides multiples of 8, as hardware encoders want.
    static func fit(width: Int, height: Int, maxSize: Int) -> (Int, Int) {
      let longer = max(width, height)
      var (w, h) = (width, height)
      if maxSize > 0, longer > maxSize {
        let scale = Double(maxSize) / Double(longer)
        w = Int((Double(width) * scale).rounded())
        h = Int((Double(height) * scale).rounded())
      }
      return (max(8, w / 8 * 8), max(8, h / 8 * 8))
    }

    /// Clockwise quarter turns that make a picture at `orientation`
    /// upright, as EXIF means it. The desktop's window doesn't turn screen
    /// pictures, so the phone does.
    static func quarterTurns(_ orientation: CGImagePropertyOrientation) -> Int {
      switch orientation {
      case .right, .rightMirrored: return 1
      case .down, .downMirrored: return 2
      case .left, .leftMirrored: return 3
      default: return 0
      }
    }

    /// The size once turned.
    static func turned(width: Int, height: Int, turns: Int) -> (Int, Int) {
      turns % 2 == 1 ? (height, width) : (width, height)
    }

    /// The least time between frames for at most `maxFps` (and never more
    /// than `fps`), in µs.
    static func interval(maxFps: Int) -> Int64 {
      let fps = maxFps > 0 ? min(maxFps, Self.fps) : Self.fps
      return 1_000_000 / Int64(fps)
    }

    /// AAC-LC's AudioSpecificConfig for `rate` and `channels`, as the
    /// desktop reads it (tawam_core::media::SoundConfig). Nil for a rate AAC
    /// can't say.
    static func audioSpecificConfig(rate: Double, channels: Int) -> Data? {
      let rates: [Double] = [
        96_000, 88_200, 64_000, 48_000, 44_100, 32_000, 24_000, 22_050, 16_000, 12_000,
        11_025, 8_000, 7_350,
      ]
      guard let index = rates.firstIndex(of: rate), (1...2).contains(channels) else { return nil }
      let objectType = 2  // AAC-LC
      return Data([
        UInt8(objectType << 3 | index >> 1),
        UInt8((index & 1) << 7 | channels << 3),
      ])
    }

    /// What vImage calls `turns` clockwise quarter turns.
    static func vImageRotation(_ turns: Int) -> UInt8 {
      switch turns % 4 {
      case 1: return UInt8(kRotate90DegreesClockwise)
      case 2: return UInt8(kRotate180DegreesClockwise)
      case 3: return UInt8(kRotate270DegreesClockwise)
      default: return UInt8(kRotate0DegreesClockwise)
      }
    }
  }

  /// Why a screen session ended, as the link reports it.
  enum ScreenEnd: Int32 {
    case here = 0
    case desktop = 1
    case unreachable = 2
    case refused = 3
    case lost = 4
  }

  /// Sends one screen session to the desktop: pictures turned upright,
  /// scaled to the size asked for and encoded as H.264, and what apps play
  /// as AAC, over the helper link (app/broadcast). Frames are dropped, never
  /// queued, when the encoder or the link is behind. Video and sound may come
  /// on any one thread; the link's news comes on a queue of its own.
  final class ScreenSender {
    let maxSize: Int
    private let queue = DispatchQueue(label: "app.tawam.screen.sender")
    private let ended: (ScreenEnd) -> Void
    private let box: EventBox
    private var broadcast: OpaquePointer?

    private let lock = NSLock()
    private var encoder: H264Encoder?
    /// The upright size the encoder takes.
    private var encoderFor = (0, 0)
    /// The newest picture, upright: sent again when a still screen has to be.
    private var last: CVPixelBuffer?
    /// A newer one than `last`, not yet turned, that came too soon to send.
    private var early: (pixels: CVPixelBuffer, turns: Int)?
    /// `last` or `early` hasn't been sent, and a look at that is on its way.
    private var unsent = false
    private var looking = false
    /// Until then nothing is encoded: the link would drop the config, which
    /// the encoder says only once.
    private var connected = false
    private var lastSentUs = Int64.min
    private var intervalUs = ScreenLogic.interval(maxFps: 0)
    private var pendingPercent = 0
    private var over = false
    /// Signalled once the link is over.
    private let done = DispatchSemaphore(value: 0)
    private let turnLock = NSLock()
    private var turner = Turner()
    private var sound: AACEncoder?
    private var soundOn: Bool
    private var soundFailed = false

    /// Starts connecting with the record's key. Nil if the record can't be
    /// used. `ended` runs once, on the main queue.
    init?(record: ScreenRecord, startSize: (Int, Int), ended: @escaping (ScreenEnd) -> Void) {
      guard let cert = ScreenRecord.bytes(record.cert), let key = ScreenRecord.bytes(record.key),
        let desktop = ScreenRecord.bytes(record.desktopId),
        let session = ScreenRecord.bytes(record.sessionId)
      else { return nil }
      maxSize = record.maxSize
      soundOn = record.sound
      self.ended = ended
      box = EventBox()
      let (w, h) = ScreenLogic.fit(width: startSize.0, height: startSize.1, maxSize: maxSize)
      let context = Unmanaged.passRetained(box).toOpaque()
      // Before the link starts, so its first news isn't missed.
      box.sender = self
      let started = cert.withUnsafeBytes { cert in
        key.withUnsafeBytes { key in
          desktop.withUnsafeBytes { desktop in
            session.withUnsafeBytes { session in
              record.address.withCString { address in
                tawam_bc_start(
                  cert.bindMemory(to: UInt8.self).baseAddress, cert.count,
                  key.bindMemory(to: UInt8.self).baseAddress, key.count,
                  desktop.bindMemory(to: UInt8.self).baseAddress, desktop.count, address,
                  session.bindMemory(to: UInt8.self).baseAddress, session.count, UInt32(w),
                  UInt32(h), record.sound, context, screenSenderEvent)
              }
            }
          }
        }
      }
      guard let started else {
        Unmanaged<EventBox>.fromOpaque(context).release()
        return nil
      }
      broadcast = started
    }

    /// The last reference may go on the link's or the encoder's own thread,
    /// which freeing waits for: so it's done elsewhere.
    deinit {
      guard let broadcast else { return }
      let box = Unmanaged.passUnretained(self.box)
      DispatchQueue.global(qos: .utility).async {
        tawam_bc_free(broadcast)
        // The link held the box until now.
        box.release()
      }
    }

    // Video.

    /// A picture from the screen, at `orientation`. Dropped if it comes
    /// sooner than the desktop wants them, or while the last is encoding.
    func video(_ pixels: CVPixelBuffer, orientation: CGImagePropertyOrientation, pts: CMTime) {
      let ptsUs = Self.microseconds(pts)
      let turns = ScreenLogic.quarterTurns(orientation)
      lock.lock()
      guard !over else {
        lock.unlock()
        return
      }
      // A little slack: frames don't come exactly on time.
      if lastSentUs != .min, ptsUs - lastSentUs < intervalUs * 9 / 10 {
        // Kept: if the screen goes still now, this is how it stays.
        if turns == 0 {
          last = pixels
          early = nil
        } else {
          early = (pixels, turns)
        }
        unsent = true
        let look = !looking
        looking = true
        lock.unlock()
        if look { lookLater() }
        return
      }
      lastSentUs = ptsUs
      early = nil
      unsent = false
      lock.unlock()
      guard let upright = turn(pixels, turns) else { return }
      encode(upright, ptsUs: ptsUs)
    }

    /// Soon, sends the picture that came too soon, if none came since.
    private func lookLater() {
      queue.asyncAfter(deadline: .now() + ScreenLogic.repeatAfter) { [weak self] in
        guard let self else { return }
        self.lock.lock()
        self.looking = false
        let unsent = self.unsent
        self.lock.unlock()
        if unsent { self.resend() }
      }
    }

    /// Sends the newest picture again, as of now.
    private func resend() {
      let now = Self.microseconds(CMClockGetTime(CMClockGetHostTimeClock()))
      lock.lock()
      let last = self.last
      let early = self.early
      self.early = nil
      unsent = false
      if last != nil || early != nil { lastSentUs = now }
      lock.unlock()
      let newest = early.map { turn($0.pixels, $0.turns) } ?? last
      if let newest { encode(newest, ptsUs: now) }
    }

    private func turn(_ pixels: CVPixelBuffer, _ turns: Int) -> CVPixelBuffer? {
      turnLock.lock()
      defer { turnLock.unlock() }
      if turns == 0 {
        // Upright again: the turned pictures' memory goes back.
        turner.reset()
        return pixels
      }
      return turner.turn(pixels, turns: turns)
    }

    private func encode(_ upright: CVPixelBuffer, ptsUs: Int64) {
      let size = (CVPixelBufferGetWidth(upright), CVPixelBufferGetHeight(upright))
      lock.lock()
      guard !over else {
        lock.unlock()
        return
      }
      last = upright
      guard connected else {
        lock.unlock()
        return
      }
      var old: H264Encoder?
      if encoder == nil || encoderFor != size {
        // A new size (the phone turned): a new encoder, whose config packet
        // tells the desktop.
        old = encoder
        encoder = makeEncoder(for: size)
        encoderFor = size
      }
      let encoder = self.encoder
      lock.unlock()
      old?.invalidate()
      guard let encoder,
        !encoder.encode(upright, pts: CMTime(value: ptsUs, timescale: 1_000_000))
      else { return }
      // iOS took the encoder away: the next picture gets a new one.
      lock.lock()
      if self.encoder === encoder { self.encoder = nil }
      lock.unlock()
    }

    private func makeEncoder(for size: (Int, Int)) -> H264Encoder? {
      let (w, h) = ScreenLogic.fit(width: size.0, height: size.1, maxSize: maxSize)
      return try? H264Encoder(
        width: Int32(w), height: Int32(h), fps: Int32(ScreenLogic.fps),
        bitsPerPixel: ScreenLogic.bitsPerPixel,
        send: { [weak self] unit in self?.send(unit) ?? 2 },
        ended: {})
    }

    /// What the encoder made, to the link; the answer as the encoder takes
    /// it (0 go on, 1 keyframe, 2 stop, plus 256 times a new bitrate).
    private func send(_ unit: EncodedUnit) -> Int32 {
      guard let broadcast else { return 2 }
      let sent = unit.data.withUnsafeBytes { raw in
        tawam_bc_video(
          broadcast, raw.bindMemory(to: UInt8.self).baseAddress, raw.count, unit.ptsUs,
          unit.keyframe, unit.config, unit.width, unit.height)
      }
      lock.lock()
      let percent = pendingPercent
      pendingPercent = 0
      lock.unlock()
      let code: Int32
      switch sent {
      case 1, 3: code = 1  // behind, or not connected yet: a keyframe next
      case 2: code = 2
      default: code = 0
      }
      return code | Int32(percent) << 8
    }

    // Sound.

    /// What apps play, as ReplayKit gives it.
    func audio(_ sample: CMSampleBuffer) {
      guard let format = CMSampleBufferGetFormatDescription(sample),
        let asbd = CMAudioFormatDescriptionGetStreamBasicDescription(format)?.pointee
      else { return }
      var list = AudioBufferList()
      var block: CMBlockBuffer?
      let status = CMSampleBufferGetAudioBufferListWithRetainedBlockBuffer(
        sample, bufferListSizeNeededOut: nil, bufferListOut: &list,
        bufferListSize: MemoryLayout<AudioBufferList>.size, blockBufferAllocator: nil,
        blockBufferMemoryAllocator: nil, flags: 0, blockBufferOut: &block)
      // One interleaved buffer; more means planar, which isn't handled.
      guard status == noErr, list.mNumberBuffers == 1, let data = list.mBuffers.mData else {
        if status == noErr { failSound() }
        return
      }
      let frames = CMSampleBufferGetNumSamples(sample)
      audio(
        pcm: UnsafeRawBufferPointer(start: data, count: Int(list.mBuffers.mDataByteSize)),
        format: asbd, frames: frames, pts: CMSampleBufferGetPresentationTimeStamp(sample))
    }

    /// Interleaved linear PCM in `format`.
    func audio(
      pcm: UnsafeRawBufferPointer, format: AudioStreamBasicDescription, frames: Int, pts: CMTime
    ) {
      lock.lock()
      let wanted = soundOn && !soundFailed && !over
      lock.unlock()
      guard wanted, let broadcast else { return }
      if sound.map({ !AACEncoder.same($0.input, format) }) ?? true {
        guard let encoder = AACEncoder(input: format) else { return failSound() }
        sound = encoder
        let sent = encoder.config.withUnsafeBytes { raw in
          tawam_bc_sound(
            broadcast, raw.bindMemory(to: UInt8.self).baseAddress, raw.count,
            Self.microseconds(pts), true)
        }
        if sent == 3 {
          // Not connected yet: the config goes with the next try.
          sound = nil
          return
        }
      }
      guard let sound else { return }
      guard let packets = sound.append(pcm, frames: frames, ptsUs: Self.microseconds(pts)) else {
        return failSound()
      }
      for (data, ptsUs) in packets {
        let sent = data.withUnsafeBytes { raw in
          tawam_bc_sound(
            broadcast, raw.bindMemory(to: UInt8.self).baseAddress, raw.count, ptsUs, false)
        }
        if sent == 2 { return }
      }
    }

    private func failSound() {
      lock.lock()
      let first = !soundFailed
      soundFailed = true
      lock.unlock()
      if first, let broadcast { tawam_bc_sound_failed(broadcast) }
    }

    // The session.

    /// Ends it, telling the desktop `reason` (1 the user stopped it).
    func stop(reason: Int32 = 1) {
      if let broadcast { tawam_bc_stop(broadcast, reason) }
    }

    /// Ends it and waits, a moment at most, for the desktop to hear why: iOS
    /// ends the extension's process right after.
    func close(reason: Int32 = 1) {
      stop(reason: reason)
      if done.wait(timeout: .now() + 1) == .success { done.signal() }
    }

    /// Frames encoded so far.
    var sent: Int {
      lock.lock()
      defer { lock.unlock() }
      return encoder?.sent ?? 0
    }

    var size: (Int, Int) {
      lock.lock()
      defer { lock.unlock() }
      guard let encoder else { return (0, 0) }
      return (Int(encoder.width), Int(encoder.height))
    }

    fileprivate func event(_ event: Int32, _ value: Int32) {
      switch event {
      case TAWAM_BC_CONNECTED:
        lock.lock()
        connected = true
        lock.unlock()
        queue.async { [weak self] in self?.resend() }
      case TAWAM_BC_KEYFRAME:
        keyframe()
      case TAWAM_BC_MAX_FPS:
        lock.lock()
        intervalUs = ScreenLogic.interval(maxFps: Int(value))
        lock.unlock()
      case TAWAM_BC_BITRATE:
        lock.lock()
        pendingPercent = Int(min(100, max(1, value)))
        lock.unlock()
      case TAWAM_BC_ENDED:
        lock.lock()
        over = true
        let encoder = self.encoder
        self.encoder = nil
        last = nil
        early = nil
        lock.unlock()
        encoder?.invalidate()
        done.signal()
        let end = ScreenEnd(rawValue: value) ?? .lost
        DispatchQueue.main.async { self.ended(end) }
      default:
        break
      }
    }

    /// The desktop wants a keyframe: the next picture is one, and on a still
    /// screen, where none come, the last one is sent again.
    private func keyframe() {
      lock.lock()
      encoder?.requestKeyframe()
      let before = lastSentUs
      lock.unlock()
      queue.asyncAfter(deadline: .now() + ScreenLogic.repeatAfter) { [weak self] in
        guard let self else { return }
        self.lock.lock()
        let still = self.lastSentUs == before
        self.lock.unlock()
        if still { self.resend() }
      }
    }

    fileprivate static func microseconds(_ time: CMTime) -> Int64 {
      guard time.isValid else {
        return microseconds(CMClockGetTime(CMClockGetHostTimeClock()))
      }
      return CMTimeConvertScale(time, timescale: 1_000_000, method: .default).value
    }
  }

  /// The link's callback context: outlives the sender until the link is
  /// freed, and never keeps the sender alive.
  private final class EventBox {
    weak var sender: ScreenSender?
  }

  private func screenSenderEvent(_ context: UnsafeMutableRawPointer?, _ event: Int32, _ value: Int32)
  {
    guard let context else { return }
    let box = Unmanaged<EventBox>.fromOpaque(context).takeUnretainedValue()
    box.sender?.event(event, value)
  }

  /// Turns biplanar 4:2:0 pictures by quarter turns into buffers of its own,
  /// two at most (one encoding, the last kept for a repeat; 4.5 MB each for
  /// a whole screen): when both are in use the picture is dropped.
  struct Turner {
    private var pool: CVPixelBufferPool?
    private var poolFor: (Int, Int, OSType) = (0, 0, 0)

    mutating func turn(_ source: CVPixelBuffer, turns: Int) -> CVPixelBuffer? {
      let format = CVPixelBufferGetPixelFormatType(source)
      guard
        format == kCVPixelFormatType_420YpCbCr8BiPlanarFullRange
          || format == kCVPixelFormatType_420YpCbCr8BiPlanarVideoRange,
        CVPixelBufferGetPlaneCount(source) == 2
      else { return nil }
      let (w, h) = ScreenLogic.turned(
        width: CVPixelBufferGetWidth(source), height: CVPixelBufferGetHeight(source),
        turns: turns)
      if pool == nil || poolFor != (w, h, format) {
        pool = Self.makePool(width: w, height: h, format: format)
        poolFor = (w, h, format)
      }
      guard let pool else { return nil }
      var made: CVPixelBuffer?
      let limit = [kCVPixelBufferPoolAllocationThresholdKey: 2] as CFDictionary
      guard
        CVPixelBufferPoolCreatePixelBufferWithAuxAttributes(nil, pool, limit, &made)
          == kCVReturnSuccess, let target = made
      else { return nil }
      CVPixelBufferLockBaseAddress(source, .readOnly)
      CVPixelBufferLockBaseAddress(target, [])
      defer {
        CVPixelBufferUnlockBaseAddress(target, [])
        CVPixelBufferUnlockBaseAddress(source, .readOnly)
      }
      let rotation = ScreenLogic.vImageRotation(turns)
      for plane in 0..<2 {
        var from = Self.planeBuffer(source, plane)
        var to = Self.planeBuffer(target, plane)
        let error =
          plane == 0
          ? vImageRotate90_Planar8(&from, &to, rotation, 0, vImage_Flags(kvImageNoFlags))
          // Cb and Cr side by side: one 16-bit value each, kept together.
          : vImageRotate90_Planar16U(&from, &to, rotation, 0, vImage_Flags(kvImageNoFlags))
        guard error == kvImageNoError else { return nil }
      }
      if let attachments = CVBufferCopyAttachments(source, .shouldPropagate) {
        CVBufferSetAttachments(target, attachments, .shouldPropagate)
      }
      return target
    }

    mutating func reset() {
      pool = nil
      poolFor = (0, 0, 0)
    }

    private static func planeBuffer(_ buffer: CVPixelBuffer, _ plane: Int) -> vImage_Buffer {
      vImage_Buffer(
        data: CVPixelBufferGetBaseAddressOfPlane(buffer, plane),
        height: vImagePixelCount(CVPixelBufferGetHeightOfPlane(buffer, plane)),
        width: vImagePixelCount(CVPixelBufferGetWidthOfPlane(buffer, plane)),
        rowBytes: CVPixelBufferGetBytesPerRowOfPlane(buffer, plane))
    }

    private static func makePool(width: Int, height: Int, format: OSType) -> CVPixelBufferPool? {
      let attributes =
        [
          kCVPixelBufferPixelFormatTypeKey: format,
          kCVPixelBufferWidthKey: width,
          kCVPixelBufferHeightKey: height,
          kCVPixelBufferIOSurfacePropertiesKey: [:] as CFDictionary,
        ] as CFDictionary
      var pool: CVPixelBufferPool?
      CVPixelBufferPoolCreate(nil, nil, attributes, &pool)
      return pool
    }
  }

  /// What apps play as AAC-LC, at the rate it comes at, one or two
  /// channels, 64 kb/s a channel: one 1024-frame packet at a time.
  final class AACEncoder {
    let input: AudioStreamBasicDescription
    let config: Data
    private let converter: AudioConverterRef
    private let bytesPerFrame: Int
    private let maxPacket: Int
    /// PCM waiting for a whole packet, at most a second of it.
    private var waiting = Data()
    private var waitingPtsUs: Int64 = 0
    private var feeding = Data()
    private var ran = false

    init?(input: AudioStreamBasicDescription) {
      var input = input
      guard input.mFormatID == kAudioFormatLinearPCM,
        input.mFormatFlags & kAudioFormatFlagIsNonInterleaved == 0,
        input.mBytesPerFrame > 0, (1...2).contains(input.mChannelsPerFrame),
        let config = ScreenLogic.audioSpecificConfig(
          rate: input.mSampleRate, channels: Int(input.mChannelsPerFrame))
      else { return nil }
      var output = AudioStreamBasicDescription(
        mSampleRate: input.mSampleRate, mFormatID: kAudioFormatMPEG4AAC,
        mFormatFlags: AudioFormatFlags(MPEG4ObjectID.AAC_LC.rawValue), mBytesPerPacket: 0,
        mFramesPerPacket: 1024, mBytesPerFrame: 0, mChannelsPerFrame: input.mChannelsPerFrame,
        mBitsPerChannel: 0, mReserved: 0)
      var made: AudioConverterRef?
      guard AudioConverterNew(&input, &output, &made) == noErr, let converter = made else {
        return nil
      }
      var bitRate = UInt32(64_000) * input.mChannelsPerFrame
      AudioConverterSetProperty(
        converter, kAudioConverterEncodeBitRate, UInt32(MemoryLayout<UInt32>.size), &bitRate)
      var size = UInt32(0)
      var sizeOf = UInt32(MemoryLayout<UInt32>.size)
      AudioConverterGetProperty(
        converter, kAudioConverterPropertyMaximumOutputPacketSize, &sizeOf, &size)
      self.input = input
      self.config = config
      self.converter = converter
      bytesPerFrame = Int(input.mBytesPerFrame)
      maxPacket = Int(max(size, 2048))
    }

    deinit {
      AudioConverterDispose(converter)
    }

    static func same(_ a: AudioStreamBasicDescription, _ b: AudioStreamBasicDescription) -> Bool {
      a.mSampleRate == b.mSampleRate && a.mFormatID == b.mFormatID
        && a.mFormatFlags == b.mFormatFlags && a.mBytesPerFrame == b.mBytesPerFrame
        && a.mChannelsPerFrame == b.mChannelsPerFrame && a.mBitsPerChannel == b.mBitsPerChannel
    }

    /// Adds `frames` frames captured at `ptsUs`; the packets they complete,
    /// with their times. Nil if encoding failed.
    func append(_ pcm: UnsafeRawBufferPointer, frames: Int, ptsUs: Int64) -> [(Data, Int64)]? {
      let bytes = min(pcm.count, frames * bytesPerFrame)
      if waiting.isEmpty { waitingPtsUs = ptsUs }
      waiting.append(contentsOf: UnsafeRawBufferPointer(rebasing: pcm[0..<bytes]))
      let second = Int(input.mSampleRate) * bytesPerFrame
      if waiting.count > second {
        let drop = (waiting.count - second) / bytesPerFrame * bytesPerFrame
        waiting.removeFirst(drop)
        waitingPtsUs += Int64(drop / bytesPerFrame) * 1_000_000 / Int64(input.mSampleRate)
      }
      var packets: [(Data, Int64)] = []
      while waiting.count >= 1024 * bytesPerFrame {
        let ptsUs = waitingPtsUs
        guard let packet = encodeOne() else { return nil }
        if let packet { packets.append((packet, ptsUs)) }
      }
      return packets
    }

    /// Feeds 1024 frames; the packet that came out, if one did. Nil (the
    /// outer optional) on failure.
    private func encodeOne() -> Data?? {
      let chunk = 1024 * bytesPerFrame
      feeding = waiting.prefix(chunk)
      waiting.removeFirst(chunk)
      waitingPtsUs += 1024 * 1_000_000 / Int64(input.mSampleRate)
      ran = false
      var out = Data(count: maxPacket)
      var packets = UInt32(1)
      var description = AudioStreamPacketDescription()
      var made = 0
      let status = out.withUnsafeMutableBytes { raw -> OSStatus in
        var list = AudioBufferList(
          mNumberBuffers: 1,
          mBuffers: AudioBuffer(
            mNumberChannels: input.mChannelsPerFrame, mDataByteSize: UInt32(raw.count),
            mData: raw.baseAddress))
        let status = AudioConverterFillComplexBuffer(
          converter, aacInput, Unmanaged.passUnretained(self).toOpaque(), &packets, &list,
          &description)
        made = Int(list.mBuffers.mDataByteSize)
        return status
      }
      guard status == noErr || status == Self.noMoreData else { return .none }
      if made == 0 { packets = 0 }
      out.count = made
      return .some(packets > 0 && !out.isEmpty ? out : nil)
    }

    fileprivate static let noMoreData: OSStatus = 0x6d6f_7265  // 'more'

    /// The converter asks for input: the chunk once, then "no more for now".
    fileprivate func provide(
      _ count: UnsafeMutablePointer<UInt32>, _ data: UnsafeMutablePointer<AudioBufferList>
    ) -> OSStatus {
      guard !ran, !feeding.isEmpty else {
        count.pointee = 0
        return Self.noMoreData
      }
      ran = true
      count.pointee = UInt32(feeding.count / bytesPerFrame)
      feeding.withUnsafeMutableBytes { raw in
        data.pointee.mNumberBuffers = 1
        data.pointee.mBuffers.mNumberChannels = input.mChannelsPerFrame
        data.pointee.mBuffers.mDataByteSize = UInt32(raw.count)
        data.pointee.mBuffers.mData = raw.baseAddress
      }
      return noErr
    }
  }

  private func aacInput(
    _ converter: AudioConverterRef, _ count: UnsafeMutablePointer<UInt32>,
    _ data: UnsafeMutablePointer<AudioBufferList>,
    _ description: UnsafeMutablePointer<UnsafeMutablePointer<AudioStreamPacketDescription>?>?,
    _ context: UnsafeMutableRawPointer?
  ) -> OSStatus {
    guard let context else { return AACEncoder.noMoreData }
    return Unmanaged<AACEncoder>.fromOpaque(context).takeUnretainedValue().provide(count, data)
  }

#endif
