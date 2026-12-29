// Exercise the same exported factory and IShellItemArray used by File Explorer.
// Pass a DLL path, a visible child command index (or -1 to list), then file paths.
// Use --directory PATH in place of file paths to exercise large selections.
// Use --cloud-placeholder NEW_DIRECTORY to list commands for a dehydrated archive.
// An optional --preferences-prefix KEY before the paths isolates HKCU in this process.
#include <windows.h>
#include <winternl.h>
#include <cfapi.h>
#include <shlobj.h>
#include <wrl/client.h>

#include <algorithm>
#include <atomic>
#include <cstddef>
#include <cstdio>
#include <cstdlib>
#include <filesystem>
#include <iterator>
#include <memory>
#include <string>
#include <string_view>
#include <vector>

namespace {
using Microsoft::WRL::ComPtr;

constexpr GUID command_id = {0xfb39f92e, 0xcb49, 0x4a7d, {0x99, 0x40, 0x45, 0xec, 0xa5, 0xda, 0x5c, 0x02}};

struct UserRegistryOverride {
    HKEY key{};
    HRESULT apply(const wchar_t* prefix) {
        const auto status = RegOpenKeyExW(HKEY_CURRENT_USER, prefix, 0, KEY_READ, &key);
        return HRESULT_FROM_WIN32(status == ERROR_SUCCESS ? RegOverridePredefKey(HKEY_CURRENT_USER, key) : status);
    }
    ~UserRegistryOverride() {
        if (key) {
            RegOverridePredefKey(HKEY_CURRENT_USER, nullptr);
            RegCloseKey(key);
        }
    }
};

HRESULT exercise(const wchar_t* dll, long chosen, int count, wchar_t** names, const wchar_t* prefix) {
    using GetFactory = HRESULT(WINAPI*)(REFCLSID, REFIID, void**);
    const auto library = LoadLibraryExW(dll, nullptr, LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR | LOAD_LIBRARY_SEARCH_SYSTEM32);
    if (!library) return HRESULT_FROM_WIN32(GetLastError());
    std::unique_ptr<std::remove_pointer_t<HMODULE>, decltype(&FreeLibrary)> loaded(library, FreeLibrary);
#pragma warning(suppress : 4191) // GetProcAddress returns the documented DllGetClassObject signature.
    auto get_factory = reinterpret_cast<GetFactory>(GetProcAddress(library, "DllGetClassObject"));
    if (!get_factory) return HRESULT_FROM_WIN32(GetLastError());
    ComPtr<IClassFactory> factory;
    auto result = get_factory(command_id, IID_PPV_ARGS(&factory));
    if (FAILED(result)) return result;
    ComPtr<IExplorerCommand> root;
    result = factory->CreateInstance(nullptr, IID_PPV_ARGS(&root));
    if (FAILED(result)) return result;

    using ItemId = std::unique_ptr<void, decltype(&CoTaskMemFree)>;
    std::vector<ItemId> identities;
    std::vector<PCIDLIST_ABSOLUTE> borrowed;
    for (int index = 0; index < count; ++index) {
        PIDLIST_ABSOLUTE item{};
        result = SHParseDisplayName(names[index], nullptr, &item, 0, nullptr);
        if (FAILED(result)) return result;
        identities.emplace_back(item, CoTaskMemFree);
        borrowed.push_back(item);
    }
    ComPtr<IShellItemArray> selection;
    result = SHCreateShellItemArrayFromIDLists(static_cast<UINT>(count), borrowed.data(), &selection);
    if (FAILED(result)) return result;
    UserRegistryOverride registry;
    if (prefix) {
        result = registry.apply(prefix);
        if (FAILED(result)) return result;
    }
    EXPCMDSTATE state{};
    result = root->GetState(selection.Get(), FALSE, &state);
    if (FAILED(result)) return result;
    if (state != ECS_ENABLED) return chosen < 0 && state == ECS_HIDDEN ? S_OK : E_FAIL;
    ComPtr<IEnumExplorerCommand> children;
    result = root->EnumSubCommands(&children);
    if (FAILED(result)) return result;
    long visible = 0;
    for (;;) {
        ComPtr<IExplorerCommand> child;
        result = children->Next(1, &child, nullptr);
        if (result != S_OK) break;
        result = child->GetState(selection.Get(), FALSE, &state);
        if (FAILED(result)) return result;
        if (state == ECS_HIDDEN) continue;
        if (state != ECS_ENABLED) return E_FAIL;
        wchar_t* label{};
        result = child->GetTitle(selection.Get(), &label);
        if (FAILED(result)) return result;
        const auto length = WideCharToMultiByte(CP_UTF8, WC_ERR_INVALID_CHARS, label, -1,
                                                nullptr, 0, nullptr, nullptr);
        std::string utf8(length, '\0');
        const auto written = length ?
            WideCharToMultiByte(CP_UTF8, WC_ERR_INVALID_CHARS, label, -1,
                                utf8.data(), length, nullptr, nullptr) : 0;
        CoTaskMemFree(label);
        if (!written) return E_FAIL;
        printf("%ld %s\n", visible, utf8.c_str());
        if (visible++ == chosen) return child->Invoke(selection.Get(), nullptr);
    }
    if (FAILED(result)) return result;
    if (!visible) return E_FAIL; // A visible root must have a visible command.
    return chosen < 0 ? S_OK : E_INVALIDARG;
}

// The smallest valid empty ZIP, with only the end-of-central-directory record.
constexpr unsigned char archive_bytes[22]{0x50, 0x4b, 0x05, 0x06};
constexpr wchar_t cloud_archive_name[]{L"Cloud.zip"};

struct CloudFixture {
    const wchar_t* root;
    CF_CONNECTION_KEY connection{};
    bool registered = false;
    bool connected = false;
    std::atomic<unsigned> fetches{0};

