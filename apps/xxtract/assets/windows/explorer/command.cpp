#include <windows.h>
#include <shobjidl.h>
#include <shlwapi.h>
#include <pathcch.h>
#include <propkey.h>
#include <wrl.h>

#include <algorithm>
#include <array>
#include <cstddef>
#include <cstdint>
#include <memory>
#include <new>
#include <string>
#include <string_view>
#include <type_traits>
#include <vector>

namespace {
using Microsoft::WRL::ClassicCom;
using Microsoft::WRL::ComPtr;
using Microsoft::WRL::InProc;
using Microsoft::WRL::Make;
using Microsoft::WRL::Module;
using Microsoft::WRL::RuntimeClass;
using Microsoft::WRL::RuntimeClassFlags;

#include "formats.h"

constexpr GUID command_id = {0xfb39f92e, 0xcb49, 0x4a7d, {0x99, 0x40, 0x45, 0xec, 0xa5, 0xda, 0x5c, 0x02}};
constexpr size_t max_frame = 1024 * 1024; // xx_winapi::instance_pipe::MAX_FRAME
constexpr DWORD max_paths = 4096;
constexpr size_t max_path_bytes = 65536; // xx_core::path_codec
HMODULE module_instance;

enum class Verb { menu, open, here, folder, choose, test, compress, zip, seven_zip, checksums };

// The DWORD and bit order are shared with xt_core::explorer.
constexpr DWORD command_bit(Verb verb) { return 1u << (static_cast<unsigned>(verb) - 1); }
constexpr DWORD archive_commands = command_bit(Verb::open) | command_bit(Verb::here) |
    command_bit(Verb::folder) | command_bit(Verb::choose) | command_bit(Verb::test);
constexpr DWORD creation_commands = command_bit(Verb::compress) | command_bit(Verb::zip) |
    command_bit(Verb::seven_zip);
constexpr DWORD checksum_command = command_bit(Verb::checksums);
constexpr DWORD checksum_preference = 1u << 30;

DWORD enabled_commands() {
    DWORD disabled{}, size{sizeof(disabled)};
    if (RegGetValueW(HKEY_CURRENT_USER, L"Software\\dev.xxtract.Xxtract\\Explorer", L"DisabledCommands",
                     RRF_RT_REG_DWORD, nullptr, &disabled, &size) != ERROR_SUCCESS) {
        disabled = 0;
    }
    if (!(disabled & checksum_preference)) disabled |= checksum_command;
    return (archive_commands | creation_commands | checksum_command) & ~disabled;
}

struct FreeString {
    void operator()(wchar_t* value) const { CoTaskMemFree(value); }
};

struct CloseHandleOnExit {
    void operator()(void* value) const {
        if (value && value != INVALID_HANDLE_VALUE) CloseHandle(value);
    }
};

using Handle = std::unique_ptr<void, CloseHandleOnExit>;

HRESULT last_error() { return HRESULT_FROM_WIN32(GetLastError()); }

template <typename Callback>
HRESULT com_call(Callback callback) noexcept {
    try {
        return callback();
    } catch (const std::bad_alloc&) {
        return E_OUTOFMEMORY;
    } catch (...) {
        return E_FAIL;
    }
}

HRESULT item_path(IShellItemArray* selection, DWORD index,
                  std::unique_ptr<wchar_t, FreeString>& path, DWORD* file_attributes = nullptr) {
    ComPtr<IShellItem> item;
    auto result = selection->GetItemAt(index, &item);
    if (FAILED(result)) return result;
    if (file_attributes) {
        // The Shell also presents archive files as folders. Use only cached
        // filesystem attributes from the item ID to detect real directories.
        *file_attributes = INVALID_FILE_ATTRIBUTES;
        ComPtr<IShellItem2> extended;
        ComPtr<IPropertyStore> properties;
        if (SUCCEEDED(item.As(&extended)) &&
            SUCCEEDED(extended->GetPropertyStoreForKeys(
                &PKEY_FileAttributes, 1, GPS_FASTPROPERTIESONLY, IID_PPV_ARGS(&properties)))) {
            PROPVARIANT attributes{};
            if (SUCCEEDED(properties->GetValue(PKEY_FileAttributes, &attributes)) &&
                attributes.vt == VT_UI4) {
                *file_attributes = attributes.ulVal;
            }
            PropVariantClear(&attributes);
        }
    }
    wchar_t* value = nullptr;
    result = item->GetDisplayName(SIGDN_FILESYSPATH, &value);
    path.reset(value);
    return result;
}

bool readable_extension(std::wstring_view suffix) {
    std::wstring_view remaining{archive_extensions};
    while (!remaining.empty()) {
        const auto separator = remaining.find(L';');
        const auto extension = remaining.substr(0, separator);
        if (suffix.size() == extension.size() &&
            CompareStringOrdinal(suffix.data(), static_cast<int>(suffix.size()), extension.data(),
                                 static_cast<int>(extension.size()), TRUE) == CSTR_EQUAL) {
            return true;
        }
        if (separator == remaining.npos) break;
        remaining.remove_prefix(separator + 1);
    }
    return false;
}

std::wstring_view extension(std::wstring_view path) {
    const auto dot = path.find_last_of(L".\\/");
    return dot != path.npos && path[dot] == L'.' ? path.substr(dot) : std::wstring_view{};
}

bool digits(std::wstring_view value) {
    return !value.empty() && value.find_first_not_of(L"0123456789") == value.npos;
}

bool archive_name(std::wstring_view path) {
    const auto suffix = extension(path);
    if (readable_extension(suffix)) return true;
    if (suffix.size() < 4) return false;
    const auto number = suffix.substr(2);
    const auto letter = suffix[1] | 0x20;
    // Split ZIPs and old-style RAR volumes have numbered extensions of their own.
    if (digits(number)) {
        if (letter == L'z' && number.find_first_not_of(L'0') != number.npos) {
            return readable_extension(L".zip");
        }
        if (letter >= L'r' && letter < L'z' && number.size() == 2) {
            return readable_extension(L".rar");
        }
    }
    // Do not register arbitrary .001 files. A readable format in front of the number
    // is enough to offer the commands; the app checks the actual set.
    const auto numeric = suffix.substr(1);
    return digits(numeric) && numeric.find_first_not_of(L'0') != numeric.npos &&
        readable_extension(extension(path.substr(0, path.size() - suffix.size())));
}

std::wstring archive_folder_title(IShellItemArray* selection) {
    std::unique_ptr<wchar_t, FreeString> path;
    if (FAILED(item_path(selection, 0, path))) return {};
    std::wstring_view name(path.get());
    const auto slash = name.find_last_of(L"\\/");
    if (slash != name.npos) name.remove_prefix(slash + 1);
    auto suffix = name.find_last_of(L'.');
    if (suffix == name.npos) return {};
    if (!readable_extension(name.substr(suffix))) return {};
    const auto possible_part = extension(name.substr(0, suffix));
    if (possible_part.size() > 5 && digits(possible_part.substr(5)) &&
        CompareStringOrdinal(possible_part.data(), 5, L".part", 5, TRUE) == CSTR_EQUAL &&
        CompareStringOrdinal(name.data() + suffix, static_cast<int>(name.size() - suffix),
                             L".rar", 4, TRUE) == CSTR_EQUAL) {
        suffix -= possible_part.size();
    }
    constexpr std::wstring_view tar = L".tar";
    if (suffix > tar.size() &&
        CompareStringOrdinal(name.data() + suffix - tar.size(), static_cast<int>(tar.size()),
                             tar.data(), static_cast<int>(tar.size()), TRUE) == CSTR_EQUAL) {
        const auto filter = name.substr(suffix);
        constexpr std::array filters{L".gz", L".bz2", L".bz3", L".xz", L".zst", L".zstd", L".lz4", L".lzma"};
        for (std::wstring_view candidate : filters) {
            if (filter.size() == candidate.size() &&
                CompareStringOrdinal(filter.data(), static_cast<int>(filter.size()), candidate.data(),
                                     static_cast<int>(candidate.size()), TRUE) == CSTR_EQUAL) {
                suffix -= tar.size();
                break;
            }
        }
    }
    const auto stem = name.substr(0, suffix);
    // Use a generic label for unusual names. The app chooses the final safe
    // spelling and resolves collisions at extraction time.
    if (stem.empty() || stem.size() > 48 || stem.back() == L' ' ||
        stem.find_first_not_of(L"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789 -_") != stem.npos) {
        return {};
    }
    constexpr std::array reserved{L"CON", L"PRN", L"AUX", L"NUL", L"COM", L"LPT"};
    for (std::wstring_view prefix : reserved) {
        if (stem.size() >= prefix.size() && CompareStringOrdinal(stem.data(), static_cast<int>(prefix.size()),
                prefix.data(), static_cast<int>(prefix.size()), TRUE) == CSTR_EQUAL) {
            return {};
        }
    }
    return L"Extract to " + std::wstring(stem) + L"\\";
}

std::wstring_view leaf_name(std::wstring_view path) {
    const auto separator = path.find_last_of(L"\\/");
    return separator == path.npos ? path : path.substr(separator + 1);
}

std::wstring quick_archive_title(IShellItemArray* selection, DWORD count, const wchar_t* suffix) {
    // Match the initial suggestion in xt_core::archive_output::quick_archive_path.
    // The application checks the real destination and identities before offering a write.
    std::unique_ptr<wchar_t, FreeString> first;
    DWORD attributes{};
    if (FAILED(item_path(selection, 0, first, count == 1 ? &attributes : nullptr))) return {};
    const wchar_t* root_end = nullptr;
    if (FAILED(PathCchSkipRoot(first.get(), &root_end)) || !*root_end) return {};
    const std::wstring_view path(first.get());
    const auto leaf = leaf_name(path);
    if (leaf.empty()) return {};
    const auto parent = path.substr(0, path.size() - leaf.size());
    auto stem = leaf;
    if (count > 1) {
        const auto root_length = static_cast<size_t>(root_end - first.get());
        if (parent.size() <= root_length) return {};
        stem = leaf_name(parent.substr(0, parent.size() - 1));
    } else {
        if (attributes == INVALID_FILE_ATTRIBUTES || (attributes & FILE_ATTRIBUTE_REPARSE_POINT)) return {};
        if (!(attributes & FILE_ATTRIBUTE_DIRECTORY)) {
            const auto dot = leaf.find_last_of(L'.');
            if (dot != 0 && dot != leaf.npos) stem = leaf.substr(0, dot);
        }
    }
    // Keep menu accelerators and control characters out of these display-only labels.
    if (stem.empty() || stem.size() > 120 || stem.find(L'&') != stem.npos ||
        std::any_of(stem.begin(), stem.end(), [](wchar_t ch) { return ch < L' '; })) return {};

    const auto name = std::wstring(stem) + suffix;
    const auto is_output = [&](std::wstring_view selected) {
        return CompareStringOrdinal(selected.data(), static_cast<int>(selected.size()),
                                    name.c_str(), static_cast<int>(name.size()), TRUE) == CSTR_EQUAL;
    };
    if (is_output(leaf)) return {};
    for (DWORD index = 1; index < count; ++index) {
        std::unique_ptr<wchar_t, FreeString> item;
        if (FAILED(item_path(selection, index, item))) return {};
        const std::wstring_view other(item.get());
        const auto other_leaf = leaf_name(other);
        if (other_leaf.empty() || other.substr(0, other.size() - other_leaf.size()) != parent ||
            is_output(other_leaf)) return {};
    }
    return L"Add to " + name;
}

HRESULT executable_path(std::wstring& path) {
    path.resize(32768);
    const auto length = GetModuleFileNameW(module_instance, path.data(), static_cast<DWORD>(path.size()));
    if (length == 0 || length == path.size()) return last_error();
    path.resize(length);
    const auto slash = path.find_last_of(L"\\/");
    if (slash == path.npos) return E_FAIL;
    path.replace(slash + 1, path.npos, L"xxtract.exe");
    return S_OK;
}

void append_u32(std::vector<std::uint8_t>& bytes, std::uint32_t value) {
    for (unsigned shift = 0; shift < 32; shift += 8) {
        bytes.push_back(static_cast<std::uint8_t>(value >> shift));
    }
}

HRESULT selection_frame(IShellItemArray* selection, std::vector<std::uint8_t>& frame) {
    if (!selection) return E_INVALIDARG;
    DWORD count{};
    auto result = selection->GetCount(&count);
    if (FAILED(result)) return result;
    if (!count || count > max_paths) return HRESULT_FROM_WIN32(ERROR_BUFFER_OVERFLOW);
    frame = {'X', 'X', 'L', 1};
    append_u32(frame, count);
    for (DWORD index = 0; index < count; ++index) {
        std::unique_ptr<wchar_t, FreeString> path;
        result = item_path(selection, index, path);
        if (FAILED(result)) return result;
        const std::wstring_view value(path.get());
        const size_t size = value.size() * sizeof(wchar_t);
        constexpr std::array<std::uint8_t, 5> header = {'X', 'X', 'P', 1, 2};
        if (!size || size > max_path_bytes || frame.size() + header.size() + 4 + size > max_frame) {
            return HRESULT_FROM_WIN32(ERROR_BUFFER_OVERFLOW);
        }
        frame.insert(frame.end(), header.begin(), header.end());
        append_u32(frame, static_cast<std::uint32_t>(size));
        const auto first = reinterpret_cast<const std::uint8_t*>(value.data());
        frame.insert(frame.end(), first, first + size);
    }
    return S_OK;
}

HRESULT launch(Verb verb, IShellItemArray* selection) {
    std::vector<std::uint8_t> frame;
    auto result = selection_frame(selection, frame);
    if (FAILED(result)) return result;

    std::wstring executable;
    result = executable_path(executable);
    if (FAILED(result)) return result;

    // Create a private input handle and let the child inherit only the
    // three handles listed in STARTUPINFOEX. No path data goes in argv.
    std::wstring temporary(32768, L'\0');
    const auto length = GetTempPath2W(static_cast<DWORD>(temporary.size()), temporary.data());
    if (length == 0 || length >= temporary.size()) return last_error();
    temporary.resize(length);
    GUID nonce;
    result = CoCreateGuid(&nonce);
    if (FAILED(result)) return result;
    wchar_t nonce_text[39];
    if (!StringFromGUID2(nonce, nonce_text, ARRAYSIZE(nonce_text))) return E_FAIL;
    temporary.append(L"xxtract-").append(nonce_text).append(L".selection");
    SECURITY_ATTRIBUTES inheritable{sizeof(inheritable), nullptr, TRUE};
    Handle input(CreateFileW(temporary.c_str(), GENERIC_READ | GENERIC_WRITE, 0, &inheritable,
                             CREATE_NEW, FILE_ATTRIBUTE_TEMPORARY | FILE_FLAG_DELETE_ON_CLOSE,
                             nullptr));
    if (input.get() == INVALID_HANDLE_VALUE) return last_error();
    DWORD written{};
    if (!WriteFile(input.get(), frame.data(), static_cast<DWORD>(frame.size()), &written, nullptr)) {
        return last_error();
    }
    if (written != frame.size()) return HRESULT_FROM_WIN32(ERROR_WRITE_FAULT);
    if (!SetFilePointerEx(input.get(), LARGE_INTEGER{}, nullptr, FILE_BEGIN)) return last_error();
    Handle output(CreateFileW(L"NUL", GENERIC_WRITE, FILE_SHARE_READ | FILE_SHARE_WRITE,
                              &inheritable, OPEN_EXISTING, 0, nullptr));
    if (output.get() == INVALID_HANDLE_VALUE) return last_error();

    SIZE_T attribute_bytes{};
    InitializeProcThreadAttributeList(nullptr, 1, 0, &attribute_bytes);
    if (attribute_bytes == 0) return last_error();
    auto storage = std::make_unique<std::byte[]>(attribute_bytes);
    auto attributes = reinterpret_cast<LPPROC_THREAD_ATTRIBUTE_LIST>(storage.get());
    if (!InitializeProcThreadAttributeList(attributes, 1, 0, &attribute_bytes)) return last_error();
    std::unique_ptr<std::remove_pointer_t<LPPROC_THREAD_ATTRIBUTE_LIST>,
                    decltype(&DeleteProcThreadAttributeList)>
        attribute_guard(attributes, DeleteProcThreadAttributeList);
    HANDLE handles[] = {input.get(), output.get()};
    if (!UpdateProcThreadAttribute(attributes, 0, PROC_THREAD_ATTRIBUTE_HANDLE_LIST, handles,
                                   sizeof(handles), nullptr, nullptr)) {
        return last_error();
    }
    STARTUPINFOEXW start{};
    start.StartupInfo.cb = sizeof(start);
    start.StartupInfo.dwFlags = STARTF_USESTDHANDLES;
    start.StartupInfo.hStdInput = input.get();
    start.StartupInfo.hStdOutput = output.get();
    start.StartupInfo.hStdError = output.get();
    start.lpAttributeList = attributes;
    PROCESS_INFORMATION process{};
    constexpr std::array actions{L"", L"open", L"extract-here", L"extract-to-folder", L"extract-to",
                                 L"test", L"compress", L"compress-zip", L"compress-7z", L"checksums"};
    const auto action = actions[static_cast<size_t>(verb)];
    std::wstring command_line = L"\"" + executable + L"\" --explorer " + action;
    if (!CreateProcessW(executable.c_str(), command_line.data(), nullptr, nullptr, TRUE,
                        EXTENDED_STARTUPINFO_PRESENT | CREATE_NO_WINDOW, nullptr, nullptr,
                        &start.StartupInfo, &process)) {
        return last_error();
    }
    AllowSetForegroundWindow(process.dwProcessId);
    CloseHandle(process.hThread);
    CloseHandle(process.hProcess);
    return S_OK;
}

class Command final : public RuntimeClass<RuntimeClassFlags<ClassicCom>, IExplorerCommand> {
public:
    explicit Command(Verb verb) : verb_(verb) {}

