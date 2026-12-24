// The ear of feel.mjs on its private graph: a steady guitar tone into the source the app listens to, and the
// sink's monitor recorded for the whole life of a launch, every period stamped with the wall clock.
// Usage: feel-audio RUNTIME OUT.f32 OUT.clk TONE_HZ TONE_LEVEL (runs until SIGTERM; prints "ready" once linked).
// OUT.f32: interleaved stereo float32. OUT.clk: one record per period, native int64 x 3: the index of its
// first frame in OUT.f32, JACK's frame time of the period, CLOCK_REALTIME in ns as the callback ran.
#include <jack/jack.h>
#include <jack/ringbuffer.h>
#include <math.h>
#include <signal.h>
#include <stdatomic.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <time.h>
#include <unistd.h>

static jack_client_t *client;
static jack_port_t *guitar, *monitor[2];
static jack_ringbuffer_t *pcm, *clk;
static double phase, step;
static float level;
static int64_t written;
static atomic_int dropped;
static volatile sig_atomic_t stop;

static void on_signal(int s) { (void)s; stop = 1; }

static int process(jack_nframes_t n, void *arg) {
    (void)arg;
    struct timespec ts;
    clock_gettime(CLOCK_REALTIME, &ts);
    int64_t stamp[3] = { written, jack_last_frame_time(client), (int64_t)ts.tv_sec * 1000000000 + ts.tv_nsec };
    float *out = jack_port_get_buffer(guitar, n);
    const float *l = jack_port_get_buffer(monitor[0], n), *r = jack_port_get_buffer(monitor[1], n);
    for (jack_nframes_t i = 0; i < n; i++) {
        out[i] = level * (float)sin(phase);
        phase += step;
        if (phase > 2 * M_PI) phase -= 2 * M_PI;
    }
    if (jack_ringbuffer_write_space(pcm) < n * 8 || jack_ringbuffer_write_space(clk) < sizeof stamp) {
        atomic_fetch_add(&dropped, 1);
        return 0;
    }
    jack_ringbuffer_write(clk, (const char *)stamp, sizeof stamp);
    for (jack_nframes_t i = 0; i < n; i++) {
        float f[2] = { l[i], r[i] };
        jack_ringbuffer_write(pcm, (const char *)f, sizeof f);
    }
    written += n;
    return 0;
}

static void drain(jack_ringbuffer_t *ring, FILE *file) {
    char block[65536];
    for (size_t n; (n = jack_ringbuffer_read(ring, block, sizeof block)) > 0;) fwrite(block, 1, n, file);
}

int main(int argc, char **argv) {
    const char *pipewire = getenv("PIPEWIRE_RUNTIME_DIR");
    if (argc != 6 || !pipewire || strcmp(argv[1], pipewire)) return 2; // never the desktop's graph
    client = jack_client_open("feel_ear", JackNoStartServer, NULL);
    if (!client) return 2;
    step = 2 * M_PI * atof(argv[4]) / jack_get_sample_rate(client);
    level = (float)atof(argv[5]);
    pcm = jack_ringbuffer_create(1 << 23);
    clk = jack_ringbuffer_create(1 << 20);
    FILE *f = fopen(argv[2], "wb"), *c = fopen(argv[3], "wb");
    guitar = jack_port_register(client, "guitar", JACK_DEFAULT_AUDIO_TYPE, JackPortIsOutput, 0);
    monitor[0] = jack_port_register(client, "left", JACK_DEFAULT_AUDIO_TYPE, JackPortIsInput, 0);
    monitor[1] = jack_port_register(client, "right", JACK_DEFAULT_AUDIO_TYPE, JackPortIsInput, 0);
    if (!pcm || !clk || !f || !c || !guitar || !monitor[0] || !monitor[1]) return 2;
    signal(SIGTERM, on_signal);
    signal(SIGINT, on_signal);
    jack_set_process_callback(client, process, NULL);
    if (jack_activate(client)) return 2;
    if (jack_connect(client, "feel_ear:guitar", "fixture_src:input_FL") ||
        jack_connect(client, "feel_ear:guitar", "fixture_src:input_FR") ||
        jack_connect(client, "fixture_out:monitor_FL", "feel_ear:left") ||
        jack_connect(client, "fixture_out:monitor_FR", "feel_ear:right")) {
        fprintf(stderr, "could not link the guitar and the sink's monitor\n");
        return 2;
    }
    puts("ready");
    fflush(stdout);
    while (!stop) { usleep(20000); drain(pcm, f); drain(clk, c); }
    jack_deactivate(client);
    drain(pcm, f);
    drain(clk, c);
    fclose(f);
    fclose(c);
    jack_client_close(client);
    if (dropped) fprintf(stderr, "dropped %d periods\n", dropped);
    return dropped ? 3 : 0;
}
