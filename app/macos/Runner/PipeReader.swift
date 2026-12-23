import Foundation

/// Reads a pipe tawamd handed over on a thread of its own, until the pipe
/// ends, `received` returns an error or `stop`. The pipe is closed by
/// `stop`, which is how tawamd learns the window is gone.
final class PipeReader {
  private static let chunk = 256 << 10

  private let fd: Int32
  /// Written to by `stop`, to end the thread's wait.
  private var wake: [Int32] = [-1, -1]
  private let done = DispatchSemaphore(value: 0)
  private let lock = NSLock()
  private var stopping = false
  private var running = false

  /// Takes `fd`; `received` gets each read's bytes, `ended` why reading
  /// ended (nil: the pipe closed), both on the reader's thread. Neither is
  /// called after `stop`.
  init(
    fd: Int32, name: String, received: @escaping (UnsafeRawBufferPointer) -> String?,
    ended: @escaping (String?) -> Void
  ) throws {
    self.fd = fd
    guard pipe(&wake) == 0 else {
      close(fd)
      throw MediaError("no pipe for stopping (\(errno))")
    }
    running = true
    let thread = Thread { [self] in
      let why = read(received)
      lock.lock()
      let told = !stopping
      lock.unlock()
      if told { ended(why) }
      done.signal()
    }
    thread.name = name
    thread.qualityOfService = .userInteractive
    thread.start()
  }

  deinit { stop() }

  /// Ends the thread, waits for it, and closes the pipe. Safe to call twice.
  func stop() {
    lock.lock()
    let wasRunning = running
    stopping = true
    running = false
    lock.unlock()
    guard wasRunning else { return }
    var byte: UInt8 = 1
    _ = write(wake[1], &byte, 1)
    done.wait()
    close(fd)
    close(wake[0])
    close(wake[1])
  }

  private func read(_ received: (UnsafeRawBufferPointer) -> String?) -> String? {
    var buffer = [UInt8](repeating: 0, count: Self.chunk)
    var fds = [
      pollfd(fd: fd, events: Int16(POLLIN), revents: 0),
      pollfd(fd: wake[0], events: Int16(POLLIN), revents: 0),
    ]
    while true {
      fds[0].revents = 0
      fds[1].revents = 0
      if poll(&fds, 2, -1) < 0 {
        if errno == EINTR { continue }
        return "waiting for the stream failed (\(errno))"
      }
      if fds[1].revents != 0 { return nil }
      if fds[0].revents == 0 { continue }
      let count = buffer.withUnsafeMutableBytes { Darwin.read(fd, $0.baseAddress, $0.count) }
      if count == 0 { return nil }
      if count < 0 {
        if errno == EINTR || errno == EAGAIN { continue }
        return "reading the stream failed (\(errno))"
      }
      let why = buffer.withUnsafeBytes { received(UnsafeRawBufferPointer(rebasing: $0[..<count])) }
      if let why { return why }
    }
  }
}
