#pragma once

#include <optional>

// Raw, local block copy. This command is deliberately separate from rsync parsing
// and transfer setup: its destination may be a whole disk rather than a file.
int run_dd(int argc, char** argv);

// Shorthand imaging mode when one of two positional paths is a disk device.
std::optional<int> try_disk_copy(int argc, char** argv);

// Internal endpoints for a checked Zstandard backup stream over SSH.
int run_disk_backup_peer(bool send, int argc, char** argv);
int run_folder_archive_peer(bool send, int argc, char** argv);