    IFACEMETHODIMP GetTitle(IShellItemArray* selection, wchar_t** title) override {
        constexpr std::array labels{L"xxtract", L"Open archive", L"Extract here",
                                    L"Extract to archive folder", L"Extract to…", L"Test archive",
                                    L"Add to archive…", L"Add to ZIP", L"Add to 7z", L"SHA-256 checksums…"};
        DWORD count{};
        if (selection && SUCCEEDED(selection->GetCount(&count)) && count && count <= max_paths) {
            if (verb_ == Verb::zip || verb_ == Verb::seven_zip) {
                return com_call([&] {
                    const auto label = quick_archive_title(selection, count, verb_ == Verb::zip ? L".zip" : L".7z");
                    return SHStrDupW(label.empty() ? labels[static_cast<size_t>(verb_)] : label.c_str(), title);
                });
            }
            if (count > 1) {
                if (verb_ == Verb::folder) return SHStrDupW(L"Extract each to its own folder", title);
                if (verb_ == Verb::open) return SHStrDupW(L"Open archives", title);
                if (verb_ == Verb::test) return SHStrDupW(L"Test archives", title);
            } else if (count == 1 && verb_ == Verb::folder) {
                return com_call([&] {
                    const auto label = archive_folder_title(selection);
                    return SHStrDupW(label.empty() ? labels[static_cast<size_t>(verb_)] : label.c_str(), title);
                });
            }
        }
        return SHStrDupW(labels[static_cast<size_t>(verb_)], title);
    }