    ~CloudFixture() {
        unregister();
        RemoveDirectoryW(root);
    }

    HRESULT unregister() {
        if (connected) {
            const auto result = CfDisconnectSyncRoot(connection);
            if (FAILED(result)) return result;
            connected = false;
        }
        if (registered) {
            const auto result = CfUnregisterSyncRoot(root);
            if (FAILED(result)) return result;
            registered = false;
        }
        return S_OK;
    }

    static void CALLBACK fetch(const CF_CALLBACK_INFO* info, const CF_CALLBACK_PARAMETERS*) {
        auto& fixture = *static_cast<CloudFixture*>(info->CallbackContext);
        ++fixture.fetches;
        CF_OPERATION_INFO operation{};
        operation.StructSize = sizeof(operation);
        operation.Type = CF_OPERATION_TYPE_TRANSFER_DATA;
        operation.ConnectionKey = info->ConnectionKey;
        operation.TransferKey = info->TransferKey;
        operation.RequestKey = info->RequestKey;
        CF_OPERATION_PARAMETERS transfer{};
        transfer.ParamSize = static_cast<ULONG>(offsetof(CF_OPERATION_PARAMETERS, TransferData) +
                                                sizeof(transfer.TransferData));
        transfer.TransferData.Length.QuadPart = sizeof(archive_bytes);
        transfer.TransferData.Buffer = archive_bytes;
        CfExecute(&operation, &transfer);
    }

    HRESULT prepare() {
        CF_SYNC_REGISTRATION registration{};
        registration.StructSize = sizeof(registration);
        registration.ProviderName = L"xxtract Cloud Files smoke test";
        registration.ProviderVersion = L"1";
        CF_SYNC_POLICIES policies{};
        policies.StructSize = sizeof(policies);
        policies.Hydration.Primary = CF_HYDRATION_POLICY_FULL;
        policies.Population.Primary = CF_POPULATION_POLICY_ALWAYS_FULL;
        auto result = CfRegisterSyncRoot(root, &registration, &policies, CF_REGISTER_FLAG_NONE);
        if (FAILED(result)) return result;
        registered = true;
        CF_PLACEHOLDER_CREATE_INFO entry{};
        entry.RelativeFileName = cloud_archive_name;
        entry.FsMetadata.BasicInfo.FileAttributes = FILE_ATTRIBUTE_ARCHIVE;
        entry.FsMetadata.FileSize.QuadPart = sizeof(archive_bytes);
        constexpr char identity[] = "offline-archive";
        entry.FileIdentity = identity;
        entry.FileIdentityLength = sizeof(identity);
        result = CfCreatePlaceholders(root, &entry, 1, CF_CREATE_FLAG_STOP_ON_ERROR, nullptr);
        return FAILED(result) ? result : entry.Result;
    }

