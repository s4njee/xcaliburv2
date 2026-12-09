#pragma once

#include <optional>

// Standalone HTTP(S) URL arguments select download mode instead of rsync.
std::optional<int> try_http_download(int argc, char** argv);
