//! Parameter checks that match the Zod request schemas in `shared/contracts/rpc.ts`.

use rv_core::RpcErrorPayload;
use rv_core::{
    AddPathsParams, AgentStreamStartParams, BatchEditRequest, BatchRule, ConfirmQuitParams,
    ConversationIdParams, ConversationsListParams, CoverEdit, CreateConversationInput,
    CreateMcpServerInput, CreateProviderInput, CreateWorklistParams, DuplicateWorklistParams,
    FrontendLogEntry, IdParams, InstallSkillParams, LibraryPage, LibraryQuery, ListValuesParams,
    LocateTrackParams, McpToolsParams, MessagesListParams, MoveTracksParams, NameParams,
    OpenImageViewerInput, OpenToolWindowInput, PathParams, QuitAckParams, RenameConversationParams,
    RenameWorklistParams, ReorderTracksParams, ReorderWorklistsParams, SelectionCoverKind,
    SelectionSharedField, SelectionSummary, SetApiKeyParams, SetCoverInput, SetMcpSecretParams,
    SetSkillEnabledParams, SettingsPatch, SettingsResetParams, SyncWorkspaceParams, TrackDetail,
    TrackIdParams, TrackIdsParams, TrackRow, TrackWorklistsParams, TranscodeStartParams,
    UndoBatchParams, UpdateMcpServerInput, UpdateProviderInput, UpdateTagsInput, WindowBounds,
    WindowIdParams, WorklistIdOnlyParams, WorklistIdParams, WorklistTracksParams, WorkspaceState,
};
use serde::{Serialize, de::DeserializeOwned};
use serde_json::Value;

use crate::error::{invalid_argument, map_domain_error_to_rpc};

pub(crate) const MAX_SAFE_INTEGER: i64 = 9_007_199_254_740_991;

fn deserialize_normalizing_safe_floats<T: DeserializeOwned>(
    params: &Value,
) -> Result<T, RpcErrorPayload> {
    match T::deserialize(params) {
        Ok(parsed) => Ok(parsed),
        Err(err) => {
            if has_float_numbers(params) {
                let mut normalized = params.clone();
                normalize_integers(&mut normalized);
                serde_json::from_value(normalized).map_err(map_domain_error_to_rpc)
            } else {
                Err(map_domain_error_to_rpc(err))
            }
        }
    }
}

pub(crate) fn parse<T: DeserializeOwned + Serialize>(params: &Value) -> Result<T, RpcErrorPayload> {
    let parsed: T = deserialize_normalizing_safe_floats(params)?;
    if has_any_array(params) {
        let typed = serde_json::to_value(&parsed).map_err(map_domain_error_to_rpc)?;
        reject_struct_arrays(params, &typed, "input")?;
    }
    Ok(parsed)
}

/// Fast parser for structs with no nested positional structs (or already checked
/// for struct arrays), avoiding both pre-scan float traversals on integer JSON
/// and re-serializing multi-thousand-element `Vec`s back to `serde_json::Value`.
fn parse_flat_object<T: DeserializeOwned>(params: &Value) -> Result<T, RpcErrorPayload> {
    require_object(params)?;
    deserialize_normalizing_safe_floats(params)
}

fn has_float_numbers(value: &Value) -> bool {
    match value {
        Value::Number(number) => number.is_f64(),
        Value::Array(values) => values.iter().any(has_float_numbers),
        Value::Object(values) => values.values().any(has_float_numbers),
        _ => false,
    }
}

fn has_any_array(value: &Value) -> bool {
    match value {
        Value::Array(_) => true,
        Value::Object(values) => values.values().any(has_any_array),
        _ => false,
    }
}

fn reject_struct_arrays(raw: &Value, typed: &Value, path: &str) -> Result<(), RpcErrorPayload> {
    // Serde also accepts positional struct fields from arrays. Check the typed shape at each level.
    match (raw, typed) {
        (Value::Array(_), Value::Object(_)) => {
            return Err(invalid_argument(format!("{path}: expected an object")));
        }
        (Value::Object(raw), Value::Object(typed)) => {
            for (key, value) in raw {
                if let Some(expected) = typed.get(key) {
                    reject_struct_arrays(value, expected, &format!("{path}.{key}"))?;
                }
            }
        }
        (Value::Array(raw), Value::Array(typed)) => {
            for (index, (raw, typed)) in raw.iter().zip(typed).enumerate() {
                reject_struct_arrays(raw, typed, &format!("{path}[{index}]"))?;
            }
        }
        _ => {}
    }
    Ok(())
}

fn normalize_integers(value: &mut Value) {
    match value {
        Value::Number(number) if number.is_f64() => {
            if let Some(float) = number.as_f64()
                && float.fract() == 0.0
                && float.abs() <= MAX_SAFE_INTEGER as f64
            {
                *number = (float as i64).into();
            }
        }
        Value::Array(values) => values.iter_mut().for_each(normalize_integers),
        Value::Object(values) => values.values_mut().for_each(normalize_integers),
        _ => {}
    }
}

fn nonnullable_fields(params: &Value, fields: &[&str]) -> Result<(), RpcErrorPayload> {
    if let Some(name) = fields
        .iter()
        .find(|name| params.get(**name).is_some_and(Value::is_null))
    {
        Err(invalid_argument(format!("{name}: cannot be null")))
    } else {
        Ok(())
    }
}

pub(crate) fn require_object(params: &Value) -> Result<(), RpcErrorPayload> {
    if params.is_object() {
        Ok(())
    } else {
        Err(invalid_argument("input: expected an object"))
    }
}

fn positive(name: &str, value: i64) -> Result<(), RpcErrorPayload> {
    if (1..=MAX_SAFE_INTEGER).contains(&value) {
        Ok(())
    } else {
        Err(invalid_argument(format!(
            "{name}: must be a positive integer"
        )))
    }
}

fn nonnegative(name: &str, value: i64) -> Result<(), RpcErrorPayload> {
    if (0..=MAX_SAFE_INTEGER).contains(&value) {
        Ok(())
    } else {
        Err(invalid_argument(format!(
            "{name}: must be a non-negative integer"
        )))
    }
}

fn non_empty(name: &str, value: &str) -> Result<(), RpcErrorPayload> {
    if value.is_empty() {
        Err(invalid_argument(format!("{name}: must be non-empty")))
    } else {
        Ok(())
    }
}

fn optional_positive(name: &str, value: Option<i64>) -> Result<(), RpcErrorPayload> {
    if let Some(value) = value {
        positive(name, value)?;
    }
    Ok(())
}

fn ids(
    name: &str,
    values: &[i64],
    min_len: usize,
    max_len: Option<usize>,
) -> Result<(), RpcErrorPayload> {
    if values.len() < min_len {
        return Err(invalid_argument(format!(
            "{name}: must contain at least {min_len} id"
        )));
    }
    if max_len.is_some_and(|max| values.len() > max) {
        return Err(invalid_argument(format!(
            "{name}: must contain at most {} ids",
            max_len.unwrap_or(0)
        )));
    }
    for value in values {
        positive(name, *value)?;
    }
    Ok(())
}

fn cover(value: &CoverEdit) -> Result<(), RpcErrorPayload> {
    match value {
        CoverEdit::SetBase64 { base64 } => non_empty("base64", base64),
        CoverEdit::SetFile { path } => non_empty("path", path),
        CoverEdit::CopyFromTrack { source_track_id } => positive("sourceTrackId", *source_track_id),
        CoverEdit::Keep | CoverEdit::Clear => Ok(()),
    }
}

