// Times the Quest's HEVC decoder on a recorded stream, fed at the display's pace, for several decoder setups.
//   adb push decbench stream.h265 /data/local/tmp/ ; adb shell /data/local/tmp/decbench /data/local/tmp/stream.h265 W H [FPS] [SECONDS] [ROUNDS]
// Prints queued -> decoded (what openlink reports as "decode") per setup. Changes nothing on the headset.
#include <media/NdkMediaCodec.h>
#include <media/NdkMediaFormat.h>
#include <media/NdkImageReader.h>
#include <algorithm>
#include <atomic>
#include <cstdio>
#include <cstdlib>
#include <cstring>
#include <mutex>
#include <string>
#include <thread>
#include <time.h>
#include <vector>
static bool avc = false; static const char* mime() { return avc ? "video/avc" : "video/hevc"; }
static int64_t now() { timespec t; clock_gettime(CLOCK_MONOTONIC, &t); return t.tv_sec * 1000000000ll + t.tv_nsec; }
static void until(int64_t ns) { timespec t{ns / 1000000000, ns % 1000000000}; clock_nanosleep(CLOCK_MONOTONIC, TIMER_ABSTIME, &t, nullptr); }
struct Au { size_t at, len, half; bool idr; };       // half: start of the slice nearest the middle, or 0
struct Setup { const char* label; const char* name; int low, qlow, order, rate, prio; bool split; };
static const Setup SETUPS[] = {
    {"as openlink now",             nullptr, 1, 1, 1, 32767, 0, false},
    {"low_latency component",       "c2.qti.hevc.decoder.low_latency", 1, 1, 1, 32767, 0, false},
    {"low_latency, no extras",      "c2.qti.hevc.decoder.low_latency", 0, 0, 0, 32767, 0, false},
    {"without operating-rate",      nullptr, 1, 1, 1, 0, 0, false},
    {"operating-rate 480",          nullptr, 1, 1, 1, 480, 0, false},
    {"without any low latency",     nullptr, 0, 0, 1, 32767, 0, false},
    {"as now, two halves",          nullptr, 1, 1, 1, 32767, 0, true},
};
static void image(void*, AImageReader* r) { AImage* i; while (AImageReader_acquireNextImage(r, &i) == AMEDIA_OK && i) AImage_delete(i); }
static std::vector<double> run(const std::vector<uint8_t>& d, const std::vector<Au>& aus, const Setup& s, int w, int h, double fps, double secs, std::string& note) {
    std::vector<double> ms;
    AMediaCodec* c = s.name ? AMediaCodec_createCodecByName(s.name) : AMediaCodec_createDecoderByType(mime());
    if (!c) { note = "not available"; return ms; }
    AImageReader* r = nullptr; ANativeWindow* win = nullptr;
    AImageReader_newWithUsage(w, h, AIMAGE_FORMAT_PRIVATE, AHARDWAREBUFFER_USAGE_GPU_SAMPLED_IMAGE, 12, &r);
    AImageReader_ImageListener l{nullptr, image}; AImageReader_setImageListener(r, &l); AImageReader_getWindow(r, &win);
    AMediaFormat* f = AMediaFormat_new();
    AMediaFormat_setString(f, "mime", mime()); AMediaFormat_setInt32(f, "width", w); AMediaFormat_setInt32(f, "height", h);
    AMediaFormat_setInt32(f, "max-input-size", 8 << 20);
    if (s.low) AMediaFormat_setInt32(f, "low-latency", 1);
    if (s.qlow) AMediaFormat_setInt32(f, "vendor.qti-ext-dec-low-latency.enable", 1);
    if (s.order) AMediaFormat_setInt32(f, "vendor.qti-ext-dec-picture-order.enable", 1);
    if (s.rate) AMediaFormat_setInt32(f, "operating-rate", s.rate);
    AMediaFormat_setInt32(f, "priority", s.prio);
    media_status_t e = AMediaCodec_configure(c, f, win, nullptr, 0); if (!e) e = AMediaCodec_start(c);
    if (e) { note = "failed " + std::to_string(e); }
    else {
        size_t total = size_t(fps * secs); std::vector<int64_t> in(total), out(total); std::atomic<bool> stop{false}; std::atomic<int> bad{0};
        std::thread t([&] {
            while (!stop) {
                AMediaCodecBufferInfo b; ssize_t i = AMediaCodec_dequeueOutputBuffer(c, &b, 20000);
                if (i >= 0) { size_t n = b.presentationTimeUs; if (n < total) out[n] = now(); AMediaCodec_releaseOutputBuffer(c, i, true); }
                else if (i < -3) bad++;
            }
        });
        int64_t start = now() + 50000000;
        for (size_t n = 0; n < total; n++) {
            const Au& a = aus[n % aus.size()]; until(start + int64_t(n * 1e9 / fps));
            size_t parts = s.split && a.half ? 2 : 1;
            for (size_t p = 0; p < parts; p++) {
                size_t at = p ? a.half : a.at, end = parts == 2 && !p ? a.half : a.at + a.len, cap;
                ssize_t i = AMediaCodec_dequeueInputBuffer(c, 20000); if (i < 0) { bad++; continue; }
                uint8_t* buf = AMediaCodec_getInputBuffer(c, i, &cap); if (p == 0) in[n] = now();
                memcpy(buf, d.data() + at, end - at);
                AMediaCodec_queueInputBuffer(c, i, 0, end - at, n, (a.idr ? 1 : 0) | (parts == 2 && !p ? 8 : 0));
            }
        }
        until(now() + 150000000); stop = true; t.join();
        size_t lost = 0; for (size_t n = size_t(fps); n < total; n++) if (out[n] && in[n]) ms.push_back((out[n] - in[n]) * 1e-6); else lost++;
        note = "lost " + std::to_string(lost) + (bad ? " errors " + std::to_string(bad) : "");
        AMediaCodec_stop(c);
    }
    AMediaFormat_delete(f); AMediaCodec_delete(c); AImageReader_delete(r); return ms;
}
int main(int argc, char** v) {
    if (argc < 4) return 1;
    avc = strstr(v[1], ".h264"); int only = argc > 7 ? atoi(v[7]) : 0;   // ONLY=1: just openlink's setup, and halves
    int w = atoi(v[2]), h = atoi(v[3]); double fps = argc > 4 ? atof(v[4]) : 120, secs = argc > 5 ? atof(v[5]) : 4; int rounds = argc > 6 ? atoi(v[6]) : 2;
    std::vector<uint8_t> d; FILE* f = fopen(v[1], "rb"); if (!f) return 2; fseek(f, 0, SEEK_END); d.resize(ftell(f)); rewind(f); if (fread(d.data(), 1, d.size(), f) != d.size()) return 3;
    std::vector<Au> aus; size_t head = SIZE_MAX, slices = 0; std::vector<size_t> starts;
    auto close = [&](size_t end) { if (aus.empty()) return; Au& a = aus.back(); a.len = end - a.at; a.half = 0;
        for (size_t s : starts) if (s > a.at && (!a.half || llabs((long long)(s - a.at) - (long long)a.len / 2) < llabs((long long)(a.half - a.at) - (long long)a.len / 2))) a.half = s; starts.clear(); };
    for (size_t i = 0; i + 6 < d.size(); i++) {
        if (d[i] || d[i + 1] || d[i + 2] != 1) continue;
        size_t at = i && !d[i - 1] ? i - 1 : i; int type = avc ? d[i + 3] & 31 : d[i + 3] >> 1 & 63; bool vcl = avc ? type == 1 || type == 5 : type < 32, first = d[i + (avc ? 4 : 5)] & 0x80, key = avc ? type == 5 : type >= 16 && type <= 21;
        if (vcl) { slices++; if (first) { size_t b = head == SIZE_MAX ? at : head; close(b); aus.push_back({b, 0, 0, key}); } else starts.push_back(at); head = SIZE_MAX; }
        else if (head == SIZE_MAX) head = at;
        i += 3;
    }
    close(d.size()); while (!aus.empty() && !aus[0].idr) aus.erase(aus.begin()); if (aus.empty()) return 4;
    printf("%zu frames, %.1f slices each, %.0f KB each, %.0f Mbit/s at %.0f fps\n", aus.size(), double(slices) / aus.size(), d.size() / 1e3 / aus.size(), d.size() * 8.0 / aus.size() * fps / 1e6, fps);
    constexpr int N = sizeof SETUPS / sizeof *SETUPS; std::vector<double> all[N]; std::string note[N];
    for (int r = 0; r < rounds; r++) for (int k = 0; k < N; k++) { int i = r % 2 ? N - 1 - k : k; if (only && i && !SETUPS[i].split) continue; if (avc && SETUPS[i].name) continue; if (SETUPS[i].split && slices < aus.size() * 2) continue; auto m = run(d, aus, SETUPS[i], w, h, fps, secs, note[i]); all[i].insert(all[i].end(), m.begin(), m.end()); }
    for (int i = 0; i < N; i++) { auto& m = all[i]; if (m.empty() && note[i].empty()) continue; std::sort(m.begin(), m.end()); if (m.empty()) { printf("%-28s %s\n", SETUPS[i].label, note[i].c_str()); continue; }
        printf("%-28s median %5.2f  p5 %5.2f  p95 %5.2f  p99 %5.2f ms  %s\n", SETUPS[i].label, m[m.size() / 2], m[m.size() / 20], m[m.size() * 95 / 100], m[m.size() * 99 / 100], note[i].c_str()); }
}
