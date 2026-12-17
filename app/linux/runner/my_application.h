#ifndef FLUTTER_MY_APPLICATION_H_
#define FLUTTER_MY_APPLICATION_H_

#include <gtk/gtk.h>

G_DECLARE_FINAL_TYPE(MyApplication,
                     my_application,
                     MY,
                     APPLICATION,
                     GtkApplication)

// Which window this process shows.
typedef enum {
  WINDOW_MAIN,
  // `--reply ID`: small, for typing a reply.
  WINDOW_REPLY,
  // `--mirror ID`: a phone's screen.
  WINDOW_MIRROR,
  // `--camera ID`: a phone's camera, also handed to the Tawam camera device.
  WINDOW_CAMERA,
  // `--send-link ID`: small, for typing a link to send to a phone.
  WINDOW_LINK,
  // `--call ID`, `--call-number NUMBER` or `tel:NUMBER`: small, for sending
  // a number to call.
  WINDOW_CALL,
} WindowKind;

/**
 * my_application_new:
 *
 * @kind: the window. Reply and mirror windows stand apart from the main
 * window rather than handing over to it.
 * @device: the phone a mirror or camera window is for (its hex ID), or NULL.
 * There's one such window per phone and kind: launching another brings the
 * first up.
 *
 * Creates a new Flutter-based application.
 *
 * Returns: a new #MyApplication.
 */
MyApplication* my_application_new(WindowKind kind, const char* device);

#endif  // FLUTTER_MY_APPLICATION_H_