pub(crate) fn empty(params: &Value) -> Result<(), RpcErrorPayload> {
    require_object(params)
}

pub(crate) fn library_query(params: &Value) -> Result<LibraryQuery, RpcErrorPayload> {
    require_object(params)?;
    nonnullable_fields(
        params,
        &[
            "worklistId",
            "text",
            "searchFields",
            "view",
            "sort",
            "thenBy",
            "filters",
            "offset",
            "limit",
        ],
    )?;
    if params.get("sort").is_some_and(Value::is_array) {
        return Err(invalid_argument("input.sort: expected an object"));
    }
    if let Some(then_by) = params.get("thenBy").and_then(Value::as_array)
        && then_by.iter().any(Value::is_array)
    {
        return Err(invalid_argument("input.thenBy: expected an object"));
    }
    if let Some(filters) = params.get("filters") {
        if filters.is_array() {
            return Err(invalid_argument("input.filters: expected an object"));
        }
        nonnullable_fields(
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
        )?;
    }
    let query: LibraryQuery = parse_flat_object(params)?;
    optional_positive("worklistId", query.worklist_id)?;
    if query.then_by.as_ref().is_some_and(|items| items.len() > 3) {
        return Err(invalid_argument("thenBy: must contain at most 3 sorts"));
    }
    if let Some(limit) = query.limit
        && !(1..=500).contains(&limit)
    {
        return Err(invalid_argument("limit: must be an integer from 1 to 500"));
    }
    if let Some(offset) = query.offset {
        nonnegative("offset", offset)?;
    }
    validate_library_query_values(&query)?;
    Ok(query)
}

pub(crate) fn validate_library_query_values(query: &LibraryQuery) -> Result<(), RpcErrorPayload> {
    let Some(filters) = &query.filters else {
        return Ok(());
    };
    if let Some(value) = filters.min_bitrate {
        finite_nonnegative("minBitrate", value)?;
    }
    if let Some(value) = filters.max_bitrate {
        finite_nonnegative("maxBitrate", value)?;
    }
    if [filters.min_year, filters.max_year]
        .into_iter()
        .flatten()
        .any(|year| year.unsigned_abs() > MAX_SAFE_INTEGER as u64)
    {
        return Err(invalid_argument(
            "minYear and maxYear must be safe integers",
        ));
    }
    Ok(())
}

fn finite_nonnegative(name: &str, value: f64) -> Result<(), RpcErrorPayload> {
    if value.is_finite() && value >= 0.0 {
        Ok(())
    } else {
        Err(invalid_argument(format!(
            "{name}: must be a finite number greater than or equal to 0"
        )))
    }
}

pub(crate) fn worklist_id_params(params: &Value) -> Result<WorklistIdParams, RpcErrorPayload> {
    require_object(params)?;
    nonnullable_fields(params, &["worklistId"])?;
    let parsed: WorklistIdParams = parse_flat_object(params)?;
    optional_positive("worklistId", parsed.worklist_id)?;
    Ok(parsed)
}

pub(crate) fn list_values(params: &Value) -> Result<ListValuesParams, RpcErrorPayload> {
    require_object(params)?;
    nonnullable_fields(params, &["worklistId"])?;
    let parsed: ListValuesParams = parse_flat_object(params)?;
    optional_positive("worklistId", parsed.worklist_id)?;
    Ok(parsed)
}

pub(crate) fn track_ids(params: &Value) -> Result<TrackIdsParams, RpcErrorPayload> {
    let parsed: TrackIdsParams = parse_flat_object(params)?;
    ids("ids", &parsed.ids, 0, Some(500))?;
    Ok(parsed)
}

pub(crate) fn track_id(params: &Value) -> Result<TrackIdParams, RpcErrorPayload> {
    let parsed: TrackIdParams = parse_flat_object(params)?;
    positive("id", parsed.id)?;
    Ok(parsed)
}

pub(crate) fn track_worklists(params: &Value) -> Result<TrackWorklistsParams, RpcErrorPayload> {
    let parsed: TrackWorklistsParams = parse_flat_object(params)?;
    positive("trackId", parsed.track_id)?;
    Ok(parsed)
}

pub(crate) fn path_params(params: &Value) -> Result<PathParams, RpcErrorPayload> {
    let parsed: PathParams = parse_flat_object(params)?;
    non_empty("path", &parsed.path)?;
    Ok(parsed)
}

pub(crate) fn create_worklist(params: &Value) -> Result<CreateWorklistParams, RpcErrorPayload> {
    require_object(params)?;
    nonnullable_fields(params, &["insertAt"])?;
    let parsed: CreateWorklistParams = parse_flat_object(params)?;
    non_empty("name", &parsed.name)?;
    if let Some(insert_at) = parsed.insert_at {
        nonnegative("insertAt", insert_at)?;
    }
    Ok(parsed)
}

pub(crate) fn rename_worklist(params: &Value) -> Result<RenameWorklistParams, RpcErrorPayload> {
    let parsed: RenameWorklistParams = parse_flat_object(params)?;
    positive("worklistId", parsed.worklist_id)?;
    non_empty("name", &parsed.name)?;
    Ok(parsed)
}

pub(crate) fn reorder_worklists(params: &Value) -> Result<ReorderWorklistsParams, RpcErrorPayload> {
    let parsed: ReorderWorklistsParams = parse_flat_object(params)?;
    ids("orderedIds", &parsed.ordered_ids, 1, None)?;
    Ok(parsed)
}

pub(crate) fn duplicate_worklist(
    params: &Value,
) -> Result<DuplicateWorklistParams, RpcErrorPayload> {
    let parsed: DuplicateWorklistParams = parse_flat_object(params)?;
    positive("worklistId", parsed.worklist_id)?;
    non_empty("name", &parsed.name)?;
    Ok(parsed)
}

pub(crate) fn worklist_only(params: &Value) -> Result<WorklistIdOnlyParams, RpcErrorPayload> {
    let parsed: WorklistIdOnlyParams = parse_flat_object(params)?;
    positive("worklistId", parsed.worklist_id)?;
    Ok(parsed)
}

pub(crate) fn add_paths(params: &Value) -> Result<AddPathsParams, RpcErrorPayload> {
    require_object(params)?;
    nonnullable_fields(params, &["full"])?;
    let parsed: AddPathsParams = parse_flat_object(params)?;
    positive("worklistId", parsed.worklist_id)?;
    if parsed.paths.is_empty() {
        return Err(invalid_argument("paths: must contain at least 1 path"));
    }
    for path in &parsed.paths {
        non_empty("paths", path)?;
    }
    Ok(parsed)
}

pub(crate) fn worklist_tracks(
    params: &Value,
    min_len: usize,
) -> Result<WorklistTracksParams, RpcErrorPayload> {
    let parsed: WorklistTracksParams = parse_flat_object(params)?;
    positive("worklistId", parsed.worklist_id)?;
    ids("trackIds", &parsed.track_ids, min_len, None)?;
    Ok(parsed)
}

pub(crate) fn move_tracks(params: &Value) -> Result<MoveTracksParams, RpcErrorPayload> {
    let parsed: MoveTracksParams = parse_flat_object(params)?;
    positive("fromWorklistId", parsed.from_worklist_id)?;
    positive("toWorklistId", parsed.to_worklist_id)?;
    ids("trackIds", &parsed.track_ids, 0, None)?;
    Ok(parsed)
}

