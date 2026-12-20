//! Safe API over the C wrapper in `native/rv_taglib.cpp`.
//!
//! All `unsafe` FFI calls in this workspace are confined to this crate and
//! paired with RAII drop guards plus `catch_unwind` across C callbacks.

use serde::{Deserialize, Serialize};
use std::any::Any;
use std::collections::BTreeMap;
use std::ffi::{CStr, CString, c_void};
use std::os::raw::{c_char, c_int};
use std::panic::{AssertUnwindSafe, catch_unwind, resume_unwind};
use std::path::Path;
use std::ptr;

mod executor;

pub use executor::{TaglibCallOptions, TaglibExecutor, TaglibPriority, in_process_taglib_executor};

const PICTURES_NONE: c_int = 0;
const PICTURES_INSPECT: c_int = 1;
const PICTURES_FULL: c_int = 2;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum TaglibErrorKind {
    Io,
    Unsupported,
    Corrupt,
    Save,
    InvalidInput,
    Internal,
    Crashed,
    Timeout,
}

impl TaglibErrorKind {
    fn from_status(status: c_int) -> Self {
        match status {
            1 => Self::Io,
            2 => Self::Unsupported,
            3 => Self::Corrupt,
            4 => Self::Save,
            5 => Self::InvalidInput,
            _ => Self::Internal,
        }
    }

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Io => "io",
            Self::Unsupported => "unsupported",
            Self::Corrupt => "corrupt",
            Self::Save => "save",
            Self::InvalidInput => "invalid-input",
            Self::Internal => "internal",
            Self::Crashed => "crashed",
            Self::Timeout => "timeout",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{kind}: {message}", kind = kind.as_str())]
pub struct TaglibError {
    pub kind: TaglibErrorKind,
    pub message: String,
}

impl TaglibError {
    fn new(kind: TaglibErrorKind, message: impl Into<String>) -> Self {
        Self {
            kind,
            message: message.into(),
        }
    }

    pub fn crashed(message: impl Into<String>) -> Self {
        Self::new(TaglibErrorKind::Crashed, message)
    }

    pub fn timeout(message: impl Into<String>) -> Self {
        Self::new(TaglibErrorKind::Timeout, message)
    }

    pub fn kind(&self) -> TaglibErrorKind {
        self.kind
    }

