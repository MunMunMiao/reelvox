#include "rv_taglib.h"

#if defined(_MSC_VER) && !defined(_CPPUNWIND)
#error "The TagLib wrapper requires C++ exception unwinding (/EHsc)"
#endif

#include <algorithm>
#include <cstdio>
#include <cstdlib>
#include <cstring>
#include <fstream>
#include <iterator>
#include <limits>
#include <memory>
#include <mutex>
#include <new>
#include <shared_mutex>
#include <string>
#include <utility>
#include <vector>

#ifndef _WIN32
#include <fcntl.h>
#include <sys/stat.h>
#include <unistd.h>
#endif

#include <taglib/aifffile.h>
#include <taglib/apefile.h>
#include <taglib/asfattribute.h>
#include <taglib/asffile.h>
#include <taglib/asftag.h>
#include <taglib/audioproperties.h>
#include <taglib/dsdifffile.h>
#include <taglib/dsffile.h>
#include <taglib/fileref.h>
#include <taglib/flacfile.h>
#include <taglib/flacpicture.h>
#include <taglib/id3v2framefactory.h>
#include <taglib/id3v2header.h>
#include <taglib/id3v2tag.h>
#include <taglib/mp4coverart.h>
#include <taglib/mp4file.h>
#include <taglib/mp4itemfactory.h>
#include <taglib/mp4tag.h>
#include <taglib/mpcfile.h>
#include <taglib/mpegfile.h>
#include <taglib/mpegproperties.h>
#include <taglib/opusfile.h>
#include <taglib/shortenfile.h>
#include <taglib/shortenproperties.h>
#include <taglib/synchronizedlyricsframe.h>
#include <taglib/tag.h>
#include <taglib/taglib.h>
#include <taglib/tbytevector.h>
#include <taglib/tdebuglistener.h>
#include <taglib/tfile.h>
#include <taglib/tfilestream.h>
#include <taglib/tpropertymap.h>
#include <taglib/tstring.h>
#include <taglib/tstringlist.h>
#include <taglib/trueaudiofile.h>
#include <taglib/tvariant.h>
#include <taglib/unsynchronizedlyricsframe.h>
#include <taglib/vorbisfile.h>
#include <taglib/wavfile.h>
#include <taglib/wavpackfile.h>
#include <utf8.h>

using namespace TagLib;

namespace {

class SilentDebugListener final : public DebugListener {
 public:
  void printMessage(const String&) override {}
};

// TagLib 2.3.2 uses std::shared_ptr atomic reference counts on String,
// ByteVector, List and Map, std::once_flag inside MP4::ItemFactory, and
// thread_local recursion guards in ID3v2::FrameFactory. However, write paths
// (ASF::Tag::setProperties and RIFF::Info::Tag::setProperties) index static
// TagLib::Map instances via operator[] which delegates to std::map::operator[].
// Pre-warming singletons + silencing unsynchronized stderr debug output once
// and pairing std::shared_lock for independent read-only streams with
// std::unique_lock for mutating handles gives full multi-core read parallelism
// while keeping every TagLib mutation strictly serialized.
void ensure_taglib_initialized() noexcept {
  static std::once_flag once;
  static SilentDebugListener silent_listener;
  std::call_once(once, []() {
    setDebugListener(&silent_listener);
    (void)ID3v2::FrameFactory::instance();
    (void)MP4::ItemFactory::instance();
    (void)ID3v2::Tag::latin1StringHandler();
  });
}

std::shared_mutex& taglib_rw_mutex() noexcept {
  static std::shared_mutex mutex;
  return mutex;
}

}  // namespace

struct rv_taglib_file {
  std::unique_ptr<IOStream> stream;
  FileRef ref;
  bool writable;

  rv_taglib_file(std::unique_ptr<IOStream> input, AudioProperties::ReadStyle style,
                 bool is_writable)
      : stream(std::move(input)),
        ref(stream.get(), true, style),
        writable(is_writable) {}
};

namespace {

std::string sanitize_utf8(const std::string& raw) {
  if (raw.empty() || utf8::find_invalid(raw.begin(), raw.end()) == raw.end()) {
    return raw;
  }
  std::string cleaned;
  cleaned.reserve(raw.size());
  utf8::replace_invalid(raw.begin(), raw.end(), std::back_inserter(cleaned));
  return cleaned;
}

String utf8_to_taglib_string(const char* raw) {
  if (!raw || *raw == '\0') {
    return String();
  }
  const char* end = raw + std::strlen(raw);
  if (utf8::find_invalid(raw, end) == end) {
    return String(raw, String::UTF8);
  }
  std::string cleaned;
  cleaned.reserve(static_cast<size_t>(end - raw));
  utf8::replace_invalid(raw, end, std::back_inserter(cleaned));
  return String(cleaned.c_str(), String::UTF8);
}

char* duplicate_raw_bytes(const char* data, size_t size) {
  if (size == std::numeric_limits<size_t>::max()) {
    throw std::bad_alloc();
  }
  auto* out = static_cast<char*>(std::malloc(size + 1));
  if (!out) {
    throw std::bad_alloc();
  }
  if (size > 0) {
    std::memcpy(out, data, size);
  }
  out[size] = '\0';
  return out;
}

char* duplicate(const std::string& value) {
  const std::string clean = sanitize_utf8(value);
  return duplicate_raw_bytes(clean.data(), clean.size());
}

char* duplicate(const String& value) { return duplicate(value.to8Bit(true)); }

char* duplicate_noexcept(const char* value) noexcept {
  if (!value) {
    return nullptr;
  }
  const size_t length = std::strlen(value);
  if (length == std::numeric_limits<size_t>::max()) {
    return nullptr;
  }
  auto* out = static_cast<char*>(std::malloc(length + 1));
  if (!out) {
    return nullptr;
  }
  std::memcpy(out, value, length + 1);
  return out;
}

void set_error(int code, const char* text, int* status,
               char** message) noexcept {
  if (status) {
    *status = code;
  }
  if (message) {
    *message = duplicate_noexcept(text ? text : "internal TagLib error");
  }
}

void clear_outputs(int* status, char** message) noexcept {
  if (status) {
    *status = RV_TAGLIB_OK;
  }
  if (message) {
    *message = nullptr;
  }
}

// TagLib reports a null FileRef for every unreadable file. A magic-byte check
// separates "this is not an audio file" from "this is a damaged audio file".
bool has_known_magic(const unsigned char* bytes, size_t count) noexcept {
  if (!bytes || count == 0) {
    return false;
  }
  const auto starts_with = [&](const char* magic, size_t length) noexcept {
    return count >= length && std::memcmp(bytes, magic, length) == 0;
  };

  if (count >= 8 && std::memcmp(bytes + 4, "ftyp", 4) == 0) {
    return true;  // MP4/M4A
  }
  if (count >= 16) {
    static const unsigned char asf_guid[16] = {0x30, 0x26, 0xB2, 0x75, 0x8E,
                                               0x66, 0xCF, 0x11, 0xA6, 0xD9,
                                               0x00, 0xAA, 0x00, 0x62, 0xCE,
                                               0x6C};
    if (std::memcmp(bytes, asf_guid, sizeof(asf_guid)) == 0) {
      return true;  // ASF/WMA
    }
  }
  if (count >= 2 && bytes[0] == 0xFF && (bytes[1] & 0xE0) == 0xE0) {
    return true;  // MPEG audio frame without an ID3 tag
  }
  return starts_with("ID3", 3) || starts_with("fLaC", 4) ||
         starts_with("OggS", 4) || starts_with("RIFF", 4) ||
         starts_with("FORM", 4) || starts_with("MAC ", 4) ||
         starts_with("MPCK", 4) || starts_with("MP+", 3) ||
         starts_with("DSD ", 4) || starts_with("FRM8", 4) ||
         starts_with("TTA1", 4) || starts_with("ajkg", 4);
}

#ifndef _WIN32
struct FileDescriptor {
  int fd;
  ~FileDescriptor() {
    if (fd >= 0) {
      close(fd);
    }
  }
};

// Keep the original extension for FileRef's format resolver while it reads
// from the checked descriptor. FileStream owns the descriptor once opened.
class NamedFileStream final : public FileStream {
 public:
  NamedFileStream(FileDescriptor& descriptor, std::string name, bool read_only)
      : FileStream(descriptor.fd, read_only), name_(std::move(name)) {
    if (isOpen()) {
      descriptor.fd = -1;
    }
  }
  FileName name() const override { return name_.c_str(); }