pub(crate) fn reorder_tracks(params: &Value) -> Result<ReorderTracksParams, RpcErrorPayload> {
    let parsed: ReorderTracksParams = parse_flat_object(params)?;
    positive("worklistId", parsed.worklist_id)?;
    ids("orderedTrackIds", &parsed.ordered_track_ids, 0, None)?;
    Ok(parsed)
}

pub(crate) fn update_tags(params: &Value) -> Result<UpdateTagsInput, RpcErrorPayload> {
    require_object(params)?;
    nonnullable_fields(params, &["source"])?;
    if let Some(edits) = params.get("edits").and_then(Value::as_array) {
        for edit in edits {
            nonnullable_fields(edit, &["cover"])?;
        }
    }
    let parsed: UpdateTagsInput = parse(params)?;
    non_empty("summary", &parsed.summary)?;
    if parsed.edits.is_empty() {
        return Err(invalid_argument("edits: must contain at least 1 edit"));
    }
    for edit in &parsed.edits {
        positive("trackId", edit.track_id)?;
        if let Some(value) = &edit.cover {
            cover(value)?;
        }
    }
    Ok(parsed)
}

pub(crate) fn set_cover(params: &Value) -> Result<SetCoverInput, RpcErrorPayload> {
    require_object(params)?;
    nonnullable_fields(params, &["source"])?;
    let parsed: SetCoverInput = parse(params)?;
    non_empty("summary", &parsed.summary)?;
    ids("trackIds", &parsed.track_ids, 1, None)?;
    cover(&parsed.cover)?;
    Ok(parsed)
}

pub(crate) fn batch_id(params: &Value) -> Result<UndoBatchParams, RpcErrorPayload> {
    let parsed: UndoBatchParams = parse_flat_object(params)?;
    positive("batchId", parsed.batch_id)?;
    Ok(parsed)
}

pub(crate) fn batch_request(params: &Value) -> Result<BatchEditRequest, RpcErrorPayload> {
    require_object(params)?;
    nonnullable_fields(params, &["cover", "summary"])?;
    let parsed: BatchEditRequest = parse(params)?;
    positive("worklistId", parsed.worklist_id)?;
    ids("trackIds", &parsed.track_ids, 0, None)?;
    if let Some(value) = &parsed.cover {
        cover(value)?;
    }
    validate_batch_rules(&parsed.rules)?;
    Ok(parsed)
}

/// Batch rules for `edit.batchPreview` / `edit.batchApply`: `rv-media`'s validator owns the
/// rule bounds; this words its error as the RPC layer always has and adds the wire bound that
/// an auto-number start is a JavaScript-safe integer, like every other RPC integer.
pub(crate) fn validate_batch_rules(rules: &[BatchRule]) -> Result<(), RpcErrorPayload> {
    use rv_media::{AutoNumberError, BatchRuleError};
    const START: &str = "start: must be an integer greater than or equal to 1";
    for rule in rules {
        if let BatchRule::AutoNumber { start, .. } = rule
            && *start > MAX_SAFE_INTEGER
        {
            return Err(invalid_argument(START));
        }
        rv_media::validate_batch_rules(std::slice::from_ref(rule)).map_err(|error| {
            invalid_argument(match error {
                BatchRuleError::AutoNumber(AutoNumberError::StartBelowOne(_)) => START,
                BatchRuleError::AutoNumber(AutoNumberError::PadWidthOutOfRange) => {
                    "padWidth: must be an integer from 0 to 12"
                }
                BatchRuleError::NoFields => "fields: must contain at least 1 field",
                BatchRuleError::EmptyFieldName => "fields: must be non-empty",
            })
        })?;
    }
    Ok(())
}

pub(crate) fn playable_track(params: &Value) -> Result<i64, RpcErrorPayload> {
    #[derive(serde::Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct Params {
        track_id: i64,
    }
    let parsed: Params = parse_flat_object(params)?;
    positive("trackId", parsed.track_id)?;
    Ok(parsed.track_id)
}

pub(crate) fn transcode(params: &Value) -> Result<TranscodeStartParams, RpcErrorPayload> {
    require_object(params)?;
    nonnullable_fields(params, &["destDir"])?;
    let parsed: TranscodeStartParams = parse_flat_object(params)?;
    positive("worklistId", parsed.worklist_id)?;
    ids("trackIds", &parsed.track_ids, 1, None)?;
    if let Some(dest) = &parsed.dest_dir {
        non_empty("destDir", dest)?;
    }
    Ok(parsed)
}

pub(crate) fn settings_patch(params: &Value) -> Result<SettingsPatch, RpcErrorPayload> {
    require_object(params)?;
    if let Some(playback) = params.get("playback").and_then(Value::as_object)
        && !playback.contains_key("cacheLimitBytes")
    {
        return Err(invalid_argument("playback.cacheLimitBytes: required field"));
    }
    let mut parsed: SettingsPatch = parse(params)?;
    if let Some(limit) = parsed
        .playback
        .flatten()
        .and_then(|value| value.cache_limit_bytes)
    {
        nonnegative("playback.cacheLimitBytes", limit)?;
    }
    if let Some(Some(workspace)) = &mut parsed.workspace {
        check_workspace_wire(&params["workspace"], workspace)?;
    }
    Ok(parsed)
}

pub(crate) fn settings_reset(params: &Value) -> Result<SettingsResetParams, RpcErrorPayload> {
    let parsed: SettingsResetParams = parse_flat_object(params)?;
    if parsed.keys.is_empty() {
        return Err(invalid_argument("keys: must contain at least 1 key"));
    }
    Ok(parsed)
}

pub(crate) fn frontend_log(params: &Value) -> Result<FrontendLogEntry, RpcErrorPayload> {
    require_object(params)?;
    if params.get("detail").is_none() {
        return Err(invalid_argument("detail: required field"));
    }
    let parsed: FrontendLogEntry = parse(params)?;
    let source_len = parsed.source.encode_utf16().count();
    if !(1..=128).contains(&source_len) {
        return Err(invalid_argument(
            "source: must be between 1 and 128 characters",
        ));
    }
    let message_len = parsed.message.encode_utf16().count();
    if !(1..=4096).contains(&message_len) {
        return Err(invalid_argument(
            "message: must be between 1 and 4096 characters",
        ));
    }
    if parsed
        .detail
        .as_ref()
        .is_some_and(|detail| detail.encode_utf16().count() > 16_384)
    {
        return Err(invalid_argument("detail: must be at most 16384 characters"));
    }
    Ok(parsed)
}

pub(crate) fn quit_active(params: &Value) -> Result<bool, RpcErrorPayload> {
    #[derive(serde::Deserialize)]
    struct Params {
        active: bool,
    }
    Ok(parse_flat_object::<Params>(params)?.active)
}

pub(crate) fn quit_ack(params: &Value) -> Result<QuitAckParams, RpcErrorPayload> {
    let parsed: QuitAckParams = parse_flat_object(params)?;
    non_empty("requestId", &parsed.request_id)?;
    Ok(parsed)
}

pub(crate) fn confirm_quit(params: &Value) -> Result<ConfirmQuitParams, RpcErrorPayload> {
    let parsed: ConfirmQuitParams = parse_flat_object(params)?;
    non_empty("requestId", &parsed.request_id)?;
    Ok(parsed)
}

pub(crate) fn open_tool_window(params: &Value) -> Result<OpenToolWindowInput, RpcErrorPayload> {
    require_object(params)?;
    nonnullable_fields(params, &["bounds"])?;
    let parsed: OpenToolWindowInput = parse(params)?;
    non_empty("windowId", &parsed.window_id)?;
    non_empty("tabId", &parsed.tab_id)?;
    non_empty("title", &parsed.title)?;
    if let Some(value) = &parsed.bounds {
        window_bounds("bounds", value)?;
    }
    Ok(parsed)
}

