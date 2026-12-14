#include "mirror.h"

#include <unistd.h>

#include <cstring>

#ifdef TAWAM_GSTREAMER
#include <gst/app/gstappsink.h>
#include <gst/audio/gstaudiobasesink.h>
#include <gst/gst.h>
#include <gst/video/video.h>
#endif

#ifdef TAWAM_GSTREAMER

// A texture Flutter copies frames from. The decoder's thread writes the
// newest frame into `back`; Flutter's raster thread swaps it to `front` and
// reads that.
G_DECLARE_FINAL_TYPE(MirrorTexture, mirror_texture, MIRROR, TEXTURE,
                     FlPixelBufferTexture)

struct _MirrorTexture {
  FlPixelBufferTexture parent_instance;
  GMutex lock;
  GByteArray* back;
  GByteArray* front;
  uint32_t back_width, back_height;
  uint32_t front_width, front_height;
  gboolean fresh;
};

G_DEFINE_TYPE(MirrorTexture, mirror_texture, fl_pixel_buffer_texture_get_type())

static gboolean mirror_texture_copy_pixels(FlPixelBufferTexture* texture,
                                           const uint8_t** out_buffer,
                                           uint32_t* width, uint32_t* height,
                                           GError** error) {
  MirrorTexture* self = MIRROR_TEXTURE(texture);
  g_mutex_lock(&self->lock);
  if (self->fresh) {
    GByteArray* swap = self->front;
    self->front = self->back;
    self->back = swap;
    self->front_width = self->back_width;
    self->front_height = self->back_height;
    self->fresh = FALSE;
  }
  g_mutex_unlock(&self->lock);
  if (self->front->len == 0) {
    g_set_error_literal(error, G_IO_ERROR, G_IO_ERROR_PENDING, "no frame yet");
    return FALSE;
  }
  *out_buffer = self->front->data;
  *width = self->front_width;
  *height = self->front_height;
  return TRUE;
}

static void mirror_texture_dispose(GObject* object) {
  MirrorTexture* self = MIRROR_TEXTURE(object);
  g_clear_pointer(&self->back, g_byte_array_unref);
  g_clear_pointer(&self->front, g_byte_array_unref);
  g_mutex_clear(&self->lock);
  G_OBJECT_CLASS(mirror_texture_parent_class)->dispose(object);
}

static void mirror_texture_class_init(MirrorTextureClass* klass) {
  FL_PIXEL_BUFFER_TEXTURE_CLASS(klass)->copy_pixels =
      mirror_texture_copy_pixels;
  G_OBJECT_CLASS(klass)->dispose = mirror_texture_dispose;
}

static void mirror_texture_init(MirrorTexture* self) {
  g_mutex_init(&self->lock);
  self->back = g_byte_array_new();
  self->front = g_byte_array_new();
}

#endif  // TAWAM_GSTREAMER

// One per window.
struct Mirror {
  FlView* view;
  FlMethodChannel* channel;
  FlTextureRegistrar* registrar;
#ifdef TAWAM_GSTREAMER
  GstElement* pipeline;
  MirrorTexture* texture;
  guint bus_watch;
  // The phone's sound, beside the picture. A failure here leaves the picture
  // alone.
  GstElement* sound;
  guint sound_watch;
  gboolean muted;
  // The size last told to Dart (main thread).
  uint32_t width, height;
  // Bumped per session, so a late callback from an old one is ignored.
  guint generation;
#endif
  int fd;
  int sound_fd;
};

#ifdef TAWAM_GSTREAMER

static void mirror_tell(Mirror* m, const char* method, FlValue* args) {
  fl_method_channel_invoke_method(m->channel, method, args, nullptr, nullptr,
                                  nullptr);
}

// Tells Dart the frame's size, on the main thread.
struct SizeNote {
  Mirror* mirror;
  guint generation;
  uint32_t width, height;
};

