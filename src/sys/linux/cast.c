// The screen's picture, off PipeWire, where KWin puts it (screen.rs asks KWin for it and reads it from here).
//
// In C because the format negotiation is a set of macros in PipeWire's headers, with nothing to call from Rust.
// Everything PipeWire does happens on a thread of its own; its lock guards all of `struct cast`.
#include <pipewire/pipewire.h>
#include <spa/param/video/format-utils.h>
#include <stdbool.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

// The largest mouse pointer taken (KDE's accessibility settings can make it this big)
#define POINTER_SIDE 384
#define POINTER_META(side) (sizeof(struct spa_meta_cursor) + sizeof(struct spa_meta_bitmap) + (side) * (side) * 4)

struct cast {
    struct pw_thread_loop *loop;
    struct pw_context *context;
    struct pw_core *core;
    struct pw_stream *stream;
    struct spa_hook listener;
    struct spa_video_info_raw format;
    // The newest picture. It stays with us until the next one is here: KWin does not draw into it meanwhile, and only
    // sends one when something on the screen changes.
    struct pw_buffer *shown;
    // The mouse pointer comes beside the picture, not in it: RGBA, already multiplied by its alpha
    bool pointer_on;
    int pointer_x, pointer_y, hot_x, hot_y;
    uint32_t pointer_w, pointer_h;
    uint8_t *pointer;
    bool over;
    char error[200];
};

static void on_state(void *data, enum pw_stream_state old, enum pw_stream_state state, const char *error) {
    struct cast *c = data;
    if (state == PW_STREAM_STATE_ERROR || (state == PW_STREAM_STATE_UNCONNECTED && old != PW_STREAM_STATE_UNCONNECTED)) {
        snprintf(c->error, sizeof c->error, "%s", error ? error : "the stream ended");
        c->over = true;
        pw_thread_loop_signal(c->loop, false);
    }
}

static void on_param(void *data, uint32_t id, const struct spa_pod *param) {
    struct cast *c = data;
    if (!param || id != SPA_PARAM_Format || spa_format_video_raw_parse(param, &c->format) < 0)
        return;
    uint8_t space[1024];
    struct spa_pod_builder b = SPA_POD_BUILDER_INIT(space, sizeof space);
    const struct spa_pod *params[] = {
        // In plain memory, so nothing here has to talk to the graphics card
        spa_pod_builder_add_object(&b, SPA_TYPE_OBJECT_ParamBuffers, SPA_PARAM_Buffers,
            SPA_PARAM_BUFFERS_buffers, SPA_POD_CHOICE_RANGE_Int(4, 3, 8),
            SPA_PARAM_BUFFERS_dataType, SPA_POD_CHOICE_FLAGS_Int((1 << SPA_DATA_MemFd) | (1 << SPA_DATA_MemPtr))),
        spa_pod_builder_add_object(&b, SPA_TYPE_OBJECT_ParamMeta, SPA_PARAM_Meta,
            SPA_PARAM_META_type, SPA_POD_Id(SPA_META_Cursor),
            SPA_PARAM_META_size, SPA_POD_CHOICE_RANGE_Int(POINTER_META(64), POINTER_META(1), POINTER_META(POINTER_SIDE))),
    };
    pw_stream_update_params(c->stream, params, 2);
}

static void on_remove(void *data, struct pw_buffer *b) {
    struct cast *c = data;
    if (c->shown == b)
        c->shown = NULL;
}

static void take_pointer(struct cast *c, struct spa_buffer *b) {
    struct spa_meta *meta = spa_buffer_find_meta(b, SPA_META_Cursor);
    if (!meta || meta->size < sizeof(struct spa_meta_cursor))
        return;
    struct spa_meta_cursor *p = meta->data;
    // Hidden, or on another screen
    c->pointer_on = spa_meta_cursor_is_valid(p);
    if (!c->pointer_on)
        return;
    c->pointer_x = p->position.x;
    c->pointer_y = p->position.y;
    // Its shape comes only when it changes
    if (p->bitmap_offset < sizeof *p || (size_t)p->bitmap_offset + sizeof(struct spa_meta_bitmap) > meta->size)
        return;
    struct spa_meta_bitmap *m = SPA_PTROFF(p, p->bitmap_offset, struct spa_meta_bitmap);
    uint32_t w = m->size.width, h = m->size.height;
    if (m->format != SPA_VIDEO_FORMAT_RGBA || !w || !h || w > POINTER_SIDE || h > POINTER_SIDE || m->offset < sizeof *m
        || m->stride < (int32_t)(w * 4)
        || (size_t)p->bitmap_offset + m->offset + (size_t)m->stride * h > meta->size) {
        c->pointer_w = c->pointer_h = 0;
        return;
    }
    uint8_t *px = realloc(c->pointer, (size_t)w * h * 4);
    if (!px)
        return;
    c->pointer = px;
    for (uint32_t y = 0; y < h; y++)
        memcpy(px + (size_t)y * w * 4, SPA_PTROFF(m, m->offset + (size_t)y * m->stride, uint8_t), (size_t)w * 4);
    c->pointer_w = w;
    c->pointer_h = h;
    c->hot_x = p->hotspot.x;
    c->hot_y = p->hotspot.y;
}