pub(crate) fn window_id(params: &Value) -> Result<WindowIdParams, RpcErrorPayload> {
    let parsed: WindowIdParams = parse_flat_object(params)?;
    non_empty("windowId", &parsed.window_id)?;
    Ok(parsed)
}

pub(crate) fn sync_workspace(params: &Value) -> Result<SyncWorkspaceParams, RpcErrorPayload> {
    require_object(params)?;
    let mut parsed: SyncWorkspaceParams = parse(params)?;
    check_workspace_wire(&params["workspace"], &mut parsed.workspace)?;
    Ok(parsed)
}

pub(crate) fn parse_workspace(raw: &Value) -> Result<WorkspaceState, RpcErrorPayload> {
    let mut workspace = parse(raw)?;
    check_workspace_wire(raw, &mut workspace)?;
    Ok(workspace)
}

fn check_workspace_wire(
    raw: &Value,
    workspace: &mut WorkspaceState,
) -> Result<(), RpcErrorPayload> {
    validate_workspace_schema(workspace)?;
    // Integer normalization on the wire applies only to the shell fields.
    for (id, record) in &mut workspace.tabs {
        if let Some(state) = raw["tabs"][id].get("state")
            && record.state != *state
        {
            record.state.clone_from(state);
        }
    }
    Ok(())
}

pub(crate) fn validate_workspace_schema(workspace: &WorkspaceState) -> Result<(), RpcErrorPayload> {
    if let Some(bounds) = &workspace.main_window_bounds {
        window_bounds("mainWindowBounds", bounds)?;
    }
    optional_positive("activeWorklistId", workspace.active_worklist_id)?;
    workspace
        .validate()
        .map_err(|error| invalid_argument(error.to_string()))
}

fn window_bounds(name: &str, bounds: &WindowBounds) -> Result<(), RpcErrorPayload> {
    for (field, value) in [
        ("x", bounds.x),
        ("y", bounds.y),
        ("width", bounds.width),
        ("height", bounds.height),
    ] {
        if !(-MAX_SAFE_INTEGER..=MAX_SAFE_INTEGER).contains(&value) {
            return Err(invalid_argument(format!(
                "{name}.{field}: must be a safe integer"
            )));
        }
    }
    if bounds.width < 320 || bounds.height < 260 {
        return Err(invalid_argument(format!(
            "{name}: width must be at least 320 and height at least 260"
        )));
    }
    Ok(())
}

enum PathStep<'a> {
    Root(&'a str),
    Field {
        prev: &'a PathStep<'a>,
        key: &'a str,
    },
    Index {
        prev: &'a PathStep<'a>,
        index: usize,
    },
}

impl PathStep<'_> {
    fn write_to(&self, out: &mut String) {
        use std::fmt::Write as _;
        match self {
            Self::Root(root) => out.push_str(root),
            Self::Field { prev, key } => {
                prev.write_to(out);
                out.push('.');
                out.push_str(key);
            }
            Self::Index { prev, index } => {
                prev.write_to(out);
                let _ = write!(out, "[{index}]");
            }
        }
    }

    fn render(&self) -> String {
        let mut out = String::new();
        self.write_to(&mut out);
        out
    }
}

pub(crate) fn response_bounds(method: &str, value: &Value) -> Result<(), RpcErrorPayload> {
    let root = PathStep::Root(method);
    check_response_value(method, "", "", &root, value)
}

fn check_response_value(
    method: &str,
    parent: &str,
    field: &str,
    path: &PathStep<'_>,
    value: &Value,
) -> Result<(), RpcErrorPayload> {
    let error = |expectation: &str| {
        let detail = format!("{}: {expectation}", path.render());
        map_domain_error_to_rpc(crate::error::AppError::Rpc(RpcErrorPayload::new(
            rv_core::RpcErrorCode::InvalidArgument,
            "Invalid RPC response",
            Some(detail),
        )))
    };
    if (parent == "playback" && field == "volume")
        || (method == "providers.testConnection" && field == "latencyMs")
    {
        let max = if field == "volume" { 1.0 } else { f64::MAX };
        return if value
            .as_f64()
            .is_some_and(|number| (0.0..=max).contains(&number))
        {
            Ok(())
        } else {
            Err(error("number is out of range"))
        };
    }
    match value {
        Value::Array(items) => {
            for (index, item) in items.iter().enumerate() {
                let child = PathStep::Index { prev: path, index };
                check_response_value(method, parent, field, &child, item)?;
            }
        }
        Value::Object(fields) => {
            for (key, value) in fields {
                if (parent, field, key.as_str()) == ("", "workspace", "tabs")
                    && matches!(method, "settings.get" | "settings.set" | "settings.reset")
                {
                    continue;
                }
                if matches!(
                    (method, key.as_str()),
                    ("agent.messagesList", "message")
                        | ("mcp.tools", "inputSchema")
                        | (
                            "providers.list"
                                | "providers.create"
                                | "providers.update"
                                | "providers.setDefault",
                            "options"
                        )
                ) {
                    continue;
                }
                let child = PathStep::Field {
                    prev: path,
                    key: key.as_str(),
                };
                check_response_value(method, field, key, &child, value)?;
            }
        }
        Value::Number(number) => {
            let safe = MAX_SAFE_INTEGER;
            let (min, max) = match (parent, field) {
                ("columnWidths", _) => (32, 2000),
                ("columnWeights", _) => (1, 1000),
                ("byContainer", _) => (0, safe),
                ("fixedCanvasSize", "width") => (360, safe),
                ("fixedCanvasSize", "height") => (220, safe),
                (
                    _,
                    "id"
                    | "batchId"
                    | "trackId"
                    | "keepTrackId"
                    | "sampleTrackId"
                    | "serverId"
                    | "conversationId"
                    | "providerId"
                    | "worklistId"
                    | "activeWorklistId"
                    | "targetWorklistId"
                    | "retentionDays"
                    | "removeTrackIds"
                    | "updatedTrackIds"
                    | "restoredTrackIds"
                    | "trackIds"
                    | "targetTrackIds"
                    | "worklistIds"
                    | "runningConversationIds",
                ) => (1, safe),
                (_, "width") => (320, safe),
                (_, "height") => (260, safe),
                (_, "size") => (140, 900),
                (
                    "missing",
                    "title" | "artist" | "album" | "albumArtist" | "genre" | "year" | "trackNo"
                    | "cover",
                ) if method == "library.overview" => (0, safe),
                (_, "cueStartMs" | "cueEndMs")
                    if matches!(method, "playback.playableInfo" | "media.resolveAudio") =>
                {
                    (0, safe)
                }
                (
                    _,
                    "durationMs" | "sizeBytes" | "total" | "all" | "needsAttention"
                    | "recentlyAdded" | "missing" | "count" | "totalTracks" | "totalDurationMs"
                    | "totalSize" | "trackCount" | "albumCount" | "position" | "totalFiles"
                    | "added" | "updated" | "skipped" | "failed" | "markedMissing" | "moved"
                    | "unchanged" | "completed" | "bytes" | "files" | "limitBytes"
                    | "cacheLimitBytes" | "fileCount" | "totalBytes" | "logFileCount"
                    | "modelCount" | "messageCount" | "messagesBefore" | "messagesAfter"
                    | "tokensBefore" | "tokensAfter" | "activeStreams" | "toolCount"
                    | "removedCount",
                ) => (0, safe),
                _ => (-safe, safe),
            };
            if !number
                .as_i64()
                .is_some_and(|number| (min..=max).contains(&number))
            {
                return Err(error(&format!("expected an integer from {min} to {max}")));
            }
        }
        Value::String(text)
            if text.is_empty()
                && matches!(
                    (method, field),
                    (
                        "media.resolveAudio" | "media.resolveCover",
                        "filePath" | "mime"
                    ) | ("media.resolveCover", "version")
                ) =>
        {
            return Err(error("must be a non-empty string"));
        }
        _ => {}
    }
    Ok(())
}

