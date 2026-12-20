//! The 14 library tools exposed to the agent.
//!
//! Media mutations go through [`LibraryToolMediaOps`] so this crate does not
//! link TagLib. Read tools use [`LibraryRepository`] directly and enforce
//! smart pagination, optional field projection, and max-payload caps so
//! querying a 50,000-track library never overflows the LLM context window.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, OnceLock};

use rig::completion::message::ToolName;
use rig::tool::{DynamicTool, ToolExecutionError, ToolOutput};
use rv_core::{
    ApplyEditsResult, BackendEvent, CoverEdit, CrossfeedPreset, DspPreset, DspProcessorConfig,
    DspWorkspaceSettings, FieldAction, ForensicsVerdict, GraphicEqBandCount, LibraryChangeReason,
    LibraryChangedPayload, LibraryQuery, ListField, MAX_PEQ_BANDS, PeqBandConfig, PeqChannelTarget,
    PeqFilterKind, ScanReport, TrackDetail, TrackEditPlan, TrackForensicsReport, TrackRow,
    TranscodeStartParams, TranscodeTracksResult, UndoBatchResult, normalize_tag_key,
};
use rv_db::{LibraryDatabase, LibraryRepository};

use crate::output_cap::{cap_mutation_result, cap_tool_result, clip_chars};
use serde::Deserialize;
use serde_json::{Map, Value, json};

use crate::tool_name;

pub type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

/// Default page size when `search_tracks` omits `limit`.
pub const DEFAULT_SEARCH_LIMIT: i64 = 100;
/// Maximum unpaged items before collection tools emit a paged envelope.
pub const MAX_COLLECTION_PAGE: usize = 200;
/// Hard ceiling (~12k tokens) on any single read-tool JSON payload.
pub const MAX_TOOL_PAYLOAD_BYTES: usize = 48 * 1024;
/// Maximum characters per raw tag value in `get_tracks` unless `includeFullTags` is true.
pub(crate) const MAX_TAG_VALUE_CHARS: usize = 1_024;

pub trait LibraryToolMediaOps: Send + Sync {
    fn apply_track_edits<'a>(
        &'a self,
        summary: &'a str,
        edits: &'a [TrackEditPlan],
    ) -> BoxFuture<'a, Result<ApplyEditsResult, String>>;

    fn undo_edit_batch<'a>(
        &'a self,
        batch_id: i64,
    ) -> BoxFuture<'a, Result<UndoBatchResult, String>>;

    fn import_library_paths<'a>(
        &'a self,
        paths: &'a [String],
        worklist_id: i64,
    ) -> BoxFuture<'a, Result<ScanReport, String>>;

    fn transcode_tracks<'a>(
        &'a self,
        params: &'a TranscodeStartParams,
    ) -> BoxFuture<'a, Result<TranscodeTracksResult, String>>;

    fn analyze_audio_forensics<'a>(
        &'a self,
        track_ids: &'a [i64],
        force_reanalyze: bool,
    ) -> BoxFuture<'a, Result<Vec<TrackForensicsReport>, String>>;

    fn compare_track_masterings<'a>(
        &'a self,
        track_ids: &'a [i64],
    ) -> BoxFuture<'a, Result<Vec<TrackForensicsReport>, String>>;

    fn get_dsp_chain<'a>(&'a self) -> BoxFuture<'a, Result<DspWorkspaceSettings, String>>;

    fn apply_dsp_preset<'a>(
        &'a self,
        preset: DspPreset,
        enable_dsp: bool,
    ) -> BoxFuture<'a, Result<DspWorkspaceSettings, String>>;
}

#[derive(Debug, Clone, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct EditReceipt {
    pub tool: String,
    pub batch_id: Option<i64>,
    pub track_ids: Vec<i64>,
}

pub struct LibraryToolsDeps {
    pub db: LibraryDatabase,
    pub default_worklist_id: Option<i64>,
    pub media: Arc<dyn LibraryToolMediaOps>,
    pub emit: Arc<dyn Fn(BackendEvent) + Send + Sync>,
    pub on_edit: Arc<dyn Fn(EditReceipt) + Send + Sync>,
}

crate::impl_debug_non_exhaustive!(LibraryToolsDeps, default_worklist_id);

pub fn create_library_tools(deps: LibraryToolsDeps) -> Vec<DynamicTool> {
    build_library_tools(deps, false)
}

pub(crate) fn create_agent_library_tools(deps: LibraryToolsDeps) -> Vec<DynamicTool> {
    build_library_tools(deps, true)
}

struct StaticToolSpec {
    name: ToolName,
    name_str: &'static str,
    description: &'static str,
    schema: Value,
    call: ToolCallFn,
}

impl StaticToolSpec {
    fn new(name: &'static str, description: &'static str, schema: Value, call: ToolCallFn) -> Self {
        Self {
            name: ToolName::new(name).expect("tool name"),
            name_str: name,
            description,
            schema,
            call,
        }
    }

    fn empty(name: &'static str, description: &'static str, call: ToolCallFn) -> Self {
        Self::new(name, description, empty_object_schema().clone(), call)
    }

    fn build(&self, deps: Arc<LibraryToolsDeps>) -> DynamicTool {
        let call = self.call;
        let name = self.name_str;
        DynamicTool::new(
            self.name.clone(),
            self.description,
            self.schema.clone(),
            move |args| {
                let deps = deps.clone();
                Box::pin(async move {
                    if !args.is_object() {
                        return Err(ToolExecutionError::invalid_args(format!(
                            "{name} arguments must be a JSON object"
                        )));
                    }
                    cap_tool_result(call(deps, args).await)
                })
            },
        )
    }
}

fn empty_object_schema() -> &'static Value {
    static SCHEMA: OnceLock<Value> = OnceLock::new();
    SCHEMA.get_or_init(|| json!({"type":"object","properties":{}}))
}

fn cached_static_specs(agent_wire: bool) -> &'static [StaticToolSpec; 18] {
    static STANDARD: OnceLock<[StaticToolSpec; 18]> = OnceLock::new();
    static AGENT_WIRE: OnceLock<[StaticToolSpec; 18]> = OnceLock::new();
    let cell = if agent_wire { &AGENT_WIRE } else { &STANDARD };
    cell.get_or_init(|| build_static_specs(agent_wire))
}

impl LibraryToolsDeps {
    fn repo(&self) -> LibraryRepository {
        LibraryRepository::new(self.db.clone())
    }

    fn worklist_or_default(&self, args: &Value) -> Result<Option<i64>, ToolExecutionError> {
        Ok(optional_worklist(args)?.or(self.default_worklist_id))
    }

    fn required_worklist(&self, args: &Value) -> Result<i64, ToolExecutionError> {
        Ok(self
            .worklist_or_default(args)?
            .unwrap_or_else(|| self.db.default_worklist_id()))
    }
}

fn db_err(error: rv_db::DatabaseError) -> ToolExecutionError {
    ToolExecutionError::other(error.to_string())
}

fn opt_bool(args: &Value, key: &str) -> bool {
    args.get(key).and_then(Value::as_bool).unwrap_or(false)
}

async fn apply_and_emit_edits(
    deps: &LibraryToolsDeps,
    tool: &str,
    summary: &str,
    edits: &[TrackEditPlan],
) -> Result<ToolOutput, ToolExecutionError> {
    let result = deps
        .media
        .apply_track_edits(summary, edits)
        .await
        .map_err(ToolExecutionError::other)?;
    emit_edit(
        deps,
        tool,
        Some(result.batch_id),
        result.updated_track_ids.clone(),
        LibraryChangeReason::Edit,
    );
    Ok(mutation_output(&result))
}

fn build_library_tools(deps: LibraryToolsDeps, agent_wire: bool) -> Vec<DynamicTool> {
    let deps = Arc::new(deps);
    cached_static_specs(agent_wire)
        .iter()
        .map(|spec| spec.build(deps.clone()))
        .collect()
}

