#include "my_application.h"

#include <flutter_linux/flutter_linux.h>
#ifdef GDK_WINDOWING_X11
#include <gdk/gdkx.h>
#endif

#include "flutter/generated_plugin_registrant.h"
#include "mirror.h"

struct _MyApplication {
  GtkApplication parent_instance;
  char** dart_entrypoint_arguments;
  // Files dragged onto the window go to Dart on this channel (see
  // setup_file_drop).
  FlMethodChannel* drop_channel;
  // A drag is over the window ("enter" was sent).
  gboolean dragging;
  // The drag last dropped here. GTK can send it one more drag-motion after
  // the drop, with no drag-leave to follow; that mustn't count as a new
  // drag. Compared, never dereferenced, and only just after the drop (a
  // later drag may get the same address).
  GdkDragContext* dropped;
  gint64 dropped_at;
  WindowKind kind;
};

G_DEFINE_TYPE(MyApplication, my_application, GTK_TYPE_APPLICATION)

// Called when first Flutter frame received.
static void first_frame_cb(MyApplication* self, FlView* view) {
  gtk_widget_show(gtk_widget_get_toplevel(GTK_WIDGET(view)));
}

static void drop_invoke(MyApplication* self, const char* method,
                        FlValue* args) {
  fl_method_channel_invoke_method(self->drop_channel, method, args, nullptr,
                                  nullptr, nullptr);
}

static gboolean drag_motion_cb(GtkWidget* widget, GdkDragContext* context,
                               gint x, gint y, guint time,
                               MyApplication* self) {
  gboolean stray = context == self->dropped &&
                   g_get_monotonic_time() - self->dropped_at < G_USEC_PER_SEC;
  if (!self->dragging && !stray) {
    self->dragging = TRUE;
    drop_invoke(self, "enter", nullptr);
  }
  return TRUE;
}

// Also sent just before a drop.
static void drag_leave_cb(GtkWidget* widget, GdkDragContext* context,
                          guint time, MyApplication* self) {
  self->dragging = FALSE;
  drop_invoke(self, "leave", nullptr);
}

static void drag_data_received_cb(GtkWidget* widget, GdkDragContext* context,
                                  gint x, gint y, GtkSelectionData* data,
                                  guint info, guint time,
                                  MyApplication* self) {
  self->dropped = context;
  self->dropped_at = g_get_monotonic_time();
  if (self->dragging) {
    self->dragging = FALSE;
    drop_invoke(self, "leave", nullptr);
  }
  g_auto(GStrv) uris = gtk_selection_data_get_uris(data);
  g_autoptr(FlValue) paths = fl_value_new_list();
  for (gchar** uri = uris; uri != nullptr && *uri != nullptr; uri++) {
    g_autofree gchar* path = g_filename_from_uri(*uri, nullptr, nullptr);
    // Local files only, with names Dart can hold as strings.
    if (path != nullptr && g_utf8_validate(path, -1, nullptr)) {
      fl_value_append_take(paths, fl_value_new_string(path));
    }
  }
  if (fl_value_get_length(paths) > 0) {
    drop_invoke(self, "drop", paths);
  }
}

// Files dragged from a file manager onto the window: Dart gets "enter" and
// "leave" while a drag hovers, and "drop" with the local paths, on the
// tawam/drop channel.
static void setup_file_drop(MyApplication* self, FlView* view) {
  g_autoptr(FlStandardMethodCodec) codec = fl_standard_method_codec_new();
  self->drop_channel = fl_method_channel_new(
      fl_engine_get_binary_messenger(fl_view_get_engine(view)), "tawam/drop",
      FL_METHOD_CODEC(codec));
  GtkWidget* widget = GTK_WIDGET(view);
  gtk_drag_dest_set(widget, GTK_DEST_DEFAULT_ALL, nullptr, 0,
                    GDK_ACTION_COPY);
  gtk_drag_dest_add_uri_targets(widget);
  g_signal_connect(widget, "drag-motion", G_CALLBACK(drag_motion_cb), self);
  g_signal_connect(widget, "drag-leave", G_CALLBACK(drag_leave_cb), self);
  g_signal_connect(widget, "drag-data-received",
                   G_CALLBACK(drag_data_received_cb), self);
}