#[cold]
fn invalid_response_range(path: String, min: i64, max: i64) -> RpcErrorPayload {
    map_domain_error_to_rpc(crate::error::AppError::Rpc(RpcErrorPayload::new(
        rv_core::RpcErrorCode::InvalidArgument,
        "Invalid RPC response",
        Some(format!("{path}: expected an integer from {min} to {max}")),
    )))
}

#[inline]
fn check_resp_range(
    value: i64,
    min: i64,
    max: i64,
    build_path: impl FnOnce() -> String,
) -> Result<Value, RpcErrorPayload> {
    if (min..=max).contains(&value) {
        Ok(Value::from(value))
    } else {
        Err(invalid_response_range(build_path(), min, max))
    }
}

#[inline]
fn opt_str_val(value: Option<String>) -> Value {
    match value {
        Some(text) => Value::String(text),
        None => Value::Null,
    }
}

#[inline]
fn opt_safe_val(
    value: Option<i64>,
    prefix: &str,
    index: usize,
    field: &str,
) -> Result<Value, RpcErrorPayload> {
    match value {
        Some(number) => {
            let safe = MAX_SAFE_INTEGER;
            check_resp_range(number, -safe, safe, || format!("{prefix}[{index}].{field}"))
        }
        None => Ok(Value::Null),
    }
}

fn push_track_row_checked(
    row: TrackRow,
    prefix: &str,
    index: usize,
    map: &mut serde_json::Map<String, Value>,
) -> Result<(), RpcErrorPayload> {
    let safe = MAX_SAFE_INTEGER;
    let id = check_resp_range(row.id, 1, safe, || format!("{prefix}[{index}].id"))?;
    let duration_ms = check_resp_range(row.duration_ms, 0, safe, || {
        format!("{prefix}[{index}].durationMs")
    })?;
    let size_bytes = check_resp_range(row.size_bytes, 0, safe, || {
        format!("{prefix}[{index}].sizeBytes")
    })?;
    let mtime = check_resp_range(row.mtime, -safe, safe, || {
        format!("{prefix}[{index}].mtime")
    })?;

    map.insert("addedAt".to_owned(), Value::String(row.added_at));
    map.insert("album".to_owned(), opt_str_val(row.album));
    map.insert("albumArtist".to_owned(), opt_str_val(row.album_artist));
    map.insert("artist".to_owned(), opt_str_val(row.artist));
    map.insert(
        "bitDepth".to_owned(),
        opt_safe_val(row.bit_depth, prefix, index, "bitDepth")?,
    );
    map.insert(
        "bitrate".to_owned(),
        opt_safe_val(row.bitrate, prefix, index, "bitrate")?,
    );
    map.insert(
        "channels".to_owned(),
        opt_safe_val(row.channels, prefix, index, "channels")?,
    );
    map.insert("codec".to_owned(), Value::String(row.codec));
    map.insert("container".to_owned(), Value::String(row.container));
    map.insert("coverHash".to_owned(), opt_str_val(row.cover_hash));
    map.insert(
        "cueEndMs".to_owned(),
        opt_safe_val(row.cue_end_ms, prefix, index, "cueEndMs")?,
    );
    map.insert("cuePath".to_owned(), opt_str_val(row.cue_path));
    map.insert(
        "cueStartMs".to_owned(),
        opt_safe_val(row.cue_start_ms, prefix, index, "cueStartMs")?,
    );
    map.insert(
        "cueTrackNo".to_owned(),
        opt_safe_val(row.cue_track_no, prefix, index, "cueTrackNo")?,
    );
    map.insert(
        "discNo".to_owned(),
        opt_safe_val(row.disc_no, prefix, index, "discNo")?,
    );
    map.insert(
        "discTotal".to_owned(),
        opt_safe_val(row.disc_total, prefix, index, "discTotal")?,
    );
    map.insert("durationMs".to_owned(), duration_ms);
    map.insert("genre".to_owned(), opt_str_val(row.genre));
    map.insert("hasCover".to_owned(), Value::Bool(row.has_cover));
    map.insert("id".to_owned(), id);
    map.insert("missing".to_owned(), Value::Bool(row.missing));
    map.insert("mtime".to_owned(), mtime);
    map.insert("path".to_owned(), Value::String(row.path));
    map.insert(
        "sampleRate".to_owned(),
        opt_safe_val(row.sample_rate, prefix, index, "sampleRate")?,
    );
    map.insert("scanError".to_owned(), Value::Bool(row.scan_error));
    map.insert("sizeBytes".to_owned(), size_bytes);
    map.insert("title".to_owned(), opt_str_val(row.title));
    map.insert(
        "trackNo".to_owned(),
        opt_safe_val(row.track_no, prefix, index, "trackNo")?,
    );
    map.insert(
        "trackTotal".to_owned(),
        opt_safe_val(row.track_total, prefix, index, "trackTotal")?,
    );
    map.insert("writable".to_owned(), Value::Bool(row.writable));
    map.insert(
        "year".to_owned(),
        opt_safe_val(row.year, prefix, index, "year")?,
    );
    Ok(())
}

/// Validates integer bounds and encodes `LibraryPage` by moving owned strings without
/// cloning values through `serde_json::to_value` or re-traversing `Value` in `response_bounds`.
pub(crate) fn library_page_into_checked_value(page: LibraryPage) -> Result<Value, RpcErrorPayload> {
    let total = check_resp_range(page.total, 0, MAX_SAFE_INTEGER, || {
        "library.query.total".to_owned()
    })?;
    let mut rows = Vec::with_capacity(page.rows.len());
    for (index, row) in page.rows.into_iter().enumerate() {
        let mut map = serde_json::Map::new();
        push_track_row_checked(row, "library.query.rows", index, &mut map)?;
        rows.push(Value::Object(map));
    }
    let mut out = serde_json::Map::new();
    out.insert("rows".to_owned(), Value::Array(rows));
    out.insert("total".to_owned(), total);
    Ok(Value::Object(out))
}

/// Validates integer bounds and encodes `Vec<TrackDetail>` directly without `#[serde(flatten)]`
/// buffering or cloning track strings.
pub(crate) fn track_details_into_checked_value(
    details: Vec<TrackDetail>,
) -> Result<Value, RpcErrorPayload> {
    let mut out = Vec::with_capacity(details.len());
    for (index, detail) in details.into_iter().enumerate() {
        let mut map = serde_json::Map::new();
        push_track_row_checked(detail.row, "library.tracksGet", index, &mut map)?;
        map.insert("albumId".to_owned(), opt_str_val(detail.album_id));
        map.insert("albumKey".to_owned(), opt_str_val(detail.album_key));
        map.insert("artistId".to_owned(), opt_str_val(detail.artist_id));
        map.insert("artistKey".to_owned(), opt_str_val(detail.artist_key));
        map.insert("comment".to_owned(), opt_str_val(detail.comment));
        map.insert(
            "scanErrorMessage".to_owned(),
            opt_str_val(detail.scan_error_message),
        );
        let mut tags_map = serde_json::Map::new();
        for (tag_key, values) in detail.tags {
            tags_map.insert(
                tag_key,
                Value::Array(values.into_iter().map(Value::String).collect()),
            );
        }
        map.insert("tags".to_owned(), Value::Object(tags_map));
        map.insert("trackKey".to_owned(), Value::String(detail.track_key));
        map.insert("updatedAt".to_owned(), Value::String(detail.updated_at));
        out.push(Value::Object(map));
    }
    Ok(Value::Array(out))
}