fn build_static_specs(agent_wire: bool) -> [StaticToolSpec; 18] {
    macro_rules! tool {
        ($name:expr, $desc:expr, $schema:expr, |$deps:ident, $args:ident| $body:block) => {
            StaticToolSpec::new($name, $desc, $schema, |$deps, $args| {
                Box::pin(async move $body)
            })
        };
        ($name:expr, $desc:expr, $schema:expr, |$deps:ident, mut $args:ident| $body:block) => {
            StaticToolSpec::new($name, $desc, $schema, |$deps, mut $args| {
                Box::pin(async move $body)
            })
        };
    }
    let (update_schema, cover_schema) = if agent_wire {
        (
            tag_write_schema(rpc_cover_edit_schema()),
            set_cover_schema(rpc_cover_edit_schema()),
        )
    } else {
        (
            update_tags_schema().clone(),
            set_cover_schema(cover_edit_schema().clone()),
        )
    };
    [
        StaticToolSpec::empty(
            tool_name::LIST_WORKLISTS,
            "List worklists/playlists (id, name, position, trackCount).",
            |deps, _| Box::pin(async move { json_repo(deps.repo().list_worklists()) }),
        ),
        tool!(
            tool_name::LIBRARY_OVERVIEW,
            "Library summary: totalTracks, byFormat, missing counts, totalDurationMs, totalSize.",
            json!({"type":"object","properties":{"worklistId":{"type":"integer","exclusiveMinimum":0}}}),
            |deps, args| {
                reject_snake_case_keys(&args, &[("worklist_id", "worklistId")])?;
                json_repo(deps.repo().overview(deps.worklist_or_default(&args)?))
            }
        ),
        tool!(
            tool_name::SEARCH_TRACKS,
            "Search/filter tracks (paged, max 500; optional fields projection).",
            library_query_schema().clone(),
            |deps, mut args| {
                let projection = optional_projection(&args, "fields")?;
                if let Some(obj) = args.as_object_mut() {
                    obj.remove("fields");
                }
                let mut query = to_library_query_owned(args, deps.default_worklist_id)?;
                let offset = query.offset.unwrap_or(0);
                if query.limit.is_none() {
                    query.limit = Some(DEFAULT_SEARCH_LIMIT);
                }
                let page = deps.repo().query_tracks(&query).map_err(db_err)?;
                Ok(ToolOutput::json(cap_search_page(
                    page,
                    offset,
                    projection.as_ref(),
                )))
            }
        ),
        tool!(
            tool_name::GET_TRACKS,
            "Read track details and raw tags by IDs (1..200; optional fields/includeFullTags).",
            json!({
                "type":"object",
                "properties":{
                    "ids":{"type":"array","minItems":1,"maxItems":200,"items":{"type":"integer","exclusiveMinimum":0}},
                    "fields":{"type":"array","items":{"type":"string","minLength":1}},
                    "includeFullTags":{"type":"boolean"}
                },
                "required":["ids"],
                "additionalProperties":false
            }),
            |deps, args| {
                reject_snake_case_keys(
                    &args,
                    &[
                        ("track_ids", "ids"),
                        ("trackIds", "ids"),
                        ("include_full_tags", "includeFullTags"),
                    ],
                )?;
                let ids = rv_core::dedup_ids(&positive_ids(&args, "ids", 1, 200)?);
                let projection = optional_projection(&args, "fields")?;
                let include_full = opt_bool(&args, "includeFullTags");
                let tracks = deps.repo().get_tracks(&ids).map_err(db_err)?;
                Ok(ToolOutput::json(cap_track_details(
                    tracks,
                    projection.as_ref(),
                    include_full,
                )))
            }
        ),
        tool!(
            tool_name::LIST_ALBUMS,
            "List grouped albums (key, title, artist, year, trackCount, hasCover).",
            json!({
                "type":"object",
                "properties":{
                    "worklistId":{"type":"integer","exclusiveMinimum":0},
                    "text":{"type":"string"},
                    "missingCoverOnly":{"type":"boolean"},
                    "offset":{"type":"integer","minimum":0},
                    "limit":{"type":"integer","minimum":1,"maximum":500}
                }
            }),
            |deps, args| {
                reject_snake_case_keys(
                    &args,
                    &[
                        ("worklist_id", "worklistId"),
                        ("missing_cover_only", "missingCoverOnly"),
                    ],
                )?;
                let worklist = deps.worklist_or_default(&args)?;
                let (offset, limit, explicit_page) = optional_page_window(&args)?;
                let needle = optional_filter_text(&args);
                let mut albums = deps.repo().list_albums(worklist).map_err(db_err)?;
                if opt_bool(&args, "missingCoverOnly") {
                    albums.retain(|album| !album.has_cover);
                }
                if let Some(needle) = &needle {
                    albums.retain(|album| {
                        contains_fold(&album.title, needle) || contains_fold(&album.artist, needle)
                    });
                }
                Ok(ToolOutput::json(cap_collection(
                    albums,
                    offset,
                    limit,
                    explicit_page,
                )))
            }
        ),
        tool!(
            tool_name::ALBUM_TRACKS,
            "List tracks in an album by exact albumKey from list_albums.",
            json!({
                "type":"object",
                "properties":{
                    "albumKey":{"type":"string","minLength":1},
                    "worklistId":{"type":"integer","exclusiveMinimum":0},
                    "offset":{"type":"integer","minimum":0},
                    "limit":{"type":"integer","minimum":1,"maximum":500}
                },
                "required":["albumKey"]
            }),
            |deps, args| {
                reject_snake_case_keys(
                    &args,
                    &[("album_key", "albumKey"), ("worklist_id", "worklistId")],
                )?;
                let key = args
                    .get("albumKey")
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty())
                    .ok_or_else(|| {
                        ToolExecutionError::invalid_args(
                            "albumKey is required (copy exact \"key\" from list_albums)",
                        )
                    })?;
                let worklist = deps.worklist_or_default(&args)?;
                let (offset, limit, explicit_page) = optional_page_window(&args)?;
                let tracks = deps.repo().album_tracks(key, worklist).map_err(db_err)?;
                Ok(ToolOutput::json(cap_collection(
                    tracks,
                    offset,
                    limit,
                    explicit_page,
                )))
            }
        ),
        tool!(
            tool_name::LIST_VALUES,
            "List distinct values and track counts for artist, album, album_artist, genre, year, or format.",
            json!({
                "type":"object",
                "properties":{
                    "field":{"type":"string","enum":["artist","album","album_artist","genre","year","format"]},
                    "worklistId":{"type":"integer","exclusiveMinimum":0},
                    "text":{"type":"string"},
                    "offset":{"type":"integer","minimum":0},
                    "limit":{"type":"integer","minimum":1,"maximum":500}
                },
                "required":["field"]
            }),
            |deps, args| {
                reject_snake_case_keys(&args, &[("worklist_id", "worklistId")])?;
                let raw_field = args.get("field").and_then(Value::as_str).unwrap_or("");
                let field = match raw_field {
                    "artist" => ListField::Artist,
                    "album" => ListField::Album,
                    "album_artist" => ListField::AlbumArtist,
                    "genre" => ListField::Genre,
                    "year" => ListField::Year,
                    "format" => ListField::Format,
                    _ => {
                        return Err(ToolExecutionError::invalid_args(format!(
                            "Invalid list_values.field=\"{raw_field}\": expected one of [\"artist\", \"album\", \"album_artist\", \"genre\", \"year\", \"format\"]"
                        )));
                    }
                };
                let worklist = deps.worklist_or_default(&args)?;
                let (offset, limit, explicit_page) = optional_page_window(&args)?;
                let needle = optional_filter_text(&args);
                let mut values = deps
                    .repo()
                    .list_field_values(field, worklist)
                    .map_err(db_err)?;
                if let Some(needle) = &needle {
                    values.retain(|entry| contains_fold(&entry.value, needle));
                }
                Ok(ToolOutput::json(cap_collection(
                    values,
                    offset,
                    limit,
                    explicit_page,
                )))
            }
        ),
        tool!(
            tool_name::LIST_ARTIST_VARIANTS,
            "List grouped artists with spelling/casing variants and track counts.",
            json!({
                "type":"object",
                "properties":{
                    "worklistId":{"type":"integer","exclusiveMinimum":0},
                    "text":{"type":"string"},
                    "onlyWithVariants":{"type":"boolean"},
                    "offset":{"type":"integer","minimum":0},
                    "limit":{"type":"integer","minimum":1,"maximum":500}
                }
            }),
            |deps, args| {
                reject_snake_case_keys(
                    &args,
                    &[
                        ("worklist_id", "worklistId"),
                        ("only_with_variants", "onlyWithVariants"),
                    ],
                )?;
                let worklist = deps.worklist_or_default(&args)?;
                let (offset, limit, explicit_page) = optional_page_window(&args)?;
                let needle = optional_filter_text(&args);
                let mut artists = deps.repo().list_artists(worklist).map_err(db_err)?;
                if opt_bool(&args, "onlyWithVariants") {
                    artists.retain(|group| group.variants.len() > 1);
                }
                if let Some(needle) = &needle {
                    artists.retain(|group| {
                        contains_fold(&group.name, needle)
                            || group
                                .variants
                                .iter()
                                .any(|v| contains_fold(&v.value, needle))
                    });
                }
                Ok(ToolOutput::json(cap_collection(
                    artists,
                    offset,
                    limit,
                    explicit_page,
                )))
            }
        ),
        tool!(
            tool_name::UPDATE_TAGS,
            "Write tag/cover edits to tracks with automatic undo batchId recording.",
            update_schema,
            |deps, args| {
                if args.get("target").is_some() || args.get("changes").is_some() {
                    return Err(ToolExecutionError::invalid_args(
                        "update_tags expects {\"summary\": \"...\", \"edits\": [{\"trackId\": 1, \"fields\": {\"ARTIST\": {\"kind\": \"set\", \"values\": [\"Name\"]}}}]} (not target/changes)",
                    ));
                }
                if args.get("dry_run").is_some() || args.get("dryRun").is_some() {
                    return Err(ToolExecutionError::invalid_args(
                        "update_tags does not take dry_run/dryRun; inspect via get_tracks first, then pass {\"summary\": \"...\", \"edits\": [...]}",
                    ));
                }
                let summary = required_string(&args, "summary")?;
                let edits = coalesce_track_edits(parse_edits(args.get("edits"))?);
                apply_and_emit_edits(&deps, tool_name::UPDATE_TAGS, &summary, &edits).await
            }
        ),
        tool!(
            tool_name::SET_COVER,
            "Set, copy, or clear embedded album cover artwork on tracks (undoable).",
            cover_schema,
            |deps, args| {
                reject_snake_case_keys(&args, &[("track_ids", "trackIds"), ("source", "cover")])?;
                let summary = required_string(&args, "summary")?;
                let ids =
                    rv_core::dedup_ids(&positive_ids(&args, "trackIds", 1, i64::MAX as usize)?);
                let mut raw_cover = args.get("cover").cloned().ok_or_else(|| {
                    ToolExecutionError::invalid_args(
                        "cover is required (e.g. {\"kind\":\"copy_from_track\",\"sourceTrackId\":1} or {\"kind\":\"set_file\",\"path\":\"/abs/cover.jpg\"})",
                    )
                })?;
                normalize_cover(&mut raw_cover)?;
                let cover: CoverEdit = serde_json::from_value(raw_cover).map_err(|error| {
                    ToolExecutionError::invalid_args(format!(
                        "Invalid cover object ({error}); expected kind in [\"keep\", \"clear\", \"set_base64\", \"set_file\", \"copy_from_track\"]"
                    ))
                })?;
                validate_cover(&cover)?;
                let edits = ids
                    .into_iter()
                    .map(|track_id| TrackEditPlan {
                        track_id,
                        fields: Default::default(),
                        cover: Some(cover.clone()),
                    })
                    .collect::<Vec<_>>();
                apply_and_emit_edits(&deps, tool_name::SET_COVER, &summary, &edits).await
            }
        ),
        tool!(
            tool_name::UNDO_EDIT,
            "Undo a previous update_tags or set_cover batch by batchId.",
            json!({"type":"object","properties":{"batchId":{"type":"integer","exclusiveMinimum":0}},"required":["batchId"]}),
            |deps, args| {
                reject_snake_case_keys(&args, &[("batch_id", "batchId")])?;
                let batch_id = args.get("batchId").and_then(positive_id).ok_or_else(|| {
                    ToolExecutionError::invalid_args(
                        "batchId must be a positive integer (e.g. {\"batchId\": 1})",
                    )
                })?;
                let result = deps
                    .media
                    .undo_edit_batch(batch_id)
                    .await
                    .map_err(ToolExecutionError::other)?;
                emit_edit(
                    &deps,
                    tool_name::UNDO_EDIT,
                    Some(result.batch_id),
                    result.restored_track_ids.clone(),
                    LibraryChangeReason::Undo,
                );
                Ok(mutation_output(&result))
            }
        ),
        tool!(
            tool_name::IMPORT_PATHS,
            "Scan audio files, folders, or .cue sheets on disk into a worklist.",
            json!({"type":"object","properties":{"worklistId":{"type":"integer","exclusiveMinimum":0},"paths":{"type":"array","minItems":1,"items":{"type":"string","minLength":1}}},"required":["paths"]}),
            |deps, args| {
                reject_snake_case_keys(&args, &[("worklist_id", "worklistId")])?;
                let paths = string_list(&args, "paths")?;
                let worklist = deps.required_worklist(&args)?;
                let report = deps
                    .media
                    .import_library_paths(&paths, worklist)
                    .await
                    .map_err(ToolExecutionError::other)?;
                (deps.emit)(BackendEvent::LibraryChanged(LibraryChangedPayload {
                    reason: LibraryChangeReason::Import,
                    track_ids: Vec::new(),
                }));
                Ok(mutation_output(&report))
            }
        ),
        tool!(
            tool_name::REMOVE_FROM_WORKLIST,
            "Remove tracks from a worklist without deleting files on disk.",
            json!({"type":"object","properties":{"worklistId":{"type":"integer","exclusiveMinimum":0},"trackIds":{"type":"array","minItems":1,"items":{"type":"integer","exclusiveMinimum":0}}},"required":["trackIds"]}),
            |deps, args| {
                reject_snake_case_keys(
                    &args,
                    &[("track_ids", "trackIds"), ("worklist_id", "worklistId")],
                )?;
                let ids = rv_core::dedup_ids(&positive_ids(&args, "trackIds", 1, usize::MAX)?);
                let worklist = deps.required_worklist(&args)?;
                let count = deps
                    .repo()
                    .remove_tracks_from_worklist(worklist, &ids)
                    .map_err(db_err)?;
                (deps.emit)(BackendEvent::LibraryChanged(LibraryChangedPayload {
                    reason: LibraryChangeReason::Worklists,
                    track_ids: ids,
                }));
                Ok(ToolOutput::json(json!({ "count": count })))
            }
        ),
        tool!(
            tool_name::TRANSCODE_TRACKS,
            "Transcode tracks to presetId (mp3-cbr-320|mp3-vbr-0|aac-256|alac|flac|opus-160|wav) in destDir.",
            json!({"type":"object","properties":{"worklistId":{"type":"integer","exclusiveMinimum":0},"trackIds":{"type":"array","minItems":1,"items":{"type":"integer","exclusiveMinimum":0}},"presetId":{"type":"string","enum":["mp3-cbr-320","mp3-vbr-0","aac-256","alac","flac","opus-160","wav"]},"destDir":{"type":"string","minLength":1}},"required":["trackIds","presetId"]}),
            |deps, args| {
                reject_snake_case_keys(
                    &args,
                    &[
                        ("track_ids", "trackIds"),
                        ("preset", "presetId"),
                        ("preset_id", "presetId"),
                        ("output_dir", "destDir"),
                        ("dest_dir", "destDir"),
                        ("worklist_id", "worklistId"),
                    ],
                )?;
                let ids = rv_core::dedup_ids(&positive_ids(&args, "trackIds", 1, usize::MAX)?);
                let worklist = deps.required_worklist(&args)?;
                let preset = args.get("presetId").cloned().ok_or_else(|| {
                    ToolExecutionError::invalid_args(
                        "presetId is required: choose one of [\"mp3-cbr-320\", \"mp3-vbr-0\", \"aac-256\", \"alac\", \"flac\", \"opus-160\", \"wav\"]",
                    )
                })?;
                let mut params = serde_json::from_value::<TranscodeStartParams>(json!({
                    "worklistId": worklist,
                    "trackIds": ids,
                    "presetId": preset,
                }))
                .map_err(|error| {
                    ToolExecutionError::invalid_args(format!(
                        "Invalid transcode_tracks arguments ({error}); presetId must be one of [\"mp3-cbr-320\", \"mp3-vbr-0\", \"aac-256\", \"alac\", \"flac\", \"opus-160\", \"wav\"]"
                    ))
                })?;
                if args.get("destDir").is_some() {
                    params.dest_dir = Some(required_string(&args, "destDir")?);
                }
                let result = deps
                    .media
                    .transcode_tracks(&params)
                    .await
                    .map_err(ToolExecutionError::other)?;
                Ok(mutation_output(&result))
            }
        ),
        tool!(
            tool_name::ANALYZE_AUDIO_FORENSICS,
            "Audit tracks for lossless integrity, effective bit depth (Bit-Monitor), spectral brickwall/MDCT cutoff, ultrasonic coherence, Official DR14, ITU-R BS.1770-4 LUFS/True Peak, and container MD5.",
            json!({
                "type":"object",
                "properties":{
                    "trackIds":{"type":"array","minItems":1,"maxItems":500,"items":{"type":"integer","exclusiveMinimum":0}},
                    "forceReanalyze":{"type":"boolean"}
                },
                "required":["trackIds"],
                "additionalProperties":false
            }),
            |deps, args| {
                reject_snake_case_keys(
                    &args,
                    &[
                        ("track_ids", "trackIds"),
                        ("force_reanalyze", "forceReanalyze"),
                    ],
                )?;
                let ids = rv_core::dedup_ids(&positive_ids(&args, "trackIds", 1, 500)?);
                let force = opt_bool(&args, "forceReanalyze");
                let reports = deps
                    .media
                    .analyze_audio_forensics(&ids, force)
                    .await
                    .map_err(ToolExecutionError::other)?;
                Ok(ToolOutput::json(cap_forensics_reports(reports)))
            }
        ),
        tool!(
            tool_name::COMPARE_TRACK_MASTERINGS,
            "Analyze (if uncached) and rank multiple mastering editions of a track/album by lossless authenticity, DR14, true peak headroom, bit depth, and MD5.",
            json!({
                "type":"object",
                "properties":{
                    "trackIds":{"type":"array","minItems":1,"maxItems":100,"items":{"type":"integer","exclusiveMinimum":0}}
                },
                "required":["trackIds"],
                "additionalProperties":false
            }),
            |deps, args| {
                reject_snake_case_keys(&args, &[("track_ids", "trackIds")])?;
                let ids = rv_core::dedup_ids(&positive_ids(&args, "trackIds", 1, 100)?);
                let reports = deps
                    .media
                    .compare_track_masterings(&ids)
                    .await
                    .map_err(ToolExecutionError::other)?;
                let tracks_by_id: HashMap<i64, TrackDetail> = deps
                    .repo()
                    .get_tracks(&ids)
                    .unwrap_or_default()
                    .into_iter()
                    .map(|detail| (detail.row.id, detail))
                    .collect();
                Ok(ToolOutput::json(build_mastering_comparison(
                    reports,
                    &tracks_by_id,
                )))
            }
        ),
        StaticToolSpec::empty(
            tool_name::GET_DSP_CHAIN,
            "Read the current 64-bit DSP workstation state (activeSlot, upsampleMode, slotA, slotB, presets).",
            |deps, _| {
                Box::pin(async move {
                    let workspace = deps
                        .media
                        .get_dsp_chain()
                        .await
                        .map_err(ToolExecutionError::other)?;
                    Ok(ToolOutput::json(
                        serde_json::to_value(&workspace).unwrap_or(Value::Null),
                    ))
                })
            },
        ),
        tool!(
            tool_name::APPLY_DSP_PRESET,
            "Save and activate an ordered 64-bit DSP preset across the 10 built-in DSP processors while enforcing anti-clipping negative preamp on any Parametric EQ node.",
            apply_dsp_preset_schema().clone(),
            |deps, args| {
                reject_snake_case_keys(&args, &[("enable_dsp", "enableDsp")])?;
                let mut raw_preset = args
                    .get("preset")
                    .cloned()
                    .ok_or_else(|| ToolExecutionError::invalid_args("preset object is required"))?;
                let Some(preset_obj) = raw_preset.as_object_mut() else {
                    return Err(ToolExecutionError::invalid_args(
                        "preset must be a JSON object",
                    ));
                };
                if preset_obj
                    .get("id")
                    .and_then(Value::as_str)
                    .is_none_or(|id| id.trim().is_empty())
                {
                    preset_obj.insert(
                        "id".to_owned(),
                        Value::String(format!("dsp-preset-{}", uuid::Uuid::new_v4())),
                    );
                }
                if let Some(nodes) = preset_obj.get_mut("nodes").and_then(Value::as_array_mut) {
                    for (idx, node) in nodes.iter_mut().enumerate() {
                        if let Some(node_obj) = node.as_object_mut()
                            && node_obj
                                .get("id")
                                .and_then(Value::as_str)
                                .is_none_or(|id| id.trim().is_empty())
                        {
                            node_obj.insert(
                                "id".to_owned(),
                                Value::String(format!("node-{}", idx + 1)),
                            );
                        }
                    }
                }
                let mut preset: DspPreset =
                    serde_json::from_value(raw_preset).map_err(|error| {
                        ToolExecutionError::invalid_args(format!("Invalid DSP preset ({error})"))
                    })?;
                validate_dsp_preset_for_tool(&preset)?;
                enforce_safe_anti_clip_preamp(&mut preset);
                let enable_dsp = args
                    .get("enableDsp")
                    .and_then(Value::as_bool)
                    .unwrap_or(true);
                let updated = deps
                    .media
                    .apply_dsp_preset(preset, enable_dsp)
                    .await
                    .map_err(ToolExecutionError::other)?;
                Ok(mutation_output(&updated))
            }
        ),
    ]
}