static gboolean mirror_size_idle(gpointer data) {
  SizeNote* note = static_cast<SizeNote*>(data);
  Mirror* m = note->mirror;
  if (note->generation == m->generation && m->pipeline != nullptr &&
      (note->width != m->width || note->height != m->height)) {
    m->width = note->width;
    m->height = note->height;
    g_autoptr(FlValue) size = fl_value_new_list();
    fl_value_append_take(size, fl_value_new_int(note->width));
    fl_value_append_take(size, fl_value_new_int(note->height));
    mirror_tell(m, "size", size);
  }
  g_free(note);
  return G_SOURCE_REMOVE;
}

// A decoded frame (the decoder's thread): copy it for Flutter.
static GstFlowReturn mirror_new_sample(GstAppSink* sink, gpointer data) {
  Mirror* m = static_cast<Mirror*>(data);
  g_autoptr(GstSample) sample = gst_app_sink_pull_sample(sink);
  if (sample == nullptr) return GST_FLOW_OK;
  GstVideoInfo info;
  if (!gst_video_info_from_caps(&info, gst_sample_get_caps(sample))) {
    return GST_FLOW_OK;
  }
  GstVideoFrame frame;
  if (!gst_video_frame_map(&frame, &info, gst_sample_get_buffer(sample),
                           GST_MAP_READ)) {
    return GST_FLOW_OK;
  }
  uint32_t width = GST_VIDEO_INFO_WIDTH(&info);
  uint32_t height = GST_VIDEO_INFO_HEIGHT(&info);
  guint row = width * 4;
  gint stride = GST_VIDEO_FRAME_PLANE_STRIDE(&frame, 0);
  const guint8* pixels =
      static_cast<const guint8*>(GST_VIDEO_FRAME_PLANE_DATA(&frame, 0));
  MirrorTexture* texture = m->texture;
  g_mutex_lock(&texture->lock);
  g_byte_array_set_size(texture->back, row * height);
  for (uint32_t y = 0; y < height; y++) {
    memcpy(texture->back->data + y * row, pixels + y * stride, row);
  }
  gboolean resized =
      width != texture->back_width || height != texture->back_height;
  texture->back_width = width;
  texture->back_height = height;
  texture->fresh = TRUE;
  g_mutex_unlock(&texture->lock);
  gst_video_frame_unmap(&frame);
  fl_texture_registrar_mark_texture_frame_available(m->registrar,
                                                    FL_TEXTURE(texture));
  if (resized) {
    SizeNote* note = g_new(SizeNote, 1);
    *note = {m, m->generation, width, height};
    g_idle_add(mirror_size_idle, note);
  }
  return GST_FLOW_OK;
}

static void mirror_sound_stop(Mirror* m) {
  if (m->sound != nullptr) {
    g_source_remove(m->sound_watch);
    gst_element_set_state(m->sound, GST_STATE_NULL);
    gst_clear_object(&m->sound);
  }
  // Closed by hand, as fdsrc leaves it open: then tawamd sees it's gone.
  if (m->sound_fd >= 0) {
    close(m->sound_fd);
    m->sound_fd = -1;
  }
}

static void mirror_stop(Mirror* m) {
  mirror_sound_stop(m);
  if (m->pipeline != nullptr) {
    m->generation++;
    g_source_remove(m->bus_watch);
    gst_element_set_state(m->pipeline, GST_STATE_NULL);
    gst_clear_object(&m->pipeline);
    fl_texture_registrar_unregister_texture(m->registrar,
                                            FL_TEXTURE(m->texture));
    g_clear_object(&m->texture);
    m->width = m->height = 0;
  }
  if (m->fd >= 0) {
    close(m->fd);
    m->fd = -1;
  }
}

