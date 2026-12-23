use std::path::Path;

use shamir_db::engine::repo::SeedHold;

use crate::replication_seed::error::invalid;
use crate::replication_seed::maintenance_open::MaintenanceOpen;
use crate::replication_seed::SeedError;

/// The journal holds in force in a stopped source repository, after cancelling
/// `release` (a hold id as listed) when one is given. `audit` is called with
/// the hold before the cancellation (`false`) and after it (`true`), while the
/// data directory is locked; an error from it stops the command.
pub async fn seed_holds(
    data_dir: &Path,
    db: &str,
    repo: &str,
    release: Option<&str>,
    mut audit: impl FnMut(&SeedHold, bool) -> Result<(), SeedError>,
) -> Result<Vec<SeedHold>, SeedError> {
    let source = MaintenanceOpen::open(data_dir).await?;
    let repo = source
        .db
        .get_db(db)
        .and_then(|database| database.get_repo(repo))
        .ok_or_else(|| invalid("unknown repository"))?;
    let info = repo.tx_info_store().await?;
    if let Some(id) = release {
        let now_ms = SeedHold::now_ms();
        let hold = SeedHold::sweep(&info, now_ms)
            .await?
            .into_iter()
            .find(|hold| hold.id == id)
            .ok_or_else(|| invalid("no journal hold with this id"))?;
        audit(&hold, false)?;
        SeedHold::cancel(&info, id, now_ms).await?;
        audit(&hold, true)?;
    }
    Ok(SeedHold::sweep(&info, SeedHold::now_ms()).await?)
}
