use std::sync::Arc;

use rv_taglib::{TaglibExecutor, in_process_taglib_executor};

pub(crate) fn default_taglib_executor() -> Arc<dyn TaglibExecutor> {
    in_process_taglib_executor(crate::support::streamed_cover_hash)
}

#[cfg(test)]
pub(crate) mod tests {
    use std::collections::BTreeMap;
    use std::path::{Path, PathBuf};
    use std::sync::Mutex;

    use rv_taglib::{
        TaglibAudioSummary, TaglibCallOptions, TaglibError, TaglibErrorKind, TaglibMetadata,
        TaglibPictureInput, TaglibPriority, TaglibWriteResult, read_audio_metadata,
        read_audio_tags_and_properties,
    };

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
