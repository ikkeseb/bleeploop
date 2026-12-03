// One XTEST left click inside a plugin editor, on a runner's private Xvfb display (chain-instances.mjs, appimage-chain.mjs).
// Arguments: the plugin view's width and height, and the click's x in that view. It waits up to 5 s for
// exactly one innermost viewable window of that size anywhere on the display (the plugin's view, inside
// the host's editor window of the same size; the WebView has none), then presses and releases button 1 at (x, height / 2) in
// it. A press lands on whichever window is under the pointer, so the view is found by geometry, never
// assumed at its top level's origin. Prints what it clicked; a failed search prints every window.
#include <X11/Xlib.h>
#include <X11/Xutil.h>
#include <X11/extensions/XTest.h>
#include <stdio.h>
#include <stdlib.h>
#include <unistd.h>

static int viewable(Display *dpy, Window w, XWindowAttributes *attr) {
    return XGetWindowAttributes(dpy, w, attr) && attr->map_state == IsViewable;
}

// Count (and remember the last) viewable descendants of `parent` of that size, the innermost only: the
// host's editor window is sized to the view it holds.
static void search(Display *dpy, Window parent, int width, int height, Window *found, int *count) {
    Window root, up, *kids = NULL;
    unsigned n = 0;
    if (!XQueryTree(dpy, parent, &root, &up, &kids, &n)) return;
    for (unsigned i = 0; i < n; ++i) {
        XWindowAttributes attr;
        if (!viewable(dpy, kids[i], &attr)) continue;
        int inner = *count;
        search(dpy, kids[i], width, height, found, count);
        if (*count == inner && attr.width == width && attr.height == height) {
            *found = kids[i];
            ++*count;
        }
    }
    if (kids) XFree(kids);
}

// What a failed search saw: every window, its name, size and map state.
static void dump(Display *dpy, Window parent, int depth) {
    Window root, up, *kids = NULL;
    unsigned n = 0;
    if (!XQueryTree(dpy, parent, &root, &up, &kids, &n)) return;
    for (unsigned i = 0; i < n; ++i) {
        XWindowAttributes attr;
        char *name = NULL;
        if (!XGetWindowAttributes(dpy, kids[i], &attr)) continue;
        XFetchName(dpy, kids[i], &name);
        fprintf(stderr, "%*s0x%lx \"%s\" %dx%d%s\n", 2 * depth, "", kids[i], name ? name : "", attr.width, attr.height,
                attr.map_state == IsViewable ? "" : " (not viewable)");
        if (name) XFree(name);
        dump(dpy, kids[i], depth + 1);
    }
    if (kids) XFree(kids);
}

int main(int argc, char **argv) {
    if (argc != 4) return 2;
    int width = atoi(argv[1]), height = atoi(argv[2]), x = atoi(argv[3]);
    if (width <= 0 || height <= 0 || x < 0 || x >= width) return 2;
    Display *dpy = XOpenDisplay(NULL);
    int event, error, major, minor;
    if (!dpy || !XTestQueryExtension(dpy, &event, &error, &major, &minor)) {
        fprintf(stderr, "No X display with XTEST\n");
        return 2;
    }
    Window view = 0;
    int views = 0;
    for (int i = 0; i < 100; ++i, usleep(50000)) {
        views = 0;
        search(dpy, DefaultRootWindow(dpy), width, height, &view, &views);
        if (views == 1) break;
    }
    if (views != 1) {
        fprintf(stderr, "Expected one viewable %dx%d window; found %d. Windows:\n", width, height, views);
        dump(dpy, DefaultRootWindow(dpy), 1);
        return 2;
    }
    int rx, ry;
    Window child;
    XTranslateCoordinates(dpy, view, DefaultRootWindow(dpy), x, height / 2, &rx, &ry, &child);
    XTestFakeMotionEvent(dpy, -1, rx, ry, 0);
    XTestFakeButtonEvent(dpy, 1, True, 0);
    XTestFakeButtonEvent(dpy, 1, False, 0);
    XSync(dpy, False);
    printf("Clicked the %dx%d view 0x%lx at %d,%d (root %d,%d)\n", width, height, view, x, height / 2, rx, ry);
    XCloseDisplay(dpy);
    return 0;
}
