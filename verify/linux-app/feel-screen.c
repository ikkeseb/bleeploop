// The eye of feel.mjs on its private Xvfb: what the player sees, from outside the app. It looks at the app's
// window every PERIOD_MS and keeps a thumbnail (every STEP-th pixel) with the wall clock each time it changed.
// Usage: feel-screen OUT PERIOD_MS [WIDTH HEIGHT] (runs until SIGTERM). With WIDTH HEIGHT it resizes the app's
// window to that once, at 0,0. OUT: records of int64 ns, int32 kind (1 the window is mapped, 2 a picture), int32
// w, int32 h, then w*h RGB triples for a picture.
#include <X11/Xlib.h>
#include <X11/Xutil.h>
#include <signal.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <time.h>
#include <unistd.h>

enum { STEP = 8 };
static volatile sig_atomic_t stop;
static void on_signal(int s) { (void)s; stop = 1; }
static int ignore(Display *d, XErrorEvent *e) { (void)d; (void)e; return 0; }
static int64_t now(void) {
    struct timespec ts;
    clock_gettime(CLOCK_REALTIME, &ts);
    return (int64_t)ts.tv_sec * 1000000000 + ts.tv_nsec;
}
static void record(FILE *f, int64_t t, int32_t kind, int32_t w, int32_t h, const uint8_t *rgb) {
    int32_t head[3] = { kind, w, h };
    fwrite(&t, 8, 1, f);
    fwrite(head, 4, 3, f);
    if (rgb) fwrite(rgb, 3, (size_t)w * h, f);
    fflush(f);
}
/* The app's top-level window: mapped and as wide as its smallest size. */
static Window app(Display *d, XWindowAttributes *at) {
    Window root, parent, *kids = NULL, found = 0;
    unsigned n = 0;
    if (!XQueryTree(d, DefaultRootWindow(d), &root, &parent, &kids, &n)) return 0;
    for (unsigned i = 0; i < n && !found; i++)
        if (XGetWindowAttributes(d, kids[i], at) && at->map_state == IsViewable && at->width >= 900 && at->height >= 500) found = kids[i];
    if (kids) XFree(kids);
    return found;
}

int main(int argc, char **argv) {
    if (argc != 3 && argc != 5) return 2;
    const char *name = getenv("DISPLAY");
    if (!name || name[0] != ':' || atoi(name + 1) < 150) return 2; // never the desktop's display
    Display *d = XOpenDisplay(NULL);
    FILE *f = fopen(argv[1], "wb");
    if (!d || !f) return 2;
    XSetErrorHandler(ignore);
    signal(SIGTERM, on_signal);
    signal(SIGINT, on_signal);
    int period = atoi(argv[2]);
    uint8_t *thumb = NULL, *last = NULL;
    int lw = 0, lh = 0, mapped = 0, resized = argc == 3;
    for (; !stop; usleep(period * 1000)) {
        XWindowAttributes at;
        Window w = app(d, &at);
        if (!w) continue;
        if (!mapped) { record(f, now(), 1, at.width, at.height, NULL); mapped = 1; }
        if (!resized) { XMoveResizeWindow(d, w, 0, 0, atoi(argv[3]), atoi(argv[4])); XSync(d, 0); resized = 1; continue; }
        int tw = at.width / STEP, th = at.height / STEP;
        if (tw != lw || th != lh) {
            thumb = realloc(thumb, (size_t)tw * th * 3);
            last = realloc(last, (size_t)tw * th * 3);
            memset(last, 0, (size_t)tw * th * 3);
            lw = tw; lh = th;
        }
        int64_t t = now();
        int ok = 1;
        for (int y = 0; y < th && ok; y++) {
            XImage *row = XGetImage(d, w, 0, y * STEP, tw * STEP, 1, AllPlanes, ZPixmap);
            if (!row) { ok = 0; break; }
            for (int x = 0; x < tw; x++) {
                const uint8_t *p = (const uint8_t *)row->data + (size_t)x * STEP * (row->bits_per_pixel / 8);
                uint8_t *q = thumb + 3 * ((size_t)y * tw + x);
                q[0] = p[2]; q[1] = p[1]; q[2] = p[0];
            }
            XDestroyImage(row);
        }
        if (!ok || !memcmp(thumb, last, (size_t)tw * th * 3)) continue;
        record(f, t, 2, tw, th, thumb);
        memcpy(last, thumb, (size_t)tw * th * 3);
    }
    fclose(f);
    XCloseDisplay(d);
    return 0;
}
