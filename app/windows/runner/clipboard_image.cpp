#include "clipboard_image.h"

#include <objidl.h>
#include <shlwapi.h>

// GDI+ uses min/max from windows.h, which NOMINMAX turns off.
#include <algorithm>
namespace Gdiplus {
using std::max;
using std::min;
}  // namespace Gdiplus
#include <gdiplus.h>

#pragma comment(lib, "gdiplus.lib")
#pragma comment(lib, "shlwapi.lib")

namespace {

// Biggest image sent or accepted (as the core allows).
constexpr size_t kMaxImage = 48u << 20;

UINT PngFormat() {
  static const UINT format = RegisterClipboardFormatW(L"PNG");
  return format;
}

// GDI+ is started once, on first use, and left running.
bool StartGdiplus() {
  static bool started = [] {
    Gdiplus::GdiplusStartupInput input;
    ULONG_PTR token = 0;
    return Gdiplus::GdiplusStartup(&token, &input, nullptr) == Gdiplus::Ok;
  }();
  return started;
}

bool PngEncoder(CLSID* clsid) {
  UINT count = 0, size = 0;
  if (Gdiplus::GetImageEncodersSize(&count, &size) != Gdiplus::Ok || size == 0) return false;
  std::vector<uint8_t> buffer(size);
  auto* encoders = reinterpret_cast<Gdiplus::ImageCodecInfo*>(buffer.data());
  if (Gdiplus::GetImageEncoders(count, size, encoders) != Gdiplus::Ok) return false;
  for (UINT i = 0; i < count; i++) {
    if (wcscmp(encoders[i].MimeType, L"image/png") == 0) {
      *clsid = encoders[i].Clsid;
      return true;
    }
  }
  return false;
}

std::vector<uint8_t> EncodePng(Gdiplus::Bitmap& bitmap) {
  CLSID png;
  if (!PngEncoder(&png)) return {};
  IStream* stream = SHCreateMemStream(nullptr, 0);
  if (!stream) return {};
  std::vector<uint8_t> out;
  if (bitmap.Save(stream, &png, nullptr) == Gdiplus::Ok) {
    STATSTG stat{};
    if (SUCCEEDED(stream->Stat(&stat, STATFLAG_NONAME)) && stat.cbSize.QuadPart <= kMaxImage) {
      out.resize(static_cast<size_t>(stat.cbSize.QuadPart));
      LARGE_INTEGER zero{};
      stream->Seek(zero, STREAM_SEEK_SET, nullptr);
      ULONG read = 0;
      stream->Read(out.data(), static_cast<ULONG>(out.size()), &read);
      out.resize(read);
    }
  }
  stream->Release();
  return out;
}

// A CF_DIB as PNG.
std::vector<uint8_t> DibToPng(HANDLE dib) {
  auto* info = static_cast<BITMAPINFO*>(GlobalLock(dib));
  if (!info) return {};
  std::vector<uint8_t> out;
  const BITMAPINFOHEADER& h = info->bmiHeader;
  // Pixels follow the header, the colour table and (BI_BITFIELDS with the
  // basic header) three masks.
  size_t colors = h.biClrUsed ? h.biClrUsed : (h.biBitCount <= 8 ? (1u << h.biBitCount) : 0);
  size_t offset = h.biSize + colors * sizeof(RGBQUAD);
  if (h.biCompression == BI_BITFIELDS && h.biSize == sizeof(BITMAPINFOHEADER)) {
    offset += 3 * sizeof(DWORD);
  }
  const auto* bits = reinterpret_cast<const uint8_t*>(info) + offset;
  // 32-bit bitmaps may carry transparency GDI+ would drop: copy by hand.
  if (h.biBitCount == 32 && (h.biCompression == BI_RGB || h.biCompression == BI_BITFIELDS)) {
    int width = h.biWidth, height = std::abs(h.biHeight);
    bool bottom_up = h.biHeight > 0;
    Gdiplus::Bitmap bitmap(width, height, PixelFormat32bppARGB);
    Gdiplus::BitmapData data;
    Gdiplus::Rect rect(0, 0, width, height);
    if (bitmap.LockBits(&rect, Gdiplus::ImageLockModeWrite, PixelFormat32bppARGB, &data) ==
        Gdiplus::Ok) {
      // Many apps leave alpha at 0 in 32-bit bitmaps: then it means opaque.
      bool any_alpha = false;
      for (int y = 0; y < height && !any_alpha; y++) {
        const uint8_t* row = bits + static_cast<size_t>(y) * width * 4;
        for (int x = 0; x < width; x++) {
          if (row[x * 4 + 3] != 0) {
            any_alpha = true;
            break;
          }
        }
      }
      for (int y = 0; y < height; y++) {
        const uint8_t* src = bits + static_cast<size_t>(bottom_up ? height - 1 - y : y) * width * 4;
        auto* dst = static_cast<uint8_t*>(data.Scan0) + static_cast<ptrdiff_t>(y) * data.Stride;
        memcpy(dst, src, static_cast<size_t>(width) * 4);
        if (!any_alpha) {
          for (int x = 0; x < width; x++) dst[x * 4 + 3] = 255;
        }
      }
      bitmap.UnlockBits(&data);
      out = EncodePng(bitmap);
    }
  } else {
    Gdiplus::Bitmap bitmap(info, const_cast<uint8_t*>(bits));
    if (bitmap.GetLastStatus() == Gdiplus::Ok) out = EncodePng(bitmap);
  }
  GlobalUnlock(dib);
  return out;
}

HGLOBAL ToGlobal(const void* bytes, size_t size) {
  HGLOBAL global = GlobalAlloc(GMEM_MOVEABLE, size);
  if (!global) return nullptr;
  void* target = GlobalLock(global);
  if (!target) {
    GlobalFree(global);
    return nullptr;
  }
  memcpy(target, bytes, size);
  GlobalUnlock(global);
  return global;
}

// The bitmap as a 32-bit CF_DIB, bottom-up as most apps expect.
HGLOBAL ToDib(Gdiplus::Bitmap& bitmap) {
  int width = static_cast<int>(bitmap.GetWidth()), height = static_cast<int>(bitmap.GetHeight());
  Gdiplus::BitmapData data;
  Gdiplus::Rect rect(0, 0, width, height);
  if (bitmap.LockBits(&rect, Gdiplus::ImageLockModeRead, PixelFormat32bppARGB, &data) !=
      Gdiplus::Ok) {
    return nullptr;
  }
  size_t row = static_cast<size_t>(width) * 4;
  std::vector<uint8_t> dib(sizeof(BITMAPINFOHEADER) + row * height);
  auto* header = reinterpret_cast<BITMAPINFOHEADER*>(dib.data());
  header->biSize = sizeof(BITMAPINFOHEADER);
  header->biWidth = width;
  header->biHeight = height;  // bottom-up
  header->biPlanes = 1;
  header->biBitCount = 32;
  header->biCompression = BI_RGB;
  header->biSizeImage = static_cast<DWORD>(row * height);
  for (int y = 0; y < height; y++) {
    const auto* src = static_cast<const uint8_t*>(data.Scan0) + static_cast<ptrdiff_t>(y) * data.Stride;
    memcpy(dib.data() + sizeof(BITMAPINFOHEADER) + row * (height - 1 - y), src, row);
  }
  bitmap.UnlockBits(&data);
  return ToGlobal(dib.data(), dib.size());
}

}  // namespace

