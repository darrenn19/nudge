#ifndef RUNNER_CLIPBOARD_IMAGE_H_
#define RUNNER_CLIPBOARD_IMAGE_H_

#include <windows.h>

#include <cstdint>
#include <vector>

// Copied images, for clipboard sync. PNG on the wire; the clipboard gets
// both a bitmap (CF_DIB, which every app pastes) and "PNG" (keeps
// transparency in apps that know it).

// The image on the clipboard as PNG, or empty if there's none. The
// clipboard must already be open.
std::vector<uint8_t> ReadClipboardImagePng();

// Put an image (PNG, JPEG, GIF, BMP...) on the clipboard, replacing what's
// there, at once: the bitmap (and PNG, unless it came as PNG) are made only
// when an app pastes (delayed rendering, through [owner]'s messages).
// Returns whether it worked.
bool OfferClipboardImage(HWND owner, std::vector<uint8_t> image);

// [owner]'s WM_RENDERFORMAT, WM_RENDERALLFORMATS and WM_DESTROYCLIPBOARD.
// Returns whether the message was one of those (handled: return 0).
bool HandleClipboardRender(HWND owner, UINT message, WPARAM wparam);

#endif  // RUNNER_CLIPBOARD_IMAGE_H_
