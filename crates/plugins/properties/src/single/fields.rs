use std::collections::BTreeMap;
use std::path::Path;

use rv_core::{FieldAction, TrackDetail};

use super::{CUE_KEYS, STANDARD_KEYS};
use rv_core::js_trim;

pub(super) fn fields_from_detail(track: &TrackDetail) -> BTreeMap<String, String> {
    let row = &track.row;
    let opt = |v: &Option<String>| v.clone().unwrap_or_default();
    let num = |v: Option<i64>| v.map(|n| n.to_string());
    let tag = |k: &str| first_tag(&track.tags, k);
    [
        ("TITLE", opt(&row.title)),
        ("ARTIST", opt(&row.artist)),
        ("ALBUM", opt(&row.album)),
        ("ALBUMARTIST", opt(&row.album_artist)),
        ("GENRE", opt(&row.genre)),
        ("DATE", num(row.year).unwrap_or_default()),
        ("TRACKNUMBER", num(row.track_no).unwrap_or_default()),
        (
            "TRACKTOTAL",
            num(row.track_total)
                .or_else(|| tag("TRACKTOTAL"))
                .unwrap_or_default(),
        ),
        ("DISCNUMBER", num(row.disc_no).unwrap_or_default()),
        (
            "DISCTOTAL",
            num(row.disc_total)
                .or_else(|| tag("DISCTOTAL"))
                .unwrap_or_default(),
        ),
        ("COMMENT", opt(&track.comment)),
        ("COMPOSER", tag("COMPOSER").unwrap_or_default()),
        ("LYRICIST", tag("LYRICIST").unwrap_or_default()),
        ("BPM", tag("BPM").unwrap_or_default()),
    ]
    .into_iter()
    .map(|(k, v)| (k.to_owned(), v))
    .collect()
}

fn first_tag(tags: &BTreeMap<String, Vec<String>>, key: &str) -> Option<String> {
    tags.get(key)
        .and_then(|values| values.first())
        .cloned()
        .filter(|value| !value.is_empty())
}

#[cfg_attr(
    not(feature = "test-support"),
    expect(unreachable_pub, reason = "Used by plugin integration tests")
)]
pub fn write_exported_cover(source: &Path, destination: &Path) -> std::io::Result<()> {
    use std::io::Write as _;
    let bytes = std::fs::read(source)?;
    let parent = destination
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let staging = parent.join(format!(".rv-cover-{}", uuid::Uuid::new_v4()));
    let mut output = std::fs::File::create_new(&staging)?;
    let result = (|| {
        output.write_all(&bytes)?;
        output.sync_all()?;
        drop(output);
        std::fs::rename(&staging, destination)
    })();
    if result.is_err() {
        let _ = std::fs::remove_file(&staging);
    }
    result
}

/// Changed tag map for one track. CUE sheets only emit the six writable keys.
#[cfg_attr(
    not(feature = "test-support"),
    expect(unreachable_pub, reason = "Used by plugin integration tests")
)]
pub fn compute_fields_delta(
    baseline_fields: &BTreeMap<String, String>,
    fields: &BTreeMap<String, String>,
    baseline_tags: &BTreeMap<String, Vec<String>>,
    raw_tags: &BTreeMap<String, Vec<String>>,
    is_cue: bool,
) -> BTreeMap<String, FieldAction> {
    let mut delta = BTreeMap::new();
    for &key in STANDARD_KEYS {
        if is_cue && !CUE_KEYS.contains(&key) {
            continue;
        }
        let current = fields.get(key).map_or("", |value| js_trim(value));
        let original = baseline_fields.get(key).map_or("", |value| js_trim(value));
        if current != original {
            delta.insert(
                key.to_owned(),
                if current.is_empty() {
                    FieldAction::Clear
                } else {
                    FieldAction::Set {
                        values: vec![current.to_owned()],
                    }
                },
            );
        }
    }
    if is_cue {
        return delta;
    }
    for (key, values) in raw_tags {
        if values.join("\0")
            != baseline_tags
                .get(key)
                .map_or(String::new(), |v| v.join("\0"))
        {
            delta.insert(key.clone(), tag_action(tag_values(raw_tags, key)));
        }
    }
    for key in baseline_tags
        .keys()
        .filter(|key| !raw_tags.contains_key(*key))
    {
        delta.insert(key.clone(), FieldAction::Clear);
    }
    delta
}

fn tag_action(values: Vec<String>) -> FieldAction {
    if values.is_empty() {
        FieldAction::Clear
    } else {
        FieldAction::Set { values }
    }
}

fn tag_values(tags: &BTreeMap<String, Vec<String>>, key: &str) -> Vec<String> {
    tags.get(key)
        .into_iter()
        .flatten()
        .map(|value| js_trim(value))
        .filter(|value| !value.is_empty())
        .map(str::to_owned)
        .collect()
}

pub(super) fn raw_texts_from_tags(
    tags: &BTreeMap<String, Vec<String>>,
) -> BTreeMap<String, String> {
    tags.iter()
        .map(|(key, values)| (key.clone(), values.join("; ")))
        .collect()
}

pub(super) fn split_raw_values(text: &str) -> Vec<String> {
    text.split(';').map(js_trim).map(str::to_owned).collect()
}
