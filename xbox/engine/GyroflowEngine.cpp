// SPDX-License-Identifier: GPL-3.0-or-later
// Native engine boundary for the Gyroflow Xbox UWP application. Phase 0 exposes the Rust FFI
// diagnostics plus a log buffer that the C# shell displays and stores on the console.

#include <algorithm>
#include <cstddef>
#include <cstring>
#include <filesystem>
#include <fstream>
#include <mutex>
#include <string>

extern "C" {
const char* gf_ffi_version();
void gf_ffi_set_log_callback(void (*cb)(int, const char*));
int gf_ffi_init(const unsigned char* data_dir, std::size_t len);
int gf_ffi_run_self_test();
}

namespace {

constexpr std::size_t MAX_LOG_SIZE = 512 * 1024;

std::mutex g_log_mutex;
std::string g_log;
std::ofstream g_log_file;

const char* level_name(int level) {
    switch (level) {
        case 1: return "ERROR";
        case 2: return "WARN ";
        case 3: return "INFO ";
        case 4: return "DEBUG";
        default: return "TRACE";
    }
}

void log_callback(int level, const char* message) noexcept {
    try {
        std::lock_guard<std::mutex> lock(g_log_mutex);
        if (!message) {
            message = "(null)";
        }
        std::string line = std::string("[") + level_name(level) + "] " + message + "\n";
        g_log += line;
        if (g_log.size() > MAX_LOG_SIZE) {
            g_log.erase(0, g_log.size() - MAX_LOG_SIZE);
        }
        if (g_log_file.is_open()) {
            g_log_file << line;
            g_log_file.flush();
        }
    } catch (...) {
        // Logging must never unwind into Rust.
    }
}

void append_native_log(int level, const std::string& message) noexcept {
    log_callback(level, message.c_str());
}

} // namespace

extern "C" {

__declspec(dllexport) const char* gf_engine_version() {
    return gf_ffi_version();
}

__declspec(dllexport) int gf_engine_init(const char* data_dir_utf8, std::size_t len) {
    if (!data_dir_utf8 || len == 0) {
        return 100;
    }
    {
        std::lock_guard<std::mutex> lock(g_log_mutex);
        try {
            if (g_log_file.is_open()) {
                g_log_file.close();
            }
            const std::string dir(data_dir_utf8, len);
            const std::filesystem::path log_path = std::filesystem::u8path(dir) / L"engine.log";
            g_log_file.open(log_path, std::ios::out | std::ios::app);
            g_log.clear();
        } catch (...) {
            return 101;
        }
    }
    append_native_log(3, "Initializing Gyroflow engine");
    gf_ffi_set_log_callback(&log_callback);
    const int rc = gf_ffi_init(reinterpret_cast<const unsigned char*>(data_dir_utf8), len);
    if (rc == 0) {
        append_native_log(3, std::string("Engine version: ") + gf_ffi_version());
    } else {
        append_native_log(1, "gf_ffi_init failed with code " + std::to_string(rc));
    }
    return rc;
}

__declspec(dllexport) int gf_engine_run_self_test() {
    append_native_log(3, "Starting self-test");
    const int rc = gf_ffi_run_self_test();
    append_native_log(rc == 0 ? 3 : 1, "Self-test finished with code " + std::to_string(rc));
    return rc;
}

__declspec(dllexport) int gf_engine_get_log(char* out, std::size_t capacity) {
    std::lock_guard<std::mutex> lock(g_log_mutex);
    if (!out || capacity == 0) {
        return static_cast<int>(g_log.size());
    }
    const std::size_t n = std::min(g_log.size(), capacity - 1);
    if (n > 0) {
        std::memcpy(out, g_log.data(), n);
    }
    out[n] = '\0';
    return static_cast<int>(n);
}

__declspec(dllexport) void gf_engine_clear_log() {
    std::lock_guard<std::mutex> lock(g_log_mutex);
    g_log.clear();
}

// ---------------------------------------------------------------------------
// UWP link compatibility
//
// Rust std's Windows process support references NtCreateNamedPipeFile from
// ntdll.dll. That symbol is absent from the UWP import libraries, so linking
// the Rust staticlib into this AppContainer DLL fails with LNK2001. The batch
// renderer never spawns child processes; a stub keeps the import satisfied and
// reports STATUS_NOT_IMPLEMENTED if it were ever called.
constexpr long kStatusNotImplemented = 0xC0000002L;

long __stdcall NtCreateNamedPipeFileStub(
    void* /* FileHandle */,
    unsigned long /* DesiredAccess */,
    const void* /* ObjectAttributes */,
    void* /* IoStatusBlock */,
    unsigned long /* ShareAccess */,
    unsigned long /* CreateDisposition */,
    unsigned long /* CreateOptions */,
    unsigned long /* NamedPipeType */,
    unsigned long /* ReadMode */,
    unsigned long /* CompletionMode */,
    unsigned long /* MaximumInstances */,
    unsigned long /* InboundQuota */,
    unsigned long /* OutboundQuota */,
    const unsigned long long* /* DefaultTimeout */)
{
    return kStatusNotImplemented;
}

// Data symbol referenced by the Rust code (import thunk table entry).
void* __imp_NtCreateNamedPipeFile = reinterpret_cast<void*>(&NtCreateNamedPipeFileStub);

} // extern "C"
