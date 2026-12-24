package app.tawam.mobile

import android.app.Application
import android.os.Handler
import android.os.Looper

/**
 * Starts the core as soon as the process starts, whatever started it (the
 * launcher, boot, or the system restarting the service), and keeps the
 * foreground service running exactly while a desktop is paired.
 */
class TawamApp : Application() {
    override fun onCreate() {
        super.onCreate()
        PhoneFiles.moveLeftovers(this)
        if (!TawamCore.start(this)) return
        val main = Handler(Looper.getMainLooper())
        TawamCore.setListener(object : TawamCore.Listener {
            override fun onState(desktops: Array<String>) {
                val paired = Desktop.fromFields(desktops)
                main.post {
                    TawamService.onCoreState(this@TawamApp, paired)
                    DesktopShortcuts.update(this@TawamApp, paired)
                }
            }

            override fun onClipboard(text: String) {
                main.post { PhoneClipboard.set(this@TawamApp, text) }
            }

            // Not on the main thread: the image is written to a file first.
            override fun onClipboardImage(mime: String, bytes: ByteArray) =
                PhoneClipboard.setImage(this@TawamApp, mime, bytes)

            override fun onNotificationCommand(kind: Int, key: String, actionId: String, text: String) {
                main.post { TawamNotificationListener.onCommand(kind, key, actionId, text) }
            }

            override fun onTransfer(
                id: String,
                incoming: Boolean,
                state: String,
                name: String,
                files: Int,
                done: Long,
                total: Long,
                detail: String,
                desktopId: String,
                desktopName: String,
            ) = PhoneFiles.onTransfer(
                this@TawamApp,
                PhoneFiles.Transfer(id, incoming, state, name, files, done, total, detail, desktopName),
            )

            override fun onLink(url: String, desktopId: String, desktopName: String) {
                main.post { PhoneLinks.onLink(this@TawamApp, url, desktopName) }
            }

            override fun onFileSaved(id: String, path: String, name: String, desktopId: String, desktopName: String) =
                PhoneFiles.onFileSaved(this@TawamApp, id, path, name)

            override fun onMirror(command: Int, desktopName: String, maxSize: Int, desktopId: String) {
                main.post {
                    when (command) {
                        TawamCore.MIRROR_ASK -> ScreenMirror.onAsk(this@TawamApp, desktopName, maxSize)
                        TawamCore.MIRROR_STOP -> ScreenMirror.onStop(this@TawamApp)
                    }
                }
            }

            override fun onCamera(command: Int, desktopName: String, maxSize: Int, facing: Int, desktopId: String) {
                main.post {
                    when (command) {
                        TawamCore.CAMERA_ASK -> PhoneCamera.onAsk(this@TawamApp, desktopName, maxSize, facing)
                        TawamCore.CAMERA_SWITCH -> PhoneCamera.switchTo(this@TawamApp, facing)
                        TawamCore.CAMERA_STOP -> PhoneCamera.onStop(this@TawamApp)
                    }
                }
            }

            override fun onMirrorInput(
                kind: Int,
                code: Int,
                x: Float,
                y: Float,
                dx: Float,
                dy: Float,
                text: String,
            ) {
                main.post { ControlService.onInput(kind, code, x, y, dx, dy, text) }
            }

            override fun onMediaCommand(playerId: String, action: Int, positionMs: Long) {
                main.post { PhoneMedia.onCommand(playerId, action, positionMs) }
            }

            override fun onPhoneControl(kind: Int, value: Int) {
                main.post { PhoneControls.onCommand(this@TawamApp, kind, value) }
            }

            override fun onDesktopMedia(
                app: String?,
                title: String,
                artist: String,
                album: String,
                durationMs: Long,
                positionMs: Long,
                flags: Int,
                art: ByteArray?,
            ) {
                main.post {
                    DesktopMedia.show(this@TawamApp, app, title, artist, album, durationMs, positionMs, flags, art)
                }
            }
        })
    }
}
