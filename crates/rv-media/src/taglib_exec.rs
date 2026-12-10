use std::collections::BTreeMap;
use std::path::Path;
use std::sync::Arc;

use rv_taglib::{
    TaglibAudioSummary, TaglibCallOptions, TaglibError, TaglibExecutor, TaglibMetadata,
    TaglibPictureInput, TaglibPriority, TaglibWriteResult, read_audio_metadata,
    read_audio_metadata_streaming_cover, read_audio_tags_and_properties,
    write_audio_metadata_parts,
};

#[derive(Debug)]
struct InProcessTaglib;

pub(crate) fn default_taglib_executor() -> Arc<dyn TaglibExecutor> {
    Arc::new(InProcessTaglib)
}

impl TaglibExecutor for InProcessTaglib {
    fn read_summary_with_cover_hash(
        &self,
        path: &Path,
        _: TaglibPriority,
    ) -> Result<(TaglibAudioSummary, Option<String>), TaglibError> {
        read_audio_metadata_streaming_cover(path, |bytes, _| {
            crate::support::streamed_cover_hash(path, bytes)
        })
    }

    fn read_primary_cover(
        &self,
        path: &Path,
    ) -> Result<(TaglibAudioSummary, Option<(Vec<u8>, String)>), TaglibError> {
        read_audio_metadata_streaming_cover(path, |bytes, mime| (bytes.to_vec(), mime.to_owned()))
    }

    fn read_tags_and_properties(
        &self,
        path: &Path,
        _: TaglibCallOptions,
    ) -> Result<TaglibAudioSummary, TaglibError> {
        read_audio_tags_and_properties(path)
    }

    fn read_metadata(&self, path: &Path) -> Result<TaglibMetadata, TaglibError> {
        read_audio_metadata(path)
    }

    fn write_metadata(
        &self,
        path: &Path,
        properties: Option<&BTreeMap<String, Vec<String>>>,
        pictures: Option<&[TaglibPictureInput]>,
        id3v2_version: Option<i32>,
    ) -> Result<TaglibWriteResult, TaglibError> {
        write_audio_metadata_parts(path, properties, pictures, id3v2_version)
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use std::path::PathBuf;
    use std::sync::Mutex;

    use rv_taglib::TaglibErrorKind;

    use super::*;

    #[derive(Debug)]
    pub(crate) struct FailingTaglib {
        pub(crate) kind: TaglibErrorKind,
        pub(crate) staged_writes: Mutex<Vec<PathBuf>>,
    }

    impl FailingTaglib {
        pub(crate) fn new(kind: TaglibErrorKind) -> Self {
            Self {
                kind,
                staged_writes: Mutex::default(),
            }
        }

        fn error(&self) -> TaglibError {
            TaglibError {
                kind: self.kind,
                message: "simulated worker failure".into(),
            }
        }
    }

    impl TaglibExecutor for FailingTaglib {
        fn read_summary_with_cover_hash(
            &self,
            _: &Path,
            priority: TaglibPriority,
        ) -> Result<(TaglibAudioSummary, Option<String>), TaglibError> {
            assert_eq!(priority, TaglibPriority::Background);
            Err(self.error())
        }

        fn read_primary_cover(
            &self,
            _: &Path,
        ) -> Result<(TaglibAudioSummary, Option<(Vec<u8>, String)>), TaglibError> {
            panic!("unexpected primary cover read")
        }

        fn read_tags_and_properties(
            &self,
            path: &Path,
            options: TaglibCallOptions,
        ) -> Result<TaglibAudioSummary, TaglibError> {
            InProcessTaglib.read_tags_and_properties(path, options)
        }

        fn read_metadata(&self, path: &Path) -> Result<TaglibMetadata, TaglibError> {
            InProcessTaglib.read_metadata(path)
        }

        fn write_metadata(
            &self,
            path: &Path,
            _: Option<&BTreeMap<String, Vec<String>>>,
            _: Option<&[TaglibPictureInput]>,
            _: Option<i32>,
        ) -> Result<TaglibWriteResult, TaglibError> {
            let name = path.file_name().unwrap().to_string_lossy();
            if name.starts_with(".rv-edit-") || name.contains(".rv-tmp-") {
                self.staged_writes.lock().unwrap().push(path.to_path_buf());
                if self.kind != TaglibErrorKind::Unsupported {
                    std::fs::write(path, b"damaged while writing").unwrap();
                }
            }
            Err(self.error())
        }
    }
}