    IFACEMETHODIMP GetIcon(IShellItemArray*, wchar_t** icon) override {
        *icon = nullptr;
        if (verb_ != Verb::menu) return E_NOTIMPL;
        return com_call([&] {
            std::wstring path;
            const auto result = executable_path(path);
            if (FAILED(result)) return result;
            return SHStrDupW((L"\"" + path + L"\",0").c_str(), icon);
        });
    }

    IFACEMETHODIMP GetToolTip(IShellItemArray*, wchar_t** text) override {
        *text = nullptr;
        return E_NOTIMPL;
    }

    IFACEMETHODIMP GetCanonicalName(GUID* id) override {
        *id = command_id;
        id->Data4[7] += static_cast<unsigned char>(verb_);
        return S_OK;
    }

    IFACEMETHODIMP GetState(IShellItemArray* selection, BOOL, EXPCMDSTATE* state) override {
        *state = ECS_HIDDEN;
        const auto enabled = enabled_commands();
        const auto candidates = verb_ == Verb::menu ? enabled : enabled & command_bit(verb_);
        DWORD count{};
        if (!candidates || !selection || FAILED(selection->GetCount(&count)) || !count || count > max_paths) {
            return S_OK;
        }
        if ((candidates & (creation_commands | checksum_command)) || verb_ == Verb::menu) {
            SFGAOF attributes{};
            if (FAILED(selection->GetAttributes(SIATTRIBFLAGS_AND, SFGAO_FILESYSTEM, &attributes)) ||
                !(attributes & SFGAO_FILESYSTEM)) {
                return S_OK;
            }
            if (candidates & creation_commands) {
                *state = ECS_ENABLED;
                return S_OK;
            }
        }
        bool archives = (candidates & archive_commands) != 0;
        bool files = (candidates & checksum_command) != 0;
        for (DWORD index = 0; index < count; ++index) {
            std::unique_ptr<wchar_t, FreeString> path;
            DWORD attributes{};
            if (FAILED(item_path(selection, index, path, &attributes))) return S_OK;
            const bool directory = attributes != INVALID_FILE_ATTRIBUTES && (attributes & FILE_ATTRIBUTE_DIRECTORY);
            archives = archives && !directory && archive_name(path.get());
            files = files && attributes != INVALID_FILE_ATTRIBUTES && !directory;
            if (!archives && !files) return S_OK;
        }
        *state = ECS_ENABLED;
        return S_OK;
    }

