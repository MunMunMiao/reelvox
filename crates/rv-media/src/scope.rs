//! Track scope loaders and worklist membership checks that are not capped by the 500-row query limit.

use std::collections::HashSet;

use rv_core::TrackDetail;
use rv_db::{DatabaseError, LibraryDatabase, LibraryRepository};

use crate::support::dedup_ids;

#[derive(Debug)]
pub enum ScopeError {
    Empty,
    MissingTracks,
    NotMember { track_id: i64, worklist_id: i64 },
    Database(DatabaseError),
}

impl From<DatabaseError> for ScopeError {
    fn from(error: DatabaseError) -> Self {
        Self::Database(error)
    }
}

pub fn load_tracks_by_ids(
    handle: &LibraryDatabase,
    track_ids: &[i64],
) -> Result<Vec<TrackDetail>, ScopeError> {
    let (_, details) = load_unique_tracks(handle, track_ids)?;
    Ok(details)
}

pub fn load_tracks_in_worklist(
    handle: &LibraryDatabase,
    worklist_id: i64,
    track_ids: &[i64],
) -> Result<Vec<TrackDetail>, ScopeError> {
    let (unique, details) = load_unique_tracks(handle, track_ids)?;
    if let Some(missing_id) = missing_worklist_member(handle, worklist_id, &unique)? {
        return Err(ScopeError::NotMember {
            track_id: missing_id,
            worklist_id,
        });
    }
    Ok(details)
}

fn load_unique_tracks(
    handle: &LibraryDatabase,
    track_ids: &[i64],
) -> Result<(Vec<i64>, Vec<TrackDetail>), ScopeError> {
    if track_ids.is_empty() {
        return Err(ScopeError::Empty);
    }
    let unique = dedup_ids(track_ids);
    let details = LibraryRepository::new(handle.clone()).get_tracks(&unique)?;
    if details.len() != unique.len() {
        return Err(ScopeError::MissingTracks);
    }
    Ok((unique, details))
}

fn missing_worklist_member(
    handle: &LibraryDatabase,
    worklist_id: i64,
    unique_ids: &[i64],
) -> Result<Option<i64>, DatabaseError> {
    LibraryRepository::new(handle.clone()).first_non_member(worklist_id, unique_ids)
}

pub fn worklist_member_ids(
    handle: &LibraryDatabase,
    worklist_id: i64,
) -> Result<HashSet<i64>, DatabaseError> {
    LibraryRepository::new(handle.clone()).worklist_member_set(worklist_id)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tests::common::{dummy_track, open_db};

    #[test]
    fn load_tracks_in_worklist_checks_membership_across_chunks_and_reports_nonmembers() {
        let db = open_db();
        let repo = LibraryRepository::new(db.clone());
        let rows: Vec<_> = (0..410)
            .map(|idx| dummy_track(&format!("/scope/track_{idx:03}.flac")))
            .collect();
        let report = repo.upsert_tracks(&rows).unwrap();
        let ids: Vec<i64> = (0..410)
            .map(|idx| report.track_ids_by_key[&rows[idx].track_key])
            .collect();
        let wl = repo.create_worklist("Scoped", None).unwrap();
        repo.add_tracks_to_worklist(wl.id, &ids[..405]).unwrap();

        let err = load_tracks_in_worklist(&db, wl.id, &ids).unwrap_err();
        match err {
            ScopeError::NotMember {
                track_id,
                worklist_id,
            } => {
                assert_eq!(track_id, ids[405]);
                assert_eq!(worklist_id, wl.id);
            }
            other => panic!("expected NotMember, got {other:?}"),
        }

        let loaded = load_tracks_in_worklist(&db, wl.id, &ids[..405]).unwrap();
        assert_eq!(loaded.len(), 405);
        assert_eq!(worklist_member_ids(&db, wl.id).unwrap().len(), 405);
    }

    #[test]
    fn load_tracks_by_ids_deduplicates_across_chunks_and_checks_missing() {
        let db = open_db();
        let repo = LibraryRepository::new(db.clone());
        let rows: Vec<_> = (0..410)
            .map(|idx| dummy_track(&format!("/scope_ids/track_{idx:03}.flac")))
            .collect();
        let report = repo.upsert_tracks(&rows).unwrap();
        let ids: Vec<i64> = (0..410)
            .map(|idx| report.track_ids_by_key[&rows[idx].track_key])
            .collect();

        assert!(matches!(
            load_tracks_by_ids(&db, &[]).unwrap_err(),
            ScopeError::Empty
        ));

        let mut with_dups = ids.clone();
        with_dups.extend_from_slice(&ids[..10]);
        let loaded = load_tracks_by_ids(&db, &with_dups).unwrap();
        assert_eq!(loaded.len(), 410);

        let mut with_missing = ids;
        with_missing.push(999_999);
        assert!(matches!(
            load_tracks_by_ids(&db, &with_missing).unwrap_err(),
            ScopeError::MissingTracks
        ));
    }
}
