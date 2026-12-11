use std::sync::Arc;

use rv_taglib::{TaglibExecutor, in_process_taglib_executor as build_in_process_executor};

pub(crate) fn in_process_taglib_executor() -> Arc<dyn TaglibExecutor> {
    build_in_process_executor(|_, bytes| rv_core::hash::cover_hash(bytes))
}

#[cfg(test)]
pub(crate) mod tests {
    use std::collections::BTreeMap;
    use std::path::{Path, PathBuf};
    use std::sync::Mutex;

    use rv_taglib::{
        TaglibAudioSummary, TaglibCallOptions, TaglibError, TaglibMetadata, TaglibPictureInput,
        TaglibPriority, TaglibWriteResult,
    };

    use super::*;

    #[derive(Debug, Default)]
    pub(crate) struct RecordingTaglib {
        pub(crate) cover_calls: Mutex<Vec<PathBuf>>,
        pub(crate) tag_calls: Mutex<Vec<(PathBuf, TaglibCallOptions)>>,
    }

    impl TaglibExecutor for RecordingTaglib {
        fn read_summary_with_cover_hash(
            &self,
            _: &Path,
            _: TaglibPriority,
        ) -> Result<(TaglibAudioSummary, Option<String>), TaglibError> {
            panic!("unexpected scan")
        }

        fn read_primary_cover(
            &self,
            path: &Path,
        ) -> Result<(TaglibAudioSummary, Option<(Vec<u8>, String)>), TaglibError> {
            self.cover_calls.lock().unwrap().push(path.to_path_buf());
            let summary = TaglibAudioSummary {
                length_ms: 100,
                bitrate: 100,
                sample_rate: 44_100,
                channels: 2,
                bits_per_sample: 16,
                codec: "flac".into(),
                container: "flac".into(),
                properties: BTreeMap::new(),
                has_pictures: true,
                primary_picture_mime: Some("image/png".into()),
            };
            Ok((summary, Some((vec![1, 2, 3], "image/png".into()))))
        }

        fn read_tags_and_properties(
            &self,
            path: &Path,
            options: TaglibCallOptions,
        ) -> Result<TaglibAudioSummary, TaglibError> {
            self.tag_calls
                .lock()
                .unwrap()
                .push((path.to_path_buf(), options));
            Err(TaglibError::timeout("mock deadline"))
        }

        fn read_metadata(&self, _: &Path) -> Result<TaglibMetadata, TaglibError> {
            panic!("unexpected full metadata read")
        }

        fn write_metadata(
            &self,
            _: &Path,
            _: Option<&BTreeMap<String, Vec<String>>>,
            _: Option<&[TaglibPictureInput]>,
            _: Option<i32>,
        ) -> Result<TaglibWriteResult, TaglibError> {
            panic!("unexpected metadata write")
        }
    }
}
