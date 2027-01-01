use super::*;

/// Longest jointly safe prefix of eligible sealed segments.
///
/// Eligibility is a prefix property: a pin, an uncommitted non-empty segment,
/// or a segment above the durability ceiling blocks every later segment. The
/// reverse suffix minima then ensure the complete removed prefix ends strictly
/// before every surviving positive version (including the active segment).
fn truncatable_prefix(sealed: &[SealedMeta], active_min: Option<u64>, durable: u64) -> usize {
    let eligible = sealed
        .iter()
        .take_while(|meta| {
            !meta.pinned
                && (meta.bytes == 0 || (meta.max_version > 0 && meta.max_version <= durable))
        })
        .count();

    if eligible == 0 {
        return 0;
    }

    // One prefix-max vector is enough: walk survivor minima backwards while
    // checking candidate prefixes from longest to shortest.
    let mut prefix_max = Vec::with_capacity(eligible);
    let mut max_version = 0;
    for meta in &sealed[..eligible] {
        max_version = max_version.max(meta.max_version);
        prefix_max.push(max_version);
    }

    let mut suffix_min = active_min;
    for meta in sealed[eligible..].iter().rev() {
        suffix_min = meta.min_version.into_iter().chain(suffix_min).min();
    }
    for count in (1..=eligible).rev() {
        if suffix_min.is_none_or(|minimum| prefix_max[count - 1] < minimum) {
            return count;
        }
        suffix_min = sealed[count - 1]
            .min_version
            .into_iter()
            .chain(suffix_min)
            .min();
    }
    0
}

/// Unlink a segment which is already dead according to the published WAL start.
/// A missing WAL is expected after a prior successful unlink/crash; still clean
/// its sidecar, whose stale metadata cannot make the dead sequence replayable.
pub(super) fn unlink_dead(path: &Path) -> std::io::Result<()> {
    match remove_file(path) {
        Ok(()) => {}
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            log::debug!("WAL segment {path:?} already absent after start publication");
        }
        Err(error) => return Err(error),
    }
    crate::segment_meta::remove_blocking(
        path,
        "WAL start publication makes this segment dead even if its sidecar remains",
    );
    Ok(())
}

