//! The parsed request and its two walks.

use std::fmt;
use std::sync::Arc;

use shamir_query_types::batch::BatchLimits;
use shamir_query_types::wire::preflight::numeric_caps::NumericPreflightError;
use shamir_query_types::wire::preflight::{decode_db_request, RequestDecodeError};
use shamir_query_types::wire::DbRequest;

use super::repos::{reads_only, scope_repos};
use super::{encode, Collector, Lookup, Names, Resolver, Wanted, Wire};
use crate::json::{self, Json};
use crate::lower::{request_plan, Lowering};
use crate::reply::{NamedOperation, ReplyPlan, RequestPlan};
use crate::tables::tables;
use crate::{NamedError, NamedErrorKind};

/// Repositories one request may declare: the decoder refuses more.
const MAX_REPOS: usize = BatchLimits::CEILING.max_queries;

/// A named request the decoder of the server takes: its form is right, its
/// field names have no ids yet.
#[derive(Clone)]
pub struct NamedRequest {
    root: Json,
    scope_repos: Vec<String>,
    reads_only: bool,
    wanted: Wanted,
    reply: Arc<RequestPlan>,
}

/// The values may be passwords and signatures, so none is shown.
impl fmt::Debug for NamedRequest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("NamedRequest")
            .field("op", &self.op())
            .field("db", &self.db())
            .finish_non_exhaustive()
    }
}

/// Parse the named JSON of one `DbRequest`. A request the decoder of the server
/// refuses is refused here, before it asks for a name.
pub fn parse(bytes: &[u8]) -> Result<NamedRequest, NamedError> {
    parse_with_draft(bytes).map(|(request, _)| request)
}

/// [`parse`], with the request as the decoder of the server read it on the way.
/// Its field ids and dictionaries are made up, everything else is what will be
/// sent: a caller can judge the operations before it registers a name.
pub fn parse_with_draft(bytes: &[u8]) -> Result<(NamedRequest, DbRequest), NamedError> {
    let root = json::parse(bytes)?;
    let mut request = NamedRequest {
        reads_only: reads_only(&root)?,
        scope_repos: scope_repos(&root)?,
        root,
        wanted: Wanted::default(),
        reply: Arc::default(),
    };
    check_repos(&request.scope_repos)?;
    // The same walk as `encode`, so neither sees a form the other does not. Its
    // ids are made up, all else is what will be sent.
    let collector = Collector::default();
    let trial = encode(&request.lower(&collector)?)?;
    let draft = decode_db_request(&trial).map_err(|error| undecodable(&error))?;
    let mut named = collector.into_repos();
    request.reply = Arc::new(request_plan(&request.root, tables()?)?);
    for repo in &request.scope_repos {
        let names = named.shift_remove(repo).unwrap_or_default();
        request.wanted.repos.insert(repo.clone(), names);
    }
    for (repo, names) in named {
        request.scope_repos.push(repo.clone());
        request.wanted.repos.insert(repo, names);
    }
    check_repos(&request.scope_repos)?;
    Ok((request, draft))
}

/// The requests that have a member `hmac` of their own; in a batch it is the
/// operations that have it. For a caller that makes the tags and has to know them
/// all.
pub fn requests_with_hmac() -> Result<Vec<&'static str>, NamedError> {
    let requests = tables()?.enumeration("DbRequest");
    let variants = requests.into_iter().flat_map(|def| &def.variants);
    let tagged = variants.filter(|variant| variant.fields.iter().any(|field| field.name == "hmac"));
    Ok(tagged.map(|variant| variant.name).collect())
}

impl NamedRequest {
    /// The request root, such as `execute` or `ping`.
    pub fn op(&self) -> &str {
        self.root
            .get("op")
            .and_then(Json::as_str)
            .unwrap_or_default()
    }

    /// The database the repositories of [`Self::wanted`] belong to.
    pub fn db(&self) -> Option<&str> {
        self.root.get("db").and_then(Json::as_str)
    }

    /// The field names to resolve, per repository.
    pub fn wanted(&self) -> &Wanted {
        &self.wanted
    }

    /// The numeric MessagePack of the request, with the scope table of the
    /// given dictionaries.
    pub fn encode(&self, names: &Names) -> Result<Vec<u8>, NamedError> {
        encode(&self.lower(&Lookup::new(names, &self.wanted))?)
    }

    /// What the reply to this request is named by. `names` are those given to
    /// [`Self::encode`]: the ids of the reply belong to the dictionaries the
    /// request declared, and to no others.
    pub fn reply_plan(&self, names: &Names) -> ReplyPlan {
        let declared = |repo: &String| Some((repo.clone(), names.incarnation(repo)?));
        let scopes = self.scope_repos.iter().filter_map(declared).collect();
        ReplyPlan::new(Arc::clone(&self.reply), scopes)
    }

    /// The operation of the batch in these slots, one slot for each body from the
    /// outermost inwards.
    pub fn operation(&self, slots: &[u64]) -> Option<NamedOperation> {
        self.reply.operation(slots)
    }

    /// Whether the request changes something, and sent twice perhaps more than
    /// once. A transaction or cursor that is only opened does not count.
    pub fn changes(&self) -> bool {
        self.reply.effects.changes()
    }

    /// Whether an administrative operation of the batch takes effect at once, in an
    /// open transaction too, and is not undone by a rollback. `interner_touch` does
    /// the same and does not count: done twice it does no more than once, so the
    /// request can be begun again.
    pub fn administers(&self) -> bool {
        self.reply.effects.administers()
    }

    fn lower(&self, names: &dyn Resolver) -> Result<Wire<'_>, NamedError> {
        Lowering::new(tables()?, names, &self.scope_repos).request(&self.root, self.reads_only)
    }
}

fn check_repos(repos: &[String]) -> Result<(), NamedError> {
    if repos.len() <= MAX_REPOS {
        return Ok(());
    }
    Err(NamedError::new(
        NamedErrorKind::Limit,
        "$",
        format!("a request addresses at most {MAX_REPOS} repositories"),
    ))
}

/// What the walk has no rule for. The decoder names members by their numbers,
/// so the place is that of the whole request; its text repeats no value.
fn undecodable(error: &RequestDecodeError) -> NamedError {
    let limit = error.nesting_limit().is_some()
        || matches!(
            error,
            RequestDecodeError::TooManyValues
                | RequestDecodeError::NumericCaps(NumericPreflightError::AliasCapExceeded(_))
        );
    let kind = if limit {
        NamedErrorKind::Limit
    } else {
        NamedErrorKind::Shape
    };
    NamedError::new(
        kind,
        "$",
        format!("the server refuses this request: {error}"),
    )
}