type ToolCallFn =
    fn(Arc<LibraryToolsDeps>, Value) -> BoxFuture<'static, Result<ToolOutput, ToolExecutionError>>;

/// A write tool's result (edit receipt, undo receipt, import report, transcode summary) with
/// its lists capped by [`cap_mutation_result`].
fn mutation_output<T: serde::Serialize>(result: &T) -> ToolOutput {
    ToolOutput::json(cap_mutation_result(
        serde_json::to_value(result).unwrap_or(Value::Null),
    ))
}

fn json_repo<T: serde::Serialize>(
    result: Result<T, rv_db::DatabaseError>,
) -> Result<ToolOutput, ToolExecutionError> {
    let value = result.map_err(db_err)?;
    Ok(ToolOutput::json(
        serde_json::to_value(value).unwrap_or(Value::Null),
    ))
}

fn emit_edit(
    deps: &LibraryToolsDeps,
    tool: &str,
    batch_id: Option<i64>,
    track_ids: Vec<i64>,
    reason: LibraryChangeReason,
) {
    (deps.on_edit)(EditReceipt {
        tool: tool.to_owned(),
        batch_id,
        track_ids: track_ids.clone(),
    });
    (deps.emit)(BackendEvent::LibraryChanged(LibraryChangedPayload {
        reason,
        track_ids,
    }));
}

fn reject_snake_case_keys(
    args: &Value,
    aliases: &[(&str, &str)],
) -> Result<(), ToolExecutionError> {
    for (bad, good) in aliases {
        if args.get(*bad).is_some() && args.get(*good).is_none() {
            return Err(ToolExecutionError::invalid_args(format!(
                "Unknown parameter \"{bad}\": use camelCase \"{good}\" instead"
            )));
        }
    }
    Ok(())
}

fn contains_fold(haystack: &str, needle_lower: &str) -> bool {
    if needle_lower.is_empty() {
        return true;
    }
    if haystack.is_ascii() && needle_lower.is_ascii() {
        let nb = needle_lower.as_bytes();
        return haystack
            .as_bytes()
            .windows(nb.len())
            .any(|w| w.eq_ignore_ascii_case(nb));
    }
    haystack.to_lowercase().contains(needle_lower)
}

fn optional_filter_text(args: &Value) -> Option<String> {
    args.get("text")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_lowercase)
}

fn optional_projection(
    args: &Value,
    key: &str,
) -> Result<Option<HashSet<String>>, ToolExecutionError> {
    let Some(raw) = args.get(key) else {
        return Ok(None);
    };
    let list = raw.as_array().ok_or_else(|| {
        ToolExecutionError::invalid_args(format!(
            "{key} must be an array of field names (e.g. [\"id\", \"title\", \"artist\"])"
        ))
    })?;
    let mut set = HashSet::with_capacity(list.len() + 1);
    set.insert("id".to_owned());
    for item in list {
        let field = item
            .as_str()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| {
                ToolExecutionError::invalid_args(format!("{key} entries must be non-empty strings"))
            })?;
        set.insert(field.to_owned());
    }
    Ok(Some(set))
}

#[cfg(test)]
fn project_object(value: Value, projection: Option<&HashSet<String>>) -> Value {
    let Some(keep) = projection else {
        return value;
    };
    match value {
        Value::Object(map) => Value::Object(
            map.into_iter()
                .filter(|(key, _)| keep.contains(key))
                .collect::<Map<String, Value>>(),
        ),
        other => other,
    }
}

#[inline]
fn maybe_insert(
    map: &mut Map<String, Value>,
    projection: Option<&HashSet<String>>,
    key: &str,
    build: impl FnOnce() -> Value,
) {
    if projection.is_none_or(|keep| keep.contains(key)) {
        map.insert(key.to_owned(), build());
    }
}

#[inline]
fn opt_str_json(value: Option<String>) -> Value {
    match value {
        Some(text) => Value::String(text),
        None => Value::Null,
    }
}

#[inline]
fn opt_i64_json(value: Option<i64>) -> Value {
    match value {
        Some(num) => Value::from(num),
        None => Value::Null,
    }
}

macro_rules! project_fields {
    ($map:expr, $proj:expr; $($key:literal => $val:expr),* $(,)?) => {
        $(maybe_insert($map, $proj, $key, || $val);)*
    };
}

