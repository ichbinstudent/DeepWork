/* Minimal Win32 GUI helper for windows-e2e.ps1: shows a window, writes argv[1]
 * when shown, and writes argv[2] when asked to close via WM_CLOSE. */
#define UNICODE
#define _UNICODE
#include <windows.h>
#include <shellapi.h>

static LPCWSTR asked_path;

static void write_marker(LPCWSTR path, const char *text) {
    HANDLE h = CreateFileW(path, GENERIC_WRITE, 0, NULL, CREATE_ALWAYS,
                           FILE_ATTRIBUTE_NORMAL, NULL);
    if (h != INVALID_HANDLE_VALUE) {
        DWORD written = 0;
        DWORD len = 0;
        while (text[len]) len++;
        WriteFile(h, text, len, &written, NULL);
        CloseHandle(h);
    }
}

static LRESULT CALLBACK wnd_proc(HWND w, UINT msg, WPARAM wp, LPARAM lp) {
    if (msg == WM_CLOSE) {
        write_marker(asked_path, "asked");
        DestroyWindow(w);
        return 0;
    }
    if (msg == WM_DESTROY) {
        PostQuitMessage(0);
        return 0;
    }
    return DefWindowProcW(w, msg, wp, lp);
}

int WINAPI WinMain(HINSTANCE inst, HINSTANCE prev, LPSTR cmd, int show) {
    (void)prev;
    (void)cmd;
    int argc = 0;
    LPWSTR *argv = CommandLineToArgvW(GetCommandLineW(), &argc);
    if (!argv || argc < 3) return 2;
    LPCWSTR shown_path = argv[1];
    asked_path = argv[2];

    WNDCLASSW wc;
    ZeroMemory(&wc, sizeof(wc));
    wc.lpfnWndProc = wnd_proc;
    wc.hInstance = inst;
    wc.lpszClassName = L"dw_e2e_win";
    RegisterClassW(&wc);

    HWND w = CreateWindowExW(
        0, L"dw_e2e_win", L"deepwork-e2e-window",
        WS_OVERLAPPEDWINDOW, CW_USEDEFAULT, CW_USEDEFAULT, 200, 120,
        NULL, NULL, inst, NULL);
    if (!w) return 3;

    ShowWindow(w, show ? show : SW_SHOW);
    UpdateWindow(w);
    write_marker(shown_path, "shown");

    MSG msg;
    while (GetMessageW(&msg, NULL, 0, 0) > 0) {
        TranslateMessage(&msg);
        DispatchMessageW(&msg);
    }
    LocalFree(argv);
    return 0;
}
