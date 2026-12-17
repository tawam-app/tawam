#include <string.h>

#include "my_application.h"

// A clicked number (`tawam tel:NUMBER`, as the tel: handler) goes to tawamd,
// which sends it to the only phone, or opens the call window to ask which
// (`--call-number`). No window of ours flashes up. False if tawamd can't be
// reached: then this process shows the window itself.
static gboolean call_through_daemon(const char* number) {
  g_autoptr(GError) error = nullptr;
  g_autoptr(GDBusConnection) bus =
      g_bus_get_sync(G_BUS_TYPE_SESSION, nullptr, &error);
  if (bus == nullptr) return FALSE;
  g_autoptr(GVariant) reply = g_dbus_connection_call_sync(
      bus, "app.tawam.Desktop.Daemon", "/app/tawam/Desktop/Daemon",
      "app.tawam.Desktop.Daemon", "Call", g_variant_new("(s)", number),
      nullptr, G_DBUS_CALL_FLAGS_NONE, 10000, nullptr, &error);
  if (reply == nullptr) {
    g_warning("tawamd didn't take the number: %s", error->message);
    // Not a number: tawamd said so in a notification.
    return g_dbus_error_is_remote_error(error) &&
           strstr(error->message, "not a phone number") != nullptr;
  }
  return TRUE;
}

int main(int argc, char** argv) {
  // `--reply ID` (tawamd, when Reply is pressed on a phone's notification):
  // a small window of its own with just the reply box. `--mirror ID`: a
  // phone's screen, in a window of its own. `--camera ID`: its camera, which
  // the window also hands to the Tawam camera device. `--send-link ID` (the
  // tray): a small window for typing a link to send to a phone. `--call ID`
  // (the tray) or `tel:NUMBER` (a number clicked anywhere, with Tawam as the
  // tel: handler, when tawamd can't take it; `--call-number NUMBER` when it
  // asks which phone): a small window for sending a number to call.
  WindowKind kind = WINDOW_MAIN;
  if (argc > 1 && g_strcmp0(argv[1], "--reply") == 0) kind = WINDOW_REPLY;
  if (argc > 1 && g_strcmp0(argv[1], "--mirror") == 0) kind = WINDOW_MIRROR;
  if (argc > 1 && g_strcmp0(argv[1], "--camera") == 0) kind = WINDOW_CAMERA;
  if (argc > 1 && g_strcmp0(argv[1], "--send-link") == 0) kind = WINDOW_LINK;
  if (argc > 1 && g_ascii_strncasecmp(argv[1], "tel:", 4) == 0) {
    if (call_through_daemon(argv[1])) return 0;
    kind = WINDOW_CALL;
  }
  if (argc > 1 && (g_strcmp0(argv[1], "--call") == 0 ||
                   g_strcmp0(argv[1], "--call-number") == 0)) {
    kind = WINDOW_CALL;
  }
  const char* device =
      (kind == WINDOW_MIRROR || kind == WINDOW_CAMERA) && argc > 2 ? argv[2]
                                                                    : nullptr;
  g_autoptr(MyApplication) app = my_application_new(kind, device);
  return g_application_run(G_APPLICATION(app), argc, argv);
}