// Implements GApplication::activate.
static void my_application_activate(GApplication* application) {
  MyApplication* self = MY_APPLICATION(application);
  // Launched again (the icon, the tray's "Open Tawam"): the running instance
  // gets this activate, and shows its window instead of opening another.
  GList* windows = gtk_application_get_windows(GTK_APPLICATION(application));
  if (windows != nullptr) {
    gtk_window_present(GTK_WINDOW(windows->data));
    return;
  }
  GtkWindow* window =
      GTK_WINDOW(gtk_application_window_new(GTK_APPLICATION(application)));

  // Use a header bar when running in GNOME as this is the common style used
  // by applications and is the setup most users will be using (e.g. Ubuntu
  // desktop).
  // If running on X and not using GNOME then just use a traditional title bar
  // in case the window manager does more exotic layout, e.g. tiling.
  // If running on Wayland assume the header bar will work (may need changing
  // if future cases occur).
  const char* title = self->kind == WINDOW_REPLY    ? "Reply"
                      : self->kind == WINDOW_MIRROR ? "Phone screen"
                      : self->kind == WINDOW_CAMERA ? "Phone camera"
                      : self->kind == WINDOW_LINK   ? "Send a link"
                      : self->kind == WINDOW_CALL   ? "Call on phone"
                                                    : "Tawam";
  gboolean use_header_bar = TRUE;
#ifdef GDK_WINDOWING_X11
  GdkScreen* screen = gtk_window_get_screen(window);
  if (GDK_IS_X11_SCREEN(screen)) {
    const gchar* wm_name = gdk_x11_screen_get_window_manager_name(screen);
    if (g_strcmp0(wm_name, "GNOME Shell") != 0) {
      use_header_bar = FALSE;
    }
  }
#endif
  if (use_header_bar) {
    GtkHeaderBar* header_bar = GTK_HEADER_BAR(gtk_header_bar_new());
    gtk_widget_show(GTK_WIDGET(header_bar));
    gtk_header_bar_set_title(header_bar, title);
    gtk_header_bar_set_show_close_button(header_bar, TRUE);
    gtk_window_set_titlebar(window, GTK_WIDGET(header_bar));
  } else {
    gtk_window_set_title(window, title);
  }

  if (self->kind == WINDOW_REPLY || self->kind == WINDOW_LINK) {
    gtk_window_set_default_size(window, 460, 260);
  } else if (self->kind == WINDOW_CALL) {
    // Room for picking the phone when there's more than one.
    gtk_window_set_default_size(window, 460, 330);
  } else if (self->kind == WINDOW_MIRROR) {
    // A phone held upright; it follows the picture's shape once it comes.
    gtk_window_set_default_size(window, 400, 820);
  } else if (self->kind == WINDOW_CAMERA) {
    // A 16:9 preview with the bar under it.
    gtk_window_set_default_size(window, 640, 440);
  } else {
    gtk_window_set_default_size(window, 1280, 720);
  }

  g_autoptr(FlDartProject) project = fl_dart_project_new();
  fl_dart_project_set_dart_entrypoint_arguments(
      project, self->dart_entrypoint_arguments);

  // Window icon for runs outside an installed package; installed builds get it from
  // the hicolor theme via the app ID.
  g_autofree gchar* icon_path = g_build_filename(
      fl_dart_project_get_assets_path(project), "assets", "brand", "icon-256.png",
      nullptr);
  gtk_window_set_icon_from_file(window, icon_path, nullptr);

  FlView* view = fl_view_new(project);
  GdkRGBA background_color;
  // Background defaults to black, override it here if necessary, e.g. #00000000
  // for transparent.
  gdk_rgba_parse(&background_color, "#000000");
  fl_view_set_background_color(view, &background_color);
  gtk_widget_show(GTK_WIDGET(view));
  gtk_container_add(GTK_CONTAINER(window), GTK_WIDGET(view));

  // Show the window when Flutter renders.
  // Requires the view to be realized so we can start rendering.
  g_signal_connect_swapped(view, "first-frame", G_CALLBACK(first_frame_cb),
                           self);
  gtk_widget_realize(GTK_WIDGET(view));

  fl_register_plugins(FL_PLUGIN_REGISTRY(view));
  if (self->kind == WINDOW_MAIN) setup_file_drop(self, view);
  if (self->kind == WINDOW_MIRROR || self->kind == WINDOW_CAMERA) {
    mirror_setup(view);
  }

  gtk_widget_grab_focus(GTK_WIDGET(view));
}

