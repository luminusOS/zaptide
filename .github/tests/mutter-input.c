#include <gio/gunixsocketaddress.h>
#include <gdk-pixbuf/gdk-pixbuf.h>
#include <meta/meta-plugin.h>
#include <meta/meta-backend.h>
#include <meta/meta-context.h>
#include <meta/window.h>
#include <meta/display.h>
#include <xkbcommon/xkbcommon.h>

typedef struct {
    MetaPlugin parent;
    ClutterStage *stage;
    ClutterVirtualInputDevice *pointer, *keyboard, *touchscreen;
    gboolean button_pressed, touching;
    GSocketService *service;
} InputPlugin;

typedef MetaPluginClass InputPluginClass;
META_PLUGIN_DECLARE(InputPlugin, input_plugin)

static gboolean capture(InputPlugin *plugin, MtkRectangle rect,
                        GOutputStream *output, GError **error)
{
    g_autoptr(GdkPixbuf) image = gdk_pixbuf_new(GDK_COLORSPACE_RGB, FALSE, 8,
                                                rect.width, rect.height);
    if (!clutter_stage_paint_to_buffer(plugin->stage, &rect, 1,
            gdk_pixbuf_get_pixels(image), gdk_pixbuf_get_rowstride(image),
            COGL_PIXEL_FORMAT_RGB_888, NULL, CLUTTER_PAINT_FLAG_NO_CURSORS, error))
        return FALSE;
    return gdk_pixbuf_save_to_stream(image, output, "png", NULL, error, NULL);
}

