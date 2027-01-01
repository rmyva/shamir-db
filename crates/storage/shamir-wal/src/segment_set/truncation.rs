use super::*;
/// Number of leading sealed segments safe to remove, checking each against all
/// later segments and the active minimum in one reverse pass.
fn truncatable_prefix(sealed: &[SealedMeta], active_min: Option<u64>, durable: u64) -> usize {
    let mut later_min = active_min;
    let mut prefix = sealed.len();
    for (index, meta) in sealed.iter().enumerate().rev() {
        let eligible = meta.bytes == 0
            || (!meta.pinned
                && meta.max_version > 0
                && meta.max_version <= durable
                && later_min.is_none_or(|minimum| meta.max_version < minimum));
        if !eligible {
            prefix = index;
        }
        later_min = meta.min_version.into_iter().chain(later_min).min();
    }
    prefix
}

impl SegmentSet {
    /// Delete the durable, non-crossing sealed prefix. Candidate metadata is
    /// snapshotted under the list lock; the truncate gate excludes a second
    /// truncator, and the durable watermark excludes future lower commits.
    pub async fn truncate_below(&self, durable_version: u64) -> DbResult<usize> {
        let gate = Arc::clone(&self.truncate_gate).lock_owned().await;
        let inner = Arc::clone(&self.inner);
        let segment_count = Arc::clone(&self.segment_count);
        #[cfg(test)]
        let fail_seq = self.truncate_fail_seq.lock().unwrap().take();
        #[cfg(test)]
        let pause = self.truncate_pause.lock().unwrap().take();
        spawn_blocking(move || -> DbResult<usize> {
            let _gate = gate;
            let candidates = {
                let state = inner.lock().expect("SegmentSet inner mutex poisoned");
                let prefix = truncatable_prefix(
                    &state.sealed,
                    state.active.min_positive_version(),
                    durable_version,
                );
                state.sealed[..prefix].to_vec()
            };
            #[cfg(test)]
            if let Some((entered, resume)) = pause {
                let _ = entered.send(());
                let _ = resume.recv();
            }

            let mut deleted = 0usize;
            let mut resolved = 0usize;
            let mut first_error = None;
            for meta in &candidates {
                #[cfg(test)]
                let result = if fail_seq == Some(meta.seq) {
                    Err(std::io::Error::new(
                        std::io::ErrorKind::PermissionDenied,
                        "injected WAL unlink failure",
                    ))
                } else {
                    remove_file(&meta.path)
                };
                #[cfg(not(test))]
                let result = remove_file(&meta.path);

                match result {
                    Ok(()) => deleted += 1,
                    Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                    Err(error) => {
                        log::error!("SegmentSet truncate remove {:?}: {}", meta.path, error);
                        first_error = Some((meta.path.clone(), error));
                        break;
                    }
                }
                resolved += 1;
                crate::segment_meta::remove_blocking(
                    &meta.path,
                    "harmless leaked sidecar (its .wal is gone too, so open ignores it)",
                );
                #[cfg(debug_assertions)]
                if std::env::var("SHAMIR_TEST_CRASH_AFTER").as_deref() == Ok("wal_mid_delete") {
                    std::process::abort();
                }
            }

            // Rotation may append while filesystem work runs, but cannot alter
            // this prefix. Reconcile it once, including when unlink failed.
            if resolved > 0 {
                let mut state = inner.lock().expect("SegmentSet inner mutex poisoned");
                debug_assert!(state
                    .sealed
                    .iter()
                    .zip(&candidates)
                    .take(resolved)
                    .all(|(current, candidate)| current.seq == candidate.seq));
                drop(state.sealed.drain(..resolved));
                segment_count.fetch_sub(resolved, Ordering::Relaxed);
            }
            if let Some((path, error)) = first_error {
                return Err(wal_io_error(
                    format!(
                        "SegmentSet truncate: {deleted} deleted, 1 failed; first failure {path:?}"
                    ),
                    error,
                ));
            }
            Ok(deleted)
        })
        .await
        .map_err(|error| DbError::Internal(format!("spawn_blocking join: {error}")))?
    }

    /// Cheap probe using the unlink predicate and including the active segment.
    pub fn has_truncatable(&self, durable_version: u64) -> bool {
        let state = self.inner.lock().expect("SegmentSet inner mutex poisoned");
        truncatable_prefix(
            &state.sealed,
            state.active.min_positive_version(),
            durable_version,
        ) > 0
    }

    /// Distance to the oldest segment in the removable prefix, or zero if blocked.
    pub(crate) fn truncation_lag_versions(&self, durable_version: u64) -> u64 {
        let state = self.inner.lock().expect("SegmentSet inner mutex poisoned");
        let prefix = truncatable_prefix(
            &state.sealed,
            state.active.min_positive_version(),
            durable_version,
        );
        state
            .sealed
            .iter()
            .take(prefix)
            .filter(|meta| meta.max_version > 0)
            .map(|meta| meta.max_version)
            .min()
            .map_or(0, |oldest| durable_version.saturating_sub(oldest))
    }

    /// Bytes in the removable prefix whose maximum lies in `from..=through`.
    pub fn sealed_bytes_between(&self, from: u64, through: u64) -> u64 {
        let state = self.inner.lock().expect("SegmentSet inner mutex poisoned");
        let prefix =
            truncatable_prefix(&state.sealed, state.active.min_positive_version(), through);
        state
            .sealed
            .iter()
            .take(prefix)
            .filter(|meta| meta.max_version > 0 && (from..=through).contains(&meta.max_version))
            .map(|meta| meta.bytes)
            .sum()
    }
}