fn push_track_row_projected(
    row: TrackRow,
    projection: Option<&HashSet<String>>,
    map: &mut Map<String, Value>,
) {
    project_fields!(map, projection;
        "addedAt" => Value::String(row.added_at),
        "album" => opt_str_json(row.album),
        "albumArtist" => opt_str_json(row.album_artist),
        "artist" => opt_str_json(row.artist),
        "bitDepth" => opt_i64_json(row.bit_depth),
        "bitrate" => opt_i64_json(row.bitrate),
        "channels" => opt_i64_json(row.channels),
        "codec" => Value::String(row.codec),
        "container" => Value::String(row.container),
        "coverHash" => opt_str_json(row.cover_hash),
        "cueEndMs" => opt_i64_json(row.cue_end_ms),
        "cuePath" => opt_str_json(row.cue_path),
        "cueStartMs" => opt_i64_json(row.cue_start_ms),
        "cueTrackNo" => opt_i64_json(row.cue_track_no),
        "discNo" => opt_i64_json(row.disc_no),
        "discTotal" => opt_i64_json(row.disc_total),
        "durationMs" => Value::from(row.duration_ms),
        "genre" => opt_str_json(row.genre),
        "hasCover" => Value::Bool(row.has_cover),
        "id" => Value::from(row.id),
        "missing" => Value::Bool(row.missing),
        "mtime" => Value::from(row.mtime),
        "path" => Value::String(row.path),
        "sampleRate" => opt_i64_json(row.sample_rate),
        "scanError" => Value::Bool(row.scan_error),
        "sizeBytes" => Value::from(row.size_bytes),
        "title" => opt_str_json(row.title),
        "trackNo" => opt_i64_json(row.track_no),
        "trackTotal" => opt_i64_json(row.track_total),
        "writable" => Value::Bool(row.writable),
        "year" => opt_i64_json(row.year),
    );
}

fn track_row_into_projected_value(row: TrackRow, projection: Option<&HashSet<String>>) -> Value {
    let mut map = Map::new();
    push_track_row_projected(row, projection, &mut map);
    Value::Object(map)
}

fn track_detail_into_projected_value(
    detail: TrackDetail,
    projection: Option<&HashSet<String>>,
) -> Value {
    let mut map = Map::new();
    push_track_row_projected(detail.row, projection, &mut map);
    project_fields!(&mut map, projection;
        "albumId" => opt_str_json(detail.album_id),
        "albumKey" => opt_str_json(detail.album_key),
        "artistId" => opt_str_json(detail.artist_id),
        "artistKey" => opt_str_json(detail.artist_key),
        "comment" => opt_str_json(detail.comment),
        "scanErrorMessage" => opt_str_json(detail.scan_error_message),
        "tags" => Value::Object(
            detail
                .tags
                .into_iter()
                .map(|(k, vals)| (k, Value::Array(vals.into_iter().map(Value::String).collect())))
                .collect(),
        ),
        "trackKey" => Value::String(detail.track_key),
        "updatedAt" => Value::String(detail.updated_at),
    );
    Value::Object(map)
}

fn optional_page_window(args: &Value) -> Result<(usize, Option<usize>, bool), ToolExecutionError> {
    if fields_are_null(args, &["offset", "limit"]) {
        return Err(ToolExecutionError::invalid_args(
            "Pagination fields offset and limit cannot be null",
        ));
    }
    let has_explicit = args.get("offset").is_some() || args.get("limit").is_some();
    let offset = match args.get("offset") {
        None => 0_usize,
        Some(val) => {
            let n = safe_integer(val).ok_or_else(|| {
                ToolExecutionError::invalid_args("offset must be a non-negative safe integer")
            })?;
            if n < 0 {
                return Err(ToolExecutionError::invalid_args(
                    "offset must be >= 0 (e.g. {\"offset\": 0, \"limit\": 100})",
                ));
            }
            usize::try_from(n).unwrap_or(usize::MAX)
        }
    };
    let limit = match args.get("limit") {
        None => None,
        Some(val) => {
            let n = safe_integer(val).ok_or_else(|| {
                ToolExecutionError::invalid_args("limit must be an integer in 1..=500")
            })?;
            if !(1..=500).contains(&n) {
                return Err(ToolExecutionError::invalid_args(format!(
                    "limit={n} is out of range: expected integer in 1..=500"
                )));
            }
            Some(n as usize)
        }
    };
    Ok((offset, limit, has_explicit))
}

fn cap_search_page(
    page: rv_core::LibraryPage,
    offset: i64,
    projection: Option<&HashSet<String>>,
) -> Value {
    let total = page.total;
    let row_budget = MAX_TOOL_PAYLOAD_BYTES.saturating_sub(256);
    let mut kept_rows = Vec::with_capacity(page.rows.len());
    let mut used_bytes = 2_usize;
    let mut byte_capped = false;

    for row in page.rows {
        let projected = track_row_into_projected_value(row, projection);
        let row_bytes = serialized_json_bytes(&projected) + usize::from(!kept_rows.is_empty());
        if !kept_rows.is_empty() && used_bytes + row_bytes > row_budget {
            byte_capped = true;
            break;
        }
        used_bytes += row_bytes;
        kept_rows.push(projected);
    }

    let returned = kept_rows.len() as i64;
    let has_more = offset.saturating_add(returned) < total;
    let mut out = json!({
        "rows": kept_rows,
        "total": total,
    });
    if byte_capped || (has_more && projection.is_some()) {
        out["returned"] = json!(returned);
        out["truncated"] = json!(has_more);
        if has_more {
            out["nextOffset"] = json!(offset.saturating_add(returned));
            out["hint"] = json!(
                "Result capped to fit context budget; pass offset/limit, filters, or fields projection for more rows."
            );
        }
    }
    out
}

fn cap_track_details(
    tracks: Vec<rv_core::TrackDetail>,
    projection: Option<&HashSet<String>>,
    include_full_tags: bool,
) -> Value {
    let total = tracks.len();
    let row_budget = MAX_TOOL_PAYLOAD_BYTES.saturating_sub(2_048);
    let mut out = Vec::with_capacity(total);
    let mut omitted_ids = Vec::new();
    let mut used_bytes = 2_usize;
    let mut capped = false;

    let want_tags = projection.is_none_or(|p| p.contains("tags"));
    let want_comment = projection.is_none_or(|p| p.contains("comment"));

    for mut detail in tracks {
        let track_id = detail.row.id;
        if capped {
            omitted_ids.push(track_id);
            continue;
        }
        if !include_full_tags {
            if want_tags {
                for values in detail.tags.values_mut() {
                    for val in values.iter_mut() {
                        if let Some(clipped) = clip_chars(val, MAX_TAG_VALUE_CHARS) {
                            *val = format!(
                                "{clipped}…[truncated, pass includeFullTags=true for full tag]"
                            );
                        }
                    }
                }
            }
            if want_comment
                && let Some(comment) = &mut detail.comment
                && let Some(clipped) = clip_chars(comment, MAX_TAG_VALUE_CHARS)
            {
                *comment = format!("{clipped}…[truncated]");
            }
        }
        let mut value = track_detail_into_projected_value(detail, projection);
        let sep = usize::from(!out.is_empty());
        let mut item_bytes = serialized_json_bytes(&value) + sep;
        let limit = if out.is_empty() {
            MAX_TOOL_PAYLOAD_BYTES
        } else {
            row_budget
        };
        if used_bytes + item_bytes > limit {
            if let Some(obj) = value.as_object_mut()
                && obj.contains_key("tags")
            {
                obj.insert("tags".to_owned(), json!({}));
                obj.insert("tagsOmittedForContextBudget".to_owned(), json!(true));
                item_bytes = serialized_json_bytes(&value) + sep;
            }
            if !out.is_empty() && used_bytes + item_bytes > row_budget {
                capped = true;
                omitted_ids.push(track_id);
                continue;
            }
        }
        used_bytes += item_bytes;
        out.push(value);
    }

    if omitted_ids.is_empty() {
        return Value::Array(out);
    }

    let returned = out.len();
    json!({
        "rows": out,
        "total": total,
        "returned": returned,
        "truncated": true,
        "omittedIds": omitted_ids,
        "hint": "Track details exceeded 48 KiB context cap; call get_tracks with omittedIds (or pass fields projection) to inspect remaining tracks."
    })
}

fn cap_collection<T: serde::Serialize>(
    items: Vec<T>,
    offset: usize,
    limit: Option<usize>,
    explicit_page: bool,
) -> Value {
    let total = items.len();
    let max_items = limit.unwrap_or(MAX_COLLECTION_PAGE);
    let row_budget = MAX_TOOL_PAYLOAD_BYTES.saturating_sub(256);
    let mut kept = Vec::new();
    let mut used_bytes = 2_usize;
    let mut capped = offset > 0 || explicit_page;

    for (idx, item) in items.into_iter().skip(offset).enumerate() {
        if idx >= max_items {
            capped = true;
            break;
        }
        let val = serde_json::to_value(item).unwrap_or(Value::Null);
        let item_bytes = serialized_json_bytes(&val) + usize::from(!kept.is_empty());
        if !kept.is_empty() && used_bytes + item_bytes > row_budget {
            capped = true;
            break;
        }
        used_bytes += item_bytes;
        kept.push(val);
    }

    if !capped && kept.len() == total {
        return Value::Array(kept);
    }

    let returned = kept.len();
    let has_more = offset.saturating_add(returned) < total;
    let mut page = json!({
        "rows": kept,
        "total": total,
        "offset": offset,
        "returned": returned,
        "truncated": has_more,
    });
    if has_more {
        page["nextOffset"] = json!(offset.saturating_add(returned));
        page["hint"] = json!(
            "Collection exceeded single-call page budget; pass offset/limit or text filter to inspect remaining items."
        );
    }
    page
}

struct JsonByteCounter(usize);