static gboolean command(InputPlugin *plugin, char **args, int count,
                        GOutputStream *output, GError **error)
{
    if (count != 4)
        return FALSE;
    const char *action = args[0], *title = args[1];
    int x = atoi(args[2]), y = atoi(args[3]);
    MetaDisplay *display = meta_plugin_get_display(META_PLUGIN(plugin));
    g_autoptr(GList) windows = meta_display_list_all_windows(display);
    MetaWindow *target = NULL;
    if (g_str_equal(action, "popup")) {
        MtkRectangle largest = {0};
        for (GList *item = windows; item; item = item->next) {
            MetaWindow *window = item->data;
            if (meta_window_get_pid(window) != x ||
                meta_window_get_window_type(window) != META_WINDOW_DROPDOWN_MENU)
                continue;
            MtkRectangle bounds;
            meta_window_get_frame_rect(window, &bounds);
            if (bounds.width * bounds.height > largest.width * largest.height)
                largest = bounds;
        }
        if (!largest.width)
            return FALSE;
        g_autofree char *geometry = g_strdup_printf("%d %d %d %d", largest.x, largest.y,
            largest.x + largest.width, largest.y + largest.height);
        return g_output_stream_write_all(output, geometry, strlen(geometry), NULL, NULL, error);
    }
    MtkRectangle rect = {0, 0, clutter_actor_get_width(CLUTTER_ACTOR(plugin->stage)),
                               clutter_actor_get_height(CLUTTER_ACTOR(plugin->stage))};
    for (GList *item = windows; item; item = item->next) {
        MetaWindow *window = item->data;
        if (g_str_equal(action, "reset"))
            return FALSE;
        if (g_str_equal(action, "mapped") ? meta_window_get_pid(window) == x :
            *title && g_strcmp0(meta_window_get_title(window), title) == 0) {
            target = window;
            meta_window_get_frame_rect(target, &rect);
            break;
        }
    }
    if (*title && !target)
        return FALSE;
    if (g_str_equal(action, "mapped"))
        return target && rect.x == 0 && rect.y == 0 && rect.width == 1100 && rect.height == 760;
    if (g_str_equal(action, "capture"))
        return capture(plugin, rect, output, error);
    if (g_str_equal(action, "position") || g_str_equal(action, "resize")) {
        if (!target)
            return FALSE;
        if (g_str_equal(action, "position"))
            meta_window_move_frame(target, TRUE, x, y);
        else
            meta_window_move_resize_frame(target, TRUE, rect.x, rect.y, x, y);
        return TRUE;
    }
    if (g_str_equal(action, "focus") && target) {
        meta_window_focus(target, meta_display_get_current_time_roundtrip(display));
        return TRUE;
    }
    gint64 now = g_get_monotonic_time();
    if (g_str_equal(action, "reset")) {
        if (plugin->button_pressed) {
            clutter_virtual_input_device_notify_button(plugin->pointer, now, 1, CLUTTER_BUTTON_STATE_RELEASED);
            plugin->button_pressed = FALSE;
        }
        if (plugin->touching) {
            clutter_virtual_input_device_notify_touch_up(plugin->touchscreen, now, 0);
            plugin->touching = FALSE;
        }
        clutter_virtual_input_device_notify_absolute_motion(plugin->pointer, now, 0, 0);
        return TRUE;
    }
    if (g_str_has_prefix(action, "touch-")) {
        gboolean down = g_str_equal(action, "touch-down"), up = g_str_equal(action, "touch-up");
        if (down == plugin->touching)
            return FALSE;
        if (down)
            clutter_virtual_input_device_notify_touch_down(plugin->touchscreen, now, 0, rect.x + x, rect.y + y);
        else if (up)
            clutter_virtual_input_device_notify_touch_up(plugin->touchscreen, now, 0);
        else
            clutter_virtual_input_device_notify_touch_motion(plugin->touchscreen, now, 0, rect.x + x, rect.y + y);
        plugin->touching = !up;
        return TRUE;
    }
    if (!g_str_equal(args[2], "-"))
        clutter_virtual_input_device_notify_absolute_motion(plugin->pointer, now, rect.x + x, rect.y + y);
    if (g_str_equal(action, "move"))
        return TRUE;
    if (g_str_equal(action, "wheel-up") || g_str_equal(action, "wheel-down")) {
        clutter_virtual_input_device_notify_discrete_scroll(plugin->pointer, now,
            g_str_equal(action, "wheel-up") ? CLUTTER_SCROLL_UP : CLUTTER_SCROLL_DOWN,
            CLUTTER_SCROLL_SOURCE_WHEEL);
        return TRUE;
    }
    if (g_str_equal(action, "right-click")) {
        clutter_virtual_input_device_notify_button(plugin->pointer, now, 3, CLUTTER_BUTTON_STATE_PRESSED);
        clutter_virtual_input_device_notify_button(plugin->pointer, now, 3, CLUTTER_BUTTON_STATE_RELEASED);
        return TRUE;
    }
    if (g_str_equal(action, "click") || g_str_equal(action, "press") || g_str_equal(action, "release")) {
        if (!g_str_equal(action, "release"))
            clutter_virtual_input_device_notify_button(plugin->pointer, now, 1, CLUTTER_BUTTON_STATE_PRESSED);
        if (!g_str_equal(action, "press"))
            clutter_virtual_input_device_notify_button(plugin->pointer, now, 1, CLUTTER_BUTTON_STATE_RELEASED);
        plugin->button_pressed = g_str_equal(action, "press");
        return TRUE;
    }
    gboolean shift = g_str_has_prefix(action, "Shift+");
    xkb_keysym_t key = xkb_keysym_from_name(shift ? action + 6 : action, XKB_KEYSYM_NO_FLAGS);
    if (!key)
        return FALSE;
    if (target && !meta_window_has_focus(target))
        meta_window_focus(target, meta_display_get_current_time_roundtrip(display));
    if (shift)
        clutter_virtual_input_device_notify_keyval(plugin->keyboard, now, XKB_KEY_Shift_L, CLUTTER_KEY_STATE_PRESSED);
    clutter_virtual_input_device_notify_keyval(plugin->keyboard, now, key, CLUTTER_KEY_STATE_PRESSED);
    clutter_virtual_input_device_notify_keyval(plugin->keyboard, now, key, CLUTTER_KEY_STATE_RELEASED);
    if (shift)
        clutter_virtual_input_device_notify_keyval(plugin->keyboard, now, XKB_KEY_Shift_L, CLUTTER_KEY_STATE_RELEASED);
    return TRUE;
}

