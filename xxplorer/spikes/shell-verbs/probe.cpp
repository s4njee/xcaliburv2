// WIN-S08: a disposable worker invoking an IExplorerCommand of the spike's own.
#include <windows.h>
#include <shellapi.h>
#include <shlobj.h>
#include <wrl.h>

#include <array>
#include <cstdio>
#include <cstdlib>
#include <cwchar>

using Microsoft::WRL::ComPtr;
using Microsoft::WRL::Make;
using Microsoft::WRL::RuntimeClass;
using Microsoft::WRL::RuntimeClassFlags;
using Microsoft::WRL::ClassicCom;

enum class Behavior { Report, Abort, Hang };

class Fixture final : public RuntimeClass<RuntimeClassFlags<ClassicCom>, IExplorerCommand> {
public:
    Fixture(Behavior behavior, const wchar_t* first, const wchar_t* second)
        : behavior_(behavior), expected_{first, second} {}

    HRESULT STDMETHODCALLTYPE GetTitle(IShellItemArray*, LPWSTR*) override { return E_NOTIMPL; }
    HRESULT STDMETHODCALLTYPE GetIcon(IShellItemArray*, LPWSTR*) override { return E_NOTIMPL; }
    HRESULT STDMETHODCALLTYPE GetToolTip(IShellItemArray*, LPWSTR*) override { return E_NOTIMPL; }
    HRESULT STDMETHODCALLTYPE GetCanonicalName(GUID*) override { return E_NOTIMPL; }
    HRESULT STDMETHODCALLTYPE GetState(IShellItemArray*, BOOL, EXPCMDSTATE* state) override {
        *state = ECS_ENABLED;
        return S_OK;
    }
    HRESULT STDMETHODCALLTYPE GetFlags(EXPCMDFLAGS* flags) override {
        *flags = ECF_DEFAULT;
        return S_OK;
    }
    HRESULT STDMETHODCALLTYPE EnumSubCommands(IEnumExplorerCommand**) override { return E_NOTIMPL; }

    HRESULT STDMETHODCALLTYPE Invoke(IShellItemArray* selection, IBindCtx*) override {
        DWORD count = 0;
        HRESULT result = selection->GetCount(&count);
        if (FAILED(result)) return result;
        if (count != expected_.size()) return E_INVALIDARG;
        for (DWORD i = 0; i < count; ++i) {
            ComPtr<IShellItem> item;
            result = selection->GetItemAt(i, &item);
            if (FAILED(result)) return result;
            PWSTR path = nullptr;
            result = item->GetDisplayName(SIGDN_FILESYSPATH, &path);
            if (FAILED(result)) return result;
            const bool matches = wcscmp(path, expected_[i]) == 0;
            CoTaskMemFree(path);
            if (!matches) return E_INVALIDARG;
        }
        std::puts("IExplorerCommand received both selected paths");
        std::fflush(stdout);
        if (behavior_ == Behavior::Abort) {
            _set_abort_behavior(0, _WRITE_ABORT_MSG | _CALL_REPORTFAULT);
            std::abort();
        }
        if (behavior_ == Behavior::Hang) Sleep(INFINITE);
        return S_OK;
    }

private:
    Behavior behavior_;
    std::array<const wchar_t*, 2> expected_;
};

HRESULT invoke(Behavior behavior, wchar_t** paths) {
    std::array<PIDLIST_ABSOLUTE, 2> ids{};
    HRESULT result = S_OK;
    for (size_t i = 0; i < ids.size() && SUCCEEDED(result); ++i) {
        result = SHParseDisplayName(paths[i], nullptr, &ids[i], 0, nullptr);
    }
    ComPtr<IShellItemArray> selection;
    if (SUCCEEDED(result)) {
        std::array<PCIDLIST_ABSOLUTE, 2> items{ids[0], ids[1]};
        result = SHCreateShellItemArrayFromIDLists(
            static_cast<UINT>(items.size()), items.data(), &selection);
    }
    for (auto id : ids) CoTaskMemFree(id);
    if (FAILED(result)) return result;

    const auto fixture = Make<Fixture>(behavior, paths[0], paths[1]);
    if (!fixture) return E_OUTOFMEMORY;
    ComPtr<IExplorerCommand> command;
    result = fixture.As(&command);
    if (FAILED(result)) return result;
    EXPCMDSTATE state = ECS_DISABLED;
    result = command->GetState(selection.Get(), FALSE, &state);
    if (FAILED(result)) return result;
    if (state != ECS_ENABLED) return E_FAIL;
    return command->Invoke(selection.Get(), nullptr);
}

int invoke_static(const wchar_t* key_name, const wchar_t* path) {
    HKEY key = nullptr;
    if (RegOpenKeyExW(HKEY_CURRENT_USER, key_name, 0, KEY_READ, &key) != ERROR_SUCCESS) return 6;
    SHELLEXECUTEINFOW launch{};
    launch.cbSize = sizeof(launch);
    launch.fMask = SEE_MASK_CLASSKEY | SEE_MASK_NOCLOSEPROCESS | SEE_MASK_FLAG_NO_UI | SEE_MASK_NOASYNC;
    launch.lpVerb = L"xxplorer-probe";
    launch.lpFile = path;
    launch.nShow = SW_HIDE;
    launch.hkeyClass = key;
    const BOOL started = ShellExecuteExW(&launch);
    RegCloseKey(key);
    if (!started || !launch.hProcess) return 7;
    DWORD exit = 8;
    if (WaitForSingleObject(launch.hProcess, 5000) == WAIT_OBJECT_0) {
        GetExitCodeProcess(launch.hProcess, &exit);
    }
    CloseHandle(launch.hProcess);
    return static_cast<int>(exit);
}

int wmain(int argc, wchar_t** argv) {
    if (argc == 3 && wcscmp(argv[1], L"static-target") == 0) {
        std::array<wchar_t, 32768> expected{};
        const DWORD length = GetEnvironmentVariableW(
            L"XXPLORER_VERB_PROBE_PATH", expected.data(), static_cast<DWORD>(expected.size()));
        return length && length < expected.size() && wcscmp(argv[2], expected.data()) == 0 ? 0 : 9;
    }
    if (argc != 4) return 2;
    SetErrorMode(SEM_FAILCRITICALERRORS | SEM_NOGPFAULTERRORBOX);
    const HRESULT initialized = CoInitializeEx(nullptr, COINIT_APARTMENTTHREADED);
    if (FAILED(initialized)) return 4;
    const HRESULT result = [&] {
        if (wcscmp(argv[1], L"static") == 0) return HRESULT_FROM_WIN32(invoke_static(argv[2], argv[3]));
        if (wcscmp(argv[1], L"report") == 0) return invoke(Behavior::Report, argv + 2);
        if (wcscmp(argv[1], L"abort") == 0) return invoke(Behavior::Abort, argv + 2);
        if (wcscmp(argv[1], L"hang") == 0) return invoke(Behavior::Hang, argv + 2);
        return E_INVALIDARG;
    }();
    CoUninitialize();
    if (FAILED(result)) {
        std::fprintf(stderr, "Invoke failed: 0x%08lX\n", static_cast<unsigned long>(result));
        return 5;
    }
    return 0;
}
