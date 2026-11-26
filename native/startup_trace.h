#ifndef DISTILDRBA_STARTUP_TRACE_H
#define DISTILDRBA_STARTUP_TRACE_H

#include <chrono>
#include <cstdlib>
#include <filesystem>
#include <fstream>
#include <utility>
#include <vector>

class StartupTrace {
    using Clock = std::chrono::steady_clock;
    const char *destination = std::getenv("RIFE_STARTUP_NATIVE");
    Clock::time_point previous;
    std::vector<std::pair<const char *, double>> stages;

public:
    StartupTrace()
    {
        if (destination) previous = Clock::now();
    }

    void mark(const char *name)
    {
        if (!destination) return;
        const auto now = Clock::now();
        const double duration = std::chrono::duration<double, std::milli>(now - previous).count();
        stages.emplace_back(name, duration);
        previous = Clock::now();
    }

    void publish() const noexcept
    {
        if (!destination) return;
        try {
            std::ofstream output(std::filesystem::u8path(destination), std::ios::binary);
            output << "{\"version\":1,\"stages\":[";
            bool separator = false;
            for (const auto &stage : stages) {
                if (separator) output << ',';
                separator = true;
                output << "{\"name\":\"" << stage.first << "\",\"duration_ms\":" << stage.second << '}';
            }
            output << "]}";
        } catch (...) {}
    }
};

#endif