    IFACEMETHODIMP Invoke(IShellItemArray* selection, IBindCtx*) override {
        if (verb_ == Verb::menu) return E_NOTIMPL;
        if (!(enabled_commands() & command_bit(verb_))) return HRESULT_FROM_WIN32(ERROR_CANCELLED);
        return com_call([&] { return launch(verb_, selection); });
    }

    IFACEMETHODIMP GetFlags(EXPCMDFLAGS* flags) override {
        *flags = verb_ == Verb::menu ? ECF_HASSUBCOMMANDS : ECF_DEFAULT;
        return S_OK;
    }

    IFACEMETHODIMP EnumSubCommands(IEnumExplorerCommand** commands) override;

private:
    Verb verb_;
};

class Commands final : public RuntimeClass<RuntimeClassFlags<ClassicCom>, IEnumExplorerCommand> {
public:
    explicit Commands(size_t index) : index_(index) {}

    IFACEMETHODIMP Next(ULONG count, IExplorerCommand** commands, ULONG* fetched) override {
        if (!commands || (!fetched && count != 1)) return E_POINTER;
        if (fetched) *fetched = 0;
        ULONG found{};
        while (found < count && index_ < verbs_.size()) {
            auto command = Make<Command>(verbs_[index_]);
            if (!command) {
                for (ULONG i = 0; i < found; ++i) commands[i]->Release();
                index_ -= found;
                return E_OUTOFMEMORY;
            }
            commands[found++] = command.Detach();
            ++index_;
        }
        if (fetched) *fetched = found;
        return found == count ? S_OK : S_FALSE;
    }