impl std::io::Write for JsonByteCounter {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.0 += buf.len();
        Ok(buf.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

fn serialized_json_bytes(value: &Value) -> usize {
    let mut counter = JsonByteCounter(0);
    let _ = serde_json::to_writer(&mut counter, value);
    counter.0
}

/// Coalesces multiple `TrackEditPlan` entries targeting the same `track_id`
/// in order so batch edits never open or rewrite the same audio file twice.
pub fn coalesce_track_edits(edits: Vec<TrackEditPlan>) -> Vec<TrackEditPlan> {
    if edits.len() <= 1 {
        return edits;
    }
    let mut order = Vec::<i64>::with_capacity(edits.len());
    let mut merged = HashMap::<
        i64,
        (
            BTreeMap<String, FieldAction>,
            HashMap<String, String>,
            Option<CoverEdit>,
        ),
    >::with_capacity(edits.len());

    for edit in edits {
        let entry = merged.entry(edit.track_id).or_insert_with(|| {
            order.push(edit.track_id);
            (BTreeMap::new(), HashMap::new(), None)
        });
        for (raw_key, action) in edit.fields {
            let norm = normalize_tag_key(&raw_key);
            if matches!(action, FieldAction::Keep) && entry.1.contains_key(&norm) {
                continue;
            }
            if let Some(prev_key) = entry.1.insert(norm, raw_key.clone()) {
                entry.0.remove(&prev_key);
            }
            entry.0.insert(raw_key, action);
        }
        if let Some(cover) = edit.cover {
            match (&entry.2, &cover) {
                (Some(_), CoverEdit::Keep) => {}
                _ => entry.2 = Some(cover),
            }
        }
    }

    order
        .into_iter()
        .filter_map(|track_id| {
            let (fields, _, cover) = merged.remove(&track_id)?;
            Some(TrackEditPlan {
                track_id,
                fields,
                cover,
            })
        })
        .collect()
}

fn validate_library_query_shape(raw: &Value) -> Result<Option<i64>, ToolExecutionError> {
    reject_snake_case_keys(
        raw,
        &[
            ("worklist_id", "worklistId"),
            ("search_fields", "searchFields"),
            ("then_by", "thenBy"),
        ],
    )?;
    if let Some(filters) = raw.get("filters") {
        reject_snake_case_keys(
            filters,
            &[
                ("path_prefix", "pathPrefix"),
                ("has_cover", "hasCover"),
                ("min_bitrate", "minBitrate"),
                ("max_bitrate", "maxBitrate"),
                ("min_year", "minYear"),
                ("max_year", "maxYear"),
                ("missing_fields", "missingFields"),
                ("missing_tags", "missingTags"),
            ],
        )?;
    }
    let worklist = optional_worklist(raw)?;
    if !raw.is_object()
        || raw
            .get("filters")
            .is_some_and(|filters| !filters.is_object())
    {
        return Err(ToolExecutionError::invalid_args(
            "Library query and filters must be JSON objects (omit optional keys instead of passing arrays or null)",
        ));
    }
    if let Some(null_key) = first_null_field(
        raw,
        &[
            "text",
            "searchFields",
            "view",
            "sort",
            "thenBy",
            "filters",
            "offset",
            "limit",
        ],
    ) {
        return Err(ToolExecutionError::invalid_args(format!(
            "Library query field \"{null_key}\" cannot be null; omit optional fields instead"
        )));
    }
    if let Some(filters) = raw.get("filters")
        && let Some(null_key) = first_null_field(
            filters,
            &[
                "format",
                "formats",
                "codec",
                "pathPrefix",
                "hasCover",
                "minBitrate",
                "maxBitrate",
                "minYear",
                "maxYear",
                "missingFields",
                "missingTags",
                "attention",
            ],
        )
    {
        return Err(ToolExecutionError::invalid_args(format!(
            "Library query filters.{null_key} cannot be null; omit optional filter fields instead"
        )));
    }
    Ok(worklist)
}

fn finish_library_query(
    mut query: LibraryQuery,
    worklist_override: Option<i64>,
) -> Result<LibraryQuery, ToolExecutionError> {
    if query.worklist_id.is_none() {
        query.worklist_id = worklist_override;
    }
    if let Some(limit) = query.limit
        && !(1..=500).contains(&limit)
    {
        return Err(ToolExecutionError::invalid_args(format!(
            "search_tracks.limit={limit} out of range: expected integer in 1..=500"
        )));
    }
    if let Some(offset) = query.offset
        && offset < 0
    {
        return Err(ToolExecutionError::invalid_args(format!(
            "search_tracks.offset={offset} out of range: expected integer >= 0"
        )));
    }
    if query.then_by.as_ref().is_some_and(|sort| sort.len() > 3) {
        return Err(ToolExecutionError::invalid_args(
            "search_tracks.thenBy supports at most 3 secondary sort clauses",
        ));
    }
    if query.filters.as_ref().is_some_and(|filters| {
        [filters.min_bitrate, filters.max_bitrate]
            .into_iter()
            .flatten()
            .any(|bitrate| bitrate < 0.0)
    }) {
        return Err(ToolExecutionError::invalid_args(
            "search_tracks.filters minBitrate/maxBitrate must be >= 0",
        ));
    }
    Ok(query)
}

fn parse_query_error(error: serde_json::Error) -> ToolExecutionError {
    ToolExecutionError::invalid_args(format!(
        "Invalid search_tracks query ({error}); valid views=[\"all\",\"needs_attention\",\"recently_added\",\"missing\"], sort.dir=[\"asc\",\"desc\"]"
    ))
}

pub fn to_library_query(
    raw: &Value,
    worklist_override: Option<i64>,
) -> Result<LibraryQuery, ToolExecutionError> {
    let worklist = validate_library_query_shape(raw)?;
    let needs_norm = worklist.is_some()
        || raw.get("limit").is_some_and(Value::is_f64)
        || raw.get("offset").is_some_and(Value::is_f64)
        || raw.get("filters").is_some_and(|f| {
            f.get("minYear").is_some_and(Value::is_f64)
                || f.get("maxYear").is_some_and(Value::is_f64)
        });
    if !needs_norm {
        return finish_library_query(
            LibraryQuery::deserialize(raw).map_err(parse_query_error)?,
            worklist_override,
        );
    }
    to_library_query_owned(raw.clone(), worklist_override)
}

fn to_library_query_owned(
    mut raw: Value,
    worklist_override: Option<i64>,
) -> Result<LibraryQuery, ToolExecutionError> {
    if let Some(worklist) = validate_library_query_shape(&raw)? {
        raw["worklistId"] = json!(worklist);
    }
    for field in ["limit", "offset"] {
        normalize_integer_field(&mut raw, field)?;
    }
    if let Some(filters) = raw.get_mut("filters") {
        for field in ["minYear", "maxYear"] {
            normalize_integer_field(filters, field)?;
        }
    }
    finish_library_query(
        serde_json::from_value(raw).map_err(parse_query_error)?,
        worklist_override,
    )
}

const MAX_SAFE_INTEGER: i64 = 9_007_199_254_740_991;

fn safe_integer(value: &Value) -> Option<i64> {
    value
        .as_f64()
        .filter(|number| number.fract() == 0.0 && number.abs() <= MAX_SAFE_INTEGER as f64)
        .map(|number| number as i64)
}

fn positive_id(value: &Value) -> Option<i64> {
    safe_integer(value).filter(|id| *id > 0)
}

fn normalize_integer_field(object: &mut Value, field: &str) -> Result<(), ToolExecutionError> {
    if let Some(value) = object.get_mut(field) {
        let number = safe_integer(value).ok_or_else(|| {
            ToolExecutionError::invalid_args(format!(
                "{field} must be a whole integer within safe range"
            ))
        })?;
        *value = json!(number);
    }
    Ok(())
}

fn fields_are_null(args: &Value, fields: &[&str]) -> bool {
    first_null_field(args, fields).is_some()
}

fn first_null_field<'a>(args: &Value, fields: &[&'a str]) -> Option<&'a str> {
    fields
        .iter()
        .copied()
        .find(|name| args.get(*name).is_some_and(Value::is_null))
}

fn optional_worklist(args: &Value) -> Result<Option<i64>, ToolExecutionError> {
    match args.get("worklistId") {
        None => Ok(None),
        Some(value) => {
            let id = positive_id(value).ok_or_else(|| {
                ToolExecutionError::invalid_args(
                    "worklistId must be a positive integer (omit worklistId to use default scope)",
                )
            })?;
            Ok(Some(id))
        }
    }
}

fn positive_ids(
    args: &Value,
    key: &str,
    min: usize,
    max: usize,
) -> Result<Vec<i64>, ToolExecutionError> {
    let list = args.get(key).and_then(Value::as_array).ok_or_else(|| {
        ToolExecutionError::invalid_args(format!(
            "{key} is required and must be an array of positive integer track IDs"
        ))
    })?;
    if list.len() < min || list.len() > max {
        return Err(ToolExecutionError::invalid_args(format!(
            "{key} length ({}) is out of range ({min}..={max})",
            list.len()
        )));
    }
    list.iter()
        .map(|value| {
            positive_id(value).ok_or_else(|| {
                // Exact message required by parity tests for invalid ID elements.
                ToolExecutionError::invalid_args(format!("{key} must contain positive integers"))
            })
        })
        .collect()
}

fn required_string(args: &Value, key: &str) -> Result<String, ToolExecutionError> {
    let value = args
        .get(key)
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_owned();
    if value.is_empty() {
        return Err(ToolExecutionError::invalid_args(format!(
            "{key} must be a non-empty string"
        )));
    }
    Ok(value)
}

fn string_list(args: &Value, key: &str) -> Result<Vec<String>, ToolExecutionError> {
    let list = args.get(key).and_then(Value::as_array).ok_or_else(|| {
        ToolExecutionError::invalid_args(format!("{key} is required and must be a string array"))
    })?;
    if list.is_empty() {
        return Err(ToolExecutionError::invalid_args(format!(
            "{key} must contain at least 1 path"
        )));
    }
    list.iter()
        .map(|value| {
            let text = value.as_str().unwrap_or("").to_owned();
            if text.is_empty() {
                Err(ToolExecutionError::invalid_args(format!(
                    "{key} entries must be non-empty strings"
                )))
            } else {
                Ok(text)
            }
        })
        .collect()
}

fn parse_edits(value: Option<&Value>) -> Result<Vec<TrackEditPlan>, ToolExecutionError> {
    let list = value.and_then(Value::as_array).ok_or_else(|| {
        ToolExecutionError::invalid_args(
            "edits is required and must be a non-empty array of {\"trackId\": <id>, \"fields\": {\"KEY\": {\"kind\": \"set\", \"values\": [\"...\"]}}}",
        )
    })?;
    if list.is_empty() {
        return Err(ToolExecutionError::invalid_args(
            "edits must contain at least 1 track edit object",
        ));
    }
    list.iter()
        .enumerate()
        .map(|(idx, item)| {
            if !item.is_object() {
                return Err(ToolExecutionError::invalid_args(format!(
                    "edits[{idx}] must be an object {{\"trackId\": <int>, \"fields\": {{...}}}}"
                )));
            }
            reject_snake_case_keys(item, &[("track_id", "trackId")])?;
            if fields_are_null(item, &["cover"]) {
                return Err(ToolExecutionError::invalid_args(format!(
                    "edits[{idx}].cover cannot be null; omit cover or pass {{\"kind\": \"clear\"}}"
                )));
            }
            let id = item.get("trackId").and_then(positive_id).ok_or_else(|| {
                ToolExecutionError::invalid_args(format!(
                    "edits[{idx}].trackId must be a positive integer"
                ))
            })?;
            let mut item = item.clone();
            item["trackId"] = json!(id);
            if let Some(cover) = item.get_mut("cover") {
                normalize_cover(cover)?;
            }
            let edit: TrackEditPlan = serde_json::from_value(item).map_err(|error| {
                ToolExecutionError::invalid_args(format!(
                    "Invalid edits[{idx}] ({error}); fields map values must be {{\"kind\":\"set\",\"values\":[...]}} | {{\"kind\":\"clear\"}} | {{\"kind\":\"keep\"}}"
                ))
            })?;
            if let Some(cover) = &edit.cover {
                validate_cover(cover)?;
            }
            Ok(edit)
        })
        .collect()
}

fn normalize_cover(cover: &mut Value) -> Result<(), ToolExecutionError> {
    reject_snake_case_keys(
        cover,
        &[
            ("source_track_id", "sourceTrackId"),
            ("from_track_id", "sourceTrackId"),
        ],
    )?;
    if cover["kind"] == "copy_from_track" {
        normalize_integer_field(cover, "sourceTrackId")?;
    }
    Ok(())
}

fn validate_cover(cover: &CoverEdit) -> Result<(), ToolExecutionError> {
    match cover {
        CoverEdit::SetBase64 { base64 } if base64.is_empty() => Err(
            ToolExecutionError::invalid_args("cover.base64 must be non-empty"),
        ),
        CoverEdit::SetFile { path } if path.is_empty() => Err(ToolExecutionError::invalid_args(
            "cover.path must be a non-empty file path",
        )),
        CoverEdit::CopyFromTrack { source_track_id }
            if !(1..=MAX_SAFE_INTEGER).contains(source_track_id) =>
        {
            Err(ToolExecutionError::invalid_args(
                "cover.sourceTrackId must be a positive integer",
            ))
        }
        _ => Ok(()),
    }
}