static gboolean incoming(GSocketService *service, GSocketConnection *connection,
                         GObject *source, InputPlugin *plugin)
{
    GIOStream *stream = G_IO_STREAM(connection);
    GOutputStream *output = g_io_stream_get_output_stream(stream);
    g_autoptr(GDataInputStream) input = g_data_input_stream_new(g_io_stream_get_input_stream(stream));
    g_autoptr(GError) error = NULL;
    g_socket_set_timeout(g_socket_connection_get_socket(connection), 3);
    g_autofree char *line = g_data_input_stream_read_line(input, NULL, NULL, &error);
    g_auto(GStrv) args = NULL;
    int count;
    if (line && g_shell_parse_argv(line, &count, &args, &error) &&
        command(plugin, args, count, output, &error)) {
        if (!g_str_equal(args[0], "capture") && !g_str_equal(args[0], "popup"))
            g_output_stream_write_all(output, "ok", 2, NULL, NULL, NULL);
    } else if (error) {
        g_warning("%s", error->message);
    }
    g_io_stream_close(stream, NULL, NULL);
    return TRUE;
}

static void start(MetaPlugin *base)
{
    InputPlugin *plugin = (InputPlugin *)base;
    MetaContext *context = meta_display_get_context(meta_plugin_get_display(base));
    plugin->stage = CLUTTER_STAGE(meta_backend_get_stage(meta_context_get_backend(context)));
    ClutterBackend *backend = clutter_context_get_backend(clutter_actor_get_context(CLUTTER_ACTOR(plugin->stage)));
    ClutterSeat *seat = clutter_backend_get_default_seat(backend);
    plugin->pointer = clutter_seat_create_virtual_device(seat, CLUTTER_POINTER_DEVICE);
    plugin->keyboard = clutter_seat_create_virtual_device(seat, CLUTTER_KEYBOARD_DEVICE);
    plugin->touchscreen = clutter_seat_create_virtual_device(seat, CLUTTER_TOUCHSCREEN_DEVICE);
    clutter_actor_show(CLUTTER_ACTOR(plugin->stage));
    g_autofree char *path = g_build_filename(g_get_user_runtime_dir(), "input.sock", NULL);
    g_autoptr(GSocketAddress) address = g_unix_socket_address_new(path);
    plugin->service = g_socket_service_new();
    g_autoptr(GError) error = NULL;
    if (!g_socket_listener_add_address(G_SOCKET_LISTENER(plugin->service), address,
            G_SOCKET_TYPE_STREAM, G_SOCKET_PROTOCOL_DEFAULT, NULL, NULL, &error))
        g_error("%s", error->message);
    g_signal_connect(plugin->service, "incoming", G_CALLBACK(incoming), plugin);
}

static void map(MetaPlugin *plugin, MetaWindowActor *actor)
{
    MetaWindow *window = meta_window_actor_get_meta_window(actor);
    if (meta_window_get_window_type(window) == META_WINDOW_NORMAL)
        meta_window_move_frame(window, TRUE, 0, 0);
    clutter_actor_show(CLUTTER_ACTOR(actor));
    meta_plugin_map_completed(plugin, actor);
}

static void dispose(GObject *object)
{
    InputPlugin *plugin = (InputPlugin *)object;
    g_clear_object(&plugin->service);
    g_clear_object(&plugin->pointer);
    g_clear_object(&plugin->keyboard);
    g_clear_object(&plugin->touchscreen);
    G_OBJECT_CLASS(input_plugin_parent_class)->dispose(object);
}

static void input_plugin_class_init(InputPluginClass *klass)
{
    klass->start = start;
    klass->map = map;
    G_OBJECT_CLASS(klass)->dispose = dispose;
}

static void input_plugin_init(InputPlugin *plugin)
{
}
