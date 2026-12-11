use std::collections::BTreeMap;
use std::fmt;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use crate::{
    TaglibAudioSummary, TaglibError, TaglibMetadata, TaglibPictureInput, TaglibWriteResult,
    read_audio_metadata, read_audio_metadata_streaming_cover, read_audio_tags_and_properties,
    write_audio_metadata_parts,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum TaglibPriority {
    #[default]
    Interactive,
    Background,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct TaglibCallOptions {
    pub priority: TaglibPriority,
    /// Overrides the executor's default call deadline.
    pub timeout: Option<Duration>,
}

pub trait TaglibExecutor: Send + Sync + fmt::Debug {
    fn read_summary_with_cover_hash(
        &self,
        path: &Path,
        priority: TaglibPriority,
    ) -> Result<(TaglibAudioSummary, Option<String>), TaglibError>;

    fn read_primary_cover(
        &self,
        path: &Path,
    ) -> Result<(TaglibAudioSummary, Option<(Vec<u8>, String)>), TaglibError>;

    fn read_tags_and_properties(
        &self,
        path: &Path,
        options: TaglibCallOptions,
    ) -> Result<TaglibAudioSummary, TaglibError>;

    fn read_metadata(&self, path: &Path) -> Result<TaglibMetadata, TaglibError>;

    fn write_metadata(
        &self,
        path: &Path,
        properties: Option<&BTreeMap<String, Vec<String>>>,
        pictures: Option<&[TaglibPictureInput]>,
        id3v2_version: Option<i32>,
    ) -> Result<TaglibWriteResult, TaglibError>;

    /// Saves metadata and reads it back as one write operation for shutdown accounting.
    fn write_metadata_and_read(
        &self,
        path: &Path,
        properties: Option<&BTreeMap<String, Vec<String>>>,
        pictures: Option<&[TaglibPictureInput]>,
        id3v2_version: Option<i32>,
    ) -> Result<(TaglibWriteResult, TaglibMetadata), TaglibError> {
        let written = self.write_metadata(path, properties, pictures, id3v2_version)?;
        Ok((written, self.read_metadata(path)?))
    }
}

struct InProcessTaglibExecutor {
    cover_hash: fn(&Path, &[u8]) -> String,
}

impl fmt::Debug for InProcessTaglibExecutor {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("InProcessTaglibExecutor")
            .finish_non_exhaustive()
    }
}

/// Builds an in-process [`TaglibExecutor`] using `cover_hash` to hash streamed cover bytes.
pub fn in_process_taglib_executor(
    cover_hash: fn(&Path, &[u8]) -> String,
) -> Arc<dyn TaglibExecutor> {
    Arc::new(InProcessTaglibExecutor { cover_hash })
}

impl TaglibExecutor for InProcessTaglibExecutor {
    fn read_summary_with_cover_hash(
        &self,
        path: &Path,
        _: TaglibPriority,
    ) -> Result<(TaglibAudioSummary, Option<String>), TaglibError> {
        read_audio_metadata_streaming_cover(path, |bytes, _| (self.cover_hash)(path, bytes))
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
