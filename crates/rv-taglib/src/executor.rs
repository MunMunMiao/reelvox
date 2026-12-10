use std::collections::BTreeMap;
use std::fmt;
use std::path::Path;
use std::time::Duration;

use crate::{
    TaglibAudioSummary, TaglibError, TaglibMetadata, TaglibPictureInput, TaglibWriteResult,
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