/// Validates integer bounds and encodes `SelectionSummary` directly by moving owned strings.
pub(crate) fn selection_summary_into_checked_value(
    summary: SelectionSummary,
) -> Result<Value, RpcErrorPayload> {
    let safe = MAX_SAFE_INTEGER;
    let count = check_resp_range(summary.count, 0, safe, || {
        "worklists.selectionSummary.count".to_owned()
    })?;
    let total_duration_ms = check_resp_range(summary.total_duration_ms, 0, safe, || {
        "worklists.selectionSummary.totalDurationMs".to_owned()
    })?;

    let mut by_container = serde_json::Map::new();
    for (container, value) in summary.by_container {
        let checked = check_resp_range(value, 0, safe, || {
            format!("worklists.selectionSummary.byContainer.{container}")
        })?;
        by_container.insert(container, checked);
    }

    let sample_track_id = match summary.cover.sample_track_id {
        Some(id) => check_resp_range(id, 1, safe, || {
            "worklists.selectionSummary.cover.sampleTrackId".to_owned()
        })?,
        None => Value::Null,
    };
    let kind_str = match summary.cover.kind {
        SelectionCoverKind::Same => "same",
        SelectionCoverKind::Mixed => "mixed",
        SelectionCoverKind::None => "none",
    };
    let mut cover = serde_json::Map::new();
    cover.insert("kind".to_owned(), Value::String(kind_str.to_owned()));
    cover.insert(
        "previewUrl".to_owned(),
        opt_str_val(summary.cover.preview_url),
    );
    cover.insert("sampleTrackId".to_owned(), sample_track_id);

    let mut shared_fields = serde_json::Map::new();
    for (name, field) in summary.shared_fields {
        let mut entry = serde_json::Map::new();
        match field {
            SelectionSharedField::Same { value } => {
                entry.insert("type".to_owned(), Value::String("same".to_owned()));
                entry.insert("value".to_owned(), Value::String(value));
            }
            SelectionSharedField::Empty => {
                entry.insert("type".to_owned(), Value::String("empty".to_owned()));
            }
            SelectionSharedField::Mixed => {
                entry.insert("type".to_owned(), Value::String("mixed".to_owned()));
            }
        }
        shared_fields.insert(name, Value::Object(entry));
    }

    let mut out = serde_json::Map::new();
    out.insert("byContainer".to_owned(), Value::Object(by_container));
    out.insert("count".to_owned(), count);
    out.insert("cover".to_owned(), Value::Object(cover));
    out.insert("sharedFields".to_owned(), Value::Object(shared_fields));
    out.insert("totalDurationMs".to_owned(), total_duration_ms);
    Ok(Value::Object(out))
}

pub(crate) fn image_viewer(params: &Value) -> Result<OpenImageViewerInput, RpcErrorPayload> {
    require_object(params)?;
    nonnullable_fields(params, &["subtitle", "locale"])?;
    let parsed: OpenImageViewerInput = parse_flat_object(params)?;
    non_empty("src", &parsed.src)?;
    Ok(parsed)
}

pub(crate) fn locate_track(params: &Value) -> Result<LocateTrackParams, RpcErrorPayload> {
    require_object(params)?;
    nonnullable_fields(params, &["worklistId"])?;
    let parsed: LocateTrackParams = parse_flat_object(params)?;
    positive("trackId", parsed.track_id)?;
    optional_positive("worklistId", parsed.worklist_id)?;
    Ok(parsed)
}

pub(crate) fn id_params(params: &Value) -> Result<IdParams, RpcErrorPayload> {
    let parsed: IdParams = parse_flat_object(params)?;
    positive("id", parsed.id)?;
    Ok(parsed)
}

pub(crate) fn create_provider(params: &Value) -> Result<CreateProviderInput, RpcErrorPayload> {
    require_object(params)?;
    nonnullable_fields(
        params,
        &[
            "baseUrl",
            "visibleModels",
            "options",
            "enabled",
            "isDefault",
            "apiKey",
        ],
    )?;
    let parsed: CreateProviderInput = parse(params)?;
    non_empty("name", &parsed.name)?;
    non_empty("defaultModel", &parsed.default_model)?;
    Ok(parsed)
}

pub(crate) fn update_provider(params: &Value) -> Result<UpdateProviderInput, RpcErrorPayload> {
    require_object(params)?;
    nonnullable_fields(
        params,
        &[
            "name",
            "baseUrl",
            "defaultModel",
            "visibleModels",
            "options",
            "enabled",
        ],
    )?;
    let parsed: UpdateProviderInput = parse(params)?;
    positive("id", parsed.id)?;
    if let Some(name) = &parsed.name {
        non_empty("name", name)?;
    }
    if let Some(model) = &parsed.default_model {
        non_empty("defaultModel", model)?;
    }
    Ok(parsed)
}

pub(crate) fn set_api_key(params: &Value) -> Result<SetApiKeyParams, RpcErrorPayload> {
    let parsed: SetApiKeyParams = parse_flat_object(params)?;
    positive("id", parsed.id)?;
    non_empty("apiKey", &parsed.api_key)?;
    Ok(parsed)
}

pub(crate) fn name_params(params: &Value) -> Result<NameParams, RpcErrorPayload> {
    let parsed: NameParams = parse_flat_object(params)?;
    non_empty("name", &parsed.name)?;
    Ok(parsed)
}

pub(crate) fn install_skill(params: &Value) -> Result<InstallSkillParams, RpcErrorPayload> {
    require_object(params)?;
    nonnullable_fields(params, &["overwrite"])?;
    let parsed: InstallSkillParams = parse_flat_object(params)?;
    non_empty("sourcePath", &parsed.source_path)?;
    Ok(parsed)
}

pub(crate) fn set_skill_enabled(params: &Value) -> Result<SetSkillEnabledParams, RpcErrorPayload> {
    let parsed: SetSkillEnabledParams = parse_flat_object(params)?;
    non_empty("name", &parsed.name)?;
    Ok(parsed)
}

pub(crate) fn conversations(params: &Value) -> Result<ConversationsListParams, RpcErrorPayload> {
    require_object(params)?;
    nonnullable_fields(params, &["worklistId"])?;
    let parsed: ConversationsListParams = parse_flat_object(params)?;
    optional_positive("worklistId", parsed.worklist_id)?;
    Ok(parsed)
}

pub(crate) fn create_conversation(
    params: &Value,
) -> Result<CreateConversationInput, RpcErrorPayload> {
    require_object(params)?;
    nonnullable_fields(params, &["model", "title"])?;
    let parsed: CreateConversationInput = parse_flat_object(params)?;
    positive("providerId", parsed.provider_id)?;
    if let Some(model) = &parsed.model {
        non_empty("model", model)?;
    }
    if let Some(Some(worklist_id)) = parsed.worklist_id {
        positive("worklistId", worklist_id)?;
    }
    Ok(parsed)
}