// The pipeline's messages, on the main thread.
static gboolean mirror_bus(GstBus* bus, GstMessage* message, gpointer data) {
  Mirror* m = static_cast<Mirror*>(data);
  switch (GST_MESSAGE_TYPE(message)) {
    case GST_MESSAGE_EOS:
      mirror_tell(m, "ended", nullptr);
      break;
    case GST_MESSAGE_ERROR: {
      g_autoptr(GError) error = nullptr;
      g_autofree gchar* debug = nullptr;
      gst_message_parse_error(message, &error, &debug);
      g_warning("mirror: %s (%s)", error->message, debug ? debug : "");
      g_autoptr(FlValue) text = fl_value_new_string(error->message);
      mirror_tell(m, "error", text);
      break;
    }
    default:
      break;
  }
  return G_SOURCE_CONTINUE;
}

// The sound pipeline's messages, on the main thread. Its end needs no word:
// the picture's says the same.
static gboolean mirror_sound_bus(GstBus* bus, GstMessage* message,
                                 gpointer data) {
  Mirror* m = static_cast<Mirror*>(data);
  if (GST_MESSAGE_TYPE(message) != GST_MESSAGE_ERROR) return G_SOURCE_CONTINUE;
  g_autoptr(GError) error = nullptr;
  g_autofree gchar* debug = nullptr;
  gst_message_parse_error(message, &error, &debug);
  g_warning("mirror sound: %s (%s)", error->message, debug ? debug : "");
  g_autoptr(FlValue) text = fl_value_new_string(error->message);
  mirror_tell(m, "soundError", text);
  // Removes this watch too. tawamd stops writing when the pipe closes.
  mirror_sound_stop(m);
  return G_SOURCE_REMOVE;
}

// An element the sound pipeline chose: the audio device's buffer kept short, to
// stay with the picture.
static void mirror_sound_element_added(GstBin* bin, GstBin* sub_bin,
                                       GstElement* element, gpointer data) {
  if (GST_IS_AUDIO_BASE_SINK(element)) {
    g_object_set(element, "buffer-time", static_cast<gint64>(50000),
                 "latency-time", static_cast<gint64>(10000), nullptr);
  }
}

// Starts playing the AAC (with ADTS headers) from `fd`, now ours. With no
// clock, it plays as it comes; what waits after a hiccup stays waiting, so the
// queue is short and leaky: at most that much delay, not a growing one. An error for Dart, or null.
static FlMethodResponse* mirror_sound_start(Mirror* m, int fd) {
  mirror_sound_stop(m);
  g_autofree gchar* description = g_strdup_printf(
      "fdsrc fd=%d ! aacparse ! decodebin ! audioconvert ! audioresample ! "
      "volume name=volume ! queue leaky=downstream max-size-buffers=0 "
      "max-size-bytes=0 max-size-time=60000000 ! autoaudiosink sync=false",
      fd);
  g_autoptr(GError) error = nullptr;
  GstElement* pipeline = gst_parse_launch(description, &error);
  if (pipeline == nullptr) {
    close(fd);
    return FL_METHOD_RESPONSE(fl_method_error_response_new(
        "gstreamer", error ? error->message : "no pipeline", nullptr));
  }
  g_signal_connect(pipeline, "deep-element-added",
                   G_CALLBACK(mirror_sound_element_added), nullptr);
  g_autoptr(GstElement) volume = gst_bin_get_by_name(GST_BIN(pipeline), "volume");
  g_object_set(volume, "mute", m->muted, nullptr);
  m->sound = pipeline;
  m->sound_fd = fd;
  g_autoptr(GstBus) bus = gst_element_get_bus(pipeline);
  m->sound_watch = gst_bus_add_watch(bus, mirror_sound_bus, m);
  if (gst_element_set_state(pipeline, GST_STATE_PLAYING) ==
      GST_STATE_CHANGE_FAILURE) {
    g_autoptr(GstMessage) message =
        gst_bus_pop_filtered(bus, GST_MESSAGE_ERROR);
    g_autoptr(GError) why = nullptr;
    if (message != nullptr) gst_message_parse_error(message, &why, nullptr);
    g_autofree gchar* text =
        g_strdup(why != nullptr ? why->message : "the sound didn't start");
    mirror_sound_stop(m);
    return FL_METHOD_RESPONSE(
        fl_method_error_response_new("gstreamer", text, nullptr));
  }
  return FL_METHOD_RESPONSE(fl_method_success_response_new(nullptr));
}

