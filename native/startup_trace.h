#pragma once
extern "C" {
void *rife_trace_create();
void rife_trace_mark(void *, const char *);
int rife_trace_publish(void *);
void rife_trace_destroy(void *);
}
// C++ RAII is only the ABI lifetime adapter, not a second trace implementation.
class StartupTrace {
    void *handle = rife_trace_create();
public:
    StartupTrace() = default;
    StartupTrace(const StartupTrace &) = delete;
    ~StartupTrace() { rife_trace_destroy(handle); }
    void mark(const char *name) { rife_trace_mark(handle, name); }
    void publish() const noexcept { (void)rife_trace_publish(handle); }
};