std::vector<uint8_t> ReadClipboardImagePng() {
  // Already PNG (browsers, Snipping Tool): as is.
  if (IsClipboardFormatAvailable(PngFormat())) {
    HANDLE data = GetClipboardData(PngFormat());
    if (data) {
      size_t size = GlobalSize(data);
      const void* bytes = GlobalLock(data);
      std::vector<uint8_t> out;
      if (bytes && size > 0 && size <= kMaxImage) {
        out.assign(static_cast<const uint8_t*>(bytes), static_cast<const uint8_t*>(bytes) + size);
      }
      if (bytes) GlobalUnlock(data);
      if (!out.empty()) return out;
    }
  }
  if (!IsClipboardFormatAvailable(CF_DIB) || !StartGdiplus()) return {};
  HANDLE dib = GetClipboardData(CF_DIB);
  return dib ? DibToPng(dib) : std::vector<uint8_t>{};
}

namespace {

// The image on offer: the clipboard holds promises of its formats, made
// real only when an app asks (see OfferClipboardImage).
std::vector<uint8_t> offered;
bool offered_png = false;

bool IsPng(const std::vector<uint8_t>& image) {
  static const uint8_t kSignature[] = {0x89, 'P', 'N', 'G', '\r', '\n', 0x1A, '\n'};
  return image.size() > sizeof(kSignature) &&
         memcmp(image.data(), kSignature, sizeof(kSignature)) == 0;
}

// Phone cameras store a photo as the sensor saw it and tag which way up it
// goes (EXIF orientation); GDI+ ignores the tag, so a portrait photo pasted
// lying on its side. Turn the pixels the way the tag says, and drop it.
void ApplyOrientation(Gdiplus::Bitmap& bitmap) {
  constexpr PROPID kOrientation = 0x0112;  // PropertyTagOrientation
  UINT size = bitmap.GetPropertyItemSize(kOrientation);
  if (size < sizeof(Gdiplus::PropertyItem)) return;
  std::vector<uint8_t> buffer(size);
  auto* item = reinterpret_cast<Gdiplus::PropertyItem*>(buffer.data());
  if (bitmap.GetPropertyItem(kOrientation, size, item) != Gdiplus::Ok || !item->value ||
      item->length < sizeof(USHORT)) {
    return;
  }
  Gdiplus::RotateFlipType turn;
  switch (*static_cast<const USHORT*>(item->value)) {
    case 2: turn = Gdiplus::RotateNoneFlipX; break;
    case 3: turn = Gdiplus::Rotate180FlipNone; break;
    case 4: turn = Gdiplus::RotateNoneFlipY; break;
    case 5: turn = Gdiplus::Rotate90FlipX; break;
    case 6: turn = Gdiplus::Rotate90FlipNone; break;
    case 7: turn = Gdiplus::Rotate270FlipX; break;
    case 8: turn = Gdiplus::Rotate270FlipNone; break;
    default: return;  // 1: already upright
  }
  if (bitmap.RotateFlip(turn) == Gdiplus::Ok) {
    // A PNG made from it mustn't carry the tag and be turned twice.
    bitmap.RemovePropertyItem(kOrientation);
  }
}

// One format of the offered image, in memory the clipboard can own.
HGLOBAL Render(UINT format) {
  if (offered.empty() || !StartGdiplus()) return nullptr;
  if (format == PngFormat() && offered_png) return ToGlobal(offered.data(), offered.size());
  IStream* stream = SHCreateMemStream(offered.data(), static_cast<UINT>(offered.size()));
  if (!stream) return nullptr;
  HGLOBAL out = nullptr;
  {
    Gdiplus::Bitmap bitmap(stream);
    if (bitmap.GetLastStatus() == Gdiplus::Ok) {
      ApplyOrientation(bitmap);
      if (format == CF_DIB) {
        out = ToDib(bitmap);
      } else if (format == PngFormat()) {
        std::vector<uint8_t> png = EncodePng(bitmap);
        if (!png.empty()) out = ToGlobal(png.data(), png.size());
      }
    }
  }
  stream->Release();
  return out;
}

}  // namespace

