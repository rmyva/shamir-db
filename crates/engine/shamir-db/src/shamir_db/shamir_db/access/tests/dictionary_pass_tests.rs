use crate::engine::repo::{BoxRepoFactory, RepoConfig};
use crate::engine::table::TableConfig;
use crate::shamir_db::ShamirDb;
use shamir_types::access::{Actor, ResourceMeta, ResourcePath};

const USER: u64 = 77;

/// Repositories of two databases; `USER` owns single tables in some of them.
async fn tables_owned_here_and_there() -> (ShamirDb, Vec<(String, String)>) {
    let shamir = ShamirDb::init_memory().await.unwrap();
    let mut repos = Vec::new();
    for db in ["one", "two"] {
        shamir.create_db(db).await.unwrap();
        shamir
            .set_resource_meta(&ResourcePath::database(db), &ResourceMeta::open())
            .await
            .unwrap();
        for repo in ["a", "b", "c"] {
            let config = RepoConfig::new(repo, BoxRepoFactory::in_memory())
                .add_table(TableConfig::new("mine"))
                .add_table(TableConfig::new("theirs"));
            shamir.add_repo(db, config).await.unwrap();
            // Traversable, not readable: only table rights can open it.
            let closed = ResourceMeta {
                owner: Actor::System,
                group: None,
                mode: 0o711,
            };
            shamir
                .set_resource_meta(&ResourcePath::store(db, repo), &closed)
                .await
                .unwrap();
            for (table, owned) in [("mine", repo != "b"), ("theirs", false)] {
                let meta = ResourceMeta {
                    owner: if owned {
                        Actor::User(USER)
                    } else {
                        Actor::System
                    },
                    group: None,
                    mode: 0o700,
                };
                shamir
                    .set_resource_meta(&ResourcePath::table(db, repo, table), &meta)
                    .await
                    .unwrap();
            }
            repos.push((db.to_owned(), repo.to_owned()));
        }
    }
    (shamir, repos)
}

#[tokio::test]
async fn one_pass_reads_the_table_catalogue_once_and_grants_the_same_repos() {
    let (shamir, repos) = tables_owned_here_and_there().await;
    let actor = Actor::User(USER);
    let mut one_by_one = Vec::new();
    for (db, repo) in &repos {
        if shamir
            .authorize_dictionary_read(&actor, db, repo)
            .await
            .is_ok()
        {
            one_by_one.push((db.clone(), repo.clone()));
        }
    }
    let expected: Vec<_> = repos
        .iter()
        .filter(|(_, repo)| repo != "b")
        .cloned()
        .collect();
    assert_eq!(one_by_one, expected);

    let store = shamir.system_store();
    store.reset_table_catalogue_reads();
    let mut pass = shamir.dictionary_pass();
    let mut together = Vec::new();
    for (db, repo) in &repos {
        if pass.authorize_read(&actor, db, repo).await.is_ok() {
            together.push((db.clone(), repo.clone()));
        }
    }
    assert_eq!(together, expected);
    assert_eq!(store.table_catalogue_read_count(), 1);
}