fn string_enum(values: &[&str]) -> Value {
    json!({ "type": "string", "enum": values })
}

fn kind_obj(kind: &str, extra_prop: Option<(&str, Value)>) -> Value {
    let mut props = Map::new();
    props.insert("kind".into(), json!({ "const": kind }));
    let mut required = vec![json!("kind")];
    if let Some((key, schema)) = extra_prop {
        props.insert(key.into(), schema);
        required.push(json!(key));
    }
    json!({ "type": "object", "properties": props, "required": required, "additionalProperties": false })
}

macro_rules! cached_schema {
    ($name:ident, $init:expr) => {
        fn $name() -> &'static Value {
            static SCHEMA: OnceLock<Value> = OnceLock::new();
            SCHEMA.get_or_init(|| $init)
        }
    };
}

cached_schema!(
    field_action_schema,
    json!({
        "oneOf": [
            kind_obj("keep", None),
            kind_obj("clear", None),
            kind_obj("set", Some(("values", json!({ "type": "array", "items": { "type": "string" } })))),
        ]
    })
);

cached_schema!(cover_edit_schema, {
    let mut schema = rpc_cover_edit_schema();
    schema["oneOf"][2]["properties"]["mime"] = json!({"type":"string"});
    schema
});

fn rpc_cover_edit_schema() -> Value {
    json!({
        "oneOf": [
            kind_obj("keep", None),
            kind_obj("clear", None),
            kind_obj("set_base64", Some(("base64", json!({ "type": "string", "minLength": 1 })))),
            kind_obj("set_file", Some(("path", json!({ "type": "string", "minLength": 1 })))),
            kind_obj("copy_from_track", Some(("sourceTrackId", json!({ "type": "integer", "exclusiveMinimum": 0 })))),
        ]
    })
}

fn sort_schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "field": string_enum(&[
                "title", "artist", "album", "album_artist", "duration", "format",
                "added_at", "path", "year", "disc_no", "track_no", "worklist_position",
            ]),
            "dir": string_enum(&["asc", "desc"])
        },
        "required": ["field", "dir"],
        "additionalProperties": false
    })
}

fn filters_schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "format": { "type": "string" },
            "formats": { "type": "array", "items": { "type": "string" } },
            "codec": { "type": "string" },
            "pathPrefix": { "type": "string" },
            "hasCover": { "type": "boolean" },
            "minBitrate": { "type": "number", "minimum": 0 },
            "maxBitrate": { "type": "number", "minimum": 0 },
            "minYear": { "type": "integer" },
            "maxYear": { "type": "integer" },
            "missingFields": { "type": "array", "items": string_enum(&["title", "artist", "album", "album_artist", "genre", "year", "track_no", "cover"]) },
            "missingTags": { "type": "array", "items": { "type": "string" } },
            "attention": { "type": "array", "items": string_enum(&["missing_file", "unreadable", "no_cover", "no_title", "no_artist", "no_album"]) }
        },
        "additionalProperties": false
    })
}

cached_schema!(
    library_query_schema,
    json!({
        "type": "object",
        "properties": {
            "worklistId": { "type": "integer", "exclusiveMinimum": 0 },
            "text": { "type": "string" },
            "searchFields": { "type": "array", "items": string_enum(&["title", "artist", "album", "album_artist", "genre", "path"]) },
            "view": string_enum(&["all", "needs_attention", "recently_added", "missing"]),
            "sort": sort_schema(),
            "thenBy": { "type": "array", "maxItems": 3, "items": sort_schema() },
            "filters": filters_schema(),
            "fields": { "type": "array", "items": { "type": "string", "minLength": 1 } },
            "offset": { "type": "integer", "minimum": 0 },
            "limit": { "type": "integer", "minimum": 1, "maximum": 500 }
        },
        "additionalProperties": false
    })
);

cached_schema!(update_tags_schema, {
    let mut schema = tag_write_schema(cover_edit_schema().clone());
    schema["properties"]["worklistId"] = json!({"type":"integer","exclusiveMinimum":0});
    schema
});

fn tag_write_schema(cover_schema: Value) -> Value {
    json!({
        "type": "object",
        "properties": {
            "summary": { "type": "string", "minLength": 1 },
            "edits": {
                "type": "array", "minItems": 1,
                "items": {
                    "type": "object",
                    "properties": {
                        "trackId": { "type": "integer", "exclusiveMinimum": 0 },
                        "fields": { "type": "object", "additionalProperties": field_action_schema() },
                        "cover": cover_schema
                    },
                    "required": ["trackId", "fields"],
                    "additionalProperties": false
                }
            }
        },
        "required": ["summary", "edits"],
        "additionalProperties": false
    })
}

fn set_cover_schema(cover_schema: Value) -> Value {
    json!({
        "type": "object",
        "properties": {
            "summary": { "type": "string", "minLength": 1 },
            "trackIds": { "type": "array", "minItems": 1, "items": { "type": "integer", "exclusiveMinimum": 0 } },
            "cover": cover_schema
        },
        "required": ["summary", "trackIds", "cover"],
        "additionalProperties": false
    })
}

cached_schema!(
    apply_dsp_preset_schema,
    json!({
        "type": "object",
        "properties": {
            "preset": {
                "type": "object",
                "properties": {
                    "id": { "type": "string" },
                    "name": { "type": "string", "minLength": 1 },
                    "nodes": {
                        "type": "array",
                        "items": {
                            "type": "object",
                            "properties": {
                                "id": { "type": "string" },
                                "enabled": { "type": "boolean" },
                                "processor": {
                                    "type": "object",
                                    "properties": {
                                        "kind": string_enum(&[
                                            "parametric-eq", "graphic-eq", "fir-convolver",
                                            "resampler", "crossfeed", "loudness",
                                            "gain-limiter", "dynamic-compressor",
                                            "stereo-matrix", "pitch-tempo",
                                        ])
                                    },
                                    "required": ["kind"]
                                }
                            },
                            "required": ["processor"]
                        }
                    }
                },
                "required": ["name", "nodes"]
            },
            "enableDsp": { "type": "boolean" }
        },
        "required": ["preset"],
        "additionalProperties": false
    })
);

fn validate_dsp_preset_for_tool(preset: &DspPreset) -> Result<(), ToolExecutionError> {
    if preset.name.trim().is_empty() {
        return Err(ToolExecutionError::invalid_args(
            "preset.name must be non-empty",
        ));
    }
    if preset.nodes.len() > 32 {
        return Err(ToolExecutionError::invalid_args(
            "preset.nodes cannot exceed 32 DSP processors",
        ));
    }
    for (node_idx, node) in preset.nodes.iter().enumerate() {
        match &node.processor {
            DspProcessorConfig::ParametricEq(peq) => {
                if peq.bands.len() > MAX_PEQ_BANDS {
                    return Err(ToolExecutionError::invalid_args(format!(
                        "preset.nodes[{node_idx}].bands cannot exceed {MAX_PEQ_BANDS} bands"
                    )));
                }
                if !peq.preamp_db.is_finite() || !(-36.0..=12.0).contains(&peq.preamp_db) {
                    return Err(ToolExecutionError::invalid_args(format!(
                        "preset.nodes[{node_idx}].preampDb must be finite and within -36.0..=12.0"
                    )));
                }
                for (band_idx, band) in peq.bands.iter().enumerate() {
                    if !band.freq_hz.is_finite() || !(10.0..=96_000.0).contains(&band.freq_hz) {
                        return Err(ToolExecutionError::invalid_args(format!(
                            "preset.nodes[{node_idx}].bands[{band_idx}].freqHz must be finite and within 10.0..=96000.0"
                        )));
                    }
                    if !band.gain_db.is_finite() || !(-30.0..=30.0).contains(&band.gain_db) {
                        return Err(ToolExecutionError::invalid_args(format!(
                            "preset.nodes[{node_idx}].bands[{band_idx}].gainDb must be finite and within -30.0..=30.0"
                        )));
                    }
                    if !band.q.is_finite() || !(0.05..=50.0).contains(&band.q) {
                        return Err(ToolExecutionError::invalid_args(format!(
                            "preset.nodes[{node_idx}].bands[{band_idx}].q must be finite and within 0.05..=50.0"
                        )));
                    }
                }
            }
            DspProcessorConfig::GraphicEq(geq) => {
                if !geq.preamp_db.is_finite() || !(-36.0..=12.0).contains(&geq.preamp_db) {
                    return Err(ToolExecutionError::invalid_args(format!(
                        "preset.nodes[{node_idx}].preampDb must be finite and within -36.0..=12.0"
                    )));
                }
                let gains: &[f64] = match geq.band_count {
                    GraphicEqBandCount::Bands10 => &geq.gains_10_db,
                    GraphicEqBandCount::Bands31 => &geq.gains_31_db,
                };
                if geq.band_count == GraphicEqBandCount::Bands31 && gains.len() != 31 {
                    return Err(ToolExecutionError::invalid_args(format!(
                        "preset.nodes[{node_idx}].gains31Db must contain 31 bands"
                    )));
                }
                if gains
                    .iter()
                    .any(|g| !g.is_finite() || !(-24.0..=24.0).contains(g))
                {
                    return Err(ToolExecutionError::invalid_args(format!(
                        "preset.nodes[{node_idx}] graphic EQ band gains must be finite and within -24.0..=24.0"
                    )));
                }
            }
            DspProcessorConfig::FirConvolver(conv) => {
                if conv.mix_percent > 100 {
                    return Err(ToolExecutionError::invalid_args(format!(
                        "preset.nodes[{node_idx}].mixPercent must be within 0..=100"
                    )));
                }
                if !conv.gain_trim_db.is_finite() || !(-36.0..=24.0).contains(&conv.gain_trim_db) {
                    return Err(ToolExecutionError::invalid_args(format!(
                        "preset.nodes[{node_idx}].gainTrimDb must be finite and within -36.0..=24.0"
                    )));
                }
            }
            DspProcessorConfig::Resampler(_) => {}
            DspProcessorConfig::Crossfeed(cf) => {
                let effective = cf.effective_preset();
                if let CrossfeedPreset::Custom {
                    cutoff_hz,
                    feed_tenths_db,
                } = effective
                    && (!(200..=2_000).contains(&cutoff_hz)
                        || !(10..=150).contains(&feed_tenths_db))
                {
                    return Err(ToolExecutionError::invalid_args(format!(
                        "preset.nodes[{node_idx}] crossfeed parameters out of range (cutoffHz: 200..=2000, feedTenthsDb: 10..=150)"
                    )));
                }
            }
            DspProcessorConfig::Loudness(loudness) => {
                if !(-240..=-140).contains(&loudness.target_lufs_tenths) {
                    return Err(ToolExecutionError::invalid_args(format!(
                        "preset.nodes[{node_idx}].targetLufsTenths must be within -240..=-140"
                    )));
                }
                if !loudness.fallback_gain_db.is_finite()
                    || !(-24.0..=12.0).contains(&loudness.fallback_gain_db)
                {
                    return Err(ToolExecutionError::invalid_args(format!(
                        "preset.nodes[{node_idx}].fallbackGainDb must be finite and within -24.0..=12.0"
                    )));
                }
            }
            DspProcessorConfig::GainLimiter(lim) => {
                if !lim.input_gain_db.is_finite() || !(-36.0..=24.0).contains(&lim.input_gain_db) {
                    return Err(ToolExecutionError::invalid_args(format!(
                        "preset.nodes[{node_idx}].inputGainDb must be finite and within -36.0..=24.0"
                    )));
                }
                if !lim.ceiling_dbtp.is_finite() || !(-6.0..=-0.1).contains(&lim.ceiling_dbtp) {
                    return Err(ToolExecutionError::invalid_args(format!(
                        "preset.nodes[{node_idx}].ceilingDbtp must be finite and within -6.0..=-0.1"
                    )));
                }
            }
            DspProcessorConfig::DynamicCompressor(comp) => {
                if !comp.threshold_db.is_finite()
                    || !(-60.0..=0.0).contains(&comp.threshold_db)
                    || !comp.ratio.is_finite()
                    || !(1.0..=20.0).contains(&comp.ratio)
                    || !comp.attack_ms.is_finite()
                    || comp.attack_ms <= 0.0
                    || !comp.release_ms.is_finite()
                    || comp.release_ms <= 0.0
                    || !comp.makeup_gain_db.is_finite()
                    || !(-24.0..=24.0).contains(&comp.makeup_gain_db)
                {
                    return Err(ToolExecutionError::invalid_args(format!(
                        "preset.nodes[{node_idx}] compressor parameters out of range"
                    )));
                }
            }
            DspProcessorConfig::StereoMatrix(matrix) => {
                if !(-100..=100).contains(&matrix.balance_percent) || matrix.width_percent > 150 {
                    return Err(ToolExecutionError::invalid_args(format!(
                        "preset.nodes[{node_idx}] stereo matrix parameters out of range"
                    )));
                }
            }
            DspProcessorConfig::PitchTempo(pt) => {
                if !pt.speed_factor.is_finite()
                    || !(0.5..=2.0).contains(&pt.speed_factor)
                    || !(-12..=12).contains(&pt.pitch_semitones)
                    || !(-50..=50).contains(&pt.fine_cents)
                {
                    return Err(ToolExecutionError::invalid_args(format!(
                        "preset.nodes[{node_idx}] pitch/tempo parameters out of range"
                    )));
                }
            }
        }
    }
    Ok(())
}