// An element decodebin chose: the decoder is set up for the least delay. By
// default avdec_h264 decodes several frames at once, each thread holding one
// back, which delays the picture by that many frames.
static void mirror_element_added(GstBin* bin, GstBin* sub_bin,
                                 GstElement* element, gpointer data) {
  GstElementFactory* factory = gst_element_get_factory(element);
  if (factory == nullptr) return;
  const gchar* name = GST_OBJECT_NAME(factory);
  if (g_strcmp0(name, "avdec_h264") == 0) {
    gst_util_set_object_arg(G_OBJECT(element), "thread-type", "slice");
  }
  // Hardware decoders: show each frame at once too (Android sends none out of
  // order). VA-API's and NVIDIA's names for it.
  GObjectClass* klass = G_OBJECT_GET_CLASS(element);
  if (g_strcmp0(name, "vaapih264dec") == 0 &&
      g_object_class_find_property(klass, "low-latency") != nullptr) {
    g_object_set(element, "low-latency", TRUE, nullptr);
  }
  if (g_str_has_prefix(name, "nvh264") &&
      g_object_class_find_property(klass, "max-display-delay") != nullptr) {
    g_object_set(element, "max-display-delay", 0, nullptr);
  }
  if (gst_element_factory_list_is_type(factory,
                                       GST_ELEMENT_FACTORY_TYPE_DECODER)) {
    g_message("mirror: decoding with %s", name);
  }
}