// Whether the buffer holds a whole picture; one that only tells of the pointer does not.
static bool has_picture(struct cast *c, struct spa_buffer *b) {
    struct spa_data *d = &b->datas[0];
    if (!d->data || !d->chunk || d->chunk->size == 0 || (d->chunk->flags & SPA_CHUNK_FLAG_CORRUPTED))
        return false;
    int64_t stride = d->chunk->stride, w = c->format.size.width, h = c->format.size.height;
    return w > 0 && h > 0 && stride >= w * 4 && d->chunk->offset + stride * (h - 1) + w * 4 <= d->maxsize;
}

static void on_process(void *data) {
    struct cast *c = data;
    struct pw_buffer *b;
    while ((b = pw_stream_dequeue_buffer(c->stream))) {
        take_pointer(c, b->buffer);
        struct pw_buffer *back = b;
        if (has_picture(c, b->buffer)) {
            back = c->shown;
            c->shown = b;
        }
        if (back)
            pw_stream_queue_buffer(c->stream, back);
    }
    pw_thread_loop_signal(c->loop, false);
}

static const struct pw_stream_events EVENTS = {
    PW_VERSION_STREAM_EVENTS,
    .state_changed = on_state,
    .param_changed = on_param,
    .remove_buffer = on_remove,
    .process = on_process,
};

static bool open_stream(struct cast *c, int fd, const char *serial, uint32_t node, uint32_t fps) {
    c->core = fd < 0 ? pw_context_connect(c->context, NULL, 0) : pw_context_connect_fd(c->context, fd, NULL, 0);
    if (!c->core)
        return false;
    c->stream = pw_stream_new(c->core, "strcu", pw_properties_new(PW_KEY_MEDIA_TYPE, "Video", PW_KEY_MEDIA_CATEGORY, "Capture",
        PW_KEY_MEDIA_ROLE, "Screen", PW_KEY_TARGET_OBJECT, serial, NULL));
    if (!c->stream)
        return false;
    pw_stream_add_listener(c->stream, &c->listener, &EVENTS, c);
    uint8_t space[1024];
    struct spa_pod_builder b = SPA_POD_BUILDER_INIT(space, sizeof space);
    const struct spa_pod *params[] = {
        spa_pod_builder_add_object(&b, SPA_TYPE_OBJECT_Format, SPA_PARAM_EnumFormat,
            SPA_FORMAT_mediaType, SPA_POD_Id(SPA_MEDIA_TYPE_video),
            SPA_FORMAT_mediaSubtype, SPA_POD_Id(SPA_MEDIA_SUBTYPE_raw),
            SPA_FORMAT_VIDEO_format, SPA_POD_CHOICE_ENUM_Id(3, SPA_VIDEO_FORMAT_BGRx, SPA_VIDEO_FORMAT_BGRx, SPA_VIDEO_FORMAT_BGRA),
            SPA_FORMAT_VIDEO_size, SPA_POD_CHOICE_RANGE_Rectangle(
                &SPA_RECTANGLE(1920, 1080), &SPA_RECTANGLE(1, 1), &SPA_RECTANGLE(16384, 16384)),
            // Whenever something changes, but no more often than this
            SPA_FORMAT_VIDEO_framerate, SPA_POD_Fraction(&SPA_FRACTION(0, 1)),
            SPA_FORMAT_VIDEO_maxFramerate, SPA_POD_CHOICE_RANGE_Fraction(
                &SPA_FRACTION(fps, 1), &SPA_FRACTION(1, 1), &SPA_FRACTION(fps, 1))),
    };
    return pw_stream_connect(c->stream, PW_DIRECTION_INPUT, serial ? PW_ID_ANY : node,
               PW_STREAM_FLAG_AUTOCONNECT | PW_STREAM_FLAG_MAP_BUFFERS, params, 1) >= 0;
}

void cast_close(struct cast *c) {
    if (!c)
        return;
    if (c->loop)
        pw_thread_loop_stop(c->loop);
    if (c->stream)
        pw_stream_destroy(c->stream);
    if (c->core)
        pw_core_disconnect(c->core);
    if (c->context)
        pw_context_destroy(c->context);
    if (c->loop)
        pw_thread_loop_destroy(c->loop);
    free(c->pointer);
    free(c);
}