    HRESULT connect() {
        static const CF_CALLBACK_REGISTRATION callbacks[] = {
            {CF_CALLBACK_TYPE_FETCH_DATA, fetch}, CF_CALLBACK_REGISTRATION_END
        };
        const auto result = CfConnectSyncRoot(root, callbacks, this, CF_CONNECT_FLAG_NONE, &connection);
        connected = SUCCEEDED(result);
        return result;
    }
};

HRESULT read_cloud_archive(const wchar_t* path) {
    const auto handle = CreateFileW(path, GENERIC_READ, FILE_SHARE_READ, nullptr, OPEN_EXISTING, 0, nullptr);
    if (handle == INVALID_HANDLE_VALUE) return HRESULT_FROM_WIN32(GetLastError());
    unsigned char content[sizeof(archive_bytes)]{};
    DWORD count = 0;
    const auto read = ReadFile(handle, content, sizeof(content), &count, nullptr);
    const auto error = read ? ERROR_SUCCESS : GetLastError();
    CloseHandle(handle);
    if (!read) return HRESULT_FROM_WIN32(error);
    return count == sizeof(content) &&
        std::equal(std::begin(content), std::end(content), std::begin(archive_bytes)) ? S_OK : E_FAIL;
}

HRESULT exercise_cloud_placeholder(const wchar_t* dll, const wchar_t* root, const wchar_t* prefix) {
    // Own an empty test directory before registering it. Unregistration may delete placeholders.
    std::filesystem::path directory(root);
    directory.make_preferred();
    if (!CreateDirectoryW(directory.c_str(), nullptr)) return HRESULT_FROM_WIN32(GetLastError());
    CloudFixture fixture{directory.c_str()};
    auto result = fixture.prepare();
    if (FAILED(result)) return result;
    auto file = (directory / cloud_archive_name).wstring();
    result = read_cloud_archive(file.c_str());
    if (result != HRESULT_FROM_WIN32(ERROR_CLOUD_FILE_PROVIDER_NOT_RUNNING)) {
        fwprintf(stderr, L"Reading the disconnected placeholder returned 0x%08lX.\n",
                 static_cast<unsigned long>(result));
        return E_FAIL;
    }
    result = fixture.connect();
    if (FAILED(result)) return result;
    WIN32_FIND_DATAW data{};
    const auto found = FindFirstFileW(file.c_str(), &data);
    if (found == INVALID_HANDLE_VALUE) return HRESULT_FROM_WIN32(GetLastError());
    FindClose(found);
    if (!(CfGetPlaceholderStateFromFindData(&data) & CF_PLACEHOLDER_STATE_PARTIALLY_ON_DISK)) {
        fwprintf(stderr, L"The archive was not a dehydrated placeholder before menu discovery.\n");
        return E_FAIL;
    }
    auto path = file.data();
    result = exercise(dll, -1, 1, &path, prefix);
    if (FAILED(result)) return result;
    if (fixture.fetches.load() != 0) {
        fwprintf(stderr, L"Explorer menu discovery requested cloud archive data.\n");
        return E_FAIL;
    }
    // A deliberate data read must reach the provider, proving the callback was live.
    result = read_cloud_archive(path);
    if (FAILED(result)) return result;
    if (!fixture.fetches.load()) {
        fwprintf(stderr, L"The control read did not fetch the expected cloud archive data.\n");
        return E_FAIL;
    }
    // The control read can leave a local copy after unregistration.
    if (!DeleteFileW(path)) return HRESULT_FROM_WIN32(GetLastError());
    return fixture.unregister();
}
} // namespace

int wmain(int argc, wchar_t** argv) {
    if (argc < 4) return 2;
    int first_path = 3;
    const wchar_t* prefix = nullptr;
    if (std::wstring_view(argv[first_path]) == L"--preferences-prefix") {
        if (argc < 6) return 2;
        prefix = argv[first_path + 1];
        first_path += 2;
    }
    std::vector<std::wstring> entries;
    std::vector<wchar_t*> paths;
    const auto chosen = wcstol(argv[2], nullptr, 10);
    const bool cloud = argc == first_path + 2 && std::wstring_view(argv[first_path]) == L"--cloud-placeholder";
    if (cloud && chosen != -1) return 2;
    if (argc == first_path + 2 && std::wstring_view(argv[first_path]) == L"--directory") {
        std::error_code error;
        for (std::filesystem::directory_iterator entry(argv[first_path + 1], error), end;
             !error && entry != end; entry.increment(error)) {
            entries.push_back(entry->path().wstring());
        }
        if (error) {
            fwprintf(stderr, L"Could not enumerate the selection directory: %d\n", error.value());
            return 1;
        }
        std::sort(entries.begin(), entries.end());
        for (auto& entry : entries) paths.push_back(entry.data());
    } else {
        paths.assign(argv + first_path, argv + argc);
    }
    const auto com = CoInitializeEx(nullptr, COINIT_APARTMENTTHREADED);
    if (FAILED(com)) return 1;
    const auto result = cloud ? exercise_cloud_placeholder(argv[1], argv[first_path + 1], prefix)
        : exercise(argv[1], chosen, static_cast<int>(paths.size()), paths.data(), prefix);
    CoUninitialize();
    if (FAILED(result)) fwprintf(stderr, L"Shell command failed: 0x%08lX\n", static_cast<unsigned long>(result));
    return FAILED(result) ? 1 : 0;
}