    IFACEMETHODIMP Skip(ULONG count) override {
        const auto skipped = (std::min)(static_cast<size_t>(count), verbs_.size() - index_);
        index_ += skipped;
        return skipped == count ? S_OK : S_FALSE;
    }

    IFACEMETHODIMP Reset() override {
        index_ = 0;
        return S_OK;
    }

    IFACEMETHODIMP Clone(IEnumExplorerCommand** copy) override {
        *copy = nullptr;
        auto commands = Make<Commands>(index_);
        return commands ? commands.CopyTo(copy) : E_OUTOFMEMORY;
    }

private:
    static constexpr std::array verbs_{Verb::open, Verb::here, Verb::folder, Verb::choose,
                                        Verb::test, Verb::compress, Verb::zip, Verb::seven_zip,
                                        Verb::checksums};
    size_t index_;
};

HRESULT Command::EnumSubCommands(IEnumExplorerCommand** commands) {
    *commands = nullptr;
    if (verb_ != Verb::menu) return E_NOTIMPL;
    auto enumeration = Make<Commands>(0u);
    return enumeration ? enumeration.CopyTo(commands) : E_OUTOFMEMORY;
}

class Factory final : public RuntimeClass<RuntimeClassFlags<ClassicCom>, IClassFactory> {
public:
    IFACEMETHODIMP CreateInstance(IUnknown* outer, REFIID iid, void** result) override {
        *result = nullptr;
        if (outer) return CLASS_E_NOAGGREGATION;
        auto command = Make<Command>(Verb::menu);
        return command ? command.CopyTo(iid, result) : E_OUTOFMEMORY;
    }

    IFACEMETHODIMP LockServer(BOOL lock) override {
        auto& module = Module<InProc>::GetModule();
        if (lock) module.IncrementObjectCount();
        else module.DecrementObjectCount();
        return S_OK;
    }
};
} // namespace

extern "C" BOOL WINAPI DllMain(HINSTANCE module, DWORD reason, void*) {
    if (reason == DLL_PROCESS_ATTACH) module_instance = module;
    return TRUE;
}

STDAPI DllGetClassObject(REFCLSID clsid, REFIID iid, void** result) {
    *result = nullptr;
    if (!(clsid == command_id)) return CLASS_E_CLASSNOTAVAILABLE;
    Module<InProc>::GetModule();
    auto factory = Make<Factory>();
    return factory ? factory.CopyTo(iid, result) : E_OUTOFMEMORY;
}

STDAPI DllCanUnloadNow() {
    return Module<InProc>::GetModule().GetObjectCount() == 0 ? S_OK : S_FALSE;
}
