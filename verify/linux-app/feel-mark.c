// The stopwatch feel.mjs puts inside a release build without changing it: a preloaded library that stamps the
// app's own calls into GTK, WebKit and JACK with the wall clock, and adds one page script (feel-page.js) ahead
// of the app's own. Only the program named `app` is watched; every other process it is loaded into it leaves.
// It also runs the scripts the runner sends (FEEL_ASK), since WebKitWebDriver drives only its own version of
// WebKit and a package brings another.
// Environment: LD_PRELOAD=feel-mark.so FEEL_MARKS=<file, one line per mark: ns what> FEEL_PAGE=<script file>
//   FEEL_ASK=<fifo: a decimal length, a newline, that many bytes of script, again and again>
#define _GNU_SOURCE
#include <dlfcn.h>
#include <errno.h>
#include <fcntl.h>
#include <pthread.h>
#include <stdarg.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <time.h>
#include <unistd.h>

static int out = -1;

__attribute__((format(printf, 1, 2))) static void mark(const char *format, ...) {
    if (out < 0) return;
    char line[512];
    struct timespec ts;
    clock_gettime(CLOCK_REALTIME, &ts);
    int n = snprintf(line, sizeof line, "%lld ", (long long)ts.tv_sec * 1000000000 + ts.tv_nsec);
    va_list args;
    va_start(args, format);
    n += vsnprintf(line + n, sizeof line - n - 1, format, args);
    va_end(args);
    if (n > (int)sizeof line - 2) n = sizeof line - 2;
    line[n++] = '\n';
    int keep = errno;
    if (write(out, line, n) < 0) out = -1;
    errno = keep;
}
__attribute__((constructor)) static void begin(void) {
    char exe[4096];
    ssize_t n = readlink("/proc/self/exe", exe, sizeof exe - 1);
    const char *file = getenv("FEEL_MARKS");
    if (n <= 0 || !file) return;
    exe[n] = 0;
    const char *name = strrchr(exe, '/');
    if (!name || strcmp(name, "/app")) return;
    FILE *args = fopen("/proc/self/cmdline", "r"); // a plugin scan's child is the app's binary too
    char line[256] = "";
    size_t got = args ? fread(line, 1, sizeof line - 1, args) : 0;
    if (args) fclose(args);
    if (strlen(line) + 1 < got) return;
    out = open(file, O_WRONLY | O_CREAT | O_APPEND | O_CLOEXEC, 0600);
    mark("app: libraries loaded");
}
#define REAL(name) static __typeof__(&name) real; if (!real) real = (__typeof__(&name))dlsym(RTLD_NEXT, #name)