pub(crate) fn rename_conversation(
    params: &Value,
) -> Result<RenameConversationParams, RpcErrorPayload> {
    let parsed: RenameConversationParams = parse_flat_object(params)?;
    positive("conversationId", parsed.conversation_id)?;
    non_empty("title", &parsed.title)?;
    Ok(parsed)
}

pub(crate) fn conversation_id(params: &Value) -> Result<ConversationIdParams, RpcErrorPayload> {
    let parsed: ConversationIdParams = parse_flat_object(params)?;
    positive("conversationId", parsed.conversation_id)?;
    Ok(parsed)
}

pub(crate) fn messages_list(params: &Value) -> Result<MessagesListParams, RpcErrorPayload> {
    require_object(params)?;
    nonnullable_fields(params, &["limit", "beforeId"])?;
    let parsed: MessagesListParams = parse_flat_object(params)?;
    positive("conversationId", parsed.conversation_id)?;
    if let Some(limit) = parsed.limit
        && !(1..=500).contains(&limit)
    {
        return Err(invalid_argument("limit: must be an integer from 1 to 500"));
    }
    optional_positive("beforeId", parsed.before_id)?;
    Ok(parsed)
}

pub(crate) fn create_mcp(params: &Value) -> Result<CreateMcpServerInput, RpcErrorPayload> {
    require_object(params)?;
    nonnullable_fields(
        params,
        &[
            "enabled",
            "toolPolicy",
            "authKind",
            "clientId",
            "allowInsecureHttp",
            "secret",
        ],
    )?;
    if let Some(secret) = params.get("secret") {
        nonnullable_fields(secret, &["token", "headers", "clientSecret"])?;
    }
    let parsed: CreateMcpServerInput = parse(params)?;
    non_empty("name", &parsed.name)?;
    non_empty("url", &parsed.url)?;
    Ok(parsed)
}

pub(crate) fn update_mcp(params: &Value) -> Result<UpdateMcpServerInput, RpcErrorPayload> {
    require_object(params)?;
    nonnullable_fields(
        params,
        &[
            "name",
            "url",
            "enabled",
            "toolPolicy",
            "authKind",
            "allowInsecureHttp",
        ],
    )?;
    let parsed: UpdateMcpServerInput = parse(params)?;
    positive("id", parsed.id)?;
    if let Some(name) = &parsed.name {
        non_empty("name", name)?;
    }
    if let Some(url) = &parsed.url {
        non_empty("url", url)?;
    }
    Ok(parsed)
}

pub(crate) fn set_mcp_secret(params: &Value) -> Result<SetMcpSecretParams, RpcErrorPayload> {
    require_object(params)?;
    nonnullable_fields(params, &["token", "headers", "clientSecret"])?;
    let parsed: SetMcpSecretParams = parse_flat_object(params)?;
    positive("id", parsed.id)?;
    Ok(parsed)
}

pub(crate) fn mcp_tools(params: &Value) -> Result<McpToolsParams, RpcErrorPayload> {
    require_object(params)?;
    nonnullable_fields(params, &["id"])?;
    let parsed: McpToolsParams = parse_flat_object(params)?;
    optional_positive("id", parsed.id)?;
    Ok(parsed)
}

pub(crate) fn stream_params(params: &AgentStreamStartParams) -> Result<(), RpcErrorPayload> {
    positive("conversationId", params.conversation_id)?;
    optional_positive("providerId", params.provider_id)?;
    if let Some(model) = &params.model {
        non_empty("model", model)?;
    }
    optional_positive("worklistId", params.worklist_id)?;
    if let Some(ids) = &params.selected_track_ids {
        self::ids("selectedTrackIds", ids, 0, None)?;
    }
    if let Some(names) = &params.skill_names {
        for name in names {
            non_empty("skillNames", name)?;
        }
    }
    optional_positive("maxTokens", params.max_tokens)?;
    Ok(())
}

#[cfg(test)]
mod workspace_tests {
    use super::{open_tool_window, sync_workspace};
    use rv_core::{
        CanvasItem, CanvasResizeMode, CanvasSizePx, GridRect, LayoutPresetId, TabRecord,
        WindowBounds, WorkspaceState,
    };
    use serde_json::json;

    #[test]
    fn default_workspace_is_valid_and_bad_invariants_fail() {
        assert!(
            sync_workspace(&json!({
                "workspace": WorkspaceState::default(),
                "senderWindowId": "main",
            }))
            .is_ok()
        );
        let narrow = WorkspaceState {
            main_window_bounds: Some(WindowBounds {
                x: 0,
                y: 0,
                width: 100,
                height: 100,
            }),
            ..WorkspaceState::default()
        };
        assert!(sync_workspace(&json!({"workspace": narrow, "senderWindowId": "main"})).is_err());

        let mut tabs = std::collections::BTreeMap::new();
        tabs.insert(
            "t".into(),
            TabRecord {
                id: "t".into(),
                plugin: "properties".into(),
                run_id: "tracks:1".into(),
                title: Some("T".into()),
                state: json!({"trackIds": [1]}),
            },
        );
        let duplicate = WorkspaceState {
            resize_mode: CanvasResizeMode::FollowNoOverflow,
            fixed_canvas_size: None,
            items: vec![
                CanvasItem::Block {
                    id: "b1".into(),
                    tab_id: "t".into(),
                    rect: GridRect {
                        col: 0,
                        row: 0,
                        col_span: 12,
                        row_span: 12,
                    },
                },
                CanvasItem::Block {
                    id: "b2".into(),
                    tab_id: "t".into(),
                    rect: GridRect {
                        col: 12,
                        row: 0,
                        col_span: 12,
                        row_span: 12,
                    },
                },
            ],
            tabs,
            active_worklist_id: None,
            main_window_bounds: None,
            grid_version: rv_core::CURRENT_GRID_VERSION,
        };
        assert!(
            sync_workspace(&json!({"workspace": duplicate, "senderWindowId": "main"})).is_err()
        );

        let mut unplaced_tabs = std::collections::BTreeMap::new();
        unplaced_tabs.insert(
            "t1".into(),
            TabRecord {
                id: "t1".into(),
                plugin: "chat".into(),
                run_id: "default".into(),
                title: None,
                state: json!({}),
            },
        );
        let unplaced = WorkspaceState {
            resize_mode: CanvasResizeMode::FollowNoOverflow,
            fixed_canvas_size: None,
            items: Vec::new(),
            tabs: unplaced_tabs,
            active_worklist_id: None,
            main_window_bounds: None,
            grid_version: rv_core::CURRENT_GRID_VERSION,
        };
        assert!(sync_workspace(&json!({"workspace": unplaced, "senderWindowId": "main"})).is_err());

        let fixed = WorkspaceState {
            resize_mode: CanvasResizeMode::FixedScroll,
            fixed_canvas_size: Some(CanvasSizePx {
                width: 1440,
                height: 900,
            }),
            ..WorkspaceState::default()
        };
        assert!(sync_workspace(&json!({"workspace": fixed, "senderWindowId": "main"})).is_ok());

        let mut dup_run_id = json!(WorkspaceState::from_preset(LayoutPresetId::Blank));
        dup_run_id["items"] = json!([
            {
                "type": "group",
                "id": "g",
                "tabIds": ["t1", "t2"],
                "activeTabId": "t1",
                "rect": {"col": 0, "row": 0, "colSpan": 8, "rowSpan": 8}
            }
        ]);
        dup_run_id["tabs"]["t1"] = json!({
            "id": "t1",
            "plugin": "lyrics.live",
            "runId": "live",
            "state": null
        });
        dup_run_id["tabs"]["t2"] = json!({
            "id": "t2",
            "plugin": "lyrics.live",
            "runId": "live",
            "state": null
        });
        assert!(
            sync_workspace(&json!({"workspace": dup_run_id, "senderWindowId": "main"})).is_err()
        );
    }