 private:
  std::string name_;
};
#endif

std::unique_ptr<rv_taglib_file> open_stream_impl(
    const FileName& name, bool want_write, AudioProperties::ReadStyle style,
    int* status, char** message) {
#ifdef _WIN32
  auto stream = std::make_unique<FileStream>(name, !want_write);
  bool read_only = !want_write;
  if (!stream->isOpen() && want_write) {
    stream = std::make_unique<FileStream>(name, true);
    read_only = true;
  }
  if (!stream->isOpen()) {
    set_error(RV_TAGLIB_IO, "cannot open file for reading", status, message);
    return nullptr;
  }
  const offset_t size = stream->length();
  if (size <= 0) {
    set_error(RV_TAGLIB_CORRUPT, "file is empty", status, message);
    return nullptr;
  }
  stream->seek(0);
  const ByteVector header = stream->readBlock(16);
  const bool recognized = has_known_magic(
      reinterpret_cast<const unsigned char*>(header.data()), header.size());
  stream->seek(0);
  auto file =
      std::make_unique<rv_taglib_file>(std::move(stream), style, !read_only);
#else
  const int base_flags = O_CLOEXEC | O_NONBLOCK;
  FileDescriptor descriptor{-1};
  bool read_only = true;
  if (want_write) {
    descriptor.fd = open(name, O_RDWR | base_flags);
    if (descriptor.fd >= 0) {
      read_only = false;
    }
  }
  if (descriptor.fd < 0) {
    descriptor.fd = open(name, O_RDONLY | base_flags);
    read_only = true;
  }
  struct stat info {};
  if (descriptor.fd < 0 || fstat(descriptor.fd, &info) != 0 ||
      !S_ISREG(info.st_mode)) {
    set_error(RV_TAGLIB_IO, "cannot open a regular audio file", status, message);
    return nullptr;
  }
  if (info.st_size == 0) {
    set_error(RV_TAGLIB_CORRUPT, "file is empty", status, message);
    return nullptr;
  }
  auto stream = std::make_unique<NamedFileStream>(descriptor, name, read_only);
  if (!stream->isOpen()) {
    set_error(RV_TAGLIB_IO, "cannot open audio file stream", status, message);
    return nullptr;
  }
  const ByteVector header = stream->readBlock(16);
  const bool recognized = has_known_magic(
      reinterpret_cast<const unsigned char*>(header.data()), header.size());
  stream->seek(0);
  auto file =
      std::make_unique<rv_taglib_file>(std::move(stream), style, !read_only);
#endif
  // The extension-based resolver accepts any file for a known extension, so
  // validity alone is not enough: a real audio stream must have been parsed.
  const AudioProperties* audio =
      file->ref.isNull() ? nullptr : file->ref.audioProperties();
  if (!audio || audio->sampleRate() <= 0 || audio->channels() <= 0) {
    if (recognized) {
      set_error(RV_TAGLIB_CORRUPT, "the file has no readable audio stream",
                status, message);
    } else {
      set_error(RV_TAGLIB_UNSUPPORTED, "unrecognized or unsupported audio format",
                status, message);
    }
    return nullptr;
  }
  return file;
}

void fill_properties(rv_taglib_metadata* metadata, const PropertyMap& source) {
  metadata->property_count = source.size();
  if (metadata->property_count == 0) {
    return;
  }
  metadata->properties = static_cast<rv_taglib_owned_property*>(std::calloc(
      metadata->property_count, sizeof(rv_taglib_owned_property)));
  if (!metadata->properties) {
    throw std::bad_alloc();
  }
  size_t index = 0;
  for (const auto& [key, values] : source) {
    rv_taglib_owned_property& target = metadata->properties[index++];
    target.key = duplicate(key);
    target.value_count = values.size();
    if (target.value_count == 0) {
      continue;
    }
    if (target.value_count > std::numeric_limits<unsigned int>::max()) {
      throw std::bad_alloc();
    }
    target.values =
        static_cast<char**>(std::calloc(target.value_count, sizeof(char*)));
    if (!target.values) {
      throw std::bad_alloc();
    }
    for (size_t i = 0; i < target.value_count; i++) {
      target.values[i] = duplicate(values[static_cast<unsigned int>(i)]);
    }
  }
}

void fill_pictures(rv_taglib_metadata* metadata,
                   const List<VariantMap>& source) {
  metadata->picture_count = source.size();
  if (metadata->picture_count == 0) {
    return;
  }
  metadata->pictures = static_cast<rv_taglib_picture*>(
      std::calloc(metadata->picture_count, sizeof(rv_taglib_picture)));
  if (!metadata->pictures) {
    throw std::bad_alloc();
  }
  size_t index = 0;
  for (const auto& picture : source) {
    rv_taglib_picture& target = metadata->pictures[index++];
    const ByteVector data = picture.value("data").value<ByteVector>();
    target.data_len = data.size();
    if (target.data_len > 0) {
      auto* copy = static_cast<uint8_t*>(std::malloc(target.data_len));
      if (!copy) {
        throw std::bad_alloc();
      }
      std::memcpy(copy, data.data(), target.data_len);
      target.data = copy;
    }
    target.mime_type = duplicate(picture.value("mimeType").value<String>());
    target.description =
        duplicate(picture.value("description").value<String>());
    target.picture_type =
        duplicate(picture.value("pictureType").value<String>());
  }
}

const char* mp4_cover_mime(MP4::CoverArt::Format format) noexcept {
  switch (format) {
    case MP4::CoverArt::JPEG:
      return "image/jpeg";
    case MP4::CoverArt::PNG:
      return "image/png";
    case MP4::CoverArt::GIF:
      return "image/gif";
    case MP4::CoverArt::BMP:
      return "image/bmp";
    default:
      return "";
  }
}

// Streams borrowed picture buffers directly from TagLib's CoW ByteVector
// storage into `visitor` without heap-copying multi-megabyte image payloads.
void inspect_pictures(const FileRef& ref, rv_taglib_picture_visitor visitor,
                      void* userdata) {
  if (!visitor) {
    return;
  }
  File* raw = ref.file();
  if (auto* flac = dynamic_cast<FLAC::File*>(raw)) {
    const List<FLAC::Picture*> pics = flac->pictureList();
    if (!pics.isEmpty()) {
      for (const FLAC::Picture* pic : pics) {
        if (!pic) {
          continue;
        }
        const ByteVector data = pic->data();
        const std::string mime = sanitize_utf8(pic->mimeType().to8Bit(true));
        const uint8_t* ptr =
            data.isEmpty() ? nullptr
                           : reinterpret_cast<const uint8_t*>(data.data());
        if (!visitor(userdata, ptr, data.size(), mime.c_str())) {
          return;
        }
      }
      return;
    }
  } else if (const auto* mp4 = dynamic_cast<const MP4::File*>(raw)) {
    if (const MP4::Tag* tag = mp4->tag(); tag && tag->contains("covr")) {
      const MP4::CoverArtList covers =
          tag->itemMap().value("covr").toCoverArtList();
      for (const MP4::CoverArt& cover : covers) {
        const ByteVector data = cover.data();
        const uint8_t* ptr =
            data.isEmpty() ? nullptr
                           : reinterpret_cast<const uint8_t*>(data.data());
        if (!visitor(userdata, ptr, data.size(),
                     mp4_cover_mime(cover.format()))) {
          return;
        }
      }
      return;
    }
    return;
  }

  const List<VariantMap> pictures = ref.complexProperties("PICTURE");
  for (const auto& picture : pictures) {
    const ByteVector data = picture.value("data").value<ByteVector>();
    const std::string mime =
        sanitize_utf8(picture.value("mimeType").value<String>().to8Bit(true));
    const uint8_t* ptr =
        data.isEmpty() ? nullptr
                       : reinterpret_cast<const uint8_t*>(data.data());
    if (!visitor(userdata, ptr, data.size(), mime.c_str())) {
      return;
    }
  }
}

int bits_per_sample(const AudioProperties* audio) {
  if (const auto* properties = dynamic_cast<const FLAC::Properties*>(audio)) {
    return properties->bitsPerSample();
  }
  if (const auto* properties = dynamic_cast<const MP4::Properties*>(audio)) {
    return properties->bitsPerSample();
  }
  if (const auto* properties =
          dynamic_cast<const RIFF::WAV::Properties*>(audio)) {
    return properties->bitsPerSample();
  }
  if (const auto* properties =
          dynamic_cast<const RIFF::AIFF::Properties*>(audio)) {
    return properties->bitsPerSample();
  }
  if (const auto* properties = dynamic_cast<const APE::Properties*>(audio)) {
    return properties->bitsPerSample();
  }
  if (const auto* properties =
          dynamic_cast<const WavPack::Properties*>(audio)) {
    return properties->isDsd() ? 1 : properties->bitsPerSample();
  }
  if (const auto* properties = dynamic_cast<const ASF::Properties*>(audio)) {
    return properties->bitsPerSample();
  }
  if (const auto* properties = dynamic_cast<const DSF::Properties*>(audio)) {
    return properties->bitsPerSample();
  }
  if (const auto* properties = dynamic_cast<const DSDIFF::Properties*>(audio)) {
    return properties->bitsPerSample();
  }
  if (const auto* properties =
          dynamic_cast<const TrueAudio::Properties*>(audio)) {
    return properties->bitsPerSample();
  }
  if (const auto* properties =
          dynamic_cast<const Shorten::Properties*>(audio)) {
    return properties->bitsPerSample();
  }
  return 0;
}

void format_names(const File* file, const AudioProperties* audio,
                  std::string& codec, std::string& container) {
  codec = "unknown";
  container = "unknown";

  if (dynamic_cast<const MPEG::File*>(file)) {
    const auto* properties = dynamic_cast<const MPEG::Properties*>(audio);
    if (properties && properties->isADTS()) {
      codec = "aac";
      container = "aac";
    } else {
      codec = "mp3";
      container = "mp3";
    }
  } else if (dynamic_cast<const FLAC::File*>(file)) {
    codec = "flac";
    container = "flac";
  } else if (dynamic_cast<const MP4::File*>(file)) {
    container = "mp4";
    codec = "unknown";
    if (const auto* properties = dynamic_cast<const MP4::Properties*>(audio)) {
      switch (properties->codec()) {
        case MP4::Properties::AAC:
          codec = "aac";
          break;
        case MP4::Properties::ALAC:
          codec = "alac";
          break;
        case MP4::Properties::FLAC:
          codec = "flac";
          break;
        case MP4::Properties::Opus:
          codec = "opus";
          break;
        case MP4::Properties::Unknown:
        default:
          break;
      }
    }
  } else if (dynamic_cast<const Ogg::Vorbis::File*>(file)) {
    codec = "vorbis";
    container = "ogg";
  } else if (dynamic_cast<const Ogg::Opus::File*>(file)) {
    codec = "opus";
    container = "ogg";
  } else if (dynamic_cast<const RIFF::WAV::File*>(file)) {
    codec = "pcm";
    container = "wav";
  } else if (dynamic_cast<const RIFF::AIFF::File*>(file)) {
    codec = "aiff";
    container = "aiff";
  } else if (dynamic_cast<const APE::File*>(file)) {
    codec = "ape";
    container = "ape";
  } else if (dynamic_cast<const WavPack::File*>(file)) {
    const auto* properties = dynamic_cast<const WavPack::Properties*>(audio);
    codec = (properties && properties->isDsd()) ? "dsd" : "wavpack";
    container = "wavpack";
  } else if (dynamic_cast<const ASF::File*>(file)) {
    codec = "wma";
    container = "asf";
  } else if (dynamic_cast<const MPC::File*>(file)) {
    codec = "mpc";
    container = "mpc";
  } else if (dynamic_cast<const DSF::File*>(file)) {
    codec = "dsf";
    container = "dsf";
  } else if (dynamic_cast<const DSDIFF::File*>(file)) {
    codec = "dsdiff";
    container = "dsdiff";
  } else if (dynamic_cast<const TrueAudio::File*>(file)) {
    codec = "tta";
    container = "tta";
  } else if (dynamic_cast<const Shorten::File*>(file)) {
    codec = "shorten";
    container = "shorten";
  }
}

void free_property(rv_taglib_owned_property& property) noexcept {
  std::free(property.key);
  if (property.values) {
    for (size_t i = 0; i < property.value_count; i++) {
      std::free(property.values[i]);
    }
  }
  std::free(property.values);
  property = {};
}

struct MetadataOwner {
  rv_taglib_metadata* value;
  ~MetadataOwner() { rv_taglib_metadata_free(value); }
  rv_taglib_metadata* release() noexcept {
    rv_taglib_metadata* out = value;
    value = nullptr;
    return out;
  }
};

struct StringsOwner {
  rv_taglib_strings value{};
  ~StringsOwner() { rv_taglib_strings_free(&value); }
};

// --- Lyrics bridging -------------------------------------------------------
//
// One canonical text key per lyric form:
//   SYNCEDLYRICS   -> ID3v2 native SYLT (primary: Type::Lyrics, absolute
//                     milliseconds) or ASF WM/Lyrics_Synchronised (WMF
//                     BytesType). The text is LRC with full millisecond
//                     precision so callers use one parser everywhere.
//   UNSYNCEDLYRICS -> MP4 freeform ----:com.apple.iTunes:UNSYNCEDLYRICS.
// FLAC/OGG/... keep their own Xiph fields and are not intercepted.
constexpr const char* kSyncedLyricsKey = "SYNCEDLYRICS";
constexpr const char* kLyricsKey = "LYRICS";
constexpr const char* kLyricsPrefix = "LYRICS:";
constexpr const char* kUnsyncedLyricsKey = "UNSYNCEDLYRICS";
constexpr const char* kMp4SyncedLyricsKey =
    "----:com.apple.iTunes:SYNCEDLYRICS";
constexpr const char* kMp4SyncedLyricsAliases[] = {
    "----:com.apple.iTunes:SYNCEDLYRICS",
    "----:com.apple.iTunes:SYNCED LYRICS",
    "----:com.apple.iTunes:SYNCHRONIZEDLYRICS",
    "----:com.apple.iTunes:SYNCHRONISEDLYRICS",
};
constexpr const char* kMp4UnsyncedLyricsKey =
    "----:com.apple.iTunes:UNSYNCEDLYRICS";
constexpr const char* kMp4UnsyncedLyricsAliases[] = {
    "----:com.apple.iTunes:UNSYNCEDLYRICS",
    "----:com.apple.iTunes:UNSYNCED LYRICS",
    "----:com.apple.iTunes:UNSYNCHRONIZEDLYRICS",
    "----:com.apple.iTunes:UNSYNCHRONISEDLYRICS",
    "----:com.apple.iTunes:USLT",
};
constexpr const char* kAsfSyncedLyricsKey = "WM/Lyrics_Synchronised";

struct SynchedEntry {
  unsigned int time_ms;
  String text;
};

bool is_id3v2_container(const File* raw) noexcept {
  return dynamic_cast<const MPEG::File*>(raw) ||
         dynamic_cast<const RIFF::WAV::File*>(raw) ||
         dynamic_cast<const RIFF::AIFF::File*>(raw) ||
         dynamic_cast<const DSF::File*>(raw) ||
         dynamic_cast<const TrueAudio::File*>(raw);
}

// Native ID3v2 containers only. FLAC::File also exposes ID3v2Tag() for stray
// tags written by other tools, but this workspace must never create or write
// one there, so FLAC always returns nullptr.
ID3v2::Tag* find_id3v2_tag(File* raw, bool create) {
  if (auto* mpeg = dynamic_cast<MPEG::File*>(raw)) {
    return mpeg->ID3v2Tag(create);
  }
  if (auto* wav = dynamic_cast<RIFF::WAV::File*>(raw)) {
    return wav->ID3v2Tag();
  }
  if (auto* aiff = dynamic_cast<RIFF::AIFF::File*>(raw)) {
    return aiff->tag();
  }
  if (auto* dsf = dynamic_cast<DSF::File*>(raw)) {
    return dsf->tag();
  }
  if (auto* tta = dynamic_cast<TrueAudio::File*>(raw)) {
    return tta->ID3v2Tag(create);
  }
  return nullptr;
}

bool is_primary_sylt(const ID3v2::SynchronizedLyricsFrame* frame) noexcept {
  return frame &&
         frame->type() == ID3v2::SynchronizedLyricsFrame::Lyrics &&
         frame->timestampFormat() ==
             ID3v2::SynchronizedLyricsFrame::AbsoluteMilliseconds;
}

std::vector<ID3v2::Frame*> primary_sylt_frames(ID3v2::Tag* tag) {
  std::vector<ID3v2::Frame*> frames;
  if (!tag) {
    return frames;
  }
  for (ID3v2::Frame* frame : tag->frameList("SYLT")) {
    if (is_primary_sylt(dynamic_cast<ID3v2::SynchronizedLyricsFrame*>(frame))) {
      frames.push_back(frame);
    }
  }
  return frames;
}

std::vector<SynchedEntry> entries_from_sylt(
    const ID3v2::SynchronizedLyricsFrame& frame) {
  std::vector<SynchedEntry> entries;
  for (const auto& item : frame.synchedText()) {
    entries.push_back({item.time, item.text});
  }
  return entries;
}

void append_synched_timestamp(unsigned int time_ms, std::string& out) {
  char buffer[32];
  std::snprintf(buffer, sizeof(buffer), "[%02u:%02u.%03u]", time_ms / 60000u,
                (time_ms / 1000u) % 60u, time_ms % 1000u);
  out.append(buffer);
}

// SYLT stores one text per timestamp; LRC lines cannot contain a newline, so
// CR/LF (and runs of them) collapse into a single space.
std::string single_line_entry_text(const String& text) {
  const std::string raw = text.to8Bit(true);
  std::string out;
  out.reserve(raw.size());
  bool pending_space = false;
  for (const char ch : raw) {
    if (ch == '\r' || ch == '\n') {
      pending_space = !out.empty();
      continue;
    }
    if (pending_space) {
      out.push_back(' ');
      pending_space = false;
    }
    out.push_back(ch);
  }
  return out;
}

std::string format_synched_entries_to_lrc(
    const std::vector<SynchedEntry>& entries) {
  std::string out;
  for (size_t i = 0; i < entries.size(); ++i) {
    if (i > 0) {
      out.push_back('\n');
    }
    append_synched_timestamp(entries[i].time_ms, out);
    out.append(single_line_entry_text(entries[i].text));
  }
  return out;
}

void trim_ascii_space(std::string& value) {
  size_t begin = 0;
  while (begin < value.size() &&
         (value[begin] == ' ' || value[begin] == '\t')) {
    ++begin;
  }
  size_t end = value.size();
  while (end > begin &&
         (value[end - 1] == ' ' || value[end - 1] == '\t')) {
    --end;
  }
  value = value.substr(begin, end - begin);
}

// Accepts [mm:ss], [mm:ss.xx] and [mm:ss.xxx]. The minute field is clamped
// before it can overflow uint32_t milliseconds.
bool parse_lrc_timestamp(const std::string& tag, unsigned int& time_ms) {
  const size_t colon = tag.find(':');
  if (colon == std::string::npos || colon == 0) {
    return false;  // [ti:...], [ar:...], [offset:...] metadata
  }
  unsigned long long minutes = 0;
  for (size_t i = 0; i < colon; ++i) {
    const char ch = tag[i];
    if (ch < '0' || ch > '9') {
      return false;
    }
    minutes = minutes * 10ull + static_cast<unsigned long long>(ch - '0');
    if (minutes > 0xFFFFFFFFull / 60000ull) {
      minutes = 0xFFFFFFFFull / 60000ull;
    }
  }
  size_t pos = colon + 1;
  if (pos + 2 > tag.size() || tag[pos] < '0' || tag[pos] > '9' ||
      tag[pos + 1] < '0' || tag[pos + 1] > '9') {
    return false;
  }
  const unsigned int seconds = static_cast<unsigned int>(
      (tag[pos] - '0') * 10 + (tag[pos + 1] - '0'));
  pos += 2;
  unsigned int millis = 0;
  if (pos < tag.size() && tag[pos] == '.') {
    ++pos;
    unsigned int scale = 100;
    while (pos < tag.size() && tag[pos] >= '0' && tag[pos] <= '9') {
      millis += static_cast<unsigned int>(tag[pos] - '0') * scale;
      scale = scale > 1 ? scale / 10 : 0;
      ++pos;
    }
  }
  if (pos != tag.size()) {
    return false;
  }
  const unsigned long long total =
      minutes * 60000ull + seconds * 1000ull + millis;
  time_ms = total > 0xFFFFFFFFull ? 0xFFFFFFFFu
                                  : static_cast<unsigned int>(total);
  return true;
}

// Expands multiple timestamps per line ([00:12.00][01:12.00]text), skips blank
// lines and metadata-only headers, and stable-sorts by time so equal stamps
// keep their source order (bilingual main/translation pairs).
void parse_lrc_to_synched_entries(const String& lrc,
                                  std::vector<SynchedEntry>& entries) {
  entries.clear();
  const std::string raw = lrc.to8Bit(true);
  size_t start = 0;
  while (start <= raw.size()) {
    size_t end = raw.find('\n', start);
    if (end == std::string::npos) {
      end = raw.size();
    }
    std::string line = raw.substr(start, end - start);
    if (!line.empty() && line.back() == '\r') {
      line.pop_back();
    }
    size_t pos = 0;
    while (pos < line.size() && (line[pos] == ' ' || line[pos] == '\t')) {
      ++pos;
    }
    std::vector<unsigned int> stamps;
    while (pos < line.size() && line[pos] == '[') {
      const size_t close = line.find(']', pos + 1);
      if (close == std::string::npos) {
        break;
      }
      std::string tag = line.substr(pos + 1, close - pos - 1);
      trim_ascii_space(tag);
      unsigned int time_ms = 0;
      if (parse_lrc_timestamp(tag, time_ms)) {
        stamps.push_back(time_ms);
      }
      pos = close + 1;
    }
    std::string text = line.substr(pos);
    trim_ascii_space(text);
    if (!stamps.empty() && !text.empty()) {
      for (const unsigned int time_ms : stamps) {
        entries.push_back({time_ms, String(text, String::UTF8)});
      }
    }
    if (end == raw.size()) {
      break;
    }
    start = end + 1;
  }
  std::stable_sort(entries.begin(), entries.end(),
                   [](const SynchedEntry& a, const SynchedEntry& b) {
                     return a.time_ms < b.time_ms;
                   });
}

bool read_utf16le_nul(const ByteVector& data, size_t& offset, String& out) {
  const size_t start = offset;
  size_t end = start;
  while (end + 1 < data.size() && !(data[end] == 0 && data[end + 1] == 0)) {
    end += 2;
  }
  if (end + 1 >= data.size()) {
    return false;
  }
  out = String(
      ByteVector(data.data() + start, static_cast<unsigned int>(end - start)),
      String::UTF16LE);
  offset = end + 2;
  return true;
}

void append_utf16le_nul(ByteVector& data, const String& value) {
  data.append(value.data(String::UTF16LE));
  data.append('\0');
  data.append('\0');
}

// WMF SDK BytesType layout for WM/Lyrics_Synchronised:
//   bTimeStampFormat (2 = ms), bContentType (1 = lyrics),
//   UTF-16LE NUL-terminated descriptor,
//   repeated { UTF-16LE NUL-terminated text, little-endian uint32 ms }.
// UnicodeType is accepted as an external-tool fallback carrying plain LRC.
bool decode_asf_synced_lyrics(const ASF::Attribute& attr,
                              std::vector<SynchedEntry>& entries,
                              String* descriptor = nullptr) {
  entries.clear();
  if (descriptor) {
    *descriptor = String();
  }
  if (attr.type() == ASF::Attribute::UnicodeType) {
    parse_lrc_to_synched_entries(attr.toString(), entries);
    return !entries.empty();
  }
  if (attr.type() != ASF::Attribute::BytesType) {
    return false;
  }
  const ByteVector data = attr.toByteVector();
  if (data.size() < 4 || static_cast<unsigned char>(data[0]) != 2) {
    return false;
  }
  size_t offset = 2;
  String desc;
  if (!read_utf16le_nul(data, offset, desc)) {
    return false;
  }
  if (descriptor) {
    *descriptor = desc;
  }
  while (offset + 1 < data.size()) {
    String text;
    if (!read_utf16le_nul(data, offset, text) || offset + 4 > data.size()) {
      break;
    }
    const unsigned int time_ms =
        static_cast<unsigned int>(static_cast<unsigned char>(data[offset])) |
        (static_cast<unsigned int>(
             static_cast<unsigned char>(data[offset + 1]))
         << 8) |
        (static_cast<unsigned int>(
             static_cast<unsigned char>(data[offset + 2]))
         << 16) |
        (static_cast<unsigned int>(
             static_cast<unsigned char>(data[offset + 3]))
         << 24);
    offset += 4;
    entries.push_back({time_ms, text});
  }
  return true;
}

ByteVector encode_asf_synced_lyrics(const std::vector<SynchedEntry>& entries,
                                    const String& descriptor) {
  ByteVector data;
  data.append(static_cast<char>(2));  // WMT_TIMESTAMP_FORMAT_MILLISECONDS
  data.append(static_cast<char>(1));  // WMT_CONTENT_TYPE_LYRICS
  append_utf16le_nul(data, descriptor);
  for (const SynchedEntry& entry : entries) {
    append_utf16le_nul(data, entry.text);
    data.append(static_cast<char>(entry.time_ms & 0xFFu));
    data.append(static_cast<char>((entry.time_ms >> 8) & 0xFFu));
    data.append(static_cast<char>((entry.time_ms >> 16) & 0xFFu));
    data.append(static_cast<char>((entry.time_ms >> 24) & 0xFFu));
  }
  return data;
}

bool has_lyrics_property(const PropertyMap& properties) {
  for (const auto& [key, values] : properties) {
    if (values.isEmpty()) {
      continue;
    }
    const String upper = key.upper();
    if (upper != kLyricsKey && !upper.startsWith(kLyricsPrefix)) {
      continue;
    }
    for (const String& value : values) {
      if (!value.stripWhiteSpace().isEmpty()) {
        return true;
      }
    }
  }
  return false;
}

// ID3v2 USLT frames whose description is non-ASCII or contains '=' cannot be
// represented as a TagLib PropertyMap key, so asProperties() drops them into
// unsupportedData. Collect them here so reads still surface their text and
// writes keep them untouched during unrelated edits.
std::vector<ID3v2::UnsynchronizedLyricsFrame*> unsupported_uslt_frames(
    ID3v2::Tag* tag) {
  std::vector<ID3v2::UnsynchronizedLyricsFrame*> frames;
  if (!tag) {
    return frames;
  }
  for (ID3v2::Frame* raw : tag->frameList("USLT")) {
    auto* frame = dynamic_cast<ID3v2::UnsynchronizedLyricsFrame*>(raw);
    if (frame && !frame->text().stripWhiteSpace().isEmpty() &&
        frame->asProperties().isEmpty()) {
      frames.push_back(frame);
    }
  }
  return frames;
}

// Native SYLT wins over any stray TXXX:SYNCEDLYRICS that PropertyMap exposes.
// Dropped non-ASCII-description USLT frames are surfaced as LYRICS when no
// standard LYRICS / LYRICS:* property is already present.
void inject_lyrics_properties(const File* raw, PropertyMap& properties) {
  if (ID3v2::Tag* tag = find_id3v2_tag(const_cast<File*>(raw), false)) {
    for (ID3v2::Frame* frame : primary_sylt_frames(tag)) {
      const auto entries = entries_from_sylt(
          *static_cast<ID3v2::SynchronizedLyricsFrame*>(frame));
      if (!entries.empty()) {
        properties.replace(kSyncedLyricsKey,
                           StringList(String(format_synched_entries_to_lrc(
                                                 entries),
                                             String::UTF8)));
      }
      break;
    }
    if (!has_lyrics_property(properties)) {
      for (ID3v2::UnsynchronizedLyricsFrame* frame :
           unsupported_uslt_frames(tag)) {
        properties.replace(kLyricsKey, StringList(frame->text()));
        break;
      }
    }
    return;
  }
  if (const auto* mp4 = dynamic_cast<const MP4::File*>(raw);
      mp4 && mp4->tag()) {
    for (const char* alias : kMp4SyncedLyricsAliases) {
      if (!mp4->tag()->contains(alias)) {
        continue;
      }
      const StringList values =
          mp4->tag()->itemMap().value(alias).toStringList();
      if (!values.isEmpty()) {
        properties.replace(kSyncedLyricsKey, values);
        break;
      }
    }
    for (const char* alias : kMp4UnsyncedLyricsAliases) {
      if (!mp4->tag()->contains(alias)) {
        continue;
      }
      const StringList values =
          mp4->tag()->itemMap().value(alias).toStringList();
      if (!values.isEmpty()) {
        properties.replace(kUnsyncedLyricsKey, values);
        break;
      }
    }
    return;
  }
  if (const auto* asf = dynamic_cast<const ASF::File*>(raw);
      asf && asf->tag()) {
    for (const ASF::Attribute& attr :
         asf->tag()->attribute(kAsfSyncedLyricsKey)) {
      std::vector<SynchedEntry> entries;
      if (decode_asf_synced_lyrics(attr, entries) && !entries.empty()) {
        properties.replace(kSyncedLyricsKey,
                           StringList(String(format_synched_entries_to_lrc(
                                                 entries),
                                             String::UTF8)));
        break;
      }
    }
  }
}

// Untouched SYLT frames keep their language, description, encoding and exact
// bytes; only a genuinely changed primary frame is replaced.
void apply_id3v2_synced_lyrics(File* raw, bool present, const String& value,
                               std::vector<String>& unsaved) {
  ID3v2::Tag* tag = find_id3v2_tag(raw, false);
  const std::vector<ID3v2::Frame*> primary = primary_sylt_frames(tag);
  std::string existing_lrc;
  ByteVector language;
  String description;
  if (!primary.empty()) {
    auto* first = static_cast<ID3v2::SynchronizedLyricsFrame*>(primary.front());
    existing_lrc = format_synched_entries_to_lrc(entries_from_sylt(*first));
    language = first->language();
    description = first->description();
  }
  const std::string incoming_lrc =
      (present && !value.isEmpty()) ? value.to8Bit(true) : std::string();
  if (incoming_lrc == existing_lrc) {
    return;  // both absent, or an unrelated edit passing the value back
  }
  if (incoming_lrc.empty()) {
    if (tag) {
      for (ID3v2::Frame* frame : primary) {
        tag->removeFrame(frame);
      }
    }
    return;
  }
  std::vector<SynchedEntry> entries;
  parse_lrc_to_synched_entries(String(incoming_lrc, String::UTF8), entries);
  if (entries.empty()) {
    unsaved.push_back(kSyncedLyricsKey);  // untimed text: never destroy SYLT
    return;
  }
  ID3v2::Tag* target = tag ? tag : find_id3v2_tag(raw, true);
  if (!target) {
    unsaved.push_back(kSyncedLyricsKey);
    return;
  }
  for (ID3v2::Frame* frame : primary) {
    target->removeFrame(frame);
  }
  if (language.size() != 3) {
    language = ByteVector("eng", 3);
  }
  auto* frame = new ID3v2::SynchronizedLyricsFrame(String::UTF8);
  frame->setTimestampFormat(
      ID3v2::SynchronizedLyricsFrame::AbsoluteMilliseconds);
  frame->setType(ID3v2::SynchronizedLyricsFrame::Lyrics);
  frame->setLanguage(language);
  frame->setDescription(description);
  ID3v2::SynchronizedLyricsFrame::SynchedTextList list;
  for (const SynchedEntry& entry : entries) {
    list.append({entry.time_ms, entry.text});
  }
  frame->setSynchedText(list);
  target->addFrame(frame);
}

template <size_t N>
void apply_mp4_freeform_lyrics(MP4::Tag* tag, const char* canonical,
                               const char* const (&aliases)[N], bool present,
                               const String& value) {
  if (!tag) {
    return;
  }
  String existing;
  for (const char* alias : aliases) {
    if (!tag->contains(alias)) {
      continue;
    }
    const StringList values = tag->itemMap().value(alias).toStringList();
    if (!values.isEmpty()) {
      existing = values[0];
      break;
    }
  }
  const String incoming = present ? value : String();
  if (incoming == existing) {
    return;
  }
  for (const char* alias : aliases) {
    tag->removeItem(alias);
  }
  if (!incoming.isEmpty()) {
    StringList values;
    values.append(incoming);
    tag->setItem(canonical, MP4::Item(values));
  }
}

void apply_asf_synced_lyrics(ASF::Tag* tag, bool present, const String& value,
                             std::vector<String>& unsaved) {
  if (!tag) {
    return;
  }
  std::string existing_lrc;
  String descriptor;
  for (const ASF::Attribute& attr : tag->attribute(kAsfSyncedLyricsKey)) {
    std::vector<SynchedEntry> entries;
    if (!decode_asf_synced_lyrics(attr, entries, &descriptor)) {
      continue;
    }
    existing_lrc = format_synched_entries_to_lrc(entries);
    break;
  }
  const std::string incoming_lrc =
      (present && !value.isEmpty()) ? value.to8Bit(true) : std::string();
  if (incoming_lrc == existing_lrc) {
    return;
  }
  if (incoming_lrc.empty()) {
    tag->removeItem(kAsfSyncedLyricsKey);
    return;
  }
  std::vector<SynchedEntry> entries;
  parse_lrc_to_synched_entries(String(incoming_lrc, String::UTF8), entries);
  if (entries.empty()) {
    unsaved.push_back(kSyncedLyricsKey);
    return;
  }
  tag->setAttribute(kAsfSyncedLyricsKey,
                    ASF::Attribute(
                        encode_asf_synced_lyrics(entries, descriptor)));
}

rv_taglib_metadata* read_from_handle(const rv_taglib_file& file,
                                     int picture_mode,
                                     rv_taglib_picture_visitor visitor,
                                     void* userdata, int* status,
                                     char** message) {
  MetadataOwner metadata{static_cast<rv_taglib_metadata*>(
      std::calloc(1, sizeof(rv_taglib_metadata)))};
  if (!metadata.value) {
    throw std::bad_alloc();
  }

  const File* raw = file.ref.file();
  if (!raw) {
    set_error(RV_TAGLIB_INTERNAL, "file handle is not open", status, message);
    return nullptr;
  }
  const AudioProperties* audio = file.ref.audioProperties();
  if (audio) {
    metadata.value->length_ms = audio->lengthInMilliseconds();
    metadata.value->bitrate = audio->bitrate();
    int sample_rate = audio->sampleRate();
    if (const auto* wv_props = dynamic_cast<const WavPack::Properties*>(audio);
        wv_props && wv_props->isDsd()) {
      if (sample_rate > 0 &&
          sample_rate <= std::numeric_limits<int>::max() / 8) {
        sample_rate *= 8;
      }
    }
    metadata.value->sample_rate = sample_rate;
    metadata.value->channels = audio->channels();
    metadata.value->bits_per_sample = bits_per_sample(audio);
  }
  std::string codec;
  std::string container;
  format_names(raw, audio, codec, container);
  metadata.value->codec = duplicate(codec);
  metadata.value->container = duplicate(container);
  PropertyMap properties = file.ref.properties();
  inject_lyrics_properties(raw, properties);
  fill_properties(metadata.value, properties);
  if (picture_mode == RV_TAGLIB_PICTURES_FULL) {
    fill_pictures(metadata.value, file.ref.complexProperties("PICTURE"));
  } else if (picture_mode == RV_TAGLIB_PICTURES_INSPECT) {
    inspect_pictures(file.ref, visitor, userdata);
  }
  return metadata.release();
}

int save_impl(rv_taglib_file* file, int id3v2_version, char** message) {
  if (id3v2_version != 3 && id3v2_version != 4) {
    set_error(RV_TAGLIB_INVALID_INPUT, "ID3v2 version must be 3 or 4", nullptr,
              message);
    return RV_TAGLIB_INVALID_INPUT;
  }
  const ID3v2::Version version =
      id3v2_version == 3 ? ID3v2::v3 : ID3v2::v4;
  File* raw = file->ref.file();
  if (!raw) {
    set_error(RV_TAGLIB_INTERNAL, "file handle is not open", nullptr, message);
    return RV_TAGLIB_INTERNAL;
  }

  bool saved = false;
  if (auto* mpeg = dynamic_cast<MPEG::File*>(raw)) {
    saved = mpeg->save(MPEG::File::AllTags, File::StripNone, version);
  } else if (auto* wav = dynamic_cast<RIFF::WAV::File*>(raw)) {
    saved = wav->save(RIFF::WAV::File::AllTags, File::StripNone, version);
  } else if (auto* aiff = dynamic_cast<RIFF::AIFF::File*>(raw)) {
    saved = aiff->save(version);
  } else if (auto* dsf = dynamic_cast<DSF::File*>(raw)) {
    saved = dsf->save(version);
  } else if (auto* dsdiff = dynamic_cast<DSDIFF::File*>(raw)) {
    saved = dsdiff->save(DSDIFF::File::AllTags, File::StripNone, version);
  } else {
    saved = file->ref.save();
  }
  if (!saved) {
    set_error(RV_TAGLIB_SAVE, "TagLib failed to save the file", nullptr,
              message);
    return RV_TAGLIB_SAVE;
  }
  return RV_TAGLIB_OK;
}

template <typename Lock, typename Result, typename Body>
Result guarded_with_lock(int* status, char** message, Result failure,
                         Body body) noexcept {
  ensure_taglib_initialized();
  const Lock lock(taglib_rw_mutex());
  clear_outputs(status, message);
  try {
    return body();
  } catch (const std::bad_alloc&) {
    set_error(RV_TAGLIB_INTERNAL, "out of memory", status, message);
  } catch (const std::exception& error) {
    set_error(RV_TAGLIB_INTERNAL, error.what(), status, message);
  } catch (...) {
    set_error(RV_TAGLIB_INTERNAL, "unknown C++ exception", status, message);
  }
  return failure;
}

template <typename Result, typename Body>
Result guarded_read(int* status, char** message, Result failure,
                    Body body) noexcept {
  return guarded_with_lock<std::shared_lock<std::shared_mutex>>(
      status, message, failure, std::move(body));
}

template <typename Result, typename Body>
Result guarded_write(int* status, char** message, Result failure,
                     Body body) noexcept {
  return guarded_with_lock<std::unique_lock<std::shared_mutex>>(
      status, message, failure, std::move(body));
}

rv_taglib_metadata* read_path_impl(const FileName& name, int picture_mode,
                                   rv_taglib_picture_visitor visitor,
                                   void* userdata, int* status,
                                   char** message) {
  if (picture_mode != RV_TAGLIB_PICTURES_NONE &&
      picture_mode != RV_TAGLIB_PICTURES_INSPECT &&
      picture_mode != RV_TAGLIB_PICTURES_FULL) {
    set_error(RV_TAGLIB_INVALID_INPUT, "invalid picture mode", status, message);
    return nullptr;
  }
  auto file = open_stream_impl(name, false, AudioProperties::Average, status,
                               message);
  if (!file) {
    return nullptr;
  }
  return read_from_handle(*file, picture_mode, visitor, userdata, status,
                          message);
}

}  // namespace