// Starts taking the stream PipeWire knows under this serial number, or without one (NULL) the stream of this node. NULL if
// PipeWire cannot be reached. `fd` is a connection to it, which is PipeWire's to close from here on; -1 to open one the
// usual way.
struct cast *cast_open(int fd, const char *serial, uint32_t node, uint32_t fps) {
    pw_init(NULL, NULL);
    struct cast *c = calloc(1, sizeof *c);
    if (!c) {
        if (fd >= 0)
            close(fd);
        return NULL;
    }
    c->loop = pw_thread_loop_new("strcu-cast", NULL);
    c->context = c->loop ? pw_context_new(pw_thread_loop_get_loop(c->loop), NULL, 0) : NULL;
    bool ok = c->context && pw_thread_loop_start(c->loop) >= 0;
    if (ok) {
        pw_thread_loop_lock(c->loop);
        ok = open_stream(c, fd, serial, node, fps);
        pw_thread_loop_unlock(c->loop);
    } else if (fd >= 0) {
        close(fd);
    }
    if (!ok) {
        cast_close(c);
        return NULL;
    }
    return c;
}

// Waits up to `ms` for the first picture. 1: there is one, 0: not yet, -1: the stream is over (`cast_error`).
int cast_wait(struct cast *c, int ms) {
    pw_thread_loop_lock(c->loop);
    struct timespec until;
    pw_thread_loop_get_time(c->loop, &until, (int64_t)ms * SPA_NSEC_PER_MSEC);
    while (!c->shown && !c->over && pw_thread_loop_timed_wait_full(c->loop, &until) >= 0)
        ;
    int r = c->over ? -1 : c->shown ? 1 : 0;
    pw_thread_loop_unlock(c->loop);
    return r;
}

// Only once `cast_wait` said the stream is over: nothing writes here after that.
const char *cast_error(struct cast *c) {
    return c->error;
}

// The mouse pointer onto the copied part, whose top left is `x`, `y` of the screen's own pixels.
static void draw_pointer(struct cast *c, int x, int y, int w, int h, uint8_t *to, size_t stride) {
    if (!c->pointer_on || !c->pointer)
        return;
    int left = c->pointer_x - c->hot_x - x, top = c->pointer_y - c->hot_y - y;
    for (int py = 0; py < (int)c->pointer_h; py++) {
        int ty = top + py;
        if (ty < 0 || ty >= h)
            continue;
        for (int px = 0; px < (int)c->pointer_w; px++) {
            int tx = left + px;
            if (tx < 0 || tx >= w)
                continue;
            const uint8_t *s = c->pointer + ((size_t)py * c->pointer_w + px) * 4;
            uint8_t *d = to + (size_t)ty * stride + (size_t)tx * 4;
            for (int i = 0; i < 3; i++) {
                int v = s[2 - i] + d[i] * (255 - s[3]) / 255;
                d[i] = v > 255 ? 255 : v;
            }
        }
    }
}

// Copies the `w` x `h` part at `x`, `y` of the newest picture to `to` as BGRA, `stride` bytes to a row. The picture is
// taken to be `whole_w` x `whole_h`, and stretched to that if it is not. False if there is none.
bool cast_read(struct cast *c, int whole_w, int whole_h, int x, int y, int w, int h, bool pointer, uint8_t *to, size_t stride) {
    pw_thread_loop_lock(c->loop);
    bool ok = c->shown && !c->over && has_picture(c, c->shown->buffer);
    if (ok) {
        struct spa_data *d = &c->shown->buffer->datas[0];
        const uint8_t *from = SPA_PTROFF(d->data, d->chunk->offset, uint8_t);
        int64_t from_w = c->format.size.width, from_h = c->format.size.height, from_stride = d->chunk->stride;
        if (from_w == whole_w && from_h == whole_h) {
            for (int r = 0; r < h; r++)
                memcpy(to + (size_t)r * stride, from + (y + r) * from_stride + (size_t)x * 4, (size_t)w * 4);
            if (pointer)
                draw_pointer(c, x, y, w, h, to, stride);
        } else {
            for (int r = 0; r < h; r++) {
                const uint8_t *row = from + (y + r) * from_h / whole_h * from_stride;
                for (int i = 0; i < w; i++)
                    memcpy(to + (size_t)r * stride + (size_t)i * 4, row + (x + i) * from_w / whole_w * 4, 4);
            }
        }
    }
    pw_thread_loop_unlock(c->loop);
    return ok;
}