impl SegmentSet {
    /// Delete the durable, non-crossing sealed prefix. Publish the first
    /// survivor before forgetting the old prefix, then retry every pending
    /// physical unlink without holding the metadata lock.
    pub async fn truncate_below(&self, durable_version: u64) -> DbResult<usize> {
        let gate = Arc::clone(&self.truncate_gate).lock_owned().await;
        let inner = Arc::clone(&self.inner);
        let segment_count = Arc::clone(&self.segment_count);
        let dir = self.dir.clone();
        #[cfg(test)]
        let fail_seq = self.truncate_fail_seq.lock().unwrap().take();
        #[cfg(test)]
        let pause = self.truncate_pause.lock().unwrap().take();

        spawn_blocking(move || -> DbResult<usize> {
            let _gate = gate;
            let (candidates, first_survivor) = {
                let state = inner.lock().expect("SegmentSet inner mutex poisoned");
                let prefix = truncatable_prefix(
                    &state.sealed,
                    state.active.min_positive_version(),
                    durable_version,
                );
                let first_survivor = (prefix > 0).then(|| {
                    state
                        .sealed
                        .get(prefix)
                        .map_or(state.active_seq, |meta| meta.seq)
                });
                (state.sealed[..prefix].to_vec(), first_survivor)
            };

            #[cfg(test)]
            if let Some((entered, resume)) = pause {
                let _ = entered.send(());
                let _ = resume.recv();
            }

            let mut directory_synced = false;
            if let Some(first) = first_survivor {
                // Rename is the visibility/commit point. Once it succeeds, the
                // old prefix is dead in this process even if the directory
                // fsync fails, so reconcile state before returning that error.
                super::beginning::publish(&dir, first)?;
                let sync_result = super::beginning::sync_directory(&dir);
                let mut state = inner.lock().expect("SegmentSet inner mutex poisoned");
                debug_assert!(state
                    .sealed
                    .iter()
                    .zip(&candidates)
                    .all(|(current, candidate)| current.seq == candidate.seq));
                drop(state.sealed.drain(..candidates.len()));
                segment_count.fetch_sub(candidates.len(), Ordering::Relaxed);
                state
                    .pending_unlinks
                    .extend(candidates.iter().map(|meta| meta.path.clone()));
                drop(state);
                sync_result?;
                directory_synced = true;
            }

            // Move the queue out while locked, and do every filesystem syscall
            // after releasing the metadata lock. The truncate gate makes this
            // the sole pending-unlink consumer. A retry with no new marker must
            // durably confirm the already-visible marker before physical cleanup.
            let pending = {
                let mut state = inner.lock().expect("SegmentSet inner mutex poisoned");
                std::mem::take(&mut state.pending_unlinks)
            };
            if !directory_synced && !pending.is_empty() {
                if let Err(error) = super::beginning::sync_directory(&dir) {
                    inner
                        .lock()
                        .expect("SegmentSet inner mutex poisoned")
                        .pending_unlinks
                        .extend(pending);
                    return Err(error);
                }
            }
            #[cfg(test)]
            let injected_path = fail_seq.and_then(|seq| {
                candidates
                    .iter()
                    .find(|meta| meta.seq == seq)
                    .map(|meta| meta.path.clone())
            });

            let mut deleted = 0usize;
            let mut failures = 0usize;
            let mut failed_paths = Vec::new();
            let mut unlink_error = None;
            for path in pending {
                #[cfg(test)]
                let result = if injected_path.as_ref() == Some(&path) {
                    Err(std::io::Error::new(
                        std::io::ErrorKind::PermissionDenied,
                        "injected WAL unlink failure",
                    ))
                } else {
                    unlink_dead(&path)
                };
                #[cfg(not(test))]
                let result = unlink_dead(&path);

                match result {
                    Ok(()) => {
                        deleted += 1;
                        #[cfg(debug_assertions)]
                        if std::env::var("SHAMIR_TEST_CRASH_AFTER").as_deref()
                            == Ok("wal_mid_delete")
                        {
                            std::process::abort();
                        }
                    }
                    Err(error) => {
                        log::error!("SegmentSet truncate remove {path:?}: {error}");
                        failures += 1;
                        failed_paths.push(path.clone());
                        if unlink_error.is_none() {
                            unlink_error = Some((path, error));
                        }
                    }
                }
            }

            if !failed_paths.is_empty() {
                inner
                    .lock()
                    .expect("SegmentSet inner mutex poisoned")
                    .pending_unlinks
                    .extend(failed_paths);
            }
            if let Some((path, error)) = unlink_error {
                return Err(wal_io_error(
                    format!(
                        "SegmentSet truncate: {deleted} deleted, {failures} failed; first failure {path:?}"
                    ),
                    error,
                ));
            }
            Ok(deleted)
        })
        .await
        .map_err(|error| DbError::Internal(format!("spawn_blocking join: {error}")))?
    }

    /// Cheap probe using the shared unlink predicate and including pending
    /// physical cleanup as work that remains to be done.
    pub fn has_truncatable(&self, durable_version: u64) -> bool {
        let state = self.inner.lock().expect("SegmentSet inner mutex poisoned");
        !state.pending_unlinks.is_empty()
            || truncatable_prefix(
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

    /// Bytes newly made jointly truncatable as the durability ceiling advances
    /// from just below `from` through `through`; a newly safe prefix may include
    /// segments whose maximum version is below `from` when they unlock together.
    pub fn sealed_bytes_between(&self, from: u64, through: u64) -> u64 {
        if from > through {
            return 0;
        }
        let state = self.inner.lock().expect("SegmentSet inner mutex poisoned");
        let active_min = state.active.min_positive_version();
        let before = truncatable_prefix(&state.sealed, active_min, from.saturating_sub(1));
        let through = truncatable_prefix(&state.sealed, active_min, through);
        state.sealed[before..through]
            .iter()
            .map(|meta| meta.bytes)
            .sum()
    }
}
