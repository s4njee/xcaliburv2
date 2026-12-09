#pragma once
#include "app_json.h"
#include <string>
int install_remote(const std::string& host, bool force);
int deploy_remote(const std::string& host, bool force);

namespace app_install {
constexpr unsigned long long max_artifact_bytes = 128ULL * 1024 * 1024;
struct Request {
  bool install = false;
  std::string artifact_path, artifact, version, sha256, expected_sha256, expected_path;
  unsigned long long size = 0;
};
Request parse(const app_json::Value& request);
std::string command(const Request& request);
}