int gtk_init_check(int *argc, char ***argv) {
    REAL(gtk_init_check);
    mark("gtk_init >");
    int r = real(argc, argv);
    mark("gtk_init <");
    return r;
}
void gtk_widget_show_all(void *widget) {
    REAL(gtk_widget_show_all);
    mark("gtk_widget_show_all >");
    real(widget);
    mark("gtk_widget_show_all <");
}
void *webkit_user_script_new(const char *source, int frames, int time, const char *const *allow, const char *const *block) {
    REAL(webkit_user_script_new);
    return real(source, frames, time, allow, block);
}
void webkit_user_content_manager_add_script(void *manager, void *script) {
    REAL(webkit_user_content_manager_add_script);
    static int added;
    const char *file = getenv("FEEL_PAGE");
    if (out >= 0 && !added && file) {
        added = 1;
        mark("webview: first page script added");
        FILE *f = fopen(file, "r");
        char *text = calloc(1, 1 << 20);
        if (f && text && fread(text, 1, (1 << 20) - 1, f) > 0) real(manager, webkit_user_script_new(text, 1, 0, NULL, NULL));
        if (f) fclose(f);
        free(text);
    }
    real(manager, script);
}
void webkit_web_view_run_javascript(void *view, const char *script, void *cancellable, void *callback, void *data);
static void *page;
static int run_script(void *script) { // on GTK's own thread
    __typeof__(&webkit_web_view_run_javascript) run = (__typeof__(run))dlsym(RTLD_NEXT, "webkit_web_view_run_javascript");
    run(page, script, NULL, NULL, NULL);
    free(script);
    return 0;
}
static int all(int fd, char *to, size_t n) {
    for (size_t got = 0; got < n;) {
        ssize_t r = read(fd, to + got, n - got);
        if (r <= 0) return 0;
        got += (size_t)r;
    }
    return 1;
}
static void *asks(void *file) {
    unsigned (*idle)(int (*)(void *), void *) = (__typeof__(idle))dlsym(RTLD_DEFAULT, "g_idle_add");
    // Plain reads: a thread waiting inside stdio holds its lock, and the app's exit would wait for it.
    int fd = open(file, O_RDWR | O_CLOEXEC); // read and write: a runner that closes its end does not end it
    while (fd >= 0 && idle) {
        size_t length = 0;
        char c;
        while (all(fd, &c, 1) && c >= '0' && c <= '9') length = length * 10 + (size_t)(c - '0');
        char *script = length ? calloc(1, length + 1) : NULL;
        if (!script || !all(fd, script, length)) break;
        idle(run_script, script);
    }
    return NULL;
}
void webkit_web_view_load_uri(void *view, const char *uri) {
    REAL(webkit_web_view_load_uri);
    mark("webview: load %s", uri);
    const char *file = getenv("FEEL_ASK");
    pthread_t thread;
    if (out >= 0 && !page && file) {
        page = view;
        pthread_create(&thread, NULL, asks, (void *)file);
        pthread_detach(thread);
    }
    real(view, uri);
}
const char *webkit_uri_scheme_request_get_uri(void *request) {
    REAL(webkit_uri_scheme_request_get_uri);
    const char *uri = real(request);
    mark("asked %p %.200s", request, uri);
    return uri;
}
void webkit_uri_scheme_request_finish_with_response(void *request, void *response) {
    REAL(webkit_uri_scheme_request_finish_with_response);
    mark("answered %p", request);
    real(request, response);
}
void webkit_web_view_run_javascript(void *view, const char *script, void *cancellable, void *callback, void *data) {
    REAL(webkit_web_view_run_javascript);
    mark("eval %zu", strlen(script));
    real(view, script, cancellable, callback, data);
}
void *jack_client_open(const char *name, int options, int *status, ...) {
    REAL(jack_client_open);
    mark("jack_client_open >");
    void *client = real(name, options, status);
    mark("jack_client_open <");
    return client;
}
int jack_activate(void *client) {
    REAL(jack_activate);
    mark("jack_activate >");
    int r = real(client);
    mark("jack_activate <");
    return r;
}
int jack_connect(void *client, const char *from, const char *to) {
    REAL(jack_connect);
    mark("jack_connect > %s %s", from, to);
    int r = real(client, from, to);
    mark("jack_connect <");
    return r;
}
int jack_set_buffer_size(void *client, uint32_t frames) {
    REAL(jack_set_buffer_size);
    mark("jack_set_buffer_size > %u", frames);
    int r = real(client, frames);
    mark("jack_set_buffer_size <");
    return r;
}
// The device asks for this once its new period has settled (linux_audio/device.rs `settle`): what comes after it
// in an open is the engine's own making.
int jack_recompute_total_latencies(void *client) {
    REAL(jack_recompute_total_latencies);
    mark("jack_recompute_total_latencies");
    return real(client);
}
int posix_spawnp(int *pid, const char *file, const void *actions, const void *attributes, char *const argv[], char *const envp[]) {
    REAL(posix_spawnp);
    mark("spawn %s %s", file, argv[0] && argv[1] ? argv[1] : "");
    return real(pid, file, actions, attributes, argv, envp);
}