bool OfferClipboardImage(HWND owner, std::vector<uint8_t> image) {
  if (image.empty() || image.size() > kMaxImage || !StartGdiplus()) return false;
  // Only reading the header (a millisecond or two): is it a picture GDI+
  // can draw at all?
  IStream* stream = SHCreateMemStream(image.data(), static_cast<UINT>(image.size()));
  if (!stream) return false;
  bool readable;
  {
    Gdiplus::Bitmap bitmap(stream);
    readable = bitmap.GetLastStatus() == Gdiplus::Ok && bitmap.GetWidth() > 0;
  }
  stream->Release();
  if (!readable) return false;

  bool opened = false;
  for (int i = 0; i < 5 && !opened; i++) {
    opened = OpenClipboard(owner);
    if (!opened) Sleep(20);
  }
  if (!opened) return false;
  EmptyClipboard();  // frees the last offer (WM_DESTROYCLIPBOARD)
  offered = std::move(image);
  offered_png = IsPng(offered);
  // A PNG that came as PNG is there at once: copying it costs nothing.
  // Everything else is a promise, kept when an app pastes: decoding a photo
  // to a bitmap takes ~100 ms, and making a PNG of it ~700 ms (measured:
  // 4000x3000 JPEG from a Galaxy S24), all of it wasted if it's never
  // pasted.
  HGLOBAL png = offered_png ? Render(PngFormat()) : nullptr;
  // A promise has no data, so success shows only in the last error.
  SetLastError(ERROR_SUCCESS);
  SetClipboardData(CF_DIB, nullptr);
  bool ok = GetLastError() == ERROR_SUCCESS;
  if (png) {
    if (SetClipboardData(PngFormat(), png)) {
      png = nullptr;
    }
  } else {
    SetClipboardData(PngFormat(), nullptr);
  }
  CloseClipboard();
  if (png) GlobalFree(png);
  return ok;
}

bool HandleClipboardRender(HWND owner, UINT message, WPARAM wparam) {
  switch (message) {
    // An app is pasting a format still only promised: the clipboard is
    // open for us already.
    case WM_RENDERFORMAT: {
      UINT format = static_cast<UINT>(wparam);
      if (format != CF_DIB && format != PngFormat()) return true;
      if (HGLOBAL data = Render(format)) {
        if (!SetClipboardData(format, data)) GlobalFree(data);
      }
      return true;
    }
    // Nudge is closing while it still owns the clipboard: keep the promises
    // now, so the image stays pasteable.
    case WM_RENDERALLFORMATS: {
      if (!OpenClipboard(owner)) return true;
      if (GetClipboardOwner() == owner) {
        for (UINT format : {static_cast<UINT>(CF_DIB), PngFormat()}) {
          if (HGLOBAL data = Render(format)) {
            if (!SetClipboardData(format, data)) GlobalFree(data);
          }
        }
      }
      CloseClipboard();
      return true;
    }
    // Something else is on the clipboard now: let the image go.
    case WM_DESTROYCLIPBOARD:
      offered.clear();
      offered.shrink_to_fit();
      return true;
  }
  return false;
}