// Starts decoding from `fd` (now ours); the texture's ID, or an error. With
// a `device` (the camera window), the picture is also turned by "direction"
// and written to that V4L2 loopback device at `width` × `height`, letterboxed.
static FlMethodResponse* mirror_start(Mirror* m, int fd, const gchar* device,
                                      int64_t width, int64_t height) {
  mirror_stop(m);
  m->fd = fd;
  // decodebin picks a hardware decoder (VA-API, NVDEC) when there is one. No clock:
  // each frame shows as soon as it's decoded. Decoding and converting go on
  // threads of their own, to keep up with 120 frames a second.
  g_autofree gchar* description = nullptr;
  if (device == nullptr) {
    description = g_strdup_printf(
        "fdsrc fd=%d ! h264parse ! decodebin name=decode ! "
        "queue max-size-buffers=2 max-size-bytes=0 max-size-time=0 ! "
        "videoconvert n-threads=4 ! video/x-raw,format=RGBA ! appsink name=sink sync=false max-buffers=2 "
        "drop=true",
        fd);
  } else {
    // Android's encoder doesn't say its frame rate, and v4l2loopback wants
    // one: the camera sends 30 a second. The device's size stays fixed (apps
    // reading it can't follow a change), so turning the phone letterboxes.
    description = g_strdup_printf(
        "fdsrc fd=%d ! video/x-h264,stream-format=byte-stream,framerate=30/1 ! "
        "h264parse ! decodebin name=decode ! videoflip name=flip ! tee name=t "
        "t. ! queue leaky=downstream max-size-buffers=2 ! videoconvert ! "
        "video/x-raw,format=RGBA ! appsink name=sink sync=false max-buffers=2 "
        "drop=true "
        "t. ! queue leaky=downstream max-size-buffers=2 ! videoscale "
        "add-borders=true ! videoconvert ! "
        "video/x-raw,format=YUY2,width=%d,height=%d,pixel-aspect-ratio=1/1 ! "
        "v4l2sink name=device sync=false",
        fd, static_cast<int>(width), static_cast<int>(height));
  }
  g_autoptr(GError) error = nullptr;
  GstElement* pipeline = gst_parse_launch(description, &error);
  if (pipeline == nullptr) {
    close(fd);
    m->fd = -1;
    return FL_METHOD_RESPONSE(fl_method_error_response_new(
        "gstreamer", error ? error->message : "no pipeline", nullptr));
  }
  m->pipeline = pipeline;
  if (device != nullptr) {
    // Set here, not in the description, which would need it quoted.
    g_autoptr(GstElement) out = gst_bin_get_by_name(GST_BIN(pipeline), "device");
    g_object_set(out, "device", device, nullptr);
  }
  m->texture = MIRROR_TEXTURE(g_object_new(mirror_texture_get_type(), nullptr));
  fl_texture_registrar_register_texture(m->registrar, FL_TEXTURE(m->texture));
  g_autoptr(GstElement) decode =
      gst_bin_get_by_name(GST_BIN(pipeline), "decode");
  g_signal_connect(decode, "deep-element-added",
                   G_CALLBACK(mirror_element_added), nullptr);
  g_autoptr(GstElement) sink = gst_bin_get_by_name(GST_BIN(pipeline), "sink");
  GstAppSinkCallbacks callbacks = {};
  callbacks.new_sample = mirror_new_sample;
  gst_app_sink_set_callbacks(GST_APP_SINK(sink), &callbacks, m, nullptr);
  g_autoptr(GstBus) bus = gst_element_get_bus(pipeline);
  m->bus_watch = gst_bus_add_watch(bus, mirror_bus, m);
  if (gst_element_set_state(pipeline, GST_STATE_PLAYING) ==
      GST_STATE_CHANGE_FAILURE) {
    // Why, from the element that failed (the camera device, say).
    g_autoptr(GstMessage) message =
        gst_bus_pop_filtered(bus, GST_MESSAGE_ERROR);
    g_autoptr(GError) why = nullptr;
    if (message != nullptr) gst_message_parse_error(message, &why, nullptr);
    g_autofree gchar* text = g_strdup(why != nullptr ? why->message
                                                     : "the decoder didn't start");
    mirror_stop(m);
    return FL_METHOD_RESPONSE(
        fl_method_error_response_new("gstreamer", text, nullptr));
  }
  g_autoptr(FlValue) id =
      fl_value_new_int(fl_texture_get_id(FL_TEXTURE(m->texture)));
  return FL_METHOD_RESPONSE(fl_method_success_response_new(id));
}

#endif  // TAWAM_GSTREAMER

// Shapes the window to a `width` × `height` picture with `extra` pixels under
// it (the phone's buttons): the picture keeps the longer side it has now, so
// a phone turned on its side turns the window too, within the screen's room.
static void mirror_fit(Mirror* m, int64_t width, int64_t height,
                       int64_t extra) {
  GtkWidget* view = GTK_WIDGET(m->view);
  GtkWindow* window = GTK_WINDOW(gtk_widget_get_toplevel(view));
  if (width <= 0 || height <= 0 || extra < 0 || !GTK_IS_WINDOW(window)) return;
  GdkWindow* gdk = gtk_widget_get_window(GTK_WIDGET(window));
  if (gdk != nullptr &&
      (gdk_window_get_state(gdk) &
       (GDK_WINDOW_STATE_MAXIMIZED | GDK_WINDOW_STATE_FULLSCREEN |
        GDK_WINDOW_STATE_TILED)) != 0) {
    return;  // The user placed it: leave it.
  }
  // The window's size less the view's is its title bar and the like.
  int window_width, window_height;
  gtk_window_get_size(window, &window_width, &window_height);
  GtkAllocation shown;
  gtk_widget_get_allocation(view, &shown);
  int chrome_width = MAX(window_width - shown.width, 0);
  int chrome_height = MAX(window_height - shown.height, 0);
  double longer = MAX(shown.width, shown.height - extra);
  double scale = longer / MAX(width, height);
  // At most most of the screen the window is on.
  GdkRectangle room = {0, 0, 1280, 800};
  GdkDisplay* display = gtk_widget_get_display(view);
  GdkMonitor* monitor =
      gdk != nullptr ? gdk_display_get_monitor_at_window(display, gdk)
                     : gdk_display_get_primary_monitor(display);
  if (monitor != nullptr) gdk_monitor_get_workarea(monitor, &room);
  double most_width = room.width * 0.9 - chrome_width;
  double most_height = room.height * 0.9 - chrome_height - extra;
  scale = MIN(scale, MIN(most_width / width, most_height / height));
  if (scale <= 0) return;
  gtk_window_resize(window, static_cast<int>(width * scale) + chrome_width,
                    static_cast<int>(height * scale + extra) + chrome_height);
}