fn rbj_mag_squared(
    band: &PeqBandConfig,
    sample_rate: f64,
    cos_w: f64,
    sin_w: f64,
    cos_2w: f64,
    sin_2w: f64,
) -> f64 {
    let w0 = std::f64::consts::TAU * band.freq_hz / sample_rate;
    let cos_w0 = w0.cos();
    let sin_w0 = w0.sin();
    let alpha = sin_w0 / (2.0 * band.q);
    let (b0, b1, b2, a1, a2) = match band.kind {
        PeqFilterKind::Peaking => {
            let amp = 10.0_f64.powf(band.gain_db / 40.0);
            let inv_a0 = 1.0 / (1.0 + alpha / amp);
            (
                (1.0 + alpha * amp) * inv_a0,
                (-2.0 * cos_w0) * inv_a0,
                (1.0 - alpha * amp) * inv_a0,
                (-2.0 * cos_w0) * inv_a0,
                (1.0 - alpha / amp) * inv_a0,
            )
        }
        PeqFilterKind::LowShelf => {
            let amp = 10.0_f64.powf(band.gain_db / 40.0);
            let two_sqrt_a_alpha = 2.0 * amp.sqrt() * alpha;
            let a_plus_1 = amp + 1.0;
            let a_minus_1 = amp - 1.0;
            let inv_a0 = 1.0 / (a_plus_1 + a_minus_1 * cos_w0 + two_sqrt_a_alpha);
            (
                (amp * (a_plus_1 - a_minus_1 * cos_w0 + two_sqrt_a_alpha)) * inv_a0,
                (2.0 * amp * (a_minus_1 - a_plus_1 * cos_w0)) * inv_a0,
                (amp * (a_plus_1 - a_minus_1 * cos_w0 - two_sqrt_a_alpha)) * inv_a0,
                (-2.0 * (a_minus_1 + a_plus_1 * cos_w0)) * inv_a0,
                (a_plus_1 + a_minus_1 * cos_w0 - two_sqrt_a_alpha) * inv_a0,
            )
        }
        PeqFilterKind::HighShelf => {
            let amp = 10.0_f64.powf(band.gain_db / 40.0);
            let two_sqrt_a_alpha = 2.0 * amp.sqrt() * alpha;
            let a_plus_1 = amp + 1.0;
            let a_minus_1 = amp - 1.0;
            let inv_a0 = 1.0 / (a_plus_1 - a_minus_1 * cos_w0 + two_sqrt_a_alpha);
            (
                (amp * (a_plus_1 + a_minus_1 * cos_w0 + two_sqrt_a_alpha)) * inv_a0,
                (-2.0 * amp * (a_minus_1 + a_plus_1 * cos_w0)) * inv_a0,
                (amp * (a_plus_1 + a_minus_1 * cos_w0 - two_sqrt_a_alpha)) * inv_a0,
                (2.0 * (a_minus_1 - a_plus_1 * cos_w0)) * inv_a0,
                (a_plus_1 - a_minus_1 * cos_w0 - two_sqrt_a_alpha) * inv_a0,
            )
        }
        PeqFilterKind::LowPass => {
            let inv_a0 = 1.0 / (1.0 + alpha);
            let one_minus_cos = 1.0 - cos_w0;
            (
                (one_minus_cos * 0.5) * inv_a0,
                one_minus_cos * inv_a0,
                (one_minus_cos * 0.5) * inv_a0,
                (-2.0 * cos_w0) * inv_a0,
                (1.0 - alpha) * inv_a0,
            )
        }
        PeqFilterKind::HighPass => {
            let inv_a0 = 1.0 / (1.0 + alpha);
            let one_plus_cos = 1.0 + cos_w0;
            (
                (one_plus_cos * 0.5) * inv_a0,
                (-one_plus_cos) * inv_a0,
                (one_plus_cos * 0.5) * inv_a0,
                (-2.0 * cos_w0) * inv_a0,
                (1.0 - alpha) * inv_a0,
            )
        }
        PeqFilterKind::Notch => {
            let inv_a0 = 1.0 / (1.0 + alpha);
            (
                inv_a0,
                (-2.0 * cos_w0) * inv_a0,
                inv_a0,
                (-2.0 * cos_w0) * inv_a0,
                (1.0 - alpha) * inv_a0,
            )
        }
        PeqFilterKind::BandPass => {
            let inv_a0 = 1.0 / (1.0 + alpha);
            (
                alpha * inv_a0,
                0.0,
                (-alpha) * inv_a0,
                (-2.0 * cos_w0) * inv_a0,
                (1.0 - alpha) * inv_a0,
            )
        }
        PeqFilterKind::AllPass => {
            let inv_a0 = 1.0 / (1.0 + alpha);
            (
                (1.0 - alpha) * inv_a0,
                (-2.0 * cos_w0) * inv_a0,
                (1.0 + alpha) * inv_a0,
                (-2.0 * cos_w0) * inv_a0,
                (1.0 - alpha) * inv_a0,
            )
        }
    };
    let num_re = b0 + b1 * cos_w + b2 * cos_2w;
    let num_im = -(b1 * sin_w + b2 * sin_2w);
    let den_re = 1.0 + a1 * cos_w + a2 * cos_2w;
    let den_im = -(a1 * sin_w + a2 * sin_2w);
    let num_sq = num_re.mul_add(num_re, num_im * num_im);
    let den_sq = den_re.mul_add(den_re, den_im * den_im);
    if den_sq <= 1.0e-30 {
        1.0
    } else {
        num_sq / den_sq
    }
}

fn recommended_anti_clip_preamp_for_rate(bands: &[PeqBandConfig], sample_rate: f64) -> f64 {
    const SCAN_POINTS: usize = 256;
    let f_min = 20.0_f64;
    let f_max = (sample_rate * 0.475).max(f_min);
    let nyquist = sample_rate * 0.5;
    let ratio = f_max / f_min;
    let mut freqs = Vec::with_capacity(SCAN_POINTS + MAX_PEQ_BANDS + 2);
    for i in 0..SCAN_POINTS {
        let t = (i as f64) / ((SCAN_POINTS - 1) as f64);
        freqs.push(f_min * ratio.powf(t));
    }
    freqs.push(0.01_f64.min(nyquist * 0.5));
    freqs.push(sample_rate * 0.499);
    for band in bands.iter().take(MAX_PEQ_BANDS) {
        if band.enabled && band.freq_hz.is_finite() && band.freq_hz > 0.0 && band.freq_hz < nyquist
        {
            freqs.push(band.freq_hz);
        }
    }
    let mut max_gain_db = 0.0_f64;
    for freq in freqs {
        if !freq.is_finite() || freq <= 0.0 || freq >= nyquist {
            continue;
        }
        let w = std::f64::consts::TAU * freq / sample_rate;
        let (sin_w, cos_w) = w.sin_cos();
        let (sin_2w, cos_2w) = (2.0 * w).sin_cos();
        let mut mag_sq_l = 1.0_f64;
        let mut mag_sq_r = 1.0_f64;
        for band in bands.iter().take(MAX_PEQ_BANDS) {
            if !band.enabled
                || !band.freq_hz.is_finite()
                || band.freq_hz <= 0.0
                || band.freq_hz >= nyquist
            {
                continue;
            }
            if matches!(
                band.kind,
                PeqFilterKind::Peaking | PeqFilterKind::LowShelf | PeqFilterKind::HighShelf
            ) && band.gain_db.abs() <= 1.0e-5
            {
                continue;
            }
            let h2 = rbj_mag_squared(band, sample_rate, cos_w, sin_w, cos_2w, sin_2w);
            match band.channel {
                PeqChannelTarget::StereoLinked => {
                    mag_sq_l *= h2;
                    mag_sq_r *= h2;
                }
                PeqChannelTarget::LeftOnly => mag_sq_l *= h2,
                PeqChannelTarget::RightOnly => mag_sq_r *= h2,
            }
        }
        let db_l = 10.0 * mag_sq_l.max(1.0e-30).log10();
        let db_r = 10.0 * mag_sq_r.max(1.0e-30).log10();
        if db_l.is_finite() {
            max_gain_db = max_gain_db.max(db_l);
        }
        if db_r.is_finite() {
            max_gain_db = max_gain_db.max(db_r);
        }
    }
    if max_gain_db > 0.0 {
        -(max_gain_db + 0.2 + 1.0e-9)
    } else {
        0.0
    }
}

fn enforce_safe_anti_clip_preamp(preset: &mut DspPreset) {
    for node in &mut preset.nodes {
        let DspProcessorConfig::ParametricEq(peq) = &mut node.processor else {
            continue;
        };
        if !node.enabled {
            continue;
        }
        let mut worst_preamp = 0.0_f64;
        for sr in [44_100.0_f64, 48_000.0, 96_000.0, 192_000.0] {
            let rate_bands: Vec<PeqBandConfig> = peq
                .bands
                .iter()
                .copied()
                .filter(|band| band.enabled && band.freq_hz < sr * 0.475)
                .collect();
            let candidate = recommended_anti_clip_preamp_for_rate(&rate_bands, sr);
            if candidate < worst_preamp {
                worst_preamp = candidate;
            }
        }
        if peq.auto_preamp || (worst_preamp < 0.0 && peq.preamp_db > worst_preamp) {
            peq.preamp_db = worst_preamp;
        }
    }
}

