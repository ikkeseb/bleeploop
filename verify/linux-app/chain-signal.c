// One 40 ms DC pulse to the app's first JACK input, and stereo from the private sink's monitor.
// Called by chain-probe.mjs and appimage-chain.mjs on their private graph. stdout is interleaved native float32.
#include <jack/jack.h>
#include <stdatomic.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <unistd.h>

static jack_port_t *pulse, *monitor[2];
static float *samples;
static unsigned rate, frame;
static atomic_bool armed, complete;

static int process(jack_nframes_t count, void *arg) {
    (void)arg;
    float *out = jack_port_get_buffer(pulse, count);
    const float *left = jack_port_get_buffer(monitor[0], count);
    const float *right = jack_port_get_buffer(monitor[1], count);
    memset(out, 0, count * sizeof(float));
    if (!atomic_load(&armed)) return 0;
    for (unsigned i = 0; i < count && frame < rate; ++i, ++frame) {
        if (frame >= rate / 4 && frame < rate / 4 + rate / 25) out[i] = 0.1f;
        samples[2 * frame] = left[i];
        samples[2 * frame + 1] = right[i];
    }
    if (frame == rate) atomic_store(&complete, 1);
    return 0;
}

int main(int argc, char **argv) {
    if (argc != 2 || (strcmp(argv[1], "48000") && strcmp(argv[1], "44100"))) return 2;
    unsigned expected_rate = (unsigned)atoi(argv[1]);
    const char *runtime = getenv("BLEEPLOOP_CHAIN_PROBE_RUNTIME");
    const char *pipewire = getenv("PIPEWIRE_RUNTIME_DIR");
    if (!runtime || !pipewire || strcmp(runtime, pipewire) != 0) return 2;
    jack_client_t *client = jack_client_open("chain_measure", JackNoStartServer, NULL);
    if (!client) return 2;
    rate = jack_get_sample_rate(client);
    if (rate != expected_rate) { fprintf(stderr, "Expected %u Hz, got %u\n", expected_rate, rate); return 2; }
    samples = calloc(2 * rate, sizeof(float));
    pulse = jack_port_register(client, "pulse", JACK_DEFAULT_AUDIO_TYPE, JackPortIsOutput, 0);
    monitor[0] = jack_port_register(client, "left", JACK_DEFAULT_AUDIO_TYPE, JackPortIsInput, 0);
    monitor[1] = jack_port_register(client, "right", JACK_DEFAULT_AUDIO_TYPE, JackPortIsInput, 0);
    if (!samples || !pulse || !monitor[0] || !monitor[1] ||
        jack_set_process_callback(client, process, NULL) || jack_activate(client)) return 2;

    const char **input = jack_get_ports(client, "^BleepLoop[^:]*:in_1$", JACK_DEFAULT_AUDIO_TYPE, JackPortIsInput);
    if (!input || !input[0] || input[1] ||
        jack_connect(client, jack_port_name(pulse), input[0]) ||
        jack_connect(client, "fixture_out:monitor_FL", jack_port_name(monitor[0])) ||
        jack_connect(client, "fixture_out:monitor_FR", jack_port_name(monitor[1]))) {
        fprintf(stderr, "Could not link the pulse to one app input and both sink monitor channels\n");
        return 2;
    }
    jack_free(input);
    atomic_store(&armed, 1);
    for (int i = 0; !atomic_load(&complete) && i < 500; ++i) usleep(10000);
    jack_client_close(client);
    if (!atomic_load(&complete)) { fprintf(stderr, "JACK capture timed out\n"); return 2; }
    return fwrite(samples, sizeof(float), 2 * rate, stdout) == 2 * rate ? 0 : 2;
}