extern "C" {
rv_taglib_file* rv_taglib_open(const char* path, int* status, char** message) {
  return guarded_write(
      status, message, static_cast<rv_taglib_file*>(nullptr),
      [&]() -> rv_taglib_file* {
        if (!path) {
          set_error(RV_TAGLIB_INVALID_INPUT, "path is null", status, message);
          return nullptr;
        }
        auto file = open_stream_impl(FileName(path), true,
                                     AudioProperties::Average, status, message);
        return file.release();
      });
}

#ifdef _WIN32
rv_taglib_file* rv_taglib_open_utf16(const wchar_t* path, int* status,
                                     char** message) {
  return guarded_write(
      status, message, static_cast<rv_taglib_file*>(nullptr),
      [&]() -> rv_taglib_file* {
        if (!path) {
          set_error(RV_TAGLIB_INVALID_INPUT, "path is null", status, message);
          return nullptr;
        }
        auto file = open_stream_impl(FileName(path), true,
                                     AudioProperties::Average, status, message);
        return file.release();
      });
}
#endif

void rv_taglib_file_free(rv_taglib_file* file) {
  if (!file) {
    return;
  }
  ensure_taglib_initialized();
  if (file->writable) {
    const std::unique_lock<std::shared_mutex> lock(taglib_rw_mutex());
    delete file;
  } else {
    const std::shared_lock<std::shared_mutex> lock(taglib_rw_mutex());
    delete file;
  }
}

rv_taglib_metadata* rv_taglib_read(const rv_taglib_file* file, int* status,
                                   char** message) {
  return guarded_read(
      status, message, static_cast<rv_taglib_metadata*>(nullptr),
      [&]() -> rv_taglib_metadata* {
        if (!file) {
          set_error(RV_TAGLIB_INVALID_INPUT, "file handle is null", status,
                    message);
          return nullptr;
        }
        return read_from_handle(*file, RV_TAGLIB_PICTURES_FULL, nullptr,
                                nullptr, status, message);
      });
}

rv_taglib_metadata* rv_taglib_read_path(const char* path, int picture_mode,
                                        rv_taglib_picture_visitor visitor,
                                        void* userdata, int* status,
                                        char** message) {
  return guarded_read(
      status, message, static_cast<rv_taglib_metadata*>(nullptr),
      [&]() -> rv_taglib_metadata* {
        if (!path) {
          set_error(RV_TAGLIB_INVALID_INPUT, "path is null", status, message);
          return nullptr;
        }
        return read_path_impl(FileName(path), picture_mode, visitor, userdata,
                              status, message);
      });
}

#ifdef _WIN32
rv_taglib_metadata* rv_taglib_read_path_utf16(const wchar_t* path,
                                              int picture_mode,
                                              rv_taglib_picture_visitor visitor,
                                              void* userdata, int* status,
                                              char** message) {
  return guarded_read(
      status, message, static_cast<rv_taglib_metadata*>(nullptr),
      [&]() -> rv_taglib_metadata* {
        if (!path) {
          set_error(RV_TAGLIB_INVALID_INPUT, "path is null", status, message);
          return nullptr;
        }
        return read_path_impl(FileName(path), picture_mode, visitor, userdata,
                              status, message);
      });
}
#endif

void rv_taglib_metadata_free(rv_taglib_metadata* metadata) {
  if (!metadata) {
    return;
  }
  if (metadata->properties) {
    for (size_t i = 0; i < metadata->property_count; i++) {
      free_property(metadata->properties[i]);
    }
  }
  std::free(metadata->properties);
  if (metadata->pictures) {
    for (size_t i = 0; i < metadata->picture_count; i++) {
      rv_taglib_picture& picture = metadata->pictures[i];
      std::free(const_cast<uint8_t*>(picture.data));
      std::free(const_cast<char*>(picture.mime_type));
      std::free(const_cast<char*>(picture.description));
      std::free(const_cast<char*>(picture.picture_type));
    }
  }
  std::free(metadata->pictures);
  std::free(const_cast<char*>(metadata->codec));
  std::free(const_cast<char*>(metadata->container));
  std::free(metadata);
}

int rv_taglib_set_properties(rv_taglib_file* file,
                             const rv_taglib_property* properties,
                             size_t property_count,
                             rv_taglib_strings* unsaved, char** message) {
  if (unsaved) {
    unsaved->items = nullptr;
    unsaved->count = 0;
  }
  return guarded_write<int>(nullptr, message, RV_TAGLIB_INTERNAL, [&]() -> int {
    if (!file || (!properties && property_count > 0) || !unsaved) {
      set_error(RV_TAGLIB_INVALID_INPUT, "invalid argument", nullptr, message);
      return RV_TAGLIB_INVALID_INPUT;
    }
    File* raw = file->ref.file();
    if (!raw) {
      set_error(RV_TAGLIB_INTERNAL, "file handle is not open", nullptr, message);
      return RV_TAGLIB_INTERNAL;
    }
    const bool id3v2_target = is_id3v2_container(raw);
    const bool mp4_target = dynamic_cast<MP4::File*>(raw) != nullptr;
    const bool asf_target = dynamic_cast<ASF::File*>(raw) != nullptr;

    // Lyrics are intercepted instead of entering PropertyMap so TagLib never
    // writes a stray TXXX:SYNCEDLYRICS or a duplicate freeform item.
    bool synced_present = false;
    String synced_value;
    bool unsynced_present = false;
    String unsynced_value;

    PropertyMap map;
    // TagLib's PropertyMap cannot hold an empty value list, and replacing the
    // whole map removes a key that is absent from it. Those keys are reported
    // as unsaved so the caller learns the requested values were not stored.
    std::vector<String> empty_keys;
    for (size_t i = 0; i < property_count; i++) {
      const rv_taglib_property& source = properties[i];
      if (!source.key || (!source.values && source.value_count > 0)) {
        set_error(RV_TAGLIB_INVALID_INPUT, "invalid property", nullptr, message);
        return RV_TAGLIB_INVALID_INPUT;
      }
      StringList values;
      for (size_t j = 0; j < source.value_count; j++) {
        if (!source.values[j]) {
          set_error(RV_TAGLIB_INVALID_INPUT, "invalid property value", nullptr,
                    message);
          return RV_TAGLIB_INVALID_INPUT;
        }
        values.append(utf8_to_taglib_string(source.values[j]));
      }
      const String key = utf8_to_taglib_string(source.key);
      const String upper = key.upper();
      if ((id3v2_target || asf_target || mp4_target) &&
          upper == kSyncedLyricsKey) {
        synced_present = true;
        if (!values.isEmpty()) {
          synced_value = values[0];
        }
        continue;
      }
      if (mp4_target && upper == kUnsyncedLyricsKey) {
        unsynced_present = true;
        if (!values.isEmpty()) {
          unsynced_value = values[0];
        }
        continue;
      }
      if (values.isEmpty()) {
        empty_keys.push_back(key);
        continue;
      }
      map.insert(key, values);
    }

    if (id3v2_target) {
      if (ID3v2::Tag* tag = find_id3v2_tag(raw, false)) {
        const auto dropped = unsupported_uslt_frames(tag);
        if (!dropped.empty()) {
          bool has_prefixed = false;
          for (const auto& [k, _] : map) {
            if (k.upper().startsWith(kLyricsPrefix)) {
              has_prefixed = true;
              break;
            }
          }
          if (!has_prefixed && map.contains(kLyricsKey) &&
              !map[kLyricsKey].isEmpty() &&
              map[kLyricsKey][0] == dropped.front()->text()) {
            // Unrelated edit passing back the read-out text of a non-ASCII
            // description USLT frame: keep the original frame untouched.
            map.erase(kLyricsKey);
          } else {
            for (ID3v2::UnsynchronizedLyricsFrame* frame : dropped) {
              tag->removeFrame(frame);
            }
          }
        }
      }
    }

    const PropertyMap ignored = file->ref.setProperties(map);

    // Apply the intercepted frames only after setProperties, so its
    // absent-key removal pass cannot clobber them.
    std::vector<String> unsaved_extra;
    if (id3v2_target) {
      apply_id3v2_synced_lyrics(raw, synced_present, synced_value,
                                unsaved_extra);
    } else if (asf_target) {
      apply_asf_synced_lyrics(static_cast<ASF::File*>(raw)->tag(),
                              synced_present, synced_value, unsaved_extra);
    }
    if (mp4_target) {
      MP4::Tag* mp4_tag = static_cast<MP4::File*>(raw)->tag();
      apply_mp4_freeform_lyrics(mp4_tag, kMp4SyncedLyricsKey,
                                kMp4SyncedLyricsAliases, synced_present,
                                synced_value);
      apply_mp4_freeform_lyrics(mp4_tag, kMp4UnsyncedLyricsKey,
                                kMp4UnsyncedLyricsAliases, unsynced_present,
                                unsynced_value);
    }

    const size_t count =
        ignored.size() + empty_keys.size() + unsaved_extra.size();
    if (count > 0) {
      StringsOwner out;
      out.value.items = static_cast<char**>(std::calloc(count, sizeof(char*)));
      if (!out.value.items) {
        throw std::bad_alloc();
      }
      out.value.count = count;
      size_t index = 0;
      for (const auto& [key, values] : ignored) {
        out.value.items[index++] = duplicate(key);
      }
      for (const String& key : empty_keys) {
        out.value.items[index++] = duplicate(key);
      }
      for (const String& key : unsaved_extra) {
        out.value.items[index++] = duplicate(key);
      }
      *unsaved = out.value;
      out.value = {};
    }
    return RV_TAGLIB_OK;
  });
}

int rv_taglib_set_pictures(rv_taglib_file* file,
                           const rv_taglib_picture* pictures,
                           size_t picture_count, char** message) {
  return guarded_write<int>(nullptr, message, RV_TAGLIB_INTERNAL, [&]() -> int {
    if (!file || (!pictures && picture_count > 0)) {
      set_error(RV_TAGLIB_INVALID_INPUT, "invalid argument", nullptr, message);
      return RV_TAGLIB_INVALID_INPUT;
    }
    List<VariantMap> list;
    for (size_t i = 0; i < picture_count; i++) {
      const rv_taglib_picture& source = pictures[i];
      if (!source.data && source.data_len > 0) {
        set_error(RV_TAGLIB_INVALID_INPUT, "picture data is null", nullptr,
                  message);
        return RV_TAGLIB_INVALID_INPUT;
      }
      if (source.data_len > std::numeric_limits<unsigned int>::max()) {
        set_error(RV_TAGLIB_INVALID_INPUT, "picture is too large", nullptr,
                  message);
        return RV_TAGLIB_INVALID_INPUT;
      }
      VariantMap map;
      map.insert("data", ByteVector(reinterpret_cast<const char*>(source.data),
                                    static_cast<unsigned int>(source.data_len)));
      map.insert("mimeType", utf8_to_taglib_string(source.mime_type));
      map.insert("description", utf8_to_taglib_string(source.description));
      map.insert("pictureType", utf8_to_taglib_string(source.picture_type));
      list.append(map);
    }
    if (!file->ref.setComplexProperties("PICTURE", list)) {
      set_error(RV_TAGLIB_UNSUPPORTED,
                "the file format does not store pictures", nullptr, message);
      return RV_TAGLIB_UNSUPPORTED;
    }
    return RV_TAGLIB_OK;
  });
}

int rv_taglib_save(rv_taglib_file* file, int id3v2_version, char** message) {
  return guarded_write<int>(nullptr, message, RV_TAGLIB_INTERNAL, [&]() -> int {
    if (!file) {
      set_error(RV_TAGLIB_INVALID_INPUT, "file handle is null", nullptr,
                message);
      return RV_TAGLIB_INVALID_INPUT;
    }
    return save_impl(file, id3v2_version, message);
  });
}

void rv_taglib_strings_free(rv_taglib_strings* strings) {
  if (!strings) {
    return;
  }
  if (strings->items) {
    for (size_t i = 0; i < strings->count; i++) {
      std::free(strings->items[i]);
    }
  }
  std::free(strings->items);
  strings->items = nullptr;
  strings->count = 0;
}

void rv_taglib_message_free(char* message) { std::free(message); }

#define RV_TAGLIB_STR_INNER(value) #value
#define RV_TAGLIB_STR(value) RV_TAGLIB_STR_INNER(value)

const char* rv_taglib_version(void) {
  return RV_TAGLIB_STR(TAGLIB_MAJOR_VERSION) "." RV_TAGLIB_STR(
      TAGLIB_MINOR_VERSION) "." RV_TAGLIB_STR(TAGLIB_PATCH_VERSION);
}

}  // extern "C"