fn cap_forensics_reports(reports: Vec<TrackForensicsReport>) -> Value {
    let total = reports.len();
    let strip_arrays = total > 8;
    let row_budget = MAX_TOOL_PAYLOAD_BYTES.saturating_sub(2_048);
    let mut out = Vec::with_capacity(total.min(64));
    let mut omitted_ids = Vec::new();
    let mut used_bytes = 2_usize;
    let mut capped = false;

    for report in reports {
        let track_id = report.track_id;
        if capped {
            omitted_ids.push(track_id);
            continue;
        }
        let mut value = serde_json::to_value(&report).unwrap_or(Value::Null);
        if strip_arrays && let Some(obj) = value.as_object_mut() {
            obj.remove("bitActivityPermille");
            obj.remove("spectrumCurveDb");
        }
        let sep = usize::from(!out.is_empty());
        let item_bytes = serialized_json_bytes(&value) + sep;
        let limit = if out.is_empty() {
            MAX_TOOL_PAYLOAD_BYTES
        } else {
            row_budget
        };
        if used_bytes + item_bytes > limit {
            if let Some(obj) = value.as_object_mut() {
                obj.remove("bitActivityPermille");
                obj.remove("spectrumCurveDb");
            }
            let stripped_bytes = serialized_json_bytes(&value) + sep;
            if !out.is_empty() && used_bytes + stripped_bytes > row_budget {
                capped = true;
                omitted_ids.push(track_id);
                continue;
            }
            used_bytes += stripped_bytes;
        } else {
            used_bytes += item_bytes;
        }
        out.push(value);
    }

    if omitted_ids.is_empty() {
        return Value::Array(out);
    }

    let returned = out.len();
    json!({
        "rows": out,
        "total": total,
        "returned": returned,
        "truncated": true,
        "omittedIds": omitted_ids,
        "hint": "Forensics reports exceeded 48 KiB context cap; call analyze_audio_forensics with omittedIds in smaller batches."
    })
}

fn mastering_rank_key(report: &TrackForensicsReport) -> (i32, bool, u8, bool, u8, u32, i64) {
    let verdict_tier = match report.verdict {
        ForensicsVerdict::VerifiedLossless => 4,
        ForensicsVerdict::PaddedBitDepth => 2,
        ForensicsVerdict::SuspectUpsampledHiRes => 1,
        ForensicsVerdict::SuspectLossyTranscode => 0,
        ForensicsVerdict::CorruptedStream => -1,
    };
    let unclipped = report.clipped_samples == 0
        && report.true_peak_dbtp <= 0.1
        && !report
            .reasons
            .contains(&rv_core::ForensicsReasonCode::SevereClipping);
    let official_dr = report.official_dr.unwrap_or(0);
    let md5_ok = report.md5_valid == Some(true);
    let eff_bits = report.effective_bit_depth.unwrap_or(0);
    (
        verdict_tier,
        unclipped,
        official_dr,
        md5_ok,
        eff_bits,
        report.effective_bandwidth_hz,
        -report.track_id,
    )
}

fn mastering_score(report: &TrackForensicsReport) -> i32 {
    let verdict_base = match report.verdict {
        ForensicsVerdict::VerifiedLossless => 400,
        ForensicsVerdict::PaddedBitDepth => 200,
        ForensicsVerdict::SuspectUpsampledHiRes => 100,
        ForensicsVerdict::SuspectLossyTranscode => 0,
        ForensicsVerdict::CorruptedStream => -200,
    };
    let clipping_adj = if report.clipped_samples == 0
        && report.true_peak_dbtp <= 0.1
        && !report
            .reasons
            .contains(&rv_core::ForensicsReasonCode::SevereClipping)
    {
        50
    } else if report.clipped_samples == 0 {
        15
    } else {
        -40
    };
    let dr_bonus = i32::from(report.official_dr.unwrap_or(0)) * 4;
    let md5_bonus = if report.md5_valid == Some(true) {
        15
    } else {
        0
    };
    let bit_bonus = i32::from(report.effective_bit_depth.unwrap_or(0));
    verdict_base + clipping_adj + dr_bonus + md5_bonus + bit_bonus
}

fn build_mastering_comparison(
    mut reports: Vec<TrackForensicsReport>,
    tracks_by_id: &HashMap<i64, TrackDetail>,
) -> Value {
    reports.sort_by_key(|report| std::cmp::Reverse(mastering_rank_key(report)));
    let recommended_track_id = reports.first().map(|r| r.track_id);
    let mut ranked = Vec::with_capacity(reports.len());
    for (idx, report) in reports.into_iter().enumerate() {
        let score = mastering_score(&report);
        let detail = tracks_by_id.get(&report.track_id);
        let mut entry = json!({
            "rank": idx + 1,
            "score": score,
            "trackId": report.track_id,
            "verdict": report.verdict,
            "confidencePercent": report.confidence_percent,
            "reasons": report.reasons,
            "sampleRate": report.sample_rate,
            "channels": report.channels,
            "containerBitDepth": report.container_bit_depth,
            "effectiveBitDepth": report.effective_bit_depth,
            "zeroLsbCount": report.zero_lsb_count,
            "effectiveBandwidthHz": report.effective_bandwidth_hz,
            "rolloffSlopeDbPerKhz": report.rolloff_slope_db_per_khz,
            "mdctHoleRatioPermille": report.mdct_hole_ratio_permille,
            "ultrasonicCoherence": report.ultrasonic_coherence,
            "officialDr": report.official_dr,
            "integratedLufs": report.integrated_lufs,
            "loudnessRangeLu": report.loudness_range_lu,
            "samplePeakDbfs": report.sample_peak_dbfs,
            "truePeakDbtp": report.true_peak_dbtp,
            "clippedSamples": report.clipped_samples,
            "intersampleOvers": report.intersample_overs,
            "md5Valid": report.md5_valid,
            "decodeError": report.decode_error,
        });
        if let Some(detail) = detail
            && let Some(obj) = entry.as_object_mut()
        {
            obj.insert("title".to_owned(), opt_str_json(detail.row.title.clone()));
            obj.insert("artist".to_owned(), opt_str_json(detail.row.artist.clone()));
            obj.insert("album".to_owned(), opt_str_json(detail.row.album.clone()));
            obj.insert("codec".to_owned(), Value::String(detail.row.codec.clone()));
            obj.insert(
                "container".to_owned(),
                Value::String(detail.row.container.clone()),
            );
            obj.insert("path".to_owned(), Value::String(detail.row.path.clone()));
        }
        ranked.push(entry);
    }
    json!({
        "recommendedTrackId": recommended_track_id,
        "total": ranked.len(),
        "ranked": ranked,
    })
}

pub fn tool_names() -> &'static [&'static str] {
    &tool_name::ALL
}

#[cfg(test)]
mod schema_tests {
    use super::{cover_edit_schema, field_action_schema, library_query_schema, update_tags_schema};
    use serde_json::{Value, json};

    #[test]
    fn ids_accept_safe_whole_floats_and_structs_require_objects() {
        assert_eq!(super::positive_id(&json!(1.0)), Some(1));
        assert_eq!(
            super::positive_id(&json!(9_007_199_254_740_991.0)),
            Some(super::MAX_SAFE_INTEGER)
        );
        for bad in [
            json!(1.5),
            json!(0.0),
            json!(9_007_199_254_740_992.0),
            json!("1"),
        ] {
            assert_eq!(super::positive_id(&bad), None);
        }
        let query =
            super::to_library_query(&json!({"worklistId": 3.0, "filters": {}}), None).unwrap();
        assert_eq!(query.worklist_id, Some(3));
        assert!(super::to_library_query(&json!({"filters": []}), None).is_err());
        let edits = super::parse_edits(Some(&json!([{"trackId":2.0,"fields":{}}]))).unwrap();
        assert_eq!(edits[0].track_id, 2);
        assert!(super::parse_edits(Some(&json!([[2, {}, null]]))).is_err());
    }

    fn text(value: &Value) -> String {
        value.to_string()
    }

    #[test]
    fn tool_schemas_expose_field_cover_and_query_contracts() {
        let fields = text(field_action_schema());
        assert!(fields.contains("\"keep\""));
        assert!(fields.contains("\"clear\""));
        assert!(fields.contains("\"set\""));
        assert!(fields.contains("additionalProperties"));
        let cover = text(cover_edit_schema());
        for kind in ["keep", "clear", "set_base64", "set_file", "copy_from_track"] {
            assert!(cover.contains(kind), "{kind} missing from {cover}");
        }
        assert!(cover.contains("\"mime\""));
        assert!(cover.contains("sourceTrackId"));
        let update = text(update_tags_schema());
        assert!(update.contains("\"minLength\":1"));
        assert!(update.contains("\"minItems\":1"));
        assert!(update.contains("worklistId"));
        let query = text(library_query_schema());
        for token in [
            "album_artist",
            "needs_attention",
            "worklist_position",
            "missingFields",
            "unreadable",
            "hasCover",
            "maxItems",
            "\"maximum\":500",
        ] {
            assert!(query.contains(token), "{token} missing from {query}");
        }
    }

    #[test]
    fn projected_builders_and_contains_fold_match_reference() {
        use rv_core::{TrackDetail, TrackRow};
        use std::collections::{BTreeMap, HashSet};

        for (hay, needle) in [
            ("Electronic Music", "electro"),
            ("Daft Punk", "DAFT"),
            ("Café Tacvba", "café"),
            ("東京事変", "東京"),
            ("", ""),
            ("abc", ""),
        ] {
            let needle_lower = needle.to_lowercase();
            assert_eq!(
                super::contains_fold(hay, &needle_lower),
                hay.to_lowercase().contains(&needle_lower),
                "hay={hay:?} needle={needle:?}"
            );
        }

        let row = TrackRow {
            id: 9,
            title: Some("Song".into()),
            artist: None,
            album: Some("Record".into()),
            album_artist: None,
            codec: "flac".into(),
            container: "flac".into(),
            duration_ms: 210_000,
            bitrate: Some(900),
            sample_rate: Some(44_100),
            bit_depth: Some(16),
            channels: Some(2),
            genre: Some("Rock".into()),
            has_cover: true,
            cover_hash: Some("hash".into()),
            missing: false,
            scan_error: false,
            year: Some(2024),
            track_no: Some(1),
            track_total: Some(10),
            disc_no: None,
            disc_total: None,
            cue_path: None,
            cue_track_no: None,
            cue_start_ms: None,
            cue_end_ms: None,
            size_bytes: 12_345,
            mtime: 1_700_000_000,
            added_at: "2025-01-01T00:00:00Z".into(),
            writable: true,
            path: "/music/song.flac".into(),
        };
        let subset: HashSet<String> = ["id", "title", "artist", "tags", "trackKey"]
            .into_iter()
            .map(str::to_owned)
            .collect();

        assert_eq!(
            super::track_row_into_projected_value(row.clone(), None),
            super::project_object(serde_json::to_value(&row).unwrap(), None),
        );
        assert_eq!(
            super::track_row_into_projected_value(row.clone(), Some(&subset)),
            super::project_object(serde_json::to_value(&row).unwrap(), Some(&subset)),
        );

        let mut tags = BTreeMap::new();
        tags.insert("ARTIST".to_owned(), vec!["A".to_owned()]);
        let detail = TrackDetail {
            row,
            track_key: "file:/music/song.flac".into(),
            artist_key: None,
            artist_id: Some("a1".into()),
            album_key: Some("alb".into()),
            album_id: None,
            comment: Some("hello".into()),
            tags,
            scan_error_message: None,
            updated_at: "2025-01-01T00:00:00Z".into(),
        };
        assert_eq!(
            super::track_detail_into_projected_value(detail.clone(), None),
            super::project_object(serde_json::to_value(&detail).unwrap(), None),
        );
        assert_eq!(
            super::track_detail_into_projected_value(detail.clone(), Some(&subset)),
            super::project_object(serde_json::to_value(&detail).unwrap(), Some(&subset)),
        );
    }
}