    #[test]
    fn workspace_requires_nullable_fields_and_checks_safe_numeric_bounds() {
        let default = json!(WorkspaceState::default());
        let validate =
            |workspace| sync_workspace(&json!({"workspace":workspace,"senderWindowId":""}));
        assert!(validate(default.clone()).is_ok());

        let mut missing_items = default.clone();
        missing_items.as_object_mut().unwrap().remove("items");
        assert!(validate(missing_items).is_err());

        let mut bounds = default.clone();
        bounds["mainWindowBounds"] =
            json!({"x":0,"y":0,"width":9_007_199_254_740_992_i64,"height":260});
        assert!(
            validate(bounds)
                .unwrap_err()
                .message
                .contains("mainWindowBounds.width")
        );
        let mut unsafe_id = default.clone();
        unsafe_id["activeWorklistId"] = json!(9_007_199_254_740_992_i64);
        assert!(
            validate(unsafe_id)
                .unwrap_err()
                .message
                .contains("activeWorklistId")
        );

        let mut opaque = default;
        let state = json!({"trackIds":[-1, 9_007_199_254_740_992_i64], "size": 1.0});
        opaque["items"] = json!([{
            "type": "block",
            "id": "b-test",
            "tabId": "test",
            "rect": {"col": 0, "row": 0, "colSpan": 8, "rowSpan": 8}
        }]);
        opaque["tabs"] = json!({
            "test": {"id":"test","plugin":"example","runId":"default","state":state}
        });
        let parsed = validate(opaque).unwrap();
        assert_eq!(parsed.workspace.tabs["test"].state, state);

        assert!(
            open_tool_window(&json!({
                "windowId": "win-1",
                "tabId": "t-1",
                "title": "Inspector"
            }))
            .is_ok()
        );
        assert!(
            open_tool_window(&json!({
                "windowId": "win-1",
                "tabId": "t-1",
                "title": "Inspector",
                "bounds": null
            }))
            .is_err()
        );
        assert!(
            open_tool_window(&json!({
                "windowId": "win-1",
                "tabId": "",
                "title": "Inspector"
            }))
            .is_err()
        );
    }

    #[test]
    fn direct_checked_value_encoders_match_serde_and_response_bounds() {
        use super::{
            LibraryPage, SelectionCoverKind, SelectionSharedField, SelectionSummary, TrackDetail,
            TrackRow, library_page_into_checked_value, response_bounds,
            selection_summary_into_checked_value, track_details_into_checked_value,
        };
        let row_full = TrackRow {
            id: 42,
            title: Some("Title".into()),
            artist: Some("Artist".into()),
            album: Some("Album".into()),
            album_artist: Some("Album Artist".into()),
            codec: "flac".into(),
            container: "flac".into(),
            duration_ms: 123_456,
            bitrate: Some(950),
            sample_rate: Some(44_100),
            bit_depth: Some(16),
            channels: Some(2),
            genre: Some("Electronic".into()),
            has_cover: true,
            cover_hash: Some("hash123".into()),
            missing: false,
            scan_error: false,
            year: Some(2024),
            track_no: Some(3),
            track_total: Some(12),
            disc_no: Some(1),
            disc_total: Some(2),
            cue_path: Some("/music/album.cue".into()),
            cue_track_no: Some(3),
            cue_start_ms: Some(0),
            cue_end_ms: Some(123_456),
            size_bytes: 25_000_000,
            mtime: 1_700_000_000,
            added_at: "2025-01-01T00:00:00Z".into(),
            writable: true,
            path: "/music/track.flac".into(),
        };
        let row_sparse = TrackRow {
            id: 7,
            title: None,
            artist: None,
            album: None,
            album_artist: None,
            codec: "mp3".into(),
            container: "mp3".into(),
            duration_ms: 0,
            bitrate: None,
            sample_rate: None,
            bit_depth: None,
            channels: None,
            genre: None,
            has_cover: false,
            cover_hash: None,
            missing: true,
            scan_error: true,
            year: None,
            track_no: None,
            track_total: None,
            disc_no: None,
            disc_total: None,
            cue_path: None,
            cue_track_no: None,
            cue_start_ms: None,
            cue_end_ms: None,
            size_bytes: 0,
            mtime: -10,
            added_at: "2025-01-02T00:00:00Z".into(),
            writable: false,
            path: "/music/sparse.mp3".into(),
        };

        let page = LibraryPage {
            rows: vec![row_full.clone(), row_sparse.clone()],
            total: 2,
        };
        let expected_page = serde_json::to_value(&page).unwrap();
        let actual_page = library_page_into_checked_value(page).unwrap();
        assert_eq!(actual_page, expected_page);
        response_bounds("library.query", &actual_page).unwrap();

        let mut bad_row = row_sparse.clone();
        bad_row.duration_ms = -50;
        let page_err = library_page_into_checked_value(LibraryPage {
            rows: vec![bad_row],
            total: 1,
        })
        .unwrap_err();
        assert!(
            page_err
                .detail
                .unwrap()
                .contains("library.query.rows[0].durationMs")
        );

        let mut tags = std::collections::BTreeMap::new();
        tags.insert("TITLE".to_owned(), vec!["Track".to_owned()]);
        let detail = TrackDetail {
            row: row_full,
            track_key: "file:/music/track.flac".into(),
            artist_key: Some("artist".into()),
            artist_id: Some("a1".into()),
            album_key: Some("album".into()),
            album_id: None,
            comment: Some("Note".into()),
            tags,
            scan_error_message: None,
            updated_at: "2025-01-01T00:00:00Z".into(),
        };
        let details = vec![detail];
        let expected_details = serde_json::to_value(&details).unwrap();
        let actual_details = track_details_into_checked_value(details.clone()).unwrap();
        assert_eq!(actual_details, expected_details);
        response_bounds("library.tracksGet", &actual_details).unwrap();

        let mut bad_detail = details[0].clone();
        bad_detail.row.size_bytes = -1;
        let detail_err = track_details_into_checked_value(vec![bad_detail]).unwrap_err();
        assert!(
            detail_err
                .detail
                .unwrap()
                .contains("library.tracksGet[0].sizeBytes")
        );

        let mut by_container = std::collections::BTreeMap::new();
        by_container.insert("flac".to_owned(), 2);
        let mut shared_fields = std::collections::BTreeMap::new();
        shared_fields.insert(
            "genre".to_owned(),
            SelectionSharedField::Same {
                value: "Electronic".to_owned(),
            },
        );
        shared_fields.insert("comment".to_owned(), SelectionSharedField::Empty);
        shared_fields.insert("title".to_owned(), SelectionSharedField::Mixed);
        let summary = SelectionSummary {
            count: 2,
            total_duration_ms: 400_000,
            by_container,
            cover: rv_core::SelectionCoverSummary {
                kind: SelectionCoverKind::Mixed,
                sample_track_id: Some(42),
                preview_url: Some("rv-media://cover/42".to_owned()),
            },
            shared_fields,
        };
        let expected_summary = serde_json::to_value(&summary).unwrap();
        let actual_summary = selection_summary_into_checked_value(summary).unwrap();
        assert_eq!(actual_summary, expected_summary);
        response_bounds("worklists.selectionSummary", &actual_summary).unwrap();
    }
}