static void mirror_call(FlMethodChannel* channel, FlMethodCall* call,
                        gpointer data) {
  Mirror* m = static_cast<Mirror*>(data);
#ifndef TAWAM_GSTREAMER
  (void)m;
#endif
  const gchar* method = fl_method_call_get_name(call);
  FlValue* args = fl_method_call_get_args(call);
  g_autoptr(FlMethodResponse) response = nullptr;
  if (g_strcmp0(method, "start") == 0 && args != nullptr &&
      fl_value_get_type(args) == FL_VALUE_TYPE_INT) {
    int fd = static_cast<int>(fl_value_get_int(args));
#ifdef TAWAM_GSTREAMER
    response = mirror_start(m, fd, nullptr, 0, 0);
#else
    close(fd);
    response = FL_METHOD_RESPONSE(fl_method_error_response_new(
        "unavailable", "built without GStreamer", nullptr));
#endif
  } else if (g_strcmp0(method, "start") == 0 && args != nullptr &&
             fl_value_get_type(args) == FL_VALUE_TYPE_MAP) {
    // The camera window: {fd, device, width, height}.
    FlValue* fd_value = fl_value_lookup_string(args, "fd");
    FlValue* device = fl_value_lookup_string(args, "device");
    FlValue* width = fl_value_lookup_string(args, "width");
    FlValue* height = fl_value_lookup_string(args, "height");
    int fd = fd_value != nullptr && fl_value_get_type(fd_value) == FL_VALUE_TYPE_INT
                 ? static_cast<int>(fl_value_get_int(fd_value))
                 : -1;
#ifdef TAWAM_GSTREAMER
    if (fd < 0 || device == nullptr ||
        fl_value_get_type(device) != FL_VALUE_TYPE_STRING || width == nullptr ||
        fl_value_get_type(width) != FL_VALUE_TYPE_INT || height == nullptr ||
        fl_value_get_type(height) != FL_VALUE_TYPE_INT) {
      if (fd >= 0) close(fd);
      response = FL_METHOD_RESPONSE(
          fl_method_error_response_new("arguments", "bad arguments", nullptr));
    } else {
      response = mirror_start(m, fd, fl_value_get_string(device),
                              fl_value_get_int(width), fl_value_get_int(height));
    }
#else
    close(fd);
    response = FL_METHOD_RESPONSE(fl_method_error_response_new(
        "unavailable", "built without GStreamer", nullptr));
#endif
  } else if (g_strcmp0(method, "startSound") == 0 && args != nullptr &&
             fl_value_get_type(args) == FL_VALUE_TYPE_INT) {
    int fd = static_cast<int>(fl_value_get_int(args));
#ifdef TAWAM_GSTREAMER
    response = mirror_sound_start(m, fd);
#else
    close(fd);
    response = FL_METHOD_RESPONSE(fl_method_error_response_new(
        "unavailable", "built without GStreamer", nullptr));
#endif
  } else if (g_strcmp0(method, "soundMuted") == 0 && args != nullptr &&
             fl_value_get_type(args) == FL_VALUE_TYPE_BOOL) {
#ifdef TAWAM_GSTREAMER
    m->muted = fl_value_get_bool(args);
    if (m->sound != nullptr) {
      g_autoptr(GstElement) volume =
          gst_bin_get_by_name(GST_BIN(m->sound), "volume");
      g_object_set(volume, "mute", m->muted, nullptr);
    }
#endif
    response = FL_METHOD_RESPONSE(fl_method_success_response_new(nullptr));
  } else if (g_strcmp0(method, "direction") == 0 && args != nullptr &&
             fl_value_get_type(args) == FL_VALUE_TYPE_STRING) {
    // The camera window: turn or flip the picture (videoflip's
    // video-direction: "identity", "90r", "180", "90l", "horiz", "vert",
    // "ul-lr", "ur-ll").
#ifdef TAWAM_GSTREAMER
    if (m->pipeline != nullptr) {
      g_autoptr(GstElement) flip =
          gst_bin_get_by_name(GST_BIN(m->pipeline), "flip");
      if (flip != nullptr) {
        gst_util_set_object_arg(G_OBJECT(flip), "video-direction",
                                fl_value_get_string(args));
      }
    }
#endif
    response = FL_METHOD_RESPONSE(fl_method_success_response_new(nullptr));
  } else if (g_strcmp0(method, "fit") == 0 && args != nullptr &&
             fl_value_get_type(args) == FL_VALUE_TYPE_LIST &&
             fl_value_get_length(args) == 3) {
    int64_t fit[3];
    for (size_t i = 0; i < 3; i++) {
      FlValue* n = fl_value_get_list_value(args, i);
      fit[i] = fl_value_get_type(n) == FL_VALUE_TYPE_INT ? fl_value_get_int(n) : -1;
    }
    mirror_fit(m, fit[0], fit[1], fit[2]);
    response = FL_METHOD_RESPONSE(fl_method_success_response_new(nullptr));
  } else if (g_strcmp0(method, "screenshot") == 0) {
    // The newest frame: [width, height, RGBA bytes], or null before the first.
    g_autoptr(FlValue) shot = nullptr;
#ifdef TAWAM_GSTREAMER
    if (m->texture != nullptr) {
      MirrorTexture* texture = m->texture;
      g_mutex_lock(&texture->lock);
      if (texture->back->len > 0) {
        shot = fl_value_new_list();
        fl_value_append_take(shot, fl_value_new_int(texture->back_width));
        fl_value_append_take(shot, fl_value_new_int(texture->back_height));
        fl_value_append_take(
            shot, fl_value_new_uint8_list(texture->back->data, texture->back->len));
      }
      g_mutex_unlock(&texture->lock);
    }
#endif
    response = FL_METHOD_RESPONSE(fl_method_success_response_new(shot));
  } else if (g_strcmp0(method, "stop") == 0) {
#ifdef TAWAM_GSTREAMER
    mirror_stop(m);
#endif
    response = FL_METHOD_RESPONSE(fl_method_success_response_new(nullptr));
  } else {
    response = FL_METHOD_RESPONSE(fl_method_not_implemented_response_new());
  }
  fl_method_call_respond(call, response, nullptr);
}

void mirror_setup(FlView* view) {
#ifdef TAWAM_GSTREAMER
  gst_init(nullptr, nullptr);
#endif
  // Lives as long as the window, which is the whole process.
  Mirror* m = g_new0(Mirror, 1);
  m->fd = -1;
  m->sound_fd = -1;
  m->view = view;
  FlEngine* engine = fl_view_get_engine(view);
  m->registrar = fl_engine_get_texture_registrar(engine);
  g_autoptr(FlStandardMethodCodec) codec = fl_standard_method_codec_new();
  m->channel =
      fl_method_channel_new(fl_engine_get_binary_messenger(engine),
                            "tawam/mirror", FL_METHOD_CODEC(codec));
  fl_method_channel_set_method_call_handler(m->channel, mirror_call, m,
                                            nullptr);
}