    pub fn message(&self) -> &str {
        &self.message
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TaglibPicture {
    pub data: Vec<u8>,
    pub mime_type: String,
    pub description: String,
    pub picture_type: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TaglibMetadata {
    pub length_ms: i64,
    pub bitrate: i32,
    pub sample_rate: i32,
    pub channels: i32,
    pub bits_per_sample: i32,
    pub codec: String,
    pub container: String,
    pub properties: BTreeMap<String, Vec<String>>,
    pub pictures: Vec<TaglibPicture>,
}

/// Single-pass audio stream properties and text tags without copied picture buffers.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TaglibAudioSummary {
    pub length_ms: i64,
    pub bitrate: i32,
    pub sample_rate: i32,
    pub channels: i32,
    pub bits_per_sample: i32,
    pub codec: String,
    pub container: String,
    pub properties: BTreeMap<String, Vec<String>>,
    pub has_pictures: bool,
    pub primary_picture_mime: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TaglibPictureInput {
    pub data: Vec<u8>,
    pub mime_type: Option<String>,
    pub description: Option<String>,
    pub picture_type: Option<String>,
}

impl TaglibPictureInput {
    pub fn new(data: Vec<u8>) -> Self {
        Self {
            data,
            mime_type: None,
            description: None,
            picture_type: None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TaglibWriteOptions {
    pub properties: Option<BTreeMap<String, Vec<String>>>,
    pub pictures: Option<Vec<TaglibPictureInput>>,
    pub id3v2_version: Option<i32>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TaglibWriteResult {
    pub unsaved_fields: Vec<String>,
}

#[repr(C)]
struct RawProperty {
    key: *const c_char,
    values: *const *const c_char,
    value_count: usize,
}

#[repr(C)]
struct RawOwnedProperty {
    key: *mut c_char,
    values: *mut *mut c_char,
    value_count: usize,
}

#[repr(C)]
struct RawPicture {
    data: *const u8,
    data_len: usize,
    mime_type: *const c_char,
    description: *const c_char,
    picture_type: *const c_char,
}

#[repr(C)]
struct RawMetadata {
    length_ms: i64,
    bitrate: i32,
    sample_rate: i32,
    channels: i32,
    bits_per_sample: i32,
    codec: *const c_char,
    container: *const c_char,
    properties: *mut RawOwnedProperty,
    property_count: usize,
    pictures: *mut RawPicture,
    picture_count: usize,
}

#[repr(C)]
struct RawStrings {
    items: *mut *mut c_char,
    count: usize,
}

#[repr(C)]
struct RawFile {
    _opaque: [u8; 0],
}

type RawPictureVisitor = Option<
    unsafe extern "C" fn(
        userdata: *mut c_void,
        data: *const u8,
        data_len: usize,
        mime_type: *const c_char,
    ) -> c_int,
>;

struct Message(*mut c_char);

impl Drop for Message {
    fn drop(&mut self) {
        if !self.0.is_null() {
            // SAFETY: `self.0` was allocated by `rv_taglib` via `std::malloc` and is owned uniquely here.
            unsafe { rv_taglib_message_free(self.0) }
        }
    }
}

struct FileHandle(*mut RawFile);

impl Drop for FileHandle {
    fn drop(&mut self) {
        if !self.0.is_null() {
            // SAFETY: `self.0` is an exclusive handle returned by `rv_taglib_open*`.
            unsafe { rv_taglib_file_free(self.0) }
        }
    }
}

struct MetadataHandle(*mut RawMetadata);

impl Drop for MetadataHandle {
    fn drop(&mut self) {
        if !self.0.is_null() {
            // SAFETY: `self.0` is an exclusive struct returned by `rv_taglib_read*` (or `calloc` in tests).
            unsafe { rv_taglib_metadata_free(self.0) }
        }
    }
}

struct StringsHandle(RawStrings);

impl Drop for StringsHandle {
    fn drop(&mut self) {
        // SAFETY: `self.0` holds wrapper-allocated C string array pointers (or null/zero).
        unsafe { rv_taglib_strings_free(&mut self.0) }
    }
}

unsafe extern "C" {
    fn rv_taglib_version() -> *const c_char;
    #[cfg(unix)]
    fn rv_taglib_open(
        path: *const c_char,
        status: *mut c_int,
        message: *mut *mut c_char,
    ) -> *mut RawFile;
    fn rv_taglib_file_free(file: *mut RawFile);
    #[cfg(test)]
    fn rv_taglib_read(
        file: *const RawFile,
        status: *mut c_int,
        message: *mut *mut c_char,
    ) -> *mut RawMetadata;
    #[cfg(unix)]
    fn rv_taglib_read_path(
        path: *const c_char,
        picture_mode: c_int,
        visitor: RawPictureVisitor,
        userdata: *mut c_void,
        status: *mut c_int,
        message: *mut *mut c_char,
    ) -> *mut RawMetadata;
    fn rv_taglib_metadata_free(metadata: *mut RawMetadata);
    fn rv_taglib_set_properties(
        file: *mut RawFile,
        properties: *const RawProperty,
        property_count: usize,
        unsaved: *mut RawStrings,
        message: *mut *mut c_char,
    ) -> c_int;
    fn rv_taglib_set_pictures(
        file: *mut RawFile,
        pictures: *const RawPicture,
        picture_count: usize,
        message: *mut *mut c_char,
    ) -> c_int;
    fn rv_taglib_save(file: *mut RawFile, id3v2_version: c_int, message: *mut *mut c_char)
    -> c_int;
    fn rv_taglib_strings_free(strings: *mut RawStrings);
    fn rv_taglib_message_free(message: *mut c_char);
    #[cfg(windows)]
    fn rv_taglib_open_utf16(
        path: *const u16,
        status: *mut c_int,
        message: *mut *mut c_char,
    ) -> *mut RawFile;
    #[cfg(windows)]
    fn rv_taglib_read_path_utf16(
        path: *const u16,
        picture_mode: c_int,
        visitor: RawPictureVisitor,
        userdata: *mut c_void,
        status: *mut c_int,
        message: *mut *mut c_char,
    ) -> *mut RawMetadata;
}

fn cstr_to_string_or(ptr: *const c_char, fallback: &str) -> String {
    if ptr.is_null() {
        return fallback.to_owned();
    }
    // SAFETY: Non-null C strings from `rv_taglib` are NUL-terminated and valid for the call duration.
    unsafe { CStr::from_ptr(ptr) }
        .to_string_lossy()
        .into_owned()
}

fn cstr_to_string(ptr: *const c_char) -> String {
    cstr_to_string_or(ptr, "")
}

fn take_message(message: Message, fallback: &str) -> String {
    if message.0.is_null() {
        fallback.to_owned()
    } else {
        cstr_to_string(message.0)
    }
}

fn status_error(status: c_int, message: Message, fallback: &str) -> TaglibError {
    let kind = if status == 0 {
        TaglibErrorKind::Internal
    } else {
        TaglibErrorKind::from_status(status)
    };
    TaglibError::new(kind, take_message(message, fallback))
}

pub fn taglib_version() -> &'static str {
    // SAFETY: `rv_taglib_version` returns a static NUL-terminated string literal.
    let ptr = unsafe { rv_taglib_version() };
    if ptr.is_null() {
        return "";
    }
    // SAFETY: `ptr` points to static read-only storage with a trailing NUL byte.
    unsafe { CStr::from_ptr(ptr) }.to_str().unwrap_or("")
}

fn invalid_input(message: &str) -> TaglibError {
    TaglibError::new(TaglibErrorKind::InvalidInput, message)
}

#[cfg(unix)]
fn encode_unix_path(path: &Path) -> Result<CString, TaglibError> {
    use std::os::unix::ffi::OsStrExt;
    CString::new(path.as_os_str().as_bytes())
        .map_err(|_| invalid_input("path contains an interior NUL byte"))
}

#[cfg(windows)]
fn encode_windows_path(path: &Path) -> Result<Vec<u16>, TaglibError> {
    use std::os::windows::ffi::OsStrExt;
    let mut units: Vec<u16> = path.as_os_str().encode_wide().collect();
    if units.contains(&0) || has_unpaired_surrogate(&units) {
        return Err(invalid_input(
            "path contains an interior NUL or an unpaired surrogate",
        ));
    }
    check_regular_file(path)?;
    units.push(0);
    Ok(units)
}

#[cfg(unix)]
fn open_file(path: &Path) -> Result<FileHandle, TaglibError> {
    let c_path = encode_unix_path(path)?;
    let mut status = 0;
    let mut message = ptr::null_mut();
    // SAFETY: `c_path` is NUL-terminated; `status` and `message` are valid stack out-pointers.
    let file = unsafe { rv_taglib_open(c_path.as_ptr(), &mut status, &mut message) };
    if file.is_null() {
        Err(status_error(
            status,
            Message(message),
            "failed to open audio file",
        ))
    } else {
        let _ = Message(message);
        Ok(FileHandle(file))
    }
}

#[cfg(windows)]
fn open_file(path: &Path) -> Result<FileHandle, TaglibError> {
    let units = encode_windows_path(path)?;
    let mut status = 0;
    let mut message = ptr::null_mut();
    // SAFETY: `units` is NUL-terminated UTF-16 validated against interior NULs and unpaired surrogates.
    let file = unsafe { rv_taglib_open_utf16(units.as_ptr(), &mut status, &mut message) };
    if file.is_null() {
        Err(status_error(
            status,
            Message(message),
            "failed to open audio file",
        ))
    } else {
        let _ = Message(message);
        Ok(FileHandle(file))
    }
}

#[cfg(unix)]
fn read_path_raw(
    path: &Path,
    picture_mode: c_int,
    visitor: RawPictureVisitor,
    userdata: *mut c_void,
) -> Result<MetadataHandle, TaglibError> {
    let c_path = encode_unix_path(path)?;
    let mut status = 0;
    let mut message = ptr::null_mut();
    // SAFETY: `c_path` is NUL-terminated, `visitor`/`userdata` remain valid for the synchronous call,
    // and C++ opens `O_RDONLY | O_NONBLOCK` + checks `fstat` regular-file invariants in one pass.
    let raw = unsafe {
        rv_taglib_read_path(
            c_path.as_ptr(),
            picture_mode,
            visitor,
            userdata,
            &mut status,
            &mut message,
        )
    };
    let handle = MetadataHandle(raw);
    if handle.0.is_null() {
        Err(status_error(
            status,
            Message(message),
            "failed to read audio metadata",
        ))
    } else {
        let _ = Message(message);
        Ok(handle)
    }
}

#[cfg(windows)]
fn read_path_raw(
    path: &Path,
    picture_mode: c_int,
    visitor: RawPictureVisitor,
    userdata: *mut c_void,
) -> Result<MetadataHandle, TaglibError> {
    let units = encode_windows_path(path)?;
    let mut status = 0;
    let mut message = ptr::null_mut();
    // SAFETY: `units` is validated NUL-terminated UTF-16 and `visitor`/`userdata` live for this call.
    let raw = unsafe {
        rv_taglib_read_path_utf16(
            units.as_ptr(),
            picture_mode,
            visitor,
            userdata,
            &mut status,
            &mut message,
        )
    };
    let handle = MetadataHandle(raw);
    if handle.0.is_null() {
        Err(status_error(
            status,
            Message(message),
            "failed to read audio metadata",
        ))
    } else {
        let _ = Message(message);
        Ok(handle)
    }
}

#[cfg(windows)]
fn check_regular_file(path: &Path) -> Result<(), TaglibError> {
    let metadata = path
        .metadata()
        .map_err(|error| TaglibError::new(TaglibErrorKind::Io, error.to_string()))?;
    if !metadata.is_file() {
        return Err(TaglibError::new(
            TaglibErrorKind::Io,
            "audio path is not a regular file",
        ));
    }
    Ok(())
}

#[cfg(windows)]
fn has_unpaired_surrogate(units: &[u16]) -> bool {
    let mut index = 0;
    while index < units.len() {
        let unit = units[index];
        if (0xD800..=0xDBFF).contains(&unit) {
            let Some(next) = units.get(index + 1) else {
                return true;
            };
            if !(0xDC00..=0xDFFF).contains(next) {
                return true;
            }
            index += 2;
        } else if (0xDC00..=0xDFFF).contains(&unit) {
            return true;
        } else {
            index += 1;
        }
    }
    false
}

fn decode_properties(raw: &RawMetadata) -> BTreeMap<String, Vec<String>> {
    let mut properties = BTreeMap::new();
    if !raw.properties.is_null() {
        for index in 0..raw.property_count {
            // SAFETY: `raw.properties` has `raw.property_count` initialized elements.
            let property = unsafe { &*raw.properties.add(index) };
            let key = cstr_to_string(property.key);
            let mut values = Vec::with_capacity(property.value_count);
            if !property.values.is_null() {
                for value_index in 0..property.value_count {
                    // SAFETY: `property.values` has `property.value_count` initialized pointers.
                    let value = unsafe { *property.values.add(value_index) };
                    values.push(cstr_to_string(value));
                }
            }
            properties.insert(key, values);
        }
    }
    properties
}

fn decode_pictures(raw: &RawMetadata) -> Vec<TaglibPicture> {
    let mut pictures = Vec::with_capacity(raw.picture_count);
    if !raw.pictures.is_null() {
        for index in 0..raw.picture_count {
            // SAFETY: `raw.pictures` has `raw.picture_count` initialized elements.
            let picture = unsafe { &*raw.pictures.add(index) };
            let data = if picture.data.is_null() || picture.data_len == 0 {
                Vec::new()
            } else {
                // SAFETY: Non-null `picture.data` points to `picture.data_len` bytes allocated in C.
                unsafe { std::slice::from_raw_parts(picture.data, picture.data_len) }.to_vec()
            };
            pictures.push(TaglibPicture {
                data,
                mime_type: cstr_to_string(picture.mime_type),
                description: cstr_to_string(picture.description),
                picture_type: cstr_to_string(picture.picture_type),
            });
        }
    }
    pictures
}

/// Reads audio properties, text tags, and full embedded cover buffers in one read-only pass.
pub fn read_audio_metadata(path: &Path) -> Result<TaglibMetadata, TaglibError> {
    let metadata = read_path_raw(path, PICTURES_FULL, None, ptr::null_mut())?;
    // SAFETY: `read_path_raw` verified `metadata.0` is non-null and initialized.
    let raw = unsafe { &*metadata.0 };
    Ok(TaglibMetadata {
        length_ms: raw.length_ms,
        bitrate: raw.bitrate,
        sample_rate: raw.sample_rate,
        channels: raw.channels,
        bits_per_sample: raw.bits_per_sample,
        codec: cstr_to_string_or(raw.codec, "unknown"),
        container: cstr_to_string_or(raw.container, "unknown"),
        properties: decode_properties(raw),
        pictures: decode_pictures(raw),
    })
}

/// Reads audio properties and text tags in a single pass without decoding or copying embedded covers.
pub fn read_audio_tags_and_properties(path: &Path) -> Result<TaglibAudioSummary, TaglibError> {
    let metadata = read_path_raw(path, PICTURES_NONE, None, ptr::null_mut())?;
    // SAFETY: `read_path_raw` verified `metadata.0` is non-null and initialized.
    let raw = unsafe { &*metadata.0 };
    Ok(TaglibAudioSummary {
        length_ms: raw.length_ms,
        bitrate: raw.bitrate,
        sample_rate: raw.sample_rate,
        channels: raw.channels,
        bits_per_sample: raw.bits_per_sample,
        codec: cstr_to_string_or(raw.codec, "unknown"),
        container: cstr_to_string_or(raw.container, "unknown"),
        properties: decode_properties(raw),
        has_pictures: false,
        primary_picture_mime: None,
    })
}

struct PictureVisitState<F, R> {
    has_pictures: bool,
    primary_mime: Option<String>,
    callback: Option<F>,
    output: Option<R>,
    panic_payload: Option<Box<dyn Any + Send + 'static>>,
}

unsafe extern "C" fn visit_picture_trampoline<F, R>(
    userdata: *mut c_void,
    data: *const u8,
    data_len: usize,
    mime_type: *const c_char,
) -> c_int
where
    F: FnOnce(&[u8], &str) -> R,
{
    // SAFETY: `userdata` points to the stack-pinned `PictureVisitState<F, R>` passed to `read_path_raw`.
    let state = unsafe { &mut *userdata.cast::<PictureVisitState<F, R>>() };
    let outcome = catch_unwind(AssertUnwindSafe(|| {
        state.has_pictures = true;
        if data.is_null() || data_len == 0 {
            return 1;
        }
        let mime = if mime_type.is_null() {
            ""
        } else {
            // SAFETY: Non-null `mime_type` is a valid NUL-terminated C string for this callback frame.
            unsafe { CStr::from_ptr(mime_type) }.to_str().unwrap_or("")
        };
        if state.primary_mime.is_none() && !mime.is_empty() {
            state.primary_mime = Some(mime.to_owned());
        }
        if let Some(callback) = state.callback.take() {
            // SAFETY: Non-null `data` with `data_len > 0` points to TagLib's live ByteVector buffer.
            let slice = unsafe { std::slice::from_raw_parts(data, data_len) };
            state.output = Some(callback(slice, mime));
        }
        // First non-empty cover processed; no need to materialize or visit subsequent pictures.
        0
    }));
    match outcome {
        Ok(keep_going) => keep_going,
        Err(payload) => {
            state.panic_payload = Some(payload);
            0
        }
    }
}

/// Reads audio properties and text tags in one open pass while streaming the first non-empty
/// embedded picture slice directly into `on_primary_picture` without intermediate buffer copies.
pub fn read_audio_metadata_streaming_cover<R, F>(
    path: &Path,
    on_primary_picture: F,
) -> Result<(TaglibAudioSummary, Option<R>), TaglibError>
where
    F: FnOnce(&[u8], &str) -> R,
{
    let mut state = PictureVisitState {
        has_pictures: false,
        primary_mime: None,
        callback: Some(on_primary_picture),
        output: None,
        panic_payload: None,
    };
    let result = read_path_raw(
        path,
        PICTURES_INSPECT,
        Some(visit_picture_trampoline::<F, R>),
        (&raw mut state).cast::<c_void>(),
    );
    if let Some(payload) = state.panic_payload {
        resume_unwind(payload);
    }
    let metadata = result?;
    // SAFETY: `read_path_raw` verified `metadata.0` is non-null and initialized.
    let raw = unsafe { &*metadata.0 };
    Ok((
        TaglibAudioSummary {
            length_ms: raw.length_ms,
            bitrate: raw.bitrate,
            sample_rate: raw.sample_rate,
            channels: raw.channels,
            bits_per_sample: raw.bits_per_sample,
            codec: cstr_to_string_or(raw.codec, "unknown"),
            container: cstr_to_string_or(raw.container, "unknown"),
            properties: decode_properties(raw),
            has_pictures: state.has_pictures,
            primary_picture_mime: state.primary_mime,
        },
        state.output,
    ))
}

pub fn write_audio_metadata(
    path: &Path,
    options: &TaglibWriteOptions,
) -> Result<TaglibWriteResult, TaglibError> {
    write_audio_metadata_parts(
        path,
        options.properties.as_ref(),
        options.pictures.as_deref(),
        options.id3v2_version,
    )
}

/// [`write_audio_metadata`] over borrowed parts, so a caller writing the same artwork to many
/// files shares one buffer instead of cloning it into a [`TaglibWriteOptions`] per file.
pub fn write_audio_metadata_parts(
    path: &Path,
    properties: Option<&BTreeMap<String, Vec<String>>>,
    pictures: Option<&[TaglibPictureInput]>,
    id3v2_version: Option<i32>,
) -> Result<TaglibWriteResult, TaglibError> {
    let file = open_file(path)?;
    let mut unsaved_fields = Vec::new();
    if let Some(properties) = properties {
        unsaved_fields = set_properties(file.0, properties)?;
    }
    if let Some(pictures) = pictures {
        set_pictures(file.0, pictures)?;
    }
    let version = id3v2_version.unwrap_or(4);
    let mut message = ptr::null_mut();
    // SAFETY: `file.0` is an open handle from `open_file` and `message` is a valid out-pointer.
    let status = unsafe { rv_taglib_save(file.0, version, &mut message) };
    if status != 0 {
        return Err(status_error(
            status,
            Message(message),
            "failed to save audio file",
        ));
    }
    let _ = Message(message);
    Ok(TaglibWriteResult { unsaved_fields })
}

fn set_properties(
    file: *mut RawFile,
    properties: &BTreeMap<String, Vec<String>>,
) -> Result<Vec<String>, TaglibError> {
    let mut keys = Vec::with_capacity(properties.len());
    let mut value_storage: Vec<Vec<CString>> = Vec::with_capacity(properties.len());
    let mut value_ptrs: Vec<Vec<*const c_char>> = Vec::with_capacity(properties.len());
    for (key, values) in properties {
        let key = CString::new(key.as_str())
            .map_err(|_| invalid_input("property key contains an interior NUL byte"))?;
        let mut stored = Vec::with_capacity(values.len());
        for value in values {
            stored.push(
                CString::new(value.as_str())
                    .map_err(|_| invalid_input("property value contains an interior NUL byte"))?,
            );
        }
        keys.push(key);
        value_storage.push(stored);
    }
    for stored in &value_storage {
        value_ptrs.push(stored.iter().map(|value| value.as_ptr()).collect());
    }
    let mut raw = Vec::with_capacity(keys.len());
    for (index, key) in keys.iter().enumerate() {
        raw.push(RawProperty {
            key: key.as_ptr(),
            values: if value_ptrs[index].is_empty() {
                ptr::null()
            } else {
                value_ptrs[index].as_ptr()
            },
            value_count: value_ptrs[index].len(),
        });
    }
    let mut unsaved = RawStrings {
        items: ptr::null_mut(),
        count: 0,
    };
    let mut message = ptr::null_mut();
    // SAFETY: `keys`, `value_storage`, `value_ptrs`, and `raw` stay alive across this FFI call.
    let status = unsafe {
        rv_taglib_set_properties(
            file,
            if raw.is_empty() {
                ptr::null()
            } else {
                raw.as_ptr()
            },
            raw.len(),
            &mut unsaved,
            &mut message,
        )
    };
    let owned = StringsHandle(unsaved);
    if status != 0 {
        return Err(status_error(
            status,
            Message(message),
            "failed to set properties",
        ));
    }
    let _ = Message(message);
    let mut fields = Vec::new();
    if !owned.0.items.is_null() {
        for index in 0..owned.0.count {
            // SAFETY: `owned.0.items` contains `owned.0.count` allocated string pointers.
            let item = unsafe { *owned.0.items.add(index) };
            if !item.is_null() {
                fields.push(cstr_to_string(item));
            }
        }
    }
    Ok(fields)
}

fn set_pictures(file: *mut RawFile, pictures: &[TaglibPictureInput]) -> Result<(), TaglibError> {
    let mut mime = Vec::with_capacity(pictures.len());
    let mut description = Vec::with_capacity(pictures.len());
    let mut picture_type = Vec::with_capacity(pictures.len());
    for picture in pictures {
        mime.push(cstring_or_empty(picture.mime_type.as_deref())?);
        description.push(cstring_or_empty(picture.description.as_deref())?);
        picture_type.push(cstring_or_empty(picture.picture_type.as_deref())?);
    }
    let mut raw = Vec::with_capacity(pictures.len());
    for (index, picture) in pictures.iter().enumerate() {
        raw.push(RawPicture {
            data: if picture.data.is_empty() {
                ptr::null()
            } else {
                picture.data.as_ptr()
            },
            data_len: picture.data.len(),
            mime_type: mime[index].as_ptr(),
            description: description[index].as_ptr(),
            picture_type: picture_type[index].as_ptr(),
        });
    }
    let mut message = ptr::null_mut();
    // SAFETY: `pictures`, `mime`, `description`, `picture_type`, and `raw` outlive the FFI call.
    let status = unsafe {
        rv_taglib_set_pictures(
            file,
            if raw.is_empty() {
                ptr::null()
            } else {
                raw.as_ptr()
            },
            raw.len(),
            &mut message,
        )
    };
    if status != 0 {
        return Err(status_error(
            status,
            Message(message),
            "failed to set pictures",
        ));
    }
    let _ = Message(message);
    Ok(())
}

fn cstring_or_empty(value: Option<&str>) -> Result<CString, TaglibError> {
    CString::new(value.unwrap_or(""))
        .map_err(|_| invalid_input("picture text contains an interior NUL byte"))
}

#[cfg(test)]
mod tests {
    #[test]
    fn worker_errors_have_stable_wire_names() {
        for (error, kind, name) in [
            (
                TaglibError::crashed("child exited"),
                TaglibErrorKind::Crashed,
                "crashed",
            ),
            (
                TaglibError::timeout("deadline elapsed"),
                TaglibErrorKind::Timeout,
                "timeout",
            ),
        ] {
            assert_eq!(error.kind(), kind);
            assert_eq!(kind.as_str(), name);
            let json = serde_json::to_string(&kind).unwrap();
            assert_eq!(json, format!("\"{name}\""));
            assert_eq!(
                serde_json::from_str::<TaglibErrorKind>(&json).unwrap(),
                kind
            );
        }
    }

    #[test]
    fn write_options_and_picture_input_round_trip() {
        let picture = TaglibPictureInput {
            data: vec![0, 0xff, 7],
            mime_type: Some("image/png".into()),
            description: None,
            picture_type: Some("Front Cover".into()),
        };
        let json = serde_json::to_vec(&picture).unwrap();
        assert_eq!(
            serde_json::from_slice::<TaglibPictureInput>(&json).unwrap(),
            picture
        );

        let options = TaglibWriteOptions {
            properties: Some(BTreeMap::from([("TITLE".into(), vec!["Track".into()])])),
            pictures: Some(vec![picture]),
            id3v2_version: Some(3),
        };
        let json = serde_json::to_vec(&options).unwrap();
        assert_eq!(
            serde_json::from_slice::<TaglibWriteOptions>(&json).unwrap(),
            options
        );
    }

    use super::*;
    use std::fs;
    use std::process::Command;

    #[test]
    fn null_codec_names_fall_back_to_unknown() {
        assert_eq!(cstr_to_string_or(std::ptr::null(), "unknown"), "unknown");
        let text = std::ffi::CString::new("flac").unwrap();
        assert_eq!(cstr_to_string_or(text.as_ptr(), "unknown"), "flac");
        assert_eq!(cstr_to_string(std::ptr::null()), "");
    }

    #[test]
    fn reports_taglib_2_3_2() {
        assert_eq!(taglib_version(), "2.3.2");
    }

    #[test]
    fn native_cleanup_accepts_partial_allocations() {
        unsafe extern "C" {
            fn calloc(count: usize, size: usize) -> *mut std::ffi::c_void;
        }
        // SAFETY: calloc initializes the repr(C) numbers and pointers to zero.
        // MetadataHandle and StringsHandle release the blocks with the same C allocator.
        unsafe {
            for has_properties in [false, true] {
                let metadata = calloc(1, size_of::<RawMetadata>()).cast::<RawMetadata>();
                assert!(!metadata.is_null());
                let owner = MetadataHandle(metadata);
                (*metadata).property_count = 1;
                (*metadata).picture_count = 1;
                if has_properties {
                    let property =
                        calloc(1, size_of::<RawOwnedProperty>()).cast::<RawOwnedProperty>();
                    assert!(!property.is_null());
                    (*property).value_count = 1;
                    (*metadata).properties = property;
                }
                drop(owner);
            }
            let partial_strings = StringsHandle(RawStrings {
                items: ptr::null_mut(),
                count: 3,
            });
            drop(partial_strings);
        }
    }

    #[test]
    fn reports_structured_faults() {
        let dir = tempfile::tempdir().unwrap();
        let missing = read_audio_metadata(&dir.path().join("missing.mp3")).unwrap_err();
        assert_eq!(missing.kind(), TaglibErrorKind::Io);

        let empty = dir.path().join("empty.mp3");
        fs::write(&empty, b"").unwrap();
        assert_eq!(
            read_audio_metadata(&empty).unwrap_err().kind(),
            TaglibErrorKind::Corrupt
        );

        let garbage = dir.path().join("garbage.mp3");
        fs::write(&garbage, b"not an audio stream at all\n").unwrap();
        assert_eq!(
            read_audio_metadata(&garbage).unwrap_err().kind(),
            TaglibErrorKind::Unsupported
        );

        let nul = Path::new("bad\0name.mp3");
        assert_eq!(
            read_audio_metadata(nul).unwrap_err().kind(),
            TaglibErrorKind::InvalidInput
        );
    }

    #[cfg(unix)]
    #[test]
    fn native_open_rejects_a_fifo_before_reading_or_probing() {
        use std::os::unix::ffi::OsStrExt;

        let dir = tempfile::tempdir().unwrap();
        let fifo = dir.path().join("pipe.wav");
        assert!(
            Command::new("mkfifo")
                .arg(&fifo)
                .status()
                .unwrap()
                .success()
        );
        let path = CString::new(fifo.as_os_str().as_bytes()).unwrap();
        let mut status = 0;
        let mut message = ptr::null_mut();
        // SAFETY: `path` is valid NUL-terminated UTF-8 and out-pointers are stack-owned.
        let handle = unsafe { rv_taglib_open(path.as_ptr(), &mut status, &mut message) };
        let _message = Message(message);
        assert!(handle.is_null());
        assert_eq!(TaglibErrorKind::from_status(status), TaglibErrorKind::Io);
        assert_eq!(
            read_audio_metadata(&fifo).unwrap_err().kind(),
            TaglibErrorKind::Io
        );
        assert_eq!(
            read_audio_tags_and_properties(&fifo).unwrap_err().kind(),
            TaglibErrorKind::Io
        );
    }

    fn ffmpeg() -> Option<std::path::PathBuf> {
        find_ffmpeg(
            std::env::var_os("RV_FFMPEG_PATH"),
            std::env::var_os("PATH"),
            std::env::consts::EXE_SUFFIX,
        )
    }

    fn find_ffmpeg(
        explicit: Option<std::ffi::OsString>,
        path: Option<std::ffi::OsString>,
        suffix: &str,
    ) -> Option<std::path::PathBuf> {
        if let Some(explicit) = explicit.filter(|path| !path.is_empty()) {
            return Some(explicit.into());
        }
        let name = format!("ffmpeg{suffix}");
        let path = path.unwrap_or_default();
        std::env::split_paths(&path)
            .chain(["/opt/homebrew/bin", "/usr/local/bin"].map(std::path::PathBuf::from))
            .find_map(|dir| {
                let candidate = dir.join(&name);
                #[cfg(unix)]
                {
                    use std::os::unix::fs::PermissionsExt;
                    let meta = candidate.metadata().ok()?;
                    (meta.is_file() && meta.permissions().mode() & 0o111 != 0).then_some(candidate)
                }
                #[cfg(not(unix))]
                candidate.is_file().then_some(candidate)
            })
    }

    #[test]
    fn ffmpeg_test_lookup_honors_override_and_windows_executable_suffix() {
        let dir = tempfile::tempdir().unwrap();
        let exe = dir.path().join("ffmpeg.exe");
        fs::write(&exe, []).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&exe, fs::Permissions::from_mode(0o755)).unwrap();
        }
        let search = Some(std::env::join_paths([dir.path()]).unwrap());
        assert_eq!(find_ffmpeg(None, search.clone(), ".exe"), Some(exe));
        let explicit = dir.path().join("custom ffmpeg");
        assert_eq!(
            find_ffmpeg(Some(explicit.clone().into_os_string()), search, ".exe"),
            Some(explicit)
        );
    }

    fn run_ffmpeg(args: &[&str]) {
        let bin = ffmpeg().expect("ffmpeg");
        let status = Command::new(bin)
            .args(["-hide_banner", "-loglevel", "error"])
            .args(args)
            .status()
            .expect("spawn ffmpeg");
        assert!(status.success(), "ffmpeg failed: {args:?}");
    }

    #[test]
    fn reads_and_writes_generated_audio() {
        let dir = tempfile::tempdir().unwrap();
        let wav = dir.path().join("tone.wav");
        let mp3 = dir.path().join("tone.mp3");
        let flac = dir.path().join("tone.flac");
        run_ffmpeg(&[
            "-y",
            "-f",
            "lavfi",
            "-i",
            "sine=frequency=440:duration=1",
            "-ar",
            "44100",
            "-ac",
            "2",
            wav.to_str().unwrap(),
        ]);
        run_ffmpeg(&["-y", "-i", wav.to_str().unwrap(), flac.to_str().unwrap()]);
        run_ffmpeg(&[
            "-y",
            "-i",
            wav.to_str().unwrap(),
            "-codec:a",
            "libmp3lame",
            "-b:a",
            "128k",
            mp3.to_str().unwrap(),
        ]);

        for (path, container, codec, bits) in [
            (&wav, "wav", "pcm", Some(16)),
            (&flac, "flac", "flac", Some(16)),
            (&mp3, "mp3", "mp3", None),
        ] {
            let meta = read_audio_metadata(path).unwrap();
            assert_eq!(meta.container, container, "{}", path.display());
            assert_eq!(meta.codec, codec, "{}", path.display());
            assert_eq!(meta.sample_rate, 44100);
            assert_eq!(meta.channels, 2);
            assert!(meta.length_ms > 0);
            if let Some(bits) = bits {
                assert_eq!(meta.bits_per_sample, bits);
            }
        }

        let cover = png_1x1();
        let mut properties = BTreeMap::new();
        properties.insert("TITLE".into(), vec!["夜曲 Nocturne".into()]);
        properties.insert(
            "ARTIST".into(),
            vec!["周杰伦".into(), "Featured Artist".into()],
        );
        properties.insert("ALBUM".into(), vec!["十一月的萧邦".into()]);
        properties.insert("DATE".into(), vec!["2005".into()]);
        properties.insert("TRACKNUMBER".into(), vec!["1".into()]);
        properties.insert("EMPTY_REMOVED".into(), Vec::new());

        for (src, version) in [(&mp3, 3), (&mp3, 4), (&flac, 4), (&wav, 4)] {
            let target = dir.path().join(format!(
                "out-v{version}-{}",
                src.extension().unwrap().to_string_lossy()
            ));
            fs::copy(src, &target).unwrap();
            let written = write_audio_metadata(
                &target,
                &TaglibWriteOptions {
                    properties: Some(properties.clone()),
                    pictures: Some(vec![TaglibPictureInput {
                        data: cover.clone(),
                        mime_type: Some("image/png".into()),
                        description: Some("front".into()),
                        picture_type: Some("Front Cover".into()),
                    }]),
                    id3v2_version: Some(version),
                },
            )
            .unwrap();
            assert!(
                written
                    .unsaved_fields
                    .iter()
                    .any(|field| field == "EMPTY_REMOVED")
            );
            let read_back = read_audio_metadata(&target).unwrap();
            assert_eq!(
                read_back.properties.get("TITLE").map(Vec::as_slice),
                Some(["夜曲 Nocturne".into()].as_slice())
            );
            assert_eq!(
                read_back.properties.get("ARTIST").map(Vec::as_slice),
                Some(["周杰伦".into(), "Featured Artist".into()].as_slice())
            );
            assert_eq!(
                read_back.properties.get("ALBUM").map(Vec::as_slice),
                Some(["十一月的萧邦".into()].as_slice())
            );
            assert!(!read_back.pictures.is_empty());
            assert_eq!(read_back.pictures[0].data, cover);
            assert_eq!(read_back.pictures[0].mime_type, "image/png");
            assert_eq!(read_back.pictures[0].description, "front");
            assert_eq!(read_back.pictures[0].picture_type, "Front Cover");

            // Verify handle-based rv_taglib_read compatibility alongside single-pass reads.
            let opened = open_file(&target).unwrap();
            let mut read_status = 0;
            let mut read_msg = ptr::null_mut();
            // SAFETY: `opened.0` is a live handle from `open_file`, and both out-pointers point to
            // locals that outlive the call.
            let raw_handle = MetadataHandle(unsafe {
                rv_taglib_read(opened.0, &mut read_status, &mut read_msg)
            });
            let _ = Message(read_msg);
            assert!(!raw_handle.0.is_null());
            drop(opened);

            if src.extension().and_then(|ext| ext.to_str()) == Some("mp3") {
                let bytes = fs::read(&target).unwrap();
                assert_eq!(&bytes[..3], b"ID3");
                assert_eq!(bytes[3], version as u8);
            }

            write_audio_metadata(
                &target,
                &TaglibWriteOptions {
                    properties: None,
                    pictures: Some(Vec::new()),
                    id3v2_version: Some(version),
                },
            )
            .unwrap();
            assert!(read_audio_metadata(&target).unwrap().pictures.is_empty());
        }

        let bad = dir.path().join("bad-version.mp3");
        fs::copy(&mp3, &bad).unwrap();
        let error = write_audio_metadata(
            &bad,
            &TaglibWriteOptions {
                properties: Some(BTreeMap::from([("TITLE".into(), vec!["X".into()])])),
                pictures: None,
                id3v2_version: Some(2),
            },
        )
        .unwrap_err();
        assert_eq!(error.kind(), TaglibErrorKind::InvalidInput);
    }

    #[test]
    fn streaming_cover_fast_path_matches_full_read_and_catches_callback_panics() {
        let dir = tempfile::tempdir().unwrap();
        let wav = dir.path().join("seed.wav");
        let flac = dir.path().join("cover.flac");
        let m4a = dir.path().join("cover.m4a");
        let mp3 = dir.path().join("cover.mp3");
        run_ffmpeg(&[
            "-y",
            "-f",
            "lavfi",
            "-i",
            "sine=frequency=440:duration=0.5",
            "-ar",
            "44100",
            "-ac",
            "2",
            wav.to_str().unwrap(),
        ]);
        run_ffmpeg(&["-y", "-i", wav.to_str().unwrap(), flac.to_str().unwrap()]);
        run_ffmpeg(&[
            "-y",
            "-i",
            wav.to_str().unwrap(),
            "-c:a",
            "aac",
            m4a.to_str().unwrap(),
        ]);
        run_ffmpeg(&[
            "-y",
            "-i",
            wav.to_str().unwrap(),
            "-c:a",
            "libmp3lame",
            mp3.to_str().unwrap(),
        ]);

        let cover_a = png_1x1();
        let mut cover_b = png_1x1();
        cover_b.extend_from_slice(b"second-picture");
        for path in [&flac, &m4a, &mp3] {
            write_audio_metadata(
                path,
                &TaglibWriteOptions {
                    properties: Some(BTreeMap::from([("TITLE".into(), vec!["FastPath".into()])])),
                    pictures: Some(vec![
                        TaglibPictureInput {
                            data: cover_a.clone(),
                            mime_type: Some("image/png".into()),
                            description: Some("front".into()),
                            picture_type: Some("Front Cover".into()),
                        },
                        TaglibPictureInput {
                            data: cover_b.clone(),
                            mime_type: Some("image/png".into()),
                            description: Some("back".into()),
                            picture_type: Some("Back Cover".into()),
                        },
                    ]),
                    id3v2_version: Some(4),
                },
            )
            .unwrap();

            let tags_only = read_audio_tags_and_properties(path).unwrap();
            assert_eq!(tags_only.properties["TITLE"], ["FastPath"]);
            assert!(!tags_only.has_pictures);

            let (summary, streamed) = read_audio_metadata_streaming_cover(path, |bytes, mime| {
                (bytes.to_vec(), mime.to_owned())
            })
            .unwrap();
            assert!(summary.has_pictures);
            assert_eq!(summary.properties["TITLE"], ["FastPath"]);
            let (streamed_bytes, streamed_mime) = streamed.expect("streamed primary cover");
            assert_eq!(streamed_bytes, cover_a);
            assert_eq!(streamed_mime, "image/png");
        }

        // Verify a panicking Rust closure never unwinds across the C++ FFI frame.
        let unwound = std::panic::catch_unwind(|| {
            let _ = read_audio_metadata_streaming_cover(&flac, |_bytes, _mime| -> usize {
                panic!("boom inside picture visitor");
            });
        });
        assert!(unwound.is_err());

        // Subsequent reads succeed cleanly with no poisoned lock or leaked state.
        assert_eq!(
            read_audio_tags_and_properties(&flac).unwrap().properties["TITLE"],
            ["FastPath"]
        );
    }

    // Exercises the UTF-8 C entry points, which only exist on unix; Windows uses UTF-16.
    #[cfg(unix)]
    #[test]
    fn native_ffi_guards_nulls_and_sanitizes_invalid_utf8_inputs() {
        let dir = tempfile::tempdir().unwrap();
        let flac = dir.path().join("utf8.flac");
        run_ffmpeg(&[
            "-y",
            "-f",
            "lavfi",
            "-i",
            "sine=frequency=440:duration=0.2",
            flac.to_str().unwrap(),
        ]);

        let mut status = 0;
        let mut msg = ptr::null_mut();
        // SAFETY: Testing explicit null pointer rejection on the C boundary.
        let null_open = unsafe { rv_taglib_open(ptr::null(), &mut status, &mut msg) };
        let _ = Message(msg);
        assert!(null_open.is_null());
        assert_eq!(
            TaglibErrorKind::from_status(status),
            TaglibErrorKind::InvalidInput
        );

        let mut status = 0;
        let mut msg = ptr::null_mut();
        // SAFETY: Testing invalid picture_mode rejection on the C boundary.
        let bad_mode = unsafe {
            let c_path = encode_unix_or_utf8_for_test(&flac);
            rv_taglib_read_path(
                c_path.as_ptr(),
                99,
                None,
                ptr::null_mut(),
                &mut status,
                &mut msg,
            )
        };
        let _ = Message(msg);
        assert!(bad_mode.is_null());
        assert_eq!(
            TaglibErrorKind::from_status(status),
            TaglibErrorKind::InvalidInput
        );

        // Pass raw invalid UTF-8 bytes to rv_taglib_set_properties and ensure TagLib
        // replaces invalid bytes with U+FFFD instead of dropping the tag value.
        let opened = open_file(&flac).unwrap();
        let key = CString::new("TITLE").unwrap();
        let invalid_utf8 = CString::new(b"Hello \xFF World".to_vec()).unwrap();
        let val_ptr = invalid_utf8.as_ptr();
        let prop = RawProperty {
            key: key.as_ptr(),
            values: &raw const val_ptr,
            value_count: 1,
        };
        let mut unsaved = RawStrings {
            items: ptr::null_mut(),
            count: 0,
        };
        let mut msg = ptr::null_mut();
        // SAFETY: All pointers are valid for the duration of the FFI call.
        let set_rc = unsafe {
            rv_taglib_set_properties(opened.0, &raw const prop, 1, &mut unsaved, &mut msg)
        };
        let _ = StringsHandle(unsaved);
        let _ = Message(msg);
        assert_eq!(set_rc, 0);
        let mut save_msg = ptr::null_mut();
        // SAFETY: `opened.0` is a live handle that is dropped only after this call, and
        // `save_msg` is a local out-pointer.
        let save_rc = unsafe { rv_taglib_save(opened.0, 4, &mut save_msg) };
        let _ = Message(save_msg);
        assert_eq!(save_rc, 0);
        drop(opened);

        let read_back = read_audio_tags_and_properties(&flac).unwrap();
        assert_eq!(read_back.properties["TITLE"], ["Hello \u{FFFD} World"]);
    }

    // Only the unix UTF-8 entry points take this path.
    #[cfg(unix)]
    fn encode_unix_or_utf8_for_test(path: &Path) -> CString {
        CString::new(path.to_string_lossy().as_bytes()).unwrap()
    }

    fn taglib_fixture(name: &str) -> std::path::PathBuf {
        Path::new(env!("RV_TAGLIB_SOURCE_DIR"))
            .join("tests/data")
            .join(name)
    }

    #[test]
    fn native_reference_formats_read_and_write_across_the_ffi() {
        let dir = tempfile::tempdir().unwrap();
        let source = dir.path().join("原音.wav");
        run_ffmpeg(&[
            "-f",
            "lavfi",
            "-i",
            "sine=frequency=440:duration=1",
            "-ar",
            "48000",
            "-ac",
            "2",
            source.to_str().unwrap(),
        ]);
        let generated = [
            (
                "track-24.flac",
                "flac",
                "flac",
                &["-sample_fmt", "s32", "-bits_per_raw_sample", "24"][..],
                24,
            ),
            ("track-aac.m4a", "mp4", "aac", &["-c:a", "aac"][..], 16),
            ("track-alac.m4a", "mp4", "alac", &["-c:a", "alac"][..], 16),
            ("track.opus", "ogg", "opus", &["-c:a", "libopus"][..], 0),
        ];
        let mut cases = Vec::new();
        for (name, container, codec, args, bits) in generated {
            let target = dir.path().join(name);
            let mut ffmpeg_args = vec!["-i", source.to_str().unwrap()];
            ffmpeg_args.extend_from_slice(args);
            ffmpeg_args.push(target.to_str().unwrap());
            run_ffmpeg(&ffmpeg_args);
            cases.push((target, container, codec, 48_000, 2, bits, true));
        }
        for (name, container, codec, sample_rate, channels, bits, edit) in [
            ("empty1s.aac", "aac", "aac", 11_025, 1, 0, false),
            ("empty.aiff", "aiff", "aiff", 44_100, 1, 16, true),
            ("empty.ogg", "ogg", "vorbis", 44_100, 2, 0, true),
            ("mac-399-tagged.ape", "ape", "ape", 44_100, 2, 16, true),
            ("tagged.wv", "wavpack", "wavpack", 44_100, 2, 16, true),
            ("dsd_stereo.wv", "wavpack", "dsd", 2_822_400, 2, 1, false),
            ("real_example.wma", "asf", "wma", 44_100, 2, 16, true),
            ("tagged.tta", "tta", "tta", 44_100, 2, 16, true),
            ("empty10ms.dsf", "dsf", "dsf", 2_822_400, 2, 1, true),
            ("empty10ms.dff", "dsdiff", "dsdiff", 2_822_400, 2, 1, true),
            (
                "2sec-silence.shn",
                "shorten",
                "shorten",
                44_100,
                2,
                16,
                false,
            ),
            ("click.mpc", "mpc", "mpc", 44_100, 2, 0, false),
            ("garbage.mp3", "mp3", "mp3", 44_100, 1, 0, false),
        ] {
            let target = dir.path().join(name);
            fs::copy(taglib_fixture(name), &target).unwrap_or_else(|err| panic!("{name}: {err}"));
            cases.push((target, container, codec, sample_rate, channels, bits, edit));
        }
        for (path, container, codec, sample_rate, channels, bits, edit) in cases {
            let name = path.display();
            let metadata = read_audio_metadata(&path).unwrap_or_else(|err| panic!("{name}: {err}"));
            assert_eq!(
                (metadata.container.as_str(), metadata.codec.as_str()),
                (container, codec),
                "{name}"
            );
            assert!(metadata.length_ms > 0, "{name}");
            assert_eq!(
                (
                    metadata.sample_rate,
                    metadata.channels,
                    metadata.bits_per_sample
                ),
                (sample_rate, channels, bits),
                "{name}"
            );
            if !edit {
                continue;
            }
            let cover = png_1x1();
            let versions: &[i32] = if matches!(container, "dsf" | "dsdiff") {
                &[3, 4]
            } else {
                &[3]
            };
            for &version in versions {
                let write = write_audio_metadata(
                    &path,
                    &TaglibWriteOptions {
                        properties: Some(BTreeMap::from([
                            ("TITLE".into(), vec!["夜曲 Nocturne".into()]),
                            ("ALBUM".into(), vec!["十一月的萧邦".into()]),
                            ("EMPTY_REMOVED".into(), vec![]),
                        ])),
                        pictures: (codec != "wma").then(|| {
                            vec![TaglibPictureInput {
                                data: cover.clone(),
                                mime_type: Some("image/png".into()),
                                description: Some("front".into()),
                                picture_type: Some("Front Cover".into()),
                            }]
                        }),
                        id3v2_version: Some(version),
                    },
                )
                .unwrap_or_else(|err| panic!("{name}: {err}"));
                assert!(
                    write.unsaved_fields.contains(&"EMPTY_REMOVED".into()),
                    "{name}"
                );
                let written = read_audio_metadata(&path).unwrap();
                assert_eq!(written.properties["TITLE"], ["夜曲 Nocturne"], "{name}");
                assert_eq!(written.properties["ALBUM"], ["十一月的萧邦"], "{name}");
                if codec != "wma" {
                    let [picture] = written.pictures.as_slice() else {
                        panic!("{name}: expected one picture");
                    };
                    assert_eq!(picture.data, cover, "{name}");
                    let expected = match container {
                        "mp4" => ("image/png", "", ""),
                        "ape" | "wavpack" => ("", "front", "Front Cover"),
                        _ => ("image/png", "front", "Front Cover"),
                    };
                    assert_eq!(
                        (
                            picture.mime_type.as_str(),
                            picture.description.as_str(),
                            picture.picture_type.as_str()
                        ),
                        expected,
                        "{name}"
                    );
                    if matches!(container, "dsf" | "dsdiff") {
                        let bytes = fs::read(&path).unwrap();
                        let offset = bytes
                            .windows(4)
                            .rposition(|tag| &tag[..3] == b"ID3")
                            .expect("saved ID3v2 header");
                        assert!(offset > 0, "{name}");
                        assert_eq!(bytes[offset + 3], version as u8, "{name}");
                    }
                    write_audio_metadata(
                        &path,
                        &TaglibWriteOptions {
                            properties: Some(BTreeMap::new()),
                            pictures: Some(vec![]),
                            id3v2_version: Some(4),
                        },
                    )
                    .unwrap();
                    assert!(
                        read_audio_metadata(&path).unwrap().pictures.is_empty(),
                        "{name}"
                    );
                }
            }
        }
    }

    #[test]
    fn unicode_paths_multiple_pictures_and_read_only_failures_preserve_existing_tags() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("音楽.flac");
        run_ffmpeg(&[
            "-f",
            "lavfi",
            "-i",
            "sine=frequency=440:duration=1",
            path.to_str().unwrap(),
        ]);
        let properties = BTreeMap::from([
            ("TITLE".into(), vec!["夜曲".into()]),
            ("COMPOSER".into(), vec!["周杰伦".into()]),
            ("CUSTOM_FIELD".into(), vec!["one".into(), "two".into()]),
            ("REPLAYGAIN_TRACK_GAIN".into(), vec!["-4.0 dB".into()]),
            ("LYRICS".into(), vec!["歌词".into()]),
        ]);
        let pictures = ["Front Cover", "Back Cover"]
            .map(|kind| TaglibPictureInput {
                data: png_1x1(),
                mime_type: Some("image/png".into()),
                description: Some(format!("{kind} 描述")),
                picture_type: Some(kind.into()),
            })
            .to_vec();
        write_audio_metadata(
            &path,
            &TaglibWriteOptions {
                properties: Some(properties.clone()),
                pictures: Some(pictures.clone()),
                ..Default::default()
            },
        )
        .unwrap();
        let written = read_audio_metadata(&path).unwrap();
        assert_eq!(written.pictures.len(), 2);
        for (actual, input) in written.pictures.iter().zip(pictures) {
            assert_eq!(actual.data, input.data);
            assert_eq!(actual.description, input.description.unwrap());
            assert_eq!(actual.picture_type, input.picture_type.unwrap());
        }
        for (key, values) in &properties {
            assert_eq!(&written.properties[key], values);
        }
        write_audio_metadata(
            &path,
            &TaglibWriteOptions {
                pictures: Some(vec![]),
                ..Default::default()
            },
        )
        .unwrap();
        let removed = read_audio_metadata(&path).unwrap();
        assert!(removed.pictures.is_empty());
        assert_eq!(removed.properties, written.properties);

        let shorten = dir.path().join("readonly.shn");
        let sample = fs::read(taglib_fixture("2sec-silence.shn")).unwrap();
        fs::write(&shorten, &sample).unwrap();
        assert_eq!(
            write_audio_metadata(
                &shorten,
                &TaglibWriteOptions {
                    properties: Some(properties),
                    ..Default::default()
                }
            )
            .unwrap_err()
            .kind(),
            TaglibErrorKind::Save
        );
        assert_eq!(fs::read(shorten).unwrap(), sample);

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let bytes = fs::read(&path).unwrap();
            fs::set_permissions(&path, fs::Permissions::from_mode(0o444)).unwrap();
            assert!(write_audio_metadata(&path, &TaglibWriteOptions::default()).is_err());
            assert_eq!(fs::read(&path).unwrap(), bytes);
        }
    }

    #[test]
    fn native_concurrent_reads_and_writes_keep_each_file_independent() {
        let dir = tempfile::tempdir().unwrap();
        let input = taglib_fixture("empty-seektable.flac");
        std::thread::scope(|scope| {
            for index in 0..8 {
                let file = dir.path().join(format!("{index}.flac"));
                fs::copy(&input, &file).unwrap();
                scope.spawn(move || {
                    let title = format!("Track {index}");
                    write_audio_metadata(
                        &file,
                        &TaglibWriteOptions {
                            properties: Some(BTreeMap::from([(
                                "TITLE".into(),
                                vec![title.clone()],
                            )])),
                            ..Default::default()
                        },
                    )
                    .unwrap();
                    for _ in 0..8 {
                        let summary = read_audio_tags_and_properties(&file).unwrap();
                        assert_eq!(summary.properties["TITLE"], [title.as_str()]);
                    }
                    assert_eq!(
                        read_audio_metadata(&file).unwrap().properties["TITLE"],
                        [title]
                    );
                });
            }
        });
    }

    fn write_props(path: &Path, properties: &BTreeMap<String, Vec<String>>) -> TaglibWriteResult {
        write_audio_metadata(
            path,
            &TaglibWriteOptions {
                properties: Some(properties.clone()),
                ..Default::default()
            },
        )
        .unwrap()
    }

    #[test]
    fn mp3_sylt_and_uslt_round_trip_millisecond_precision_and_title_edit_preservation() {
        let dir = tempfile::tempdir().unwrap();
        let mp3 = dir.path().join("lyrics.mp3");
        run_ffmpeg(&[
            "-y",
            "-f",
            "lavfi",
            "-i",
            "sine=frequency=440:duration=2",
            "-codec:a",
            "libmp3lame",
            "-b:a",
            "128k",
            mp3.to_str().unwrap(),
        ]);

        // 1583 ms must survive as [00:01.583], never [00:01.58].
        let synced = "[00:01.583]夜曲\n[00:01.583]Nocturne\n[00:12.345]Chorus";
        let properties = BTreeMap::from([
            ("TITLE".to_string(), vec!["Lyrics Test".to_string()]),
            ("SYNCEDLYRICS".to_string(), vec![synced.to_string()]),
            ("LYRICS".to_string(), vec!["plain unsynced".to_string()]),
        ]);
        let written = write_props(&mp3, &properties);
        assert!(
            written.unsaved_fields.is_empty(),
            "{:?}",
            written.unsaved_fields
        );
        let read_back = read_audio_metadata(&mp3).unwrap();
        assert_eq!(read_back.properties["SYNCEDLYRICS"], [synced]);
        assert_eq!(read_back.properties["LYRICS"], ["plain unsynced"]);

        // An unrelated TITLE edit that passes SYNCEDLYRICS back unchanged must
        // leave every SYLT frame untouched.
        let mut edit = read_back.properties.clone();
        edit.insert("TITLE".into(), vec!["Renamed".into()]);
        let written = write_props(&mp3, &edit);
        assert!(
            written.unsaved_fields.is_empty(),
            "{:?}",
            written.unsaved_fields
        );
        let read_back = read_audio_metadata(&mp3).unwrap();
        assert_eq!(read_back.properties["TITLE"], ["Renamed"]);
        assert_eq!(read_back.properties["SYNCEDLYRICS"], [synced]);

        // Untimed text is rejected into unsaved_fields and never destroys SYLT.
        let mut untimed = read_back.properties.clone();
        untimed.insert(
            "SYNCEDLYRICS".into(),
            vec!["hello without timestamps".into()],
        );
        let written = write_props(&mp3, &untimed);
        assert_eq!(written.unsaved_fields, ["SYNCEDLYRICS"]);
        assert_eq!(
            read_audio_metadata(&mp3).unwrap().properties["SYNCEDLYRICS"],
            [synced]
        );

        // Saving unsynced writes USLT and removes the primary SYLT frame.
        let mut unsynced = read_audio_metadata(&mp3).unwrap().properties.clone();
        unsynced.insert("SYNCEDLYRICS".into(), Vec::new());
        unsynced.insert("LYRICS".into(), vec!["new plain lyrics".into()]);
        let written = write_props(&mp3, &unsynced);
        assert!(
            written.unsaved_fields.is_empty(),
            "{:?}",
            written.unsaved_fields
        );
        let read_back = read_audio_metadata(&mp3).unwrap();
        assert!(!read_back.properties.contains_key("SYNCEDLYRICS"));
        assert_eq!(read_back.properties["LYRICS"], ["new plain lyrics"]);

        // Saving synced again writes SYLT and removes USLT. LYRICS is absent
        // from the replacement map, which removes the key like an empty value
        // would, without the unrelated empty-key unsaved report.
        let mut synced_again = read_back.properties.clone();
        synced_again.remove("LYRICS");
        synced_again.insert("SYNCEDLYRICS".into(), vec![synced.to_string()]);
        let written = write_props(&mp3, &synced_again);
        assert!(
            written.unsaved_fields.is_empty(),
            "{:?}",
            written.unsaved_fields
        );
        let read_back = read_audio_metadata(&mp3).unwrap();
        assert_eq!(read_back.properties["SYNCEDLYRICS"], [synced]);
        assert!(!read_back.properties.contains_key("LYRICS"));
    }

    #[test]
    fn flac_m4a_wma_synced_and_unsynced_lyrics_round_trip() {
        let dir = tempfile::tempdir().unwrap();
        let wav = dir.path().join("seed.wav");
        run_ffmpeg(&[
            "-y",
            "-f",
            "lavfi",
            "-i",
            "sine=frequency=440:duration=2",
            "-ar",
            "44100",
            "-ac",
            "2",
            wav.to_str().unwrap(),
        ]);
        let flac = dir.path().join("lyrics.flac");
        let m4a = dir.path().join("lyrics.m4a");
        run_ffmpeg(&["-y", "-i", wav.to_str().unwrap(), flac.to_str().unwrap()]);
        run_ffmpeg(&[
            "-y",
            "-i",
            wav.to_str().unwrap(),
            "-c:a",
            "aac",
            m4a.to_str().unwrap(),
        ]);

        // FLAC keeps native Xiph fields for both lyric forms.
        let flac_props = BTreeMap::from([
            ("LYRICS".to_string(), vec!["[00:01.583]夜曲".to_string()]),
            ("UNSYNCEDLYRICS".to_string(), vec!["plain 歌詞".to_string()]),
        ]);
        let written = write_props(&flac, &flac_props);
        assert!(
            written.unsaved_fields.is_empty(),
            "{:?}",
            written.unsaved_fields
        );
        let read_back = read_audio_metadata(&flac).unwrap();
        assert_eq!(read_back.properties["LYRICS"], ["[00:01.583]夜曲"]);
        assert_eq!(read_back.properties["UNSYNCEDLYRICS"], ["plain 歌詞"]);

        // M4A stores ©lyr plus freeform SYNCEDLYRICS and UNSYNCEDLYRICS items.
        let m4a_props = BTreeMap::from([
            ("LYRICS".to_string(), vec!["plain apple lyrics".to_string()]),
            (
                "SYNCEDLYRICS".to_string(),
                vec!["[00:02.500]M4A synced line".to_string()],
            ),
            (
                "UNSYNCEDLYRICS".to_string(),
                vec!["freeform plain".to_string()],
            ),
        ]);
        let written = write_props(&m4a, &m4a_props);
        assert!(
            written.unsaved_fields.is_empty(),
            "{:?}",
            written.unsaved_fields
        );
        let read_back = read_audio_metadata(&m4a).unwrap();
        assert_eq!(read_back.properties["LYRICS"], ["plain apple lyrics"]);
        assert_eq!(
            read_back.properties["SYNCEDLYRICS"],
            ["[00:02.500]M4A synced line"]
        );
        assert_eq!(read_back.properties["UNSYNCEDLYRICS"], ["freeform plain"]);

        // Clearing SYNCEDLYRICS and UNSYNCEDLYRICS leaves ©lyr intact.
        let m4a_unsynced_only =
            BTreeMap::from([("LYRICS".to_string(), vec!["plain apple lyrics".to_string()])]);
        let written = write_props(&m4a, &m4a_unsynced_only);
        assert!(written.unsaved_fields.is_empty());
        let read_back = read_audio_metadata(&m4a).unwrap();
        assert_eq!(read_back.properties["LYRICS"], ["plain apple lyrics"]);
        assert!(!read_back.properties.contains_key("SYNCEDLYRICS"));
        assert!(!read_back.properties.contains_key("UNSYNCEDLYRICS"));

        // ASF: WM/Lyrics_Synchronised BytesType + WM/Lyrics.
        let wma = dir.path().join("lyrics.wma");
        fs::copy(taglib_fixture("real_example.wma"), &wma).unwrap();
        let synced = "[00:01.583]夜曲\n[00:01.583]Nocturne\n[01:02.004]終章 Finale";
        let wma_props = BTreeMap::from([
            ("TITLE".to_string(), vec!["WMA Lyrics".to_string()]),
            ("SYNCEDLYRICS".to_string(), vec![synced.to_string()]),
            ("LYRICS".to_string(), vec!["plain wm lyrics".to_string()]),
        ]);
        let written = write_props(&wma, &wma_props);
        assert!(
            written.unsaved_fields.is_empty(),
            "{:?}",
            written.unsaved_fields
        );
        let read_back = read_audio_metadata(&wma).unwrap();
        assert_eq!(read_back.properties["SYNCEDLYRICS"], [synced]);
        assert_eq!(read_back.properties["LYRICS"], ["plain wm lyrics"]);

        // TITLE edit preservation: the binary attribute keeps millisecond precision.
        let mut edit = read_back.properties.clone();
        edit.insert("TITLE".into(), vec!["Renamed WMA".into()]);
        let written = write_props(&wma, &edit);
        assert!(
            written.unsaved_fields.is_empty(),
            "{:?}",
            written.unsaved_fields
        );
        let read_back = read_audio_metadata(&wma).unwrap();
        assert_eq!(read_back.properties["TITLE"], ["Renamed WMA"]);
        assert_eq!(read_back.properties["SYNCEDLYRICS"], [synced]);

        // Untimed text must not replace the existing binary attribute.
        let mut untimed = read_back.properties.clone();
        untimed.insert("SYNCEDLYRICS".into(), vec!["no timestamps".into()]);
        let written = write_props(&wma, &untimed);
        assert_eq!(written.unsaved_fields, ["SYNCEDLYRICS"]);
        assert_eq!(
            read_audio_metadata(&wma).unwrap().properties["SYNCEDLYRICS"],
            [synced]
        );

        // Clean removal leaves nothing behind and reports nothing unsaved.
        let mut cleared = read_audio_metadata(&wma).unwrap().properties.clone();
        cleared.insert("SYNCEDLYRICS".into(), Vec::new());
        let written = write_props(&wma, &cleared);
        assert!(
            written.unsaved_fields.is_empty(),
            "{:?}",
            written.unsaved_fields
        );
        assert!(
            !read_audio_metadata(&wma)
                .unwrap()
                .properties
                .contains_key("SYNCEDLYRICS")
        );
    }

    #[test]
    fn mp3_uslt_with_non_ascii_description_is_read_preserved_and_replaceable() {
        let dir = tempfile::tempdir().unwrap();
        let wav = dir.path().join("uslt.wav");
        let mp3 = dir.path().join("uslt.mp3");
        run_ffmpeg(&[
            "-f",
            "lavfi",
            "-i",
            "sine=frequency=440:duration=1",
            "-ar",
            "44100",
            "-ac",
            "2",
            wav.to_str().unwrap(),
        ]);
        run_ffmpeg(&[
            "-y",
            "-i",
            wav.to_str().unwrap(),
            "-c:a",
            "libmp3lame",
            "-b:a",
            "128k",
            mp3.to_str().unwrap(),
        ]);

        // Prepend a minimal ID3v2.4 tag with one UTF-8 USLT frame carrying a non-ASCII
        // description ("歌词"), which TagLib's PropertyMap drops into unsupportedData.
        let desc = "歌词".as_bytes();
        let text = "[00:01.00]中文描述 USLT\n第二行".as_bytes();
        let mut frame_body = Vec::new();
        frame_body.push(3); // UTF-8
        frame_body.extend_from_slice(b"chi");
        frame_body.extend_from_slice(desc);
        frame_body.push(0); // NUL delimiter
        frame_body.extend_from_slice(text);
        let encode_synchsafe = |size: usize| -> [u8; 4] {
            [
                ((size >> 21) & 0x7f) as u8,
                ((size >> 14) & 0x7f) as u8,
                ((size >> 7) & 0x7f) as u8,
                (size & 0x7f) as u8,
            ]
        };
        let mut frame = Vec::new();
        frame.extend_from_slice(b"USLT");
        frame.extend_from_slice(&encode_synchsafe(frame_body.len()));
        frame.extend_from_slice(&[0, 0]);
        frame.extend_from_slice(&frame_body);

        let mut id3 = Vec::new();
        id3.extend_from_slice(b"ID3");
        id3.extend_from_slice(&[4, 0, 0]);
        id3.extend_from_slice(&encode_synchsafe(frame.len()));
        id3.extend_from_slice(&frame);

        let raw_mp3 = std::fs::read(&mp3).unwrap();
        let mut combined = id3;
        combined.extend_from_slice(&raw_mp3);
        std::fs::write(&mp3, combined).unwrap();

        let meta = read_audio_metadata(&mp3).unwrap();
        assert_eq!(
            meta.properties.get("LYRICS:歌词"),
            Some(&vec!["[00:01.00]中文描述 USLT\n第二行".to_string()])
        );

        // Unrelated TITLE edit must keep the non-ASCII USLT intact without duplicating.
        let mut title_edit = meta.properties.clone();
        title_edit.insert("TITLE".into(), vec!["Keep USLT".into()]);
        let written = write_audio_metadata(
            &mp3,
            &TaglibWriteOptions {
                properties: Some(title_edit),
                pictures: None,
                id3v2_version: Some(4),
            },
        )
        .unwrap();
        assert!(written.unsaved_fields.is_empty());
        let after_title = read_audio_metadata(&mp3).unwrap();
        assert_eq!(after_title.properties["TITLE"], ["Keep USLT"]);
        assert_eq!(
            after_title.properties.get("LYRICS:歌词"),
            Some(&vec!["[00:01.00]中文描述 USLT\n第二行".to_string()])
        );

        // Clearing LYRICS:歌词 removes the non-ASCII USLT frame cleanly.
        let mut cleared = after_title.properties.clone();
        cleared.remove("LYRICS:歌词");
        write_audio_metadata(
            &mp3,
            &TaglibWriteOptions {
                properties: Some(cleared),
                pictures: None,
                id3v2_version: Some(4),
            },
        )
        .unwrap();
        assert!(
            !read_audio_metadata(&mp3)
                .unwrap()
                .properties
                .contains_key("LYRICS:歌词")
        );
    }

    #[test]
    fn wavpack_dsd_header_reports_1bit_2822400hz_dsd_properties() {
        let dir = tempfile::tempdir().unwrap();
        let wv_path = dir.path().join("synth-dsd64.wv");

        // Minimal WavPack v5 DSD64 block:
        // - version 0x410, DSD_FLAG (0x8000_0000), SRATE index 12 (88_200 Hz),
        //   INITIAL_BLOCK (0x800) | FINAL_BLOCK (0x1000)
        // - ID_DSD_BLOCK (0x0e) subblock with rate shift = 2 (88_200 << 2 = 352_800 byte rate)
        let mut bytes = Vec::with_capacity(36);
        let subblock = [0x0eu8, 0x01, 0x02, 0x00];
        let block_size = 24u32 + subblock.len() as u32;
        let flags: u32 = 0x8000_0000 | 0x0000_0800 | 0x0000_1000 | (12u32 << 23);

        bytes.extend_from_slice(b"wvpk");
        bytes.extend_from_slice(&block_size.to_le_bytes());
        bytes.extend_from_slice(&0x0410u16.to_le_bytes());
        bytes.push(0); // block_index_u8
        bytes.push(0); // total_samples_u8
        bytes.extend_from_slice(&3528u32.to_le_bytes()); // total_samples (10ms at 352.8k byte rate)
        bytes.extend_from_slice(&0u32.to_le_bytes()); // block_index
        bytes.extend_from_slice(&3528u32.to_le_bytes()); // block_samples
        bytes.extend_from_slice(&flags.to_le_bytes());
        bytes.extend_from_slice(&0u32.to_le_bytes()); // crc
        bytes.extend_from_slice(&subblock);
        fs::write(&wv_path, &bytes).unwrap();

        let meta = read_audio_metadata(&wv_path).unwrap();
        assert_eq!(meta.container, "wavpack");
        assert_eq!(meta.codec, "dsd");
        assert_eq!(meta.bits_per_sample, 1);
        assert_eq!(meta.sample_rate, 2_822_400);
        assert_eq!(meta.channels, 2);
        assert_eq!(meta.length_ms, 10);
    }

    fn png_1x1() -> Vec<u8> {
        vec![
            0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A, 0x00, 0x00, 0x00, 0x0D, 0x49, 0x48,
            0x44, 0x52, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01, 0x08, 0x02, 0x00, 0x00,
            0x00, 0x90, 0x77, 0x53, 0xDE, 0x00, 0x00, 0x00, 0x0C, 0x49, 0x44, 0x41, 0x54, 0x08,
            0xD7, 0x63, 0xF8, 0xCF, 0xC0, 0x00, 0x00, 0x00, 0x03, 0x00, 0x01, 0x00, 0x05, 0xFE,
            0x02, 0xFE, 0xDC, 0xCC, 0x59, 0xE7, 0x00, 0x00, 0x00, 0x00, 0x49, 0x45, 0x4E, 0x44,
            0xAE, 0x42, 0x60, 0x82,
        ]
    }
}