// Implements GApplication::local_command_line.
static gboolean my_application_local_command_line(GApplication* application,
                                                  gchar*** arguments,
                                                  int* exit_status) {
  MyApplication* self = MY_APPLICATION(application);
  // Strip out the first argument as it is the binary name.
  self->dart_entrypoint_arguments = g_strdupv(*arguments + 1);

  g_autoptr(GError) error = nullptr;
  if (!g_application_register(application, nullptr, &error)) {
    g_warning("Failed to register: %s", error->message);
    *exit_status = 1;
    return TRUE;
  }

  g_application_activate(application);
  *exit_status = 0;

  return TRUE;
}

// Implements GApplication::startup.
static void my_application_startup(GApplication* application) {
  // MyApplication* self = MY_APPLICATION(object);

  // Perform any actions required at application startup.

  G_APPLICATION_CLASS(my_application_parent_class)->startup(application);
}

// Implements GApplication::shutdown.
static void my_application_shutdown(GApplication* application) {
  // MyApplication* self = MY_APPLICATION(object);

  // Perform any actions required at application shutdown.

  G_APPLICATION_CLASS(my_application_parent_class)->shutdown(application);
}

// Implements GObject::dispose.
static void my_application_dispose(GObject* object) {
  MyApplication* self = MY_APPLICATION(object);
  g_clear_pointer(&self->dart_entrypoint_arguments, g_strfreev);
  g_clear_object(&self->drop_channel);
  G_OBJECT_CLASS(my_application_parent_class)->dispose(object);
}

static void my_application_class_init(MyApplicationClass* klass) {
  G_APPLICATION_CLASS(klass)->activate = my_application_activate;
  G_APPLICATION_CLASS(klass)->local_command_line =
      my_application_local_command_line;
  G_APPLICATION_CLASS(klass)->startup = my_application_startup;
  G_APPLICATION_CLASS(klass)->shutdown = my_application_shutdown;
  G_OBJECT_CLASS(klass)->dispose = my_application_dispose;
}

static void my_application_init(MyApplication* self) {}

// The bus name a mirror or camera window holds for phone `device`, so a
// second click on "Show screen" or "Use its camera" brings that window up
// instead of opening another (and starting the phone's session again). NULL
// when there's no usable ID: the window then stands on its own.
static gchar* media_application_id(WindowKind kind, const char* device) {
  if (device == nullptr || *device == '\0') return nullptr;
  for (const char* c = device; *c != '\0'; c++) {
    if (!g_ascii_isalnum(*c)) return nullptr;
  }
  // Debug builds (`flutter run`) apart from an installed Tawam's windows.
#ifdef NDEBUG
  const char* build = "";
#else
  const char* build = ".Debug";
#endif
  g_autofree gchar* id = g_strdup_printf(
      "%s%s.%s.d%s", APPLICATION_ID, build,
      kind == WINDOW_MIRROR ? "Mirror" : "Camera", device);
  if (!g_application_id_is_valid(id)) return nullptr;
  return g_steal_pointer(&id);
}

MyApplication* my_application_new(WindowKind kind, const char* device) {
  // Set the program name to the application ID, which helps various systems
  // like GTK and desktop environments map this running application to its
  // corresponding .desktop file. This ensures better integration by allowing
  // the application to be recognized beyond its binary name.
  g_set_prgname(APPLICATION_ID);

  // Unique: a second launch hands over to the first (on the session bus, as
  // APPLICATION_ID) and exits. Mirror and camera windows are unique per phone
  // under a name of their own (media_application_id). The other windows
  // stand on their own, and so does a debug build's main window (tests,
  // `flutter run`) beside an installed Tawam.
  g_autofree gchar* media_id =
      kind == WINDOW_MIRROR || kind == WINDOW_CAMERA
          ? media_application_id(kind, device)
          : nullptr;
#ifdef NDEBUG
  const gboolean unique = kind == WINDOW_MAIN || media_id != nullptr;
#else
  const gboolean unique = media_id != nullptr;
#endif
  // G_APPLICATION_DEFAULT_FLAGS is GLib 2.74+; the release archive is built
  // against 2.72 (Ubuntu 22.04) so it runs on older distros too.
#if GLIB_CHECK_VERSION(2, 74, 0)
  const GApplicationFlags default_flags = G_APPLICATION_DEFAULT_FLAGS;
#else
  const GApplicationFlags default_flags = G_APPLICATION_FLAGS_NONE;
#endif
  MyApplication* app = MY_APPLICATION(g_object_new(
      my_application_get_type(), "application-id",
      media_id != nullptr ? media_id : APPLICATION_ID, "flags",
      unique ? default_flags : G_APPLICATION_NON_UNIQUE,
      nullptr));
  app->kind = kind;
  return app;
}
